import type { Page } from '@playwright/test';
import { describe, it } from 'vitest';
import { startLotarServer } from '../helpers/server.js';
import { withPage } from '../helpers/ui.js';
import { SmokeWorkspace } from '../helpers/workspace.js';

/** The month `offset` months from now, as the calendar's title shows it. */
function monthTitle(page: Page, offset: number): Promise<string> {
    return page.evaluate((months) => {
        const now = new Date();
        const month = new Date(now.getFullYear(), now.getMonth() + months, 1);
        return month.toLocaleDateString(undefined, { month: 'long', year: 'numeric' });
    }, offset);
}

// DEV-1783: Back to an address without a month shows the current month, not the one last shown.
describe('UI calendar and browser Back', () => {
    it('shows the month of the address on Back and Forward', async ({ expect }) => {
        const workspace = await SmokeWorkspace.create();
        try {
            // Two projects: the filter bar selects a lone one by itself.
            const now = new Date();
            const due = `${now.getFullYear()}-${String(now.getMonth() + 1).padStart(2, '0')}-15`;
            await workspace.addTask('Due now', { args: ['--project=CBK', `--due=${due}`] });
            await workspace.addTask('Other project', { args: ['--project=OTH'] });
            const server = await startLotarServer(workspace);
            try {
                await withPage(`${server.url}/calendar`, async (page) => {
                    const title = page.locator('.month-picker__trigger');
                    const sprints = page.locator('button.toggle-sprints');
                    const query = () => new URL(page.url()).searchParams;
                    const shows = async (offset: number) =>
                        expect.poll(() => title.innerText()).toBe(await monthTitle(page, offset));
                    await page.getByText('Due now').first().waitFor({ timeout: 20_000 });
                    await shows(0);

                    const next = page.getByRole('button', { name: 'Next month', exact: true });
                    await next.click();
                    await shows(1);
                    await next.click();
                    await shows(2);
                    await sprints.click();
                    await expect.poll(() => query().get('sprints')).toBe('1');

                    await page.goBack();
                    await expect.poll(() => sprints.getAttribute('aria-pressed')).toBe('false');
                    await shows(2);
                    await page.goBack();
                    await shows(1);
                    await page.goBack();
                    await expect.poll(() => query().get('month')).toBeNull();
                    await shows(0);

                    // A ticket opened over the address without a month leaves the month alone.
                    await page.getByText('Due now').first().click();
                    await page.locator('.task-panel').waitFor();
                    await shows(0);
                    await page.goBack();
                    await page.locator('.task-panel').waitFor({ state: 'hidden' });
                    await shows(0);

                    await next.click();
                    await shows(1);
                    await page.getByTestId('filter-toggle').click();
                    await page.getByTestId('filter-project').selectOption('OTH');
                    await expect.poll(() => query().get('project')).toBe('OTH');
                    await shows(1);
                });
            } finally {
                await server.stop();
            }
        } finally {
            await workspace.dispose();
        }
    });
});
