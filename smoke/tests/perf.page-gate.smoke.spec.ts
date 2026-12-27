import type { Page } from '@playwright/test';
import { describe, it } from 'vitest';
import { TRACKED_PROJECT } from '../helpers/perf-fixture.js';
import { measurePage, PAGES, type PageBudget } from '../helpers/perf-pages.js';
import { startLotarServer } from '../helpers/server.js';
import { withBrowser } from '../helpers/ui.js';
import { SmokeWorkspace } from '../helpers/workspace.js';

const DELAY_MS = 1_500;

/** The pages that render from the project config alone, so a small folder shows their data. */
const CONFIG_PAGES = PAGES.filter((budget) => ['sync', 'scan', 'config'].includes(budget.label));

async function holdDataRequest(page: Page, budget: PageBudget, answer: 'delay' | 'fail'): Promise<void> {
    await page.route(
        (url) => `${url.pathname}${url.search}`.startsWith(budget.dataRequest),
        async (route) => {
            if (answer === 'fail') {
                await route.fulfill({ status: 503, contentType: 'application/json', body: '{"error":"unavailable"}' });
                return;
            }
            await new Promise((resolve) => setTimeout(resolve, DELAY_MS));
            await route.continue();
        },
    );
}

// DEV-1359 review: the perf budget's first data is the page's data answer and what only that answer renders. A page
// whose data failed to load (the Sync scope error) or hasn't arrived yet must not count as loaded.
describe('perf budget page gate (DEV-1359)', () => {
    it('counts first data only once the data answer arrived and rendered', { timeout: 120_000 }, async ({ expect }) => {
        expect(CONFIG_PAGES.map((budget) => budget.label)).toEqual(['sync', 'scan', 'config']);
        const workspace = await SmokeWorkspace.create({
            name: 'perf-page-gate-',
            seedFiles: {
                '.tasks/config.yml': `default_project: ${TRACKED_PROJECT}\n`,
                [`.tasks/${TRACKED_PROJECT}/config.yml`]: 'project_name: Standards\n',
            },
        });
        try {
            const server = await startLotarServer(workspace);
            try {
                await withBrowser({ ownEventStream: true }, async (context) => {
                    for (const budget of CONFIG_PAGES) {
                        const url = `${server.url}${budget.path}`;

                        const failed = await context.newPage();
                        try {
                            await holdDataRequest(failed, budget, 'fail');
                            await expect(measurePage(failed, url, budget)).rejects.toThrow(
                                `${budget.label} page: ${budget.dataRequest} answered 503`,
                            );
                            // The marker is the data, not an error or loading state the page shows without it.
                            await failed.waitForLoadState('networkidle');
                            expect(await failed.locator(budget.data).count(), budget.label).toBe(0);
                        } finally {
                            await failed.close();
                        }

                        const delayed = await context.newPage();
                        try {
                            await holdDataRequest(delayed, budget, 'delay');
                            const measured = await measurePage(delayed, url, budget);
                            expect(measured.firstData, budget.label).toBeGreaterThanOrEqual(DELAY_MS);
                        } finally {
                            await delayed.close();
                        }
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
