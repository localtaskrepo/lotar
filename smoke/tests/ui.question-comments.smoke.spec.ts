import path from 'node:path';
import { describe, it } from 'vitest';
import { startLotarServer } from '../helpers/server.js';
import { withBrowser } from '../helpers/ui.js';
import { SmokeWorkspace } from '../helpers/workspace.js';

const ARTIFACTS = path.join(process.cwd(), 'target/smoke-artifacts/question-comments');

async function ask(workspace: SmokeWorkspace, id: string, question = 'Rework or close?') {
    await workspace.runLotar(
        [
            'comment',
            id,
            '--question',
            question,
            '--option',
            'rework: Rework it',
            '--option',
            'close: Close it',
            '--set',
            'close:status=Done',
            '--recommend',
            'rework',
        ],
        { env: { LOTAR_DEFAULT_REPORTER: 'claude' } },
    );
}

describe('DEV-488 question comments (actual backend/browser)', () => {
    it('answers by click in the Comments tab, by Other text on the Tasks list, and from a board card', async ({
        expect,
    }) => {
        const workspace = await SmokeWorkspace.create({ name: 'question-ui-' });
        try {
            const panelTask = await workspace.addTask('Question in the panel', { args: ['--project=QST'] });
            const listTask = await workspace.addTask('Question on the list', { args: ['--project=QST'] });
            const boardTask = await workspace.addTask('Question on the board', { args: ['--project=QST'] });
            for (const task of [panelTask, listTask, boardTask]) {
                await ask(workspace, task.id);
            }
            const server = await startLotarServer(workspace, { env: { LOTAR_SSE_READY: '1' } });
            try {
                await withBrowser({}, async (context) => {
                    const page = await context.newPage();
                    try {
                        // Comments tab: the options are buttons, the recommended one marked.
                        await page.goto(`${server.url}/?project=QST&taskPanel=${panelTask.id}`, {
                            waitUntil: 'domcontentloaded',
                        });
                        const panel = page.locator('.task-panel');
                        const question = panel.locator('[data-testid="comment-question"]');
                        await expect.poll(() => question.count()).toBe(1);
                        const close = question.locator('[data-option="close"]');
                        await expect.poll(() => close.isVisible()).toBe(true);
                        expect(await question.locator('[data-option="rework"]').textContent()).toContain('recommended');
                        expect(await question.textContent()).not.toContain('Options:');
                        await question.screenshot({
                            path: path.join(ARTIFACTS, 'panel-question.png'),
                            animations: 'disabled',
                        });
                        await close.click();
                        const answer = question.locator('[data-testid="comment-answer"]');
                        await expect.poll(() => answer.count()).toBe(1);
                        expect(await answer.textContent()).toContain('Close it');
                        await question.screenshot({
                            path: path.join(ARTIFACTS, 'panel-answer.png'),
                            animations: 'disabled',
                        });
                        await expect
                            .poll(async () => (await workspace.readTaskYaml(panelTask.id)).includes('status: Done'))
                            .toBe(true);
                        expect(await question.locator('[data-testid="question-prompt"]').count()).toBe(0);

                        // Tasks list: the row shows the open question; Other answers in words.
                        await page.goto(`${server.url}/?project=QST`, { waitUntil: 'domcontentloaded' });
                        const row = page.locator('tbody tr', { hasText: 'Question on the list' });
                        const toggle = row.locator('[data-testid="open-question-toggle"]');
                        await expect.poll(() => toggle.count()).toBe(1);
                        expect(await page.locator('[data-testid="open-question"]').count()).toBe(2);
                        await toggle.click();
                        await row.locator('[data-testid="question-other-input"]').fill('Ask me next week');
                        await page.screenshot({
                            path: path.join(ARTIFACTS, 'list-question.png'),
                            animations: 'disabled',
                        });
                        await row.locator('[data-testid="question-other-submit"]').click();
                        await expect.poll(() => row.locator('[data-testid="open-question"]').count()).toBe(0);
                        expect(page.url()).not.toContain('taskPanel=');
                        const listYaml = await workspace.readTaskYaml(listTask.id);
                        expect(listYaml).toContain('note: Ask me next week');
                        expect(listYaml).toContain('status: Todo');

                        // Board card: answerable in place.
                        await page.goto(`${server.url}/boards?project=QST`, { waitUntil: 'domcontentloaded' });
                        const card = page.locator('[data-board-card]', { hasText: 'Question on the board' });
                        const cardToggle = card.locator('[data-testid="open-question-toggle"]');
                        await expect.poll(() => cardToggle.count()).toBe(1);
                        await cardToggle.click();
                        await page.screenshot({
                            path: path.join(ARTIFACTS, 'board-question.png'),
                            animations: 'disabled',
                        });
                        await card.locator('[data-option="rework"]').click();
                        await expect
                            .poll(async () => (await workspace.readTaskYaml(boardTask.id)).includes('- rework'))
                            .toBe(true);
                        await expect.poll(() => page.locator('[data-testid="open-question"]').count()).toBe(0);
                    } finally {
                        await page.close();
                    }
                });
            } finally {
                await server.stop();
            }
        } finally {
            await workspace.dispose();
        }
    });
    it('DEV-995: a slow answer on one ticket does not put it back after switching to another', async ({ expect }) => {
        const workspace = await SmokeWorkspace.create({ name: 'question-switch-ui-' });
        try {
            const first = await workspace.addTask('Answered slowly', { args: ['--project=QST'] });
            const second = await workspace.addTask('Opened next', { args: ['--project=QST'] });
            await ask(workspace, first.id);
            await ask(workspace, second.id);
            const server = await startLotarServer(workspace, { env: { LOTAR_SSE_READY: '1' } });
            try {
                await withBrowser({}, async (context) => {
                    const page = await context.newPage();
                    try {
                        // The first answer waits until the panel shows the second ticket.
                        let release!: () => void;
                        const released = new Promise<void>((resolve) => (release = resolve));
                        let held = false;
                        await page.route('**/api/tasks/comment', async (route) => {
                            if (!held) {
                                held = true;
                                await released;
                            }
                            await route.continue();
                        });
                        await page.goto(`${server.url}/?project=QST&taskPanel=${first.id}`, {
                            waitUntil: 'domcontentloaded',
                        });
                        const panel = page.locator('.task-panel');
                        const heading = panel.locator('.task-panel__header h2');
                        await expect.poll(() => heading.textContent()).toBe('Answered slowly');
                        await panel.locator('[data-testid="comment-question"] [data-option="close"]').click();
                        await expect.poll(() => held).toBe(true);

                        await panel.getByRole('button', { name: 'Close panel' }).click();
                        await page.locator('tbody tr', { hasText: 'Opened next' }).click();
                        await expect.poll(() => heading.textContent()).toBe('Opened next');

                        const late = page.waitForResponse((response) => response.url().endsWith('/api/tasks/comment'));
                        release();
                        await late;
                        // Let the page handle the late response before looking.
                        await page.evaluate(() => new Promise((resolve) => requestAnimationFrame(resolve)));
                        for (const colorScheme of ['light', 'dark'] as const) {
                            for (const width of [1920, 1440, 390]) {
                                await page.setViewportSize({ width, height: 1000 });
                                await page.emulateMedia({ colorScheme });
                                await panel.screenshot({
                                    path: path.join(ARTIFACTS, 'late-answer', `${colorScheme}-${width}.png`),
                                    animations: 'disabled',
                                });
                            }
                        }
                        expect((await workspace.readTaskYaml(first.id)).includes('status: Done')).toBe(true);
                        expect(await heading.textContent()).toBe('Opened next');
                        expect(await panel.locator('.task-panel__id').textContent()).toBe(second.id);

                        // An answer on the second ticket goes through, to the second ticket.
                        await panel.locator('[data-testid="comment-question"] [data-option="rework"]').click();
                        await expect
                            .poll(async () => (await workspace.readTaskYaml(second.id)).includes('- rework'))
                            .toBe(true);
                        expect(await heading.textContent()).toBe('Opened next');
                    } finally {
                        await page.close();
                    }
                });
            } finally {
                await server.stop();
            }
        } finally {
            await workspace.dispose();
        }
    });
    it('filters question and answer types and saves the open-question override', async ({ expect }) => {
        const workspace = await SmokeWorkspace.create({ name: 'question-filter-ui-' });
        try {
            const task = await workspace.addTask('Example question filter', { args: ['--project=QST'] });
            await ask(workspace, task.id);
            await workspace.runLotar(['comment', task.id, '--answer', 'rework'], {
                env: { LOTAR_DEFAULT_REPORTER: 'mallox' },
            });
            await ask(workspace, task.id);
            await workspace.runLotar(['comment', task.id, 'Example ordinary comment'], {
                env: { LOTAR_DEFAULT_REPORTER: 'codex' },
            });
            const baseline = process.env.DEV488_BASELINE_WEB;
            for (const version of baseline ? ['before', 'after'] : ['after']) {
                const server = await startLotarServer(workspace, {
                    env:
                        version === 'before'
                            ? {
                                  LOTAR_WEB_UI_EMBEDDED: '0',
                                  LOTAR_WEB_UI_PATH: baseline,
                              }
                            : {},
                });
                try {
                    await withBrowser({}, async (context) => {
                        const page = await context.newPage();
                        try {
                            await page.goto(`${server.url}/task/${task.id}`);
                            await page.getByRole('tab', { name: 'Comments', exact: true }).click();
                            const filter = page.getByRole('group', { name: 'Filter comments' });
                            if (version === 'after') {
                                await filter.getByRole('button', { name: 'Answer', exact: true }).click();
                                await expect.poll(() => page.locator('[data-testid="comment-answer"]').count()).toBe(0);
                                expect(await page.locator('[data-testid="question-prompt"]').count()).toBe(1);
                                await filter.getByRole('button', { name: 'Question', exact: true }).click();
                                await filter.getByRole('button', { name: 'claude', exact: true }).click();
                                await expect
                                    .poll(() => page.locator('[data-testid="comment-question"]').count())
                                    .toBe(0);
                                await page.getByRole('checkbox', { name: 'Always show open questions' }).check();
                                await expect
                                    .poll(() => page.locator('[data-testid="comment-question"]').count())
                                    .toBe(1);
                                await page.reload();
                                await expect
                                    .poll(() => page.locator('[data-testid="comment-question"]').count())
                                    .toBe(1);
                                expect(
                                    await page
                                        .getByRole('checkbox', { name: 'Always show open questions' })
                                        .isChecked(),
                                ).toBe(true);
                            }
                            for (const colorScheme of ['light', 'dark'] as const) {
                                for (const width of [1920, 1440, 390]) {
                                    await page.setViewportSize({ width, height: 1000 });
                                    await page.emulateMedia({ colorScheme });
                                    await page.locator('.task-panel__tab-panel').screenshot({
                                        path: path.join(
                                            process.env.DEV488_SCREENSHOTS ?? path.join(ARTIFACTS, 'filter'),
                                            `${version}-${colorScheme}-${width}.png`,
                                        ),
                                        animations: 'disabled',
                                    });
                                    expect(
                                        await page.evaluate(
                                            () =>
                                                document.documentElement.scrollWidth <=
                                                document.documentElement.clientWidth,
                                        ),
                                    ).toBe(true);
                                }
                            }
                            if (version === 'after') {
                                await page.getByRole('checkbox', { name: 'Always show open questions' }).uncheck();
                                await expect
                                    .poll(() => page.locator('[data-testid="comment-question"]').count())
                                    .toBe(0);
                                await filter.getByRole('button', { name: 'Show all', exact: true }).click();
                                await expect
                                    .poll(() => page.locator('[data-testid="comment-question"]').count())
                                    .toBe(2);
                                await expect.poll(() => page.locator('[data-testid="comment-answer"]').count()).toBe(1);
                            }
                        } finally {
                            await page.close();
                        }
                    });
                } finally {
                    await server.stop();
                }
            }
        } finally {
            await workspace.dispose();
        }
    });
    it('shows how many of several questions are answered (DEV-973)', async ({ expect }) => {
        const workspace = await SmokeWorkspace.create({ name: 'question-progress-ui-' });
        try {
            const single = await workspace.addTask('Example single question', { args: ['--project=QST'] });
            await ask(workspace, single.id);
            const task = await workspace.addTask('Example several questions', { args: ['--project=QST'] });
            await ask(workspace, task.id);
            await workspace.runLotar(['comment', task.id, '--answer', 'rework'], {
                env: { LOTAR_DEFAULT_REPORTER: 'mallox' },
            });
            // A question identical to an open one posts nothing (DEV-949), so each differs.
            await ask(workspace, task.id, 'Second question?');
            await ask(workspace, task.id, 'Third question?');
            // A withdrawn question counts in neither number.
            await ask(workspace, task.id, 'Withdrawn question?');
            await workspace.runLotar(['comment', task.id, '--delete', '5']);
            const server = await startLotarServer(workspace, { env: { LOTAR_SSE_READY: '1' } });
            try {
                await withBrowser({}, async (context) => {
                    const page = await context.newPage();
                    try {
                        await page.goto(`${server.url}/task/${single.id}`);
                        await page.getByRole('tab', { name: 'Comments', exact: true }).click();
                        await expect.poll(() => page.locator('[data-testid="comment-question"]').count()).toBe(1);
                        expect(await page.locator('[data-testid="question-progress"]').count()).toBe(0);

                        await page.goto(`${server.url}/task/${task.id}`);
                        await page.getByRole('tab', { name: 'Comments', exact: true }).click();
                        const progress = page.locator('[data-testid="question-progress"]');
                        await expect.poll(() => progress.textContent()).toContain('1 of 3 questions answered');
                        await page.locator('.task-panel__tab-panel').screenshot({
                            path: path.join(ARTIFACTS, 'progress.png'),
                            animations: 'disabled',
                        });
                        const open = page.locator('[data-testid="comment-question"]', {
                            has: page.locator('[data-testid="question-prompt"]'),
                        });
                        await open.first().locator('[data-option="rework"]').click();
                        await expect.poll(() => progress.textContent()).toContain('2 of 3 questions answered');
                        // The line counts every question, also those the filter hides.
                        await page
                            .getByRole('group', { name: 'Filter comments' })
                            .getByRole('button', { name: 'Question', exact: true })
                            .click();
                        await expect.poll(() => page.locator('[data-testid="comment-question"]').count()).toBe(0);
                        expect(await progress.textContent()).toContain('2 of 3 questions answered');
                    } finally {
                        await page.close();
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
