import { createECDH, randomBytes } from 'node:crypto';
import { describe, it } from 'vitest';
import { startLotarServer } from '../helpers/server.js';
import { withPage } from '../helpers/ui.js';
import { SmokeWorkspace } from '../helpers/workspace.js';

// DEV-2529: a device chooses what it is told about, and a ticket is followed with its bell. The browser's push side is
// played here, as the headless shell refuses notifications; the server stores the choices as for any browser.

/** A browser's subscription, with keys made for this run: the server checks that they are real ones. */
const SUBSCRIPTION = {
    endpoint: 'https://fcm.googleapis.com/fcm/send/lotar-smoke',
    keys: {
        p256dh: createECDH('prime256v1').generateKeys('base64url'),
        auth: randomBytes(16).toString('base64url'),
    },
};

describe.concurrent('UI notification choices and following (DEV-2529)', () => {
    it('keeps the choices of a device and the followed ticket over a reload', async ({ expect }) => {
        const workspace = await SmokeWorkspace.create({
            seedFiles: {
                '.tasks/config.yml': 'default.project: CORE\nissue.waiting_states: [Todo]\n',
            },
        });
        try {
            const task = await workspace.addTask('Worth following');
            const server = await startLotarServer(workspace);
            try {
                await withPage(`${server.url}/preferences`, async (page) => {
                    await page.addInitScript((data) => {
                        const subscription = {
                            endpoint: data.endpoint,
                            toJSON: () => data,
                            unsubscribe: async () => true,
                        };
                        const pushManager = {
                            getSubscription: async () => (sessionStorage.getItem('smoke.push') ? subscription : null),
                            subscribe: async () => {
                                sessionStorage.setItem('smoke.push', 'on');
                                return subscription;
                            },
                        };
                        const registration = { pushManager };
                        Object.defineProperty(Notification, 'permission', { get: () => 'granted' });
                        Notification.requestPermission = async () => 'granted';
                        Object.defineProperties(navigator.serviceWorker, {
                            getRegistration: { value: async () => registration },
                            register: { value: async () => registration },
                            ready: { get: () => Promise.resolve(registration) },
                        });
                    }, SUBSCRIPTION);
                    await page.reload();

                    const card = page.getByTestId('notifications-card');
                    await card.getByRole('button', { name: 'Turn on notifications' }).click();
                    await card.getByText('On for this device').waitFor({ timeout: 15_000 });
                    const assigned = card.getByTestId('notifications-assigned');
                    expect(await assigned.inputValue()).toBe('off');
                    const saved = page.waitForResponse((response) => response.url().includes('/api/push/options'));
                    await assigned.selectOption('silent');
                    expect((await saved).status()).toBe(200);
                    await page.reload();
                    await card.getByText('On for this device').waitFor({ timeout: 15_000 });
                    await assigned.waitFor({ timeout: 15_000 });
                    expect(await assigned.inputValue()).toBe('silent');

                    await page.goto(`${server.url}/task/${task.id}`);
                    const bell = page.getByTestId('task-follow');
                    await bell.click({ timeout: 15_000 });
                    await page.locator('[data-testid="task-follow"][aria-pressed="true"]').waitFor({ timeout: 15_000 });
                    await page.reload();
                    await page.locator('[data-testid="task-follow"][aria-pressed="true"]').waitFor({ timeout: 15_000 });
                });
            } finally {
                await server.stop();
            }
        } finally {
            await workspace.dispose();
        }
    });
});
