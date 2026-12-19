import { describe, it } from 'vitest';
import { startLotarServer } from '../helpers/server.js';
import { withPage } from '../helpers/ui.js';
import { SmokeWorkspace } from '../helpers/workspace.js';

// DEV-1468: on a phone, Back closes a ticket opened on a page instead of leaving the page, and a ticket
// closed with its close button isn't reopened by Back.
describe('UI task panel and browser Back', () => {
    it('closes the panel on Back and leaves no entry behind the close button', async ({ expect }) => {
        const workspace = await SmokeWorkspace.create();
        try {
            await workspace.addTask('Back closes me', { args: ['--project=PBK'] });
            const server = await startLotarServer(workspace);
            try {
                await withPage(`${server.url}/boards?project=PBK`, async (page) => {
                    await page.setViewportSize({ width: 390, height: 844 });
                    await page.goto(`${server.url}/?project=PBK`);
                    const card = page.getByText('Back closes me').first();
                    const panel = page.locator('.task-panel');

                    await card.click({ timeout: 20_000 });
                    await panel.waitFor({ timeout: 20_000 });
                    expect(new URL(page.url()).searchParams.get('taskPanel')).toMatch(/^PBK-/);
                    await page.goBack();
                    await panel.waitFor({ state: 'hidden' });
                    expect(new URL(page.url()).pathname).toBe('/');
                    expect(new URL(page.url()).searchParams.get('taskPanel')).toBeNull();

                    await card.click();
                    await panel.waitFor();
                    await panel.getByRole('button', { name: 'Close panel', exact: true }).click();
                    await panel.waitFor({ state: 'hidden' });
                    await expect.poll(() => new URL(page.url()).searchParams.get('taskPanel')).toBeNull();
                    expect(new URL(page.url()).pathname).toBe('/');
                    await page.goBack();
                    await expect.poll(() => new URL(page.url()).pathname).toBe('/boards');
                    expect(await panel.isVisible()).toBe(false);
                });
            } finally {
                await server.stop();
            }
        } finally {
            await workspace.dispose();
        }
    });
});
