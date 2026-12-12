import type { Page } from '@playwright/test';
import { describe, it } from 'vitest';
import { startLotarServer } from '../helpers/server.js';
import { withBrowser } from '../helpers/ui.js';
import { SmokeWorkspace } from '../helpers/workspace.js';

/**
 * DEV-1365: while agents run, every task event made the open pages reload whole lists (the task list in all projects
 * never stopped, Sprints and Releases reloaded everything). Now one task update costs each open page at most one
 * small request: the task by ID, never the whole list. Insights reloads its aggregated answer instead (DEV-1364).
 */

interface Envelope<T> {
    data: T;
}

const PAGES = [
    { label: 'tasks', path: '/', data: 'tr[data-task-row]' },
    { label: 'board', path: '/boards', data: 'article.task' },
    { label: 'sprints', path: '/sprints', data: '.sprint-group:not(.backlog-group) tr[data-task-id]' },
    { label: 'releases', path: '/releases', data: '[data-testid="release-group"] tr[data-task-id]' },
    { label: 'insights', path: '/insights', data: '.stat-tile' },
] as const;

const TASKS = 12;
const UPDATES = 6;
const QUIET_MS = 2_000;
const WAIT_LIMIT_MS = 30_000;

/** `/api/` requests a page sent, except the event stream itself. */
function recordRequests(page: Page): { urls: URL[]; last: () => number } {
    const urls: URL[] = [];
    let last = Date.now();
    page.on('request', (request) => {
        const url = new URL(request.url());
        if (url.pathname.startsWith('/api/') && url.pathname !== '/api/events') {
            urls.push(url);
            last = Date.now();
        }
    });
    return { urls, last: () => last };
}

async function untilQuiet(page: Page, last: () => number): Promise<void> {
    const started = Date.now();
    while (Date.now() - last() < QUIET_MS && Date.now() - started < WAIT_LIMIT_MS) {
        await page.waitForTimeout(250);
    }
}

async function post(url: string, body: unknown): Promise<unknown> {
    const response = await fetch(url, {
        method: 'POST',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify(body),
    });
    if (!response.ok) {
        throw new Error(`${url}: ${response.status} ${await response.text()}`);
    }
    return ((await response.json()) as Envelope<unknown>).data;
}

describe('live task updates on open pages (DEV-1365)', () => {
    it('costs each open page at most one small request per task update', { timeout: 180_000 }, async ({ expect }) => {
        const workspace = await SmokeWorkspace.create();
        try {
            const ids: string[] = [];
            for (let i = 0; i < TASKS; i++) {
                ids.push((await workspace.addTask(`Live task ${i + 1}`)).id);
            }
            await workspace.runLotar(['sprint', 'create', '--label', 'Live sprint']);
            await workspace.runLotar(['sprint', 'add', ...ids.slice(0, 4), '--sprint', '1']);
            const server = await startLotarServer(workspace);
            try {
                const created = (await post(`${server.url}/api/releases/create`, { version: '1.0.0' })) as {
                    release: { id: number };
                };
                await post(`${server.url}/api/releases/add`, {
                    release: created.release.id,
                    tasks: ids.slice(4, 8),
                });

                await withBrowser({}, async (context) => {
                    const open = [];
                    for (const spec of PAGES) {
                        const page = await context.newPage();
                        const requests = recordRequests(page);
                        await page.goto(`${server.url}${spec.path}`, { waitUntil: 'domcontentloaded' });
                        await page.locator(spec.data).first().waitFor({ timeout: WAIT_LIMIT_MS });
                        open.push({ spec, page, requests });
                    }
                    for (const { page, requests } of open) {
                        await untilQuiet(page, requests.last);
                    }
                    const before = open.map(({ requests }) => requests.urls.length);

                    // A burst like a running agent's: one ticket in every sprint, release and backlog changes.
                    for (let i = 0; i < UPDATES; i++) {
                        const id = ids[(i * 2) % ids.length]!;
                        await post(`${server.url}/api/tasks/update`, {
                            id,
                            title: `Live task changed ${i + 1}`,
                        });
                        await open[0]!.page.waitForTimeout(150);
                    }
                    const last = ids[((UPDATES - 1) * 2) % ids.length]!;
                    for (const { spec, page } of open.slice(0, 4)) {
                        await expect
                            .poll(() => page.locator(`text=Live task changed ${UPDATES}`).count(), {
                                timeout: WAIT_LIMIT_MS,
                                message: `${spec.label} shows the change to ${last}`,
                            })
                            .toBeGreaterThan(0);
                    }
                    for (const { page, requests } of open) {
                        await untilQuiet(page, requests.last);
                    }

                    const report = open.map(({ spec, requests }, index) => {
                        const sent = requests.urls.slice(before[index]);
                        return {
                            page: spec.label,
                            requests: sent.length,
                            urls: sent.map((url) => `${url.pathname}${url.search}`),
                        };
                    });
                    console.info('[DEV-1365] requests after the updates', JSON.stringify(report, null, 2));
                    for (const { page, requests, urls } of report) {
                        expect(requests, `${page}: ${urls.join(', ')}`).toBeLessThanOrEqual(UPDATES);
                        // Only the changed tasks by ID: no whole list, release, backlog order or job reload.
                        // Releases asks the backlog where the tickets stand (`releases/backlog?ids=`). Insights
                        // reloads its aggregated answer, at most once every 2 s (DEV-1364).
                        const other = urls.filter(
                            (url) =>
                                !/^\/api\/(tasks\/list|releases\/backlog)\?.*\bids=/.test(url) &&
                                !(page === 'insights' && /^\/api\/insights(\?|$)/.test(url)),
                        );
                        expect(other, `${page} sent more than the changed tasks`).toEqual([]);
                    }
                });
            } finally {
                await server.stop();
            }
        } finally {
            await workspace.dispose();
        }
    });
});
