import type { Page } from '@playwright/test';
import { describe, it } from 'vitest';
import { startLotarServer } from '../helpers/server.js';
import { withPage } from '../helpers/ui.js';
import { SmokeWorkspace } from '../helpers/workspace.js';

// DEV-992: the task panel is its own chunk, loaded on first open. When that
// download fails, the page keeps the clicked task and offers Retry (no page
// reload, also in a fresh tab and on a failed Retry), traps focus like other
// dialogs, and opens the panel once the chunk is reachable again. Only the
// panel's own failure skips the stale-chunk reload.
const panelChunk = /\/assets\/TaskPanel-[^/]+\.js$/;

async function withSeededPage(callback: (page: Page, server: { url: string }, taskId: string) => Promise<void>) {
    const workspace = await SmokeWorkspace.create();
    try {
        const task = await workspace.addTask('Panel chunk seed', { args: ['--project=PLD'] });
        const server = await startLotarServer(workspace);
        try {
            await withPage(`${server.url}/?project=PLD`, (page) => callback(page, server, task.id));
        } finally {
            await server.stop();
        }
    } finally {
        await workspace.dispose();
    }
}

describe('UI task panel chunk loading', () => {
    it('offers Retry when the panel chunk fails and opens the panel after it', async ({ expect }) => {
        const workspace = await SmokeWorkspace.create();
        try {
            const task = await workspace.addTask('Panel chunk seed', { args: ['--project=PLD'] });
            const server = await startLotarServer(workspace);
            try {
                await withPage(`${server.url}/?project=PLD`, async (page) => {
                    await page.route(panelChunk, (route) => route.fulfill({ status: 503, body: 'unavailable' }));
                    // A page reload would clear this marker.
                    await page.evaluate(() => Object.assign(window, { dev992Marker: true }));
                    const stillSamePage = () => page.evaluate(() => 'dev992Marker' in window);
                    await page.getByText('Panel chunk seed').first().click();

                    const dialog = page.getByRole('dialog', { name: "The task panel didn't load" });
                    await dialog.waitFor({ timeout: 20_000 });
                    expect(await page.locator('.task-panel').count()).toBe(0);
                    expect(await stillSamePage()).toBe(true);

                    // Focus stays in the dialog: Retry, Reload page, Close, then back to Retry.
                    const retry = dialog.getByRole('button', { name: 'Retry', exact: true });
                    await expect.poll(() => retry.evaluate((el) => el === document.activeElement)).toBe(true);
                    await page.keyboard.press('Tab');
                    await page.keyboard.press('Tab');
                    await page.keyboard.press('Tab');
                    expect(await retry.evaluate((el) => el === document.activeElement)).toBe(true);
                    await page.keyboard.press('Shift+Tab');
                    await page.keyboard.press('Escape');
                    await dialog.waitFor({ state: 'hidden' });

                    // Opening the task again tries again; a failed Retry, also past
                    // main.ts's 10-second reload window, keeps the dialog.
                    await page.getByText('Panel chunk seed').first().click();
                    await dialog.waitFor();
                    await page.evaluate(() =>
                        sessionStorage.setItem('lotar.chunkReloadAt', String(Date.now() - 60_000)),
                    );
                    await Promise.all([page.waitForResponse(panelChunk), retry.click()]);
                    await dialog.waitFor();
                    expect(await stillSamePage()).toBe(true);

                    await page.unroute(panelChunk);
                    await retry.click();
                    await page.locator('.task-panel', { hasText: task.id }).waitFor({ timeout: 10_000 });
                    expect(await dialog.count()).toBe(0);
                    expect(await stillSamePage()).toBe(true);
                });
            } finally {
                await server.stop();
            }
        } finally {
            await workspace.dispose();
        }
    });

    it('Reload page opens the same task, also with another startup page', async ({ expect }) => {
        await withSeededPage(async (page, _server, taskId) => {
            // The app reads the startup page when it mounts, after the load event: change it only then.
            await page.getByText('Panel chunk seed').first().waitFor();
            await page.evaluate(() => localStorage.setItem('lotar.preferences.startupDestination', 'boards'));
            await page.route(panelChunk, (route) => route.fulfill({ status: 503, body: 'unavailable' }));
            await page.getByText('Panel chunk seed').first().click();
            const dialog = page.getByRole('dialog', { name: "The task panel didn't load" });
            await dialog.waitFor({ timeout: 20_000 });

            await page.unroute(panelChunk);
            await Promise.all([
                page.waitForEvent('load'),
                dialog.getByRole('button', { name: 'Reload page', exact: true }).click(),
            ]);
            await page.locator('.task-panel', { hasText: taskId }).waitFor({ timeout: 20_000 });
            const url = new URL(page.url());
            expect(url.pathname).toBe('/');
            expect(url.searchParams.get('taskPanel')).toBe(taskId);
        });
    });

    it('still reloads for a page chunk that fails while the panel loads', async ({ expect }) => {
        await withSeededPage(async (page) => {
            // Hold the panel download; fail the Preferences page chunk meanwhile.
            await page.route(panelChunk, () => {});
            await page.route(/\/assets\/Preferences-[^/]+\.js$/, (route) =>
                route.fulfill({ status: 503, body: 'unavailable' }),
            );
            await page.evaluate(() => Object.assign(window, { dev992Marker: true }));
            await Promise.all([page.waitForRequest(panelChunk), page.getByText('Panel chunk seed').first().click()]);

            await Promise.all([
                page.waitForEvent('load', { timeout: 20_000 }),
                page.getByRole('navigation').getByRole('link', { name: 'Preferences', exact: true }).click(),
            ]);
            expect(await page.evaluate(() => 'dev992Marker' in window)).toBe(false);
        });
    });
});
