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

    it('shows a long rule summary above the dialog buttons and leaves room for the form', async ({ expect }) => {
        const actions = {
            set: { status: 'Done', priority: 'High', assignee: '' },
            add: { tags: ['needs-a-second-look', 'reviewed-by-the-team'] },
            remove: { tags: ['waiting-for-an-answer', 'started'] },
            comment: 'The review passed: this ticket is closed and its branch can be removed now.',
        };
        const workspace = await SmokeWorkspace.create({
            name: 'phone-rule-dialog-',
            seedFiles: {
                '.tasks/config.yml': 'default.project: PHONE\n',
                '.tasks/automation.yml': stringify({
                    automation: {
                        rules: [
                            { name: 'Long summary', on: { created: actions, updated: actions, commented: actions } },
                            { name: 'Short summary', on: { created: { set: { priority: 'High' } } } },
                        ],
                    },
                }),
            },
        });
        try {
            await workspace.addTask('Rule dialog task');
            const server = await startLotarServer(workspace);
            try {
                await withPage('about:blank', async (page) => {
                    await page.setViewportSize({ width: WIDTH, height: 844 });
                    for (const name of ['Long summary', 'Short summary']) {
                        await page.goto(`${server.url}/automations`);
                        await page
                            .locator('.rule-card')
                            .filter({ hasText: name })
                            .getByRole('button', { name: /^Edit/ })
                            .click();
                        const summary = page.getByTestId('automation-rule-sentence');
                        const save = page.getByTestId('automation-rule-save');
                        await summary.waitFor();
                        const dialog = (await page.getByTestId('automation-rule-dialog').boundingBox())!;
                        const text = (await summary.boundingBox())!;
                        const button = (await save.boundingBox())!;
                        // Full width but for the bar's side padding, and above the buttons.
                        expect(text.width, name).toBeGreaterThan(dialog.width - 60);
                        expect(button.y, name).toBeGreaterThanOrEqual(text.y + text.height);
                        // The bar keeps to its share of the dialog, however long the summary is.
                        expect(dialog.y + dialog.height - text.y, name).toBeLessThan(dialog.height / 4);
                        // The rest of a long summary is reached by scrolling it.
                        const { hidden, atEnd } = await summary.evaluate((element) => {
                            const hidden = element.scrollHeight - element.clientHeight;
                            element.scrollTop = element.scrollHeight;
                            return { hidden, atEnd: Math.abs(element.scrollTop - hidden) <= 1 };
                        });
                        expect(hidden > 0, name).toBe(name === 'Long summary');
                        expect(atEnd, name).toBe(true);
                    }
                });
            } finally {
                await server.stop();
            }
        } finally {
            await workspace.dispose();
        }
    });

    it("breaks a long word in a rule's text instead of scrolling sideways", async ({ expect }) => {
        const url = `https://example.com/${'longpath'.repeat(9)}`;
        const workspace = await SmokeWorkspace.create({
            name: 'phone-rule-long-word-',
            seedFiles: {
                '.tasks/config.yml': 'default.project: PHONE\n',
                '.tasks/automation.yml': stringify({
                    automation: {
                        rules: [
                            { name: 'Comment', on: { manual: { comment: url }, created: { comment: url } } },
                            { name: url, on: { created: { run: `/opt/${'longpath'.repeat(9)}` } } },
                            {
                                name: 'Refuse',
                                when: {
                                    not: { current: { tags: { any: ['longpath'.repeat(9)] } } },
                                    work: { landed: false },
                                },
                                on: { updating: { refuse: `Merge it first: ${url}` } },
                            },
                        ],
                    },
                }),
            },
        });
        try {
            const task = await workspace.addTask('Long word task');
            const server = await startLotarServer(workspace);
            try {
                await withPage(
                    `${server.url}/automations`,
                    async (page) => {
                        const fits = (locator: Locator, label: string) =>
                            expect
                                .poll(() => locator.evaluate((el) => el.scrollWidth - el.clientWidth), {
                                    message: label,
                                })
                                .toBeLessThanOrEqual(1);
                        await page.getByTestId('automation-rule-1').waitFor();
                        expect(await page.getByTestId('automation-rule-0').textContent()).toContain('longpathlongpath');
                        expect(await page.getByTestId('automation-rule-2').textContent()).toContain(
                            `refuse it: “Merge it first: ${url}”`,
                        );
                        await fits(page.locator('html'), 'rules');

                        await page.getByTestId('automation-run-0').click();
                        const preview = page.getByTestId('automation-run-preview');
                        await preview.waitFor();
                        await fits(preview, 'run preview');
                        await page.getByRole('button', { name: 'Close dialog' }).click();

                        await page.getByTestId('automation-edit-0').click();
                        const sentence = page.getByTestId('automation-rule-sentence');
                        await sentence.waitFor();
                        await fits(sentence, 'rule dialog summary');

                        const dialogBody = page.locator('.rule-dialog__body');
                        await page.getByTestId('automation-try-task').fill(task.id);
                        await page.getByTestId('automation-try').click();
                        expect(await page.getByTestId('automation-try-result').textContent()).toContain(url);
                        await fits(dialogBody, 'rule dialog with a "Try it" result');

                        await page.goto(`${server.url}/automations`);
                        await page.getByTestId('automation-edit-1').click();
                        await page.getByTestId('automation-trigger-manual').click();
                        expect(await dialogBody.textContent()).toContain(`lotar automation run "${url}"`);
                        await fits(dialogBody, 'rule dialog with the manual-run hint');

                        await page.goto(`${server.url}/automations`);
                        await page.getByRole('button', { name: 'Simulator' }).click();
                        await page.getByLabel('Event type').selectOption('created');
                        await page.getByLabel('Ticket ID').fill(task.id);
                        await page.getByRole('button', { name: 'Simulate', exact: true }).click();
                        await page.locator('.simulated-action').first().waitFor();
                        await fits(page.locator('html'), 'simulator');
                    },
                    { context: { viewport: { width: WIDTH, height: 844 } } },
                );
            } finally {
                await server.stop();
            }
        } finally {
            await workspace.dispose();
        }
    });

    it("gives an action's text box the width of the rule dialog", async ({ expect }) => {
        const workspace = await SmokeWorkspace.create({
            name: 'phone-rule-text-box-',
            seedFiles: {
                '.tasks/config.yml': 'default.project: PHONE\n',
                '.tasks/automation.yml': stringify({
                    automation: {
                        rules: [
                            {
                                name: 'Text boxes',
                                on: {
                                    created: {
                                        set: { title: 'New title', description: 'New description' },
                                        comment: 'Ready for review',
                                        run: './notify.sh',
                                        agent: { prompt: 'Work on the ticket' },
                                    },
                                },
                            },
                        ],
                    },
                }),
            },
        });
        try {
            const server = await startLotarServer(workspace);
            try {
                await withPage(
                    `${server.url}/automations`,
                    async (page) => {
                        await page.getByTestId('automation-edit-0').click();
                        const column = (await page.getByTestId('automation-actions-created').boundingBox())!;
                        for (const id of ['set-title', 'set-description', 'comment', 'run-shell', 'agent-prompt']) {
                            const field = page.getByTestId(`automation-${id}`);
                            const box = (await field.boundingBox())!;
                            expect(box.width, id).toBeGreaterThan(column.width - 10);
                            // The remove button stays beside the action's name, above the box.
                            const action = page.getByTestId('automation-action').filter({ has: field });
                            const remove = (await action.getByRole('button', { name: /^Remove/ }).boundingBox())!;
                            expect(remove.y + remove.height, id).toBeLessThanOrEqual(box.y);
                        }
                    },
                    { context: { viewport: { width: WIDTH, height: 844 } } },
                );
            } finally {
                await server.stop();
            }
        } finally {
            await workspace.dispose();
        }
    });

    for (const colorScheme of ['light', 'dark'] as const) {
        it(`keeps the task panel's activity tabs clear of the tab's buttons in ${colorScheme}`, async ({ expect }) => {
            const workspace = await SmokeWorkspace.create({ name: `phone-activity-tabs-${colorScheme}-` });
            try {
                const task = await workspace.addTask('Activity tabs task');
                const server = await startLotarServer(workspace);
                try {
                    await withPage(
                        'about:blank',
                        async (page) => {
                            for (const width of [WIDTH, 1440, 1920]) {
                                await page.setViewportSize({ width, height: 844 });
                                await page.goto(`${server.url}/task/${task.id}`);
                                const activity = page.locator('.task-panel__activity');
                                const tabs = activity.locator('.task-panel__tabs').getByRole('tab');
                                // The Relationships tab has no buttons of its own.
                                for (const [name, count] of [
                                    ['Comments', 1],
                                    ['Timeline', 1],
                                    ['Commits', 1],
                                    ['References', 2],
                                ] as const) {
                                    const label = `${name} at ${width}px`;
                                    await tabs.filter({ hasText: name }).click();
                                    const buttons = activity.locator('.task-panel__tab-action');
                                    await expect.poll(() => buttons.count(), { message: label }).toBe(count);
                                    const boxes = (all: Element[]) =>
                                        all.map((element) => {
                                            const { left, right, top, bottom } = element.getBoundingClientRect();
                                            return { text: element.textContent.trim(), left, right, top, bottom };
                                        });
                                    const tabBoxes = await tabs.evaluateAll(boxes);
                                    const buttonBoxes = await buttons.evaluateAll(boxes);
                                    const covered = tabBoxes.filter((tab) =>
                                        buttonBoxes.some(
                                            (button) =>
                                                tab.left < button.right &&
                                                button.left < tab.right &&
                                                tab.top < button.bottom &&
                                                button.top < tab.bottom,
                                        ),
                                    );
                                    expect(
                                        covered.map((tab) => tab.text),
                                        label,
                                    ).toEqual([]);
                                    // Wide screens keep all tabs on one row.
                                    const rows = new Set(tabBoxes.map((tab) => tab.top)).size;
                                    if (width !== WIDTH) expect(rows, label).toBe(1);
                                }
                            }
                        },
                        { context: { colorScheme } },
                    );
                } finally {
                    await server.stop();
                }
            } finally {
                await workspace.dispose();
            }
        });
    }
});
