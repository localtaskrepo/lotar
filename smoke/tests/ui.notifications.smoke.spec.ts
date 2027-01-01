import { describe, it } from 'vitest';
import { startLotarServer } from '../helpers/server.js';
import { withPage } from '../helpers/ui.js';
import { SmokeWorkspace } from '../helpers/workspace.js';

// DEV-2515: LoTaR installs as an app and offers notifications. What the headless shell can't do is tested elsewhere: the
// worker's part in view/__tests__/serviceWorker.spec.ts, the server's in dev2515_push_notifications_test.rs.

describe.concurrent('UI as an app with notifications (DEV-2515)', () => {
    it('can be installed, offers notifications and opens the ticket of a tapped one', async ({ expect }) => {
        const workspace = await SmokeWorkspace.create({
            seedFiles: {
                '.tasks/config.yml': 'default.project: CORE\nissue.waiting_states: [Todo]\n',
            },
        });
        try {
            const task = await workspace.addTask('Waits for an answer');
            const server = await startLotarServer(workspace);
            try {
                await withPage(`${server.url}/preferences`, async (page) => {
                    const card = page.getByTestId('notifications-card');
                    await card.waitFor({ timeout: 15_000 });

                    const cdp = await page.context().newCDPSession(page);
                    const { errors, url } = await cdp.send('Page.getAppManifest');
                    expect(url).toBe(`${server.url}/manifest.webmanifest`);
                    expect(errors).toEqual([]);
                    const { installabilityErrors } = await cdp.send('Page.getInstallabilityErrors');
                    // Playwright's contexts are private windows, which install nothing.
                    expect(installabilityErrors.filter(({ errorId }) => errorId !== 'in-incognito')).toEqual([]);

                    await page.evaluate(async () => {
                        await navigator.serviceWorker.register('/sw.js');
                        await navigator.serviceWorker.ready;
                    });

                    // The headless shell refuses notifications whatever it was granted: the card says so.
                    await card.getByText('Notifications are blocked for this site.').waitFor({ timeout: 15_000 });
                    await page.addInitScript(() => {
                        Object.defineProperty(Notification, 'permission', { get: () => 'default' });
                    });
                    await page.reload();
                    await card.getByRole('button', { name: 'Turn on notifications' }).waitFor({ timeout: 15_000 });

                    // What the worker posts after a tap: the open window goes to the ticket.
                    await page.evaluate((url) => {
                        navigator.serviceWorker.dispatchEvent(
                            new MessageEvent('message', { data: { type: 'lotar:open', url } }),
                        );
                    }, `/task/${task.id}`);
                    await page.getByText('Waits for an answer').first().waitFor({ timeout: 15_000 });
                    expect(new URL(page.url()).pathname).not.toBe('/preferences');
                });
            } finally {
                await server.stop();
            }
        } finally {
            await workspace.dispose();
        }
    });
});
