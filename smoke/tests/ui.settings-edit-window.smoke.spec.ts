import { describe, expect, it } from 'vitest';
import { startLotarServer } from '../helpers/server.js';
import { withPage } from '../helpers/ui.js';
import { SmokeWorkspace } from '../helpers/workspace.js';

// DEV-2305: an edit made while the settings load or save was replaced without a message.
describe('Settings pages while they load or save', () => {
    it('take no edit that the answer would replace', async () => {
        const workspace = await SmokeWorkspace.create({
            seedFiles: {
                '.tasks/config.yml': 'default:\n  project: APP\n  reporter: alice\nscan:\n  enable_mentions: true\n',
                '.tasks/APP/config.yml': 'project.name: App\n',
            },
        });
        try {
            const server = await startLotarServer(workspace);
            try {
                await withPage('about:blank', async (page) => {
                    const gate = async (path: string) => {
                        let open!: () => void;
                        const opened = new Promise<void>((resolve) => (open = resolve));
                        await page.route(`**${path}*`, async (route) => {
                            await opened;
                            await route.continue();
                        });
                        return open;
                    };

                    const answerProjects = await gate('/api/projects/list');
                    const answerSettings = await gate('/api/config/inspect');
                    await page.goto(`${server.url}/scan`);
                    const card = page.locator('.scan-card').filter({ hasText: 'Scanner settings' });
                    await card.locator('.scan-loading').waitFor({ timeout: 15_000 });
                    expect(await page.locator('#scan-mentions').count()).toBe(0);
                    answerSettings();
                    // The project list is still on its way.
                    await page.locator('#scan-mentions').waitFor();
                    expect(await page.locator('#scan-mentions').isChecked()).toBe(true);
                    answerProjects();

                    const answerSave = await gate('/api/config/set');
                    await page.goto(`${server.url}/config?section=defaults`);
                    const reporter = page.locator('.config-main').getByRole('textbox', { name: 'Default reporter' });
                    await expect.poll(() => reporter.inputValue(), { timeout: 15_000 }).toBe('alice');
                    await reporter.fill('bob');
                    await page.getByRole('button', { name: 'Save changes', exact: true }).click();
                    await page.getByText('Saving…').waitFor();
                    const field = await page.locator('.config-main input:visible').first().boundingBox();
                    await page.mouse.click(field!.x + 5, field!.y + 5);
                    await page.keyboard.type('lost');
                    expect(await page.evaluate(() => document.activeElement?.closest('.config-main'))).toBeNull();

                    answerSave();
                    await page.getByText('Saving…').waitFor({ state: 'detached' });
                    await reporter.fill('carol');
                    expect(await reporter.inputValue()).toBe('carol');
                    expect(await workspace.read('.tasks/config.yml')).toContain('reporter: bob');
                });
            } finally {
                await server.stop();
            }
        } finally {
            await workspace.dispose();
        }
    });
});
