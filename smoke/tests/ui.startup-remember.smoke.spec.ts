import { describe, it } from 'vitest';
import { startLotarServer } from '../helpers/server.js';
import { withPage } from '../helpers/ui.js';
import { SmokeWorkspace } from '../helpers/workspace.js';

// DEV-2019: "Remember where I left off" reopens any main navigation page, also one a feature adds, and Tasks when that
// page is gone.

describe.concurrent('UI startup destination: remember', () => {
    it('reopens the last main page, or Tasks when it is gone', async ({ expect }) => {
        const workspace = await SmokeWorkspace.create();
        try {
            const task = await workspace.addTask('Remember fixture');
            const server = await startLotarServer(workspace);
            try {
                await withPage(server.url, async (page) => {
                    const heading = page.locator('h1.app-page-header__title');
                    const open = async (path: string, title: string) => {
                        await page.goto(`${server.url}${path}`);
                        await heading.filter({ hasText: title }).first().waitFor({ timeout: 15_000 });
                        return new URL(page.url()).pathname;
                    };
                    await heading.first().waitFor({ timeout: 15_000 });
                    await page.evaluate(() => localStorage.setItem('lotar.preferences.startupDestination', 'remember'));

                    await open('/releases', 'Releases');
                    await open('/preferences', 'Preferences');
                    await page.goto(`${server.url}/task/${task.id}`);
                    await page.getByText('Remember fixture').first().waitFor({ timeout: 15_000 });
                    expect(await open('/', 'Releases')).toBe('/releases');

                    await open('/agents', 'Agents');
                    expect(await open('/', 'Agents')).toBe('/agents');

                    await page.route('**/api/capabilities', async (route) => {
                        const response = await route.fetch();
                        const body = await response.json();
                        body.data.agents.enabled = false;
                        await route.fulfill({ response, json: body });
                    });
                    expect(await open('/', 'Tasks')).toBe('/');
                });
            } finally {
                await server.stop();
            }
        } finally {
            await workspace.dispose();
        }
    });
});
