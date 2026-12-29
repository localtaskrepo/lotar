import type { BrowserContext, Page } from '@playwright/test';
import { describe, it } from 'vitest';
import { startLotarServer } from '../helpers/server.js';
import { withBrowser } from '../helpers/ui.js';
import { SmokeWorkspace } from '../helpers/workspace.js';

/**
 * DEV-2024: a browser opens at most six connections to one HTTP/1.1 host. Each tab held an event stream of its own, so
 * the sixth tab of `lotar serve` never got its list. The tabs share one stream now, in a shared worker.
 */

const TABS = 10;
const WAIT_MS = 15_000;

async function openTab(context: BrowserContext, url: string, title: string): Promise<Page> {
    const page = await context.newPage();
    await page.goto(url, { waitUntil: 'domcontentloaded', timeout: WAIT_MS });
    await shows(page, title);
    return page;
}

async function shows(page: Page, title: string): Promise<void> {
    await page.locator('tr[data-task-row]', { hasText: title }).waitFor({ timeout: WAIT_MS });
}

/** The event streams tabs open themselves; Playwright doesn't report a shared worker's requests. */
function streamsOfTabs(context: BrowserContext): string[] {
    const urls: string[] = [];
    context.on('request', (request) => {
        if (new URL(request.url()).pathname === '/api/events') urls.push(request.url());
    });
    return urls;
}

/** Saves from inside the tab, so the request needs one of the browser's connections. */
async function saveIn(page: Page, id: string, title: string): Promise<void> {
    const status = await page.evaluate(
        async (body) => {
            const response = await fetch('/api/tasks/update', {
                method: 'POST',
                headers: { 'Content-Type': 'application/json' },
                body: JSON.stringify(body),
                signal: AbortSignal.timeout(15_000),
            });
            return response.status;
        },
        { id, title },
    );
    if (status !== 200) throw new Error(`saving "${title}" answered ${status}`);
}

describe('many tabs of one browser (DEV-2024)', () => {
    it('loads, saves and updates in 10 tabs, also after one closes and the server restarts', async ({ expect }) => {
        const workspace = await SmokeWorkspace.create();
        try {
            const { id } = await workspace.addTask('Tabs start');
            let server = await startLotarServer(workspace);
            try {
                await withBrowser({}, async (context) => {
                    const ownStreams = streamsOfTabs(context);
                    const tabs: Page[] = [];
                    for (let i = 0; i < TABS; i++) tabs.push(await openTab(context, server.url, 'Tabs start'));

                    for (const [index, tab] of tabs.entries()) await saveIn(tab, id, `Saved in tab ${index + 1}`);
                    await Promise.all(tabs.map((tab) => shows(tab, `Saved in tab ${TABS}`)));

                    // The first tab started the shared worker.
                    await tabs.shift()!.close();
                    await saveIn(tabs[0]!, id, 'After closing a tab');
                    await Promise.all(tabs.map((tab) => shows(tab, 'After closing a tab')));

                    const { port } = server;
                    await server.stop();
                    await workspace.runLotar(['task', 'edit', id, '--title', 'Changed while down']);
                    server = await startLotarServer(workspace, { port });
                    await Promise.all(tabs.map((tab) => shows(tab, 'Changed while down')));

                    await saveIn(tabs[0]!, id, 'After the restart');
                    await Promise.all(tabs.map((tab) => shows(tab, 'After the restart')));
                    expect(ownStreams, 'streams opened by a tab instead of the worker').toEqual([]);
                });
            } finally {
                await server.stop();
            }
        } finally {
            await workspace.dispose();
        }
    });

    it.for([
        ['the browser has no shared workers', () => Reflect.deleteProperty(window, 'SharedWorker')],
        [
            "the worker's script does not load",
            () => {
                const Native = window.SharedWorker;
                window.SharedWorker = class extends Native {
                    constructor(_url: string | URL, options?: string | WorkerOptions) {
                        super('/assets/missing.js', options);
                    }
                };
            },
        ],
        [
            // Chromium drops the error event in about 1 of 100 loads (DEV-2301).
            "the worker's script does not load and the browser does not say so",
            () => {
                const Native = window.SharedWorker;
                window.SharedWorker = class extends Native {
                    constructor(_url: string | URL, options?: string | WorkerOptions) {
                        super('/assets/missing.js', options);
                        this.addEventListener('error', (event) => event.stopImmediatePropagation());
                    }
                };
            },
        ],
    ] as const)('gives a tab a stream of its own where %s', async ([, initScript], { expect }) => {
        const workspace = await SmokeWorkspace.create();
        try {
            const { id } = await workspace.addTask('Alone start');
            const server = await startLotarServer(workspace);
            try {
                await withBrowser({}, async (context) => {
                    await context.addInitScript(initScript);
                    const streams = streamsOfTabs(context);
                    const tab = await openTab(context, server.url, 'Alone start');
                    await expect.poll(() => streams.length).toBe(1);
                    await saveIn(tab, id, 'Alone changed');
                    await shows(tab, 'Alone changed');
                });
            } finally {
                await server.stop();
            }
        } finally {
            await workspace.dispose();
        }
    });
});
