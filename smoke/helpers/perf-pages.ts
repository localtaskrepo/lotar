import { performance } from 'node:perf_hooks';
import type { Page, Response } from '@playwright/test';
import { TRACKED_PROJECT } from './perf-fixture.js';

/**
 * The web UI's pages in the perf budget (DEV-1359) and how a page load is measured. The budget spec
 * (`perf.budgets.smoke.spec.ts`) runs them on the standards-sized fixture; `perf.page-gate.smoke.spec.ts` checks that a
 * failed or slow data answer can't pass as first data.
 */
export interface PageBudget {
    readonly label: string;
    readonly path: string;
    /** What shows once the page has data, looked for after `dataRequest` answered. */
    readonly data: string;
    /**
     * The start of the `/api/` path and query whose answer the page shows (DEV-1359 review): the first data counts
     * from it, so a selector that matches the page before its data can't pass a slow load.
     */
    readonly dataRequest: string;
    /** From navigation to the first data, in ms (DEV-1335: under 1 s). */
    readonly firstDataMs: number;
    /**
     * `/api/` requests from navigation until none came for `QUIET_MS`: the count of 2026-12-12 (DEV-1359). A change
     * that needs one more says why in its ticket: DEV-1215 added `/api/capabilities`, read once at start, to every
     * page. No page may ask for the same URL twice in that time.
     */
    readonly requests: number;
    /**
     * Most tickets of each done status (`DONE_STATES`) the page's `/api/tasks/list` answers may carry: the board loads
     * one page of each done status, not all of them (DEV-1355).
     */
    readonly donePerStatus?: number;
    /**
     * The longest main-thread task while the page loads, in ms (DEV-1400): a page that blocks longer freezes
     * scrolling, clicks and typing. Measured with the browser's `longtask` entries (tasks over 50 ms).
     */
    readonly longestTaskMs?: number;
    /** Main-thread time over 50 ms per task, summed over the load (total blocking time), in ms (DEV-1400). */
    readonly blockingMs?: number;
    /** `localStorage` the page starts with, such as the board's swimlanes; a `null` value is removed. */
    readonly storage?: Readonly<Record<string, string | null>>;
    readonly ticket: string;
    readonly pending?: string;
}

/** The fixture's done statuses; the board loads at most `DONE_PAGE` tickets of each (DEV-1355). */
export const DONE_STATES = ['Done', 'WontDo'];
const DONE_PAGE = 100;
/** Where the board keeps its swimlane choice without a project (`view/pages/Board.vue`). */
const GROUP_BY_KEY = 'lotar.boardGroupBy';

