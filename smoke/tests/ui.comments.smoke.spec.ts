import { describe, it } from 'vitest';
import { startLotarServer } from '../helpers/server.js';
import { withPage } from '../helpers/ui.js';
import { SmokeWorkspace } from '../helpers/workspace.js';

// DEV-491: automation's notes (job failed, retry started) render smaller and
// muted, so the agents' and the owner's comments stand out; links still work.
describe.concurrent('UI comments', () => {
    for (const colorScheme of ['light', 'dark'] as const) {
        it(`mutes automation's comments in the ${colorScheme} theme`, async ({ expect }) => {
            const workspace = await SmokeWorkspace.create();
            try {
                const created = await workspace.addTask('Comments task');
                const comment = (author: string, text: string) =>
                    workspace.runLotar(['comment', created.id, text], { env: { LOTAR_DEFAULT_REPORTER: author } });
                await comment('claude', 'Started the fix.');
                await comment('automation', 'Agent job failed, see [the log](https://example.com/log).');
                await comment('mallox', 'Looks good.');
                const server = await startLotarServer(workspace);
                try {
                    await withPage(
                        `${server.url}/task/${created.id}`,
                        async (page) => {
                            await page.setViewportSize({ width: 390, height: 900 });
                            await page.getByRole('tab', { name: 'Comments', exact: true }).click();
                            const comments = page.locator('.task-panel__comment');
                            await expect.poll(() => comments.count()).toBe(3);

                            const style = (index: number) =>
                                comments.nth(index).evaluate((el) => {
                                    const body = el.querySelector('.markdown-content')!;
                                    const computed = getComputedStyle(body);
                                    return { color: computed.color, fontSize: parseFloat(computed.fontSize) };
                                });
                            const [agent, automation, owner] = [await style(0), await style(1), await style(2)];
                            expect(owner).toEqual(agent);
                            expect(automation.fontSize).toBeLessThan(agent.fontSize);
                            expect(automation.color).not.toBe(agent.color);

                            const link = comments.nth(1).getByRole('link', { name: 'the log' });
                            expect(await link.getAttribute('href')).toBe('https://example.com/log');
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

    // DEV-809: Delete (Withdraw on an open question) hides a comment behind the
    // "N deleted" toggle; Restore brings it back. The task file keeps it.
    it('withdraws a question and restores it', async ({ expect }) => {
        const workspace = await SmokeWorkspace.create();
        try {
            const created = await workspace.addTask('Delete comments task');
            await workspace.runLotar(['comment', created.id, 'A note to keep.']);
            await workspace.runLotar([
                'comment',
                created.id,
                '--question',
                'Ship it?',
                '--option',
                'y: Yes',
                '--option',
                'n: No',
            ]);
            const server = await startLotarServer(workspace);
            try {
                await withPage(`${server.url}/task/${created.id}`, async (page) => {
                    await page.getByRole('tab', { name: 'Comments', exact: true }).click();
                    const live = page.locator('.task-panel__comments > .task-panel__comment');
                    await expect.poll(() => live.count()).toBe(2);
                    await page.getByRole('button', { name: /^Withdraw question 2\b/ }).click();
                    await expect.poll(() => live.count()).toBe(1);

                    const toggle = page.getByTestId('comments-deleted-toggle');
                    await expect.poll(() => toggle.textContent()).toContain('Show 1 deleted');
                    await toggle.click();
                    await expect.poll(() => page.getByTestId('comment-deleted').textContent()).toContain('Ship it?');
                    const shown = JSON.parse(
                        (await workspace.runLotar(['--format', 'json', 'show', created.id])).stdout,
                    );
                    expect(shown.comments.map((c: { text: string }) => c.text)).toEqual(['A note to keep.']);

                    await page.getByRole('button', { name: /^Restore question 2\b/ }).click();
                    await expect.poll(() => live.count()).toBe(2);
                    await expect.poll(() => toggle.count()).toBe(0);
                });
            } finally {
                await server.stop();
            }
        } finally {
            await workspace.dispose();
        }
    });

    it('DEV-2162: says why an answer cannot be restored while another one is live', async ({ expect }) => {
        const workspace = await SmokeWorkspace.create();
        try {
            const { id } = await workspace.addTask('Two answers task');
            await workspace.runLotar(['comment', id, '--question', 'Which?', '--option', 'a: A', '--option', 'b: B']);
            await workspace.runLotar(['comment', id, '--answer', 'b']);
            await workspace.runLotar(['comment', id, '--delete', '2']);
            await workspace.runLotar(['comment', id, '--answer', 'a']);
            const server = await startLotarServer(workspace);
            try {
                await withPage(`${server.url}/task/${id}`, async (page) => {
                    await page.getByRole('tab', { name: 'Comments', exact: true }).click();
                    const answer = page.getByTestId('comment-answer');
                    await expect.poll(() => answer.count()).toBe(1);
                    await page.getByTestId('comments-deleted-toggle').click();
                    await page.getByTestId('comment-restore').click();
                    const toast = page.locator('.toast-card', { hasText: 'delete #3 first' });
                    await expect.poll(() => toast.count()).toBe(1);
                    expect(await page.getByTestId('comment-deleted').count()).toBe(1);
                    expect(await answer.textContent()).toContain('A');
                });
            } finally {
                await server.stop();
            }
        } finally {
            await workspace.dispose();
        }
    });

    it('DEV-2310: an edit made while the editor is open is not overwritten unasked', async ({ expect }) => {
        const workspace = await SmokeWorkspace.create();
        try {
            const { id } = await workspace.addTask('Edited twice task');
            await workspace.runLotar(['comment', id, 'old text']);
            const server = await startLotarServer(workspace);
            try {
                await withPage(`${server.url}/task/${id}`, async (page) => {
                    await page.getByRole('tab', { name: 'Comments', exact: true }).click();
                    const comment = page.locator('.task-panel__comments > .task-panel__comment');
                    const editor = comment.locator('textarea');
                    const save = comment.getByRole('button', { name: 'Save', exact: true });
                    const conflict = page.getByTestId('comment-conflict');
                    const updates: number[] = [];
                    page.on('response', (response) => {
                        if (new URL(response.url()).pathname === '/api/tasks/comment/update')
                            updates.push(response.status());
                    });
                    const edit = () => comment.getByRole('button', { name: /^Edit comment 1\b/ }).click();
                    const editElsewhere = (text: string) => workspace.runLotar(['comment', id, '--edit', '1', text]);
                    const stored = async () =>
                        JSON.parse((await workspace.runLotar(['--format', 'json', 'show', id])).stdout).comments[0]
                            .text as string;

                    // Nothing typed: Save closes the editor and shows the newer text.
                    await edit();
                    await editElsewhere('newer text');
                    await save.click();
                    await expect.poll(() => comment.textContent()).toContain('newer text');
                    expect(updates).toEqual([]);

                    // Typed: nothing is written until the user chooses.
                    await edit();
                    await editor.fill('mine');
                    await editElsewhere('agent text');
                    await save.click();
                    await expect.poll(() => conflict.textContent()).toContain('agent text');
                    expect(updates).toEqual([409]);
                    expect(await editor.inputValue()).toBe('mine');
                    expect(await stored()).toBe('agent text');

                    // Changed once more before the choice: asked again.
                    await editElsewhere('newest text');
                    await page.getByTestId('comment-conflict-keep').click();
                    await expect.poll(() => conflict.textContent()).toContain('newest text');
                    expect(await stored()).toBe('newest text');
                    await page.getByTestId('comment-conflict-keep').click();
                    await expect.poll(() => editor.count()).toBe(0);
                    expect(await stored()).toBe('mine');

                    await edit();
                    await editor.fill('dropped');
                    await editElsewhere('theirs');
                    await save.click();
                    await page.getByTestId('comment-conflict-reload').click();
                    await expect.poll(() => comment.textContent()).toContain('theirs');
                    expect(await editor.count()).toBe(0);
                    expect(await stored()).toBe('theirs');
                });
            } finally {
                await server.stop();
            }
        } finally {
            await workspace.dispose();
        }
    });
});
