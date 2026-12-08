import type { Locator, Page } from '@playwright/test';
import { describe, it } from 'vitest';
import { stringify } from 'yaml';
import { startLotarServer } from '../helpers/server.js';
import { withPage } from '../helpers/ui.js';
import { SmokeWorkspace } from '../helpers/workspace.js';

// DEV-1090: these pages' own specs run their flows at desktop width only. At
// phone width each page must not scroll sideways, and its main control must
// show inside the screen.
const WIDTH = 390;

describe('Phone layout of pages without their own phone run', () => {
    it(`fits each page at ${WIDTH}px with its main control on screen`, async ({ expect }) => {
        const workspace = await SmokeWorkspace.create({
            name: 'phone-layout-',
            seedFiles: {
                '.tasks/config.yml': 'default.project: PHONE\ndefault.reporter: Fixture\nauto.set_reporter: false\n',
                '.tasks/PHONE/config.yml': 'project.name: Phone fixture\n',
                '.tasks/@sprints/1.yml': stringify({
                    created: '2026-10-01T00:00:00Z',
                    plan: { label: 'Phone sprint' },
                    tasks: [],
                }),
            },
        });
        try {
            const task = await workspace.addTask('Phone layout task', { args: ['--project=PHONE'] });
            const server = await startLotarServer(workspace);
            try {
                await withPage('about:blank', async (page) => {
                    await page.setViewportSize({ width: WIDTH, height: 844 });
                    const noSideScroll = (label: string) =>
                        expect
                            .poll(() => page.evaluate(() => document.documentElement.scrollWidth - innerWidth), {
                                message: label,
                            })
                            .toBeLessThanOrEqual(1);
                    // Panels slide in, so poll until the control has settled inside the screen.
                    const onScreen = async (control: Locator, label: string) => {
                        await control.waitFor({ state: 'visible' });
                        await expect
                            .poll(
                                async () => {
                                    const box = (await control.boundingBox())!;
                                    return box.x >= 0 && box.x + box.width <= WIDTH + 1;
                                },
                                { message: label },
                            )
                            .toBe(true);
                    };
                    const fits = async (route: string, controls: (page: Page) => Locator[]) => {
                        await page.goto(`${server.url}${route}`);
                        for (const control of controls(page)) await onScreen(control.first(), route);
                        await noSideScroll(route);
                    };

                    // Agent jobs (ui.agent-jobs).
                    await fits('/agents?project=PHONE', (p) => [p.getByTestId('agent-run-open')]);
                    // The sidebar's version line is hidden on phones: the page ends with it (DEV-1162).
                    await expect.poll(() => page.locator('.page-version').isVisible()).toBe(true);
                    // Sprints and the backlog (ui.backlog-order, ui.sprint-task-create).
                    await fits('/sprints?project=PHONE', (p) => [
                        p.locator('[data-sprint-id="1"]').getByTestId('sprint-add-task'),
                        p.getByTestId('backlog-add-task'),
                    ]);
                    // Boards in the default compact layout (ui.board-groups).
                    await fits('/boards?project=PHONE', (p) => [p.getByTestId('board-compact-add')]);
                    // Preferences keep the global create button (ui.branding).
                    await fits('/preferences', (p) => [p.getByTestId('global-new-task')]);
                    // The automations simulator's event and ticket fields (DEV-1111).
                    await fits('/automations?project=PHONE', () => []);
                    await page.getByRole('button', { name: 'Simulator' }).click();
                    await onScreen(page.getByLabel('Event type'), 'simulator event type');
                    await onScreen(page.getByLabel('Ticket ID'), 'simulator ticket ID');
                    await noSideScroll('automations simulator');
                    // The task description editor and its preview toggle (ui.description-preview).
                    await fits(`/task/${task.id}`, (p) => [p.locator('.task-panel__description-display')]);
                    await page.locator('.task-panel__description-display').click();
                    await onScreen(page.getByTestId('description-preview-toggle'), 'description preview toggle');
                    await noSideScroll('description editor');

                    // Wide screens show the version in the sidebar only (DEV-1162).
                    await page.setViewportSize({ width: 1280, height: 844 });
                    await page.goto(`${server.url}/agents?project=PHONE`);
                    await expect.poll(() => page.locator('.nav__version').isVisible()).toBe(true);
                    await expect.poll(() => page.locator('.page-version').isVisible()).toBe(false);
                });
            } finally {
                await server.stop();
            }
        } finally {
            await workspace.dispose();
        }
    });
});