/** Every page of the web UI (DEV-1359). `data` is what shows once the page has data, on the fixture. */
export const PAGES: readonly PageBudget[] = [
    {
        label: 'task list',
        path: `/?project=${TRACKED_PROJECT}`,
        data: 'tr[data-task-row]',
        dataRequest: '/api/tasks/list',
        firstDataMs: 1_000,
        requests: 10,
        ticket: 'DEV-1335',
    },
    {
        label: 'task list, all projects',
        path: '/',
        data: 'tr[data-task-row]',
        dataRequest: '/api/tasks/list',
        firstDataMs: 1_000,
        requests: 10,
        ticket: 'DEV-1359',
    },
    {
        label: 'board',
        path: `/boards?project=${TRACKED_PROJECT}`,
        data: 'article.task',
        dataRequest: '/api/tasks/list',
        firstDataMs: 1_000,
        // The open tickets, then one page of each done status (Done, WontDo: DEV-1355).
        requests: 12,
        donePerStatus: DONE_PAGE,
        ticket: 'DEV-1335',
    },
    {
        label: 'board, all projects',
        path: '/boards',
        data: 'article.task',
        dataRequest: '/api/tasks/list',
        firstDataMs: 1_000,
        // The fixture's open tickets take five 1,000-row pages, plus one page per done status and one config per project.
        requests: 18,
        donePerStatus: DONE_PAGE,
        longestTaskMs: 200,
        blockingMs: 500,
        storage: { [GROUP_BY_KEY]: null },
        ticket: 'DEV-1355',
    },
    {
        label: 'board, all projects, swimlanes',
        path: '/boards',
        data: 'article.task',
        dataRequest: '/api/tasks/list',
        firstDataMs: 1_000,
        requests: 18,
        donePerStatus: DONE_PAGE,
        longestTaskMs: 200,
        blockingMs: 500,
        storage: { [GROUP_BY_KEY]: 'priority' },
        ticket: 'DEV-1400',
    },
    {
        label: 'sprints',
        path: `/sprints?project=${TRACKED_PROJECT}`,
        data: '.backlog-group .sprint-table tbody tr',
        dataRequest: '/api/tasks/list',
        firstDataMs: 1_000,
        requests: 13,
        ticket: 'DEV-1359',
    },
    {
        label: 'releases',
        path: `/releases?project=${TRACKED_PROJECT}`,
        data: '.backlog-group tbody tr',
        dataRequest: '/api/releases/backlog',
        firstDataMs: 1_000,
        // DEV-1362: the agent badge on release rows reads the shared `/api/jobs?active=true`.
        requests: 8,
        ticket: 'DEV-1359',
    },
    {
        label: 'calendar',
        path: `/calendar?project=${TRACKED_PROJECT}`,
        data: '.calendar .cell.day',
        dataRequest: '/api/tasks/list',
        firstDataMs: 1_000,
        requests: 10,
        ticket: 'DEV-1359',
    },
    {
        label: 'dependencies',
        path: `/dependencies?project=${TRACKED_PROJECT}`,
        data: '.dependency-count, .dependency-lists',
        dataRequest: '/api/relationships/graph',
        firstDataMs: 1_000,
        requests: 9,
        ticket: 'DEV-1359',
    },
    {
        label: 'insights',
        path: `/insights?project=${TRACKED_PROJECT}`,
        data: '.insights-panel:not(.insights-panel--refreshing)',
        // DEV-1364: one `/api/insights` answer instead of every task with its history.
        dataRequest: '/api/insights',
        firstDataMs: 1_000,
        requests: 11,
        ticket: 'DEV-1364',
    },
    {
        label: 'agents',
        path: '/agents',
        // The history is collapsed (DEV-1613): its header's count is the last list data to show.
        data: '[data-testid="agent-history"] [data-testid="agent-fold-note"]',
        dataRequest: '/api/jobs?active=true',
        firstDataMs: 1_000,
        // DEV-1327: Running now reads `/api/jobs?active=true` apart from the history page. DEV-1613:
        // Performance, Issues and Hosts share one `/api/status` read, the only answer with the runs per hour, and
        // Performance and Usage one `/api/usage` read.
        requests: 10,
        ticket: 'DEV-1335',
    },
    {
        label: 'automations',
        path: `/automations?project=${TRACKED_PROJECT}`,
        data: '.automation-builder__rule-list, .automation-builder .empty',
        dataRequest: '/api/automation/show',
        firstDataMs: 1_000,
        requests: 8,
        ticket: 'DEV-1359',
    },
    {
        label: 'sync',
        path: `/sync?project=${TRACKED_PROJECT}`,
        // The remotes come from the project's config; the scope error paragraph is not data (DEV-1359 review).
        data: '.remote-row, [data-testid="sync-no-remotes"]',
        dataRequest: '/api/config/inspect?project=',
        firstDataMs: 1_000,
        requests: 9,
        ticket: 'DEV-1359',
    },
    {
        label: 'scan',
        path: `/scan?project=${TRACKED_PROJECT}`,
        // The settings card keeps its Project picker when the load fails (DEV-2106), so the marker is a loaded field.
        data: '[data-testid="scan-ticket-patterns"]',
        dataRequest: '/api/config/inspect',
        firstDataMs: 1_000,
        requests: 6,
        ticket: 'DEV-1359',
    },
    {
        label: 'config',
        path: `/config?project=${TRACKED_PROJECT}`,
        data: '.config-body',
        dataRequest: '/api/config/inspect?project=',
        firstDataMs: 1_000,
        requests: 8,
        ticket: 'DEV-1359',
    },
    {
        label: 'task panel',
        path: `/task/${TRACKED_PROJECT}-1`,
        data: '[data-testid="task-panel-status-badge"]',
        dataRequest: '/api/tasks/get',
        firstDataMs: 1_000,
        requests: 16,
        ticket: 'DEV-1359',
    },
];

export const QUIET_MS = 2_000;
export const PAGE_LIMIT_MS = 60_000;

