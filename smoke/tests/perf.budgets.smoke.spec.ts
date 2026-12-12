import http from 'node:http';
import path from 'node:path';
import { performance } from 'node:perf_hooks';
import { describe, expect, it } from 'vitest';
import { resolveBinaryPath } from '../helpers/binary.js';
import { gitAvailable } from '../helpers/git.js';
import { buildPerfFixture, TRACKED_PROJECT } from '../helpers/perf-fixture.js';
import { measurePage, PAGES } from '../helpers/perf-pages.js';
import { startLotarServer } from '../helpers/server.js';
import { withBrowser } from '../helpers/ui.js';
import { SmokeWorkspace } from '../helpers/workspace.js';

/**
 * Perf budget (DEV-1341, part of DEV-1335): the main endpoints and pages on a tasks folder the size of standards',
 * where the web UI crawled. Each budget is the target its ticket set; a CI runner gets `TIME_MARGIN` times the time.
 * Answer sizes and request counts don't depend on the machine and get no margin. Times are only enforced in CI
 * (`CI=true`, as GitHub Actions sets) on a release build: a local `npm run smoke` runs on a loaded machine and a
 * debug build is several times slower, so there the spec reports times without failing on them (DEV-1345).
 *
 * `pending` names the open ticket whose fix brings an endpoint under its target. Until it lands, the spec reports
 * the endpoint and doesn't fail on it; that ticket's change removes `pending`, and from then on the spec holds it.
 * How to run it: docs/developers/performance-budgets.md.
 */
const TIME_MARGIN = 2;

interface EndpointBudget {
    readonly label: string;
    readonly path: string;
    /** Median of the warm requests, in ms; a size-only row has none. */
    readonly ms?: number;
    /** The first request after the server started, in ms. */
    readonly coldMs?: number;
    /** Answer size; the task lists have no target of their own: about twice what standards' answered (57 KB). */
    readonly kb: number;
    /** `kb` holds the gzipped answer a browser downloads, not the decoded one. */
    readonly gzip?: boolean;
    /** The ticket that set the target. */
    readonly ticket: string;
    readonly pending?: string;
}

const ENDPOINTS: readonly EndpointBudget[] = [
    // First, so its first request is the cold one.
    {
        label: 'project stats',
        path: `/api/projects/stats?project=${TRACKED_PROJECT}`,
        ms: 100,
        coldMs: 1_000,
        kb: 1,
        ticket: 'DEV-1336',
    },
    {
        label: 'task list, one project',
        path: `/api/tasks/list?project=${TRACKED_PROJECT}`,
        ms: 150,
        kb: 100,
        ticket: 'DEV-1339',
    },
    { label: 'task list, all', path: '/api/tasks/list', ms: 300, kb: 100, ticket: 'DEV-1339' },
    { label: 'active jobs', path: '/api/jobs?active=true', ms: 100, kb: 100, ticket: 'DEV-1337' },
    {
        label: 'queued jobs',
        path: '/api/jobs?status=queued',
        ms: 100,
        kb: 100,
        ticket: 'DEV-1337',
    },
    { label: 'last 50 jobs', path: '/api/jobs?limit=50', ms: 100, kb: 100, ticket: 'DEV-1337' },
    {
        // DEV-1364: the Insights page's numbers instead of every task with its history (5.2 MB on standards).
        label: 'insights, one project',
        path: `/api/insights?project=${TRACKED_PROJECT}&period=30d&tz=UTC`,
        ms: 300,
        kb: 200,
        ticket: 'DEV-1364',
    },
    {
        label: 'activity feed, 50',
        path: '/api/activity/feed?limit=50',
        ms: 300,
        kb: 50,
        ticket: 'DEV-1338',
    },
    // The owner, 2026-12-12: "Accept: budget the gzipped size, <100 KB". Expanded YAML anchors keep the decoded
    // answer over 100 KB on standards' rules. Size only: he set no time target.
    { label: 'automation rules', path: '/api/automation/show', kb: 100, gzip: true, ticket: 'DEV-1366' },
];

const WARM_REQUESTS = 5;

const releaseBuild = path.basename(path.dirname(resolveBinaryPath())) === 'release';
const enforceTimes = process.env.CI === 'true' && releaseBuild;
const untimedReason = releaseBuild ? 'not CI' : 'not a release build';

interface Check {
    readonly label: string;
    readonly what: string;
    readonly measured: number;
    readonly limit: number;
    readonly unit: string;
    readonly ticket: string;
    readonly pending?: string;
    readonly timed: boolean;
    /** What the check measured, named in the report when it's over. */
    readonly detail?: string;
}

function verdict(check: Check): 'OK' | 'OVER' | 'PENDING' | 'UNTIMED' {
    if (check.measured <= check.limit) {
        return 'OK';
    }
    if (check.timed && !enforceTimes) {
        return 'UNTIMED';
    }
    return check.pending ? 'PENDING' : 'OVER';
}

function median(values: number[]): number {
    const sorted = [...values].sort((a, b) => a - b);
    return sorted[Math.floor(sorted.length / 2)] ?? 0;
}

async function timeRequest(url: string): Promise<{ ms: number; bytes: number }> {
    const started = performance.now();
    const response = await fetch(url);
    const body = await response.arrayBuffer();
    const ms = performance.now() - started;
    expect(response.status, url).toBe(200);
    return { ms, bytes: body.byteLength };
}

/**
 * The answer's size on the wire when the client accepts gzip, as a browser does. An answer that isn't gzipped
 * rejects: an `expect` in the event handler would throw outside the promise and leave the test pending (DEV-1374).
 */
