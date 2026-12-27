import type { Page } from '@playwright/test';
import { describe, it } from 'vitest';
import { startLotarServer } from '../helpers/server.js';
import { withPage } from '../helpers/ui.js';
import { SmokeWorkspace } from '../helpers/workspace.js';

// DEV-2018: the startup destination is for opening `/` itself. A Tasks link
// that carries a query (search, filters, project, task) opens what it names.
const startups = [
    { name: 'a fixed destination', destination: 'boards', lastVisited: null },
    { name: 'Remember where I left off', destination: 'remember', lastVisited: '/boards' },
];

const MATCH = 'Startup match';
const OTHER = 'Startup other';

/** The address, once Tasks shows its rows: before a redirect it still has the link's own query. */
async function tasksAddress(page: Page) {
    await page.locator('table').getByText(MATCH).first().waitFor();
    const { pathname, searchParams } = new URL(page.url());
    return { pathname, query: Object.fromEntries(searchParams) };
}

describe('UI startup destination', () => {
    it.for(startups)('opens Tasks links as written with $name', async ({ destination, lastVisited }, { expect }) => {
        const workspace = await SmokeWorkspace.create();
        try {
            const match = await workspace.addTask(MATCH, { args: ['--project=STA', '--tag=ui'] });
            await workspace.addTask(OTHER, { args: ['--project=STA'] });
            const server = await startLotarServer(workspace);
            try {
                await withPage(`${server.url}/preferences`, async (page) => {
                    // Each open is a full page load, with the preference as the browser has it by then.
                    const open = async (path: string) => {
                        await page.evaluate(
                            ([startup, last]) => {
                                localStorage.setItem('lotar.preferences.startupDestination', startup as string);
                                if (last) localStorage.setItem('lotar.preferences.lastVisitedSection', last);
                            },
                            [destination, lastVisited],
                        );
                        await page.goto(`${server.url}${path}`);
                    };

                    await open('/');
                    await page.waitForURL((url) => url.pathname === '/boards');

                    // What the unfiltered Tasks page writes into its own URL. Before the filters:
                    // a project alone brings back the last search used on Tasks.
                    for (const path of ['/?project=STA', '/?project=STA&order=desc']) {
                        await open(path);
                        await expect
                            .poll(() => tasksAddress(page))
                            .toMatchObject({ pathname: '/', query: { project: 'STA' } });
                        await page.getByText(OTHER).first().waitFor();
                    }

                    for (const [path, key, value] of [
                        ['/?tags=ui', 'tags', 'ui'],
                        ['/?q=Startup%20match', 'q', MATCH],
                    ] as const) {
                        await open(path);
                        await expect
                            .poll(() => tasksAddress(page))
                            .toMatchObject({ pathname: '/', query: { [key]: value } });
                        await page.getByText(OTHER).waitFor({ state: 'detached' });
                    }

                    await open(`/?taskPanel=${match.id}`);
                    await page.locator('.task-panel', { hasText: match.id }).waitFor();
                    await expect
                        .poll(() => tasksAddress(page))
                        .toMatchObject({ pathname: '/', query: { taskPanel: match.id } });
                });
            } finally {
                await server.stop();
            }
        } finally {
            await workspace.dispose();
        }
    });
});