export async function measurePage(
    page: Page,
    url: string,
    budget: PageBudget,
): Promise<{
    firstData: number;
    requests: number;
    repeated: string[];
    doneRows: Map<string, number>;
    longestTask: number;
    blocking: number;
}> {
    await page.addInitScript((storage) => {
        for (const [key, value] of Object.entries(storage)) {
            if (value === null) localStorage.removeItem(key);
            else localStorage.setItem(key, value);
        }
        const tasks: number[] = [];
        (window as unknown as { __perfLongTasks: number[] }).__perfLongTasks = tasks;
        new PerformanceObserver((list) => {
            for (const entry of list.getEntries()) tasks.push(entry.duration);
        }).observe({ type: 'longtask', buffered: true });
    }, budget.storage ?? {});
    let requests = 0;
    const doneStatuses = new Set<string>(DONE_STATES);
    const statusRows = new Map<string, number>();
    const reading: Promise<void>[] = [];
    const seen = new Map<string, number>();
    let lastRequest = performance.now();
    page.on('request', (request) => {
        const url = new URL(request.url());
        if (url.pathname.startsWith('/api/')) {
            requests++;
            lastRequest = performance.now();
            const key = `${request.method()} ${url.pathname}${url.search}`;
            seen.set(key, (seen.get(key) ?? 0) + 1);
        }
    });
    page.on('response', (response) => {
        if (budget.donePerStatus === undefined) {
            return;
        }
        const pathname = new URL(response.url()).pathname;
        if (pathname === '/api/config/show') {
            reading.push(
                response
                    .json()
                    .then((body: { data?: { effective_done_states?: unknown }; effective_done_states?: unknown }) => {
                        const states = body.data?.effective_done_states ?? body.effective_done_states;
                        if (Array.isArray(states)) {
                            for (const state of states) {
                                if (typeof state === 'string' && state) doneStatuses.add(state);
                            }
                        }
                    })
                    .catch(() => undefined),
            );
            return;
        }
        if (pathname !== '/api/tasks/list') {
            return;
        }
        reading.push(
            response
                .json()
                .then((body: { data?: { tasks?: Array<{ status?: string }> } }) => {
                    for (const task of body.data?.tasks ?? []) {
                        const status = task.status ?? '';
                        if (status) {
                            statusRows.set(status, (statusRows.get(status) ?? 0) + 1);
                        }
                    }
                })
                .catch(() => undefined),
        );
    });
    // The first answer to the data request, failed or not: a failed load is no first data (DEV-1359 review).
    const dataResponse = page.waitForResponse(
        (response) => {
            const answered = new URL(response.url());
            return `${answered.pathname}${answered.search}`.startsWith(budget.dataRequest);
        },
        { timeout: PAGE_LIMIT_MS },
    );
    const started = performance.now();
    await page.goto(url, { waitUntil: 'commit' });
    let answer: Response;
    try {
        answer = await dataResponse;
    } catch (error) {
        throw new Error(`${budget.label} page: no ${budget.dataRequest} answer`, { cause: error });
    }
    if (!answer.ok()) {
        throw new Error(`${budget.label} page: ${budget.dataRequest} answered ${answer.status()}`);
    }
    try {
        await page.locator(budget.data).first().waitFor({ timeout: PAGE_LIMIT_MS });
    } catch (error) {
        throw new Error(`${budget.label} page: no ${budget.data}`, { cause: error });
    }
    const firstData = performance.now() - started;
    while (performance.now() - lastRequest < QUIET_MS && performance.now() - started < PAGE_LIMIT_MS) {
        await page.waitForTimeout(250);
    }
    // The fixture has no running agents, so no SSE update asks for anything again while the page loads.
    const repeated = [...seen].filter(([, count]) => count > 1).map(([key, count]) => `${count}x ${key}`);
    await Promise.all(reading);
    const longTasks = await page.evaluate(
        () => (window as unknown as { __perfLongTasks?: number[] }).__perfLongTasks ?? [],
    );
    const longestTask = Math.max(0, ...longTasks);
    const blocking = longTasks.reduce((sum, duration) => sum + Math.max(0, duration - 50), 0);
    const doneRows = new Map<string, number>([...doneStatuses].map((status) => [status, statusRows.get(status) ?? 0]));
    return { firstData, requests, repeated, doneRows, longestTask, blocking };
}