function gzipBytes(url: string): Promise<number> {
    return new Promise((resolve, reject) => {
        http.get(url, { headers: { 'Accept-Encoding': 'gzip' } }, (response) => {
            let bytes = 0;
            response.on('data', (chunk: Buffer) => {
                bytes += chunk.byteLength;
            });
            response.on('end', () => {
                const encoding = response.headers['content-encoding'];
                if (encoding === 'gzip') {
                    resolve(bytes);
                } else {
                    reject(new Error(`${url} answered with content-encoding ${encoding ?? '(none)'}, expected gzip`));
                }
            });
            response.on('error', reject);
        }).on('error', reject);
    });
}

describe('perf budget on a standards-sized folder (DEV-1341)', () => {
    it('keeps the main endpoints and pages under their budgets', { timeout: 600_000 }, async () => {
        if (!gitAvailable()) {
            return;
        }
        const workspace = await SmokeWorkspace.create({ name: 'perf-budget-' });
        try {
            await buildPerfFixture(workspace);
            const server = await startLotarServer(workspace, { readyTimeoutMs: 120_000 });
            const checks: Check[] = [];
            try {
                for (const endpoint of ENDPOINTS) {
                    const url = `${server.url}${endpoint.path}`;
                    const cold = await timeRequest(url);
                    const base = { label: endpoint.label, ticket: endpoint.ticket, pending: endpoint.pending };
                    if (endpoint.coldMs !== undefined) {
                        checks.push({
                            ...base,
                            what: 'cold',
                            measured: cold.ms,
                            limit: endpoint.coldMs * TIME_MARGIN,
                            unit: 'ms',
                            timed: true,
                        });
                    }
                    if (endpoint.ms !== undefined) {
                        const warm: number[] = [];
                        for (let i = 0; i < WARM_REQUESTS; i++) {
                            warm.push((await timeRequest(url)).ms);
                        }
                        checks.push({
                            ...base,
                            what: 'warm',
                            measured: median(warm),
                            limit: endpoint.ms * TIME_MARGIN,
                            unit: 'ms',
                            timed: true,
                        });
                    }
                    checks.push({
                        ...base,
                        what: endpoint.gzip ? 'size, gzipped' : 'size',
                        measured: (endpoint.gzip ? await gzipBytes(url) : cold.bytes) / 1024,
                        limit: endpoint.kb,
                        unit: 'KB',
                        timed: false,
                    });
                }
                await withBrowser({}, async (context) => {
                    for (const budget of PAGES) {
                        const page = await context.newPage();
                        try {
                            const measured = await measurePage(page, `${server.url}${budget.path}`, budget);
                            const base = {
                                label: `${budget.label} page`,
                                ticket: budget.ticket,
                                pending: budget.pending,
                            };
                            checks.push({
                                ...base,
                                what: 'first data',
                                measured: measured.firstData,
                                limit: budget.firstDataMs * TIME_MARGIN,
                                unit: 'ms',
                                timed: true,
                            });
                            checks.push({
                                ...base,
                                what: 'requests',
                                measured: measured.requests,
                                limit: budget.requests,
                                unit: '',
                                timed: false,
                            });
                            // DEV-1359: no page asks for the same thing twice while it loads.
                            checks.push({
                                ...base,
                                what: 'repeated requests',
                                measured: measured.repeated.length,
                                limit: 0,
                                unit: '',
                                timed: false,
                                detail: measured.repeated.join(', '),
                            });
                            // DEV-1400: the page keeps the main thread free while it loads.
                            if (budget.longestTaskMs !== undefined) {
                                checks.push({
                                    ...base,
                                    what: 'longest task',
                                    measured: measured.longestTask,
                                    limit: budget.longestTaskMs * TIME_MARGIN,
                                    unit: 'ms',
                                    timed: true,
                                });
                            }
                            if (budget.blockingMs !== undefined) {
                                checks.push({
                                    ...base,
                                    what: 'blocking time',
                                    measured: measured.blocking,
                                    limit: budget.blockingMs * TIME_MARGIN,
                                    unit: 'ms',
                                    timed: true,
                                });
                            }
                            if (budget.donePerStatus !== undefined) {
                                for (const [status, count] of measured.doneRows) {
                                    checks.push({
                                        ...base,
                                        what: `${status} tickets`,
                                        measured: count,
                                        limit: budget.donePerStatus,
                                        unit: '',
                                        timed: false,
                                    });
                                }
                            }
                        } finally {
                            await page.close();
                        }
                    }
                });
            } finally {
                await server.stop();
            }

            const lines = checks.map((check) => {
                const value = (n: number) => `${n.toFixed(check.unit === 'KB' ? 1 : 0)}${check.unit}`;
                const pending = check.pending ? ` pending ${check.pending}` : '';
                const detail = check.detail ? `: ${check.detail}` : '';
                return `[perf-budget] ${verdict(check).padEnd(7)} ${`${check.label}, ${check.what}`.padEnd(42)} ${value(check.measured).padStart(9)} limit ${value(check.limit)} (${check.ticket}${pending})${detail}`;
            });
            console.log(
                [
                    `perf budget (DEV-1341): times ${enforceTimes ? `enforced, ${TIME_MARGIN}x the targets` : `reported only: ${untimedReason}`}`,
                    ...lines,
                ].join('\n'),
            );
            const over = checks.filter((check) => verdict(check) === 'OVER');
            expect(
                over.map(
                    (check) =>
                        `${check.label}, ${check.what}: ${check.measured.toFixed(0)} > ${check.limit}${check.detail ? ` (${check.detail})` : ''}`,
                ),
                'over budget',
            ).toEqual([]);
        } finally {
            await workspace.dispose();
        }
    });
});
