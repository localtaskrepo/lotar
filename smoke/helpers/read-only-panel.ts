import type { Locator, Page } from '@playwright/test';
import type { ExpectStatic } from 'vitest';
import type { CreatedTask, SmokeWorkspace } from './workspace.js';

/** Controls of a read-only ticket's panel that only read; every other enabled one could change the ticket. */
const READING_CONTROLS = [
    /^(Comments|Relationships|Timeline|Commits|References)$/,
    /^(Refresh comments|Reload timeline|Refresh commits|Reload references)$/,
    /^(Show|Hide) \d+ deleted$/,
    /^Always show open questions$/,
];

/** A ticket with something to read in every activity tab, committed to git. */
export async function seedReadableTask(workspace: SmokeWorkspace, project: string): Promise<CreatedTask> {
    await workspace.initGit();
    await workspace.write('src/demo.rs', 'fn demo() {}\nfn other() {}\n');
    const task = await workspace.addTask('Readable after filing away', {
        args: [`--project=${project}`, '--reporter=Smoke', '--tag=kept'],
    });
    const other = await workspace.addTask('Prerequisite', { args: [`--project=${project}`] });
    const run = (...args: string[]) => workspace.runLotar(args);
    await run('comment', task.id, 'A comment to read');
    await run('comment', task.id, 'A comment to delete');
    await run('comment', task.id, '--delete', '2');
    await run('comment', task.id, '--question', 'Which colour?', '--option', 'r: Red', '--option', 'b: Blue');
    await run('comment', task.id, '--answer', 'r');
    await run('comment', task.id, '--question', 'Which size?', '--option', 's: Small', '--option', 'l: Large');
    await run('task', 'relationships', 'add', task.id, other.id, '--kind', 'depends-on');
    await run('task', 'reference', 'add', 'link', task.id, 'https://example.com/spec');
    await run('task', 'reference', 'add', 'code', task.id, 'src/demo.rs#1');
    await workspace.commitAll(`${task.id} Commit to read`);
    return task;
}

/** The enabled controls of the panel's form that are not known to only read. */
async function editingControls(form: Locator): Promise<string[]> {
    const names = await form
        .locator(
            'button:not(:disabled), input:not(:disabled), select:not(:disabled), textarea:not(:disabled), [role="button"]:not([aria-disabled="true"]), [draggable="true"], [contenteditable="true"]',
        )
        .evaluateAll((controls) =>
            controls
                .filter((control) => !control.closest('.task-panel__activity-filter-group'))
                .map((control) => {
                    const label = control.getAttribute('aria-label') || control.textContent.trim();
                    return (label || control.outerHTML.slice(0, 120)).replace(/\s+/g, ' ');
                }),
        );
    return names.filter((name) => !READING_CONTROLS.some((reading) => reading.test(name)));
}

/**
 * On the open panel of an archived or deleted `seedReadableTask` ticket: opens each tab by mouse and by keyboard,
 * reads what it has, uses what only reads, and finds nothing that edits.
 */
export async function expectReadableTabs(page: Page, expect: ExpectStatic, unlock: 'Restore' | 'Unarchive') {
    const panel = page.locator('.task-panel');
    const form = panel.locator('form.task-panel__form');
    const tab = (name: string) => panel.getByRole('tab', { name, exact: true });
    const shows = (text: string) => expect.poll(() => form.innerText()).toContain(text);
    const nothingEdits = async (name: string) =>
        expect(await editingControls(form), `enabled editing controls on ${name}`).toEqual([]);

    const contents: Array<[string, string]> = [
        ['Relationships', `${unlock} this task before changing relationships.`],
        ['Timeline', 'Commit to read'],
        ['Commits', 'Commit to read'],
        ['References', 'https://example.com/spec'],
        ['Comments', 'A comment to read'],
    ];
    for (const open of ['mouse', 'keyboard'] as const) {
        for (const [name, text] of contents) {
            if (open === 'mouse') {
                await tab(name).click({ timeout: 5_000 });
            } else {
                await tab(name).focus();
                await page.keyboard.press('Enter');
            }
            await expect.poll(() => tab(name).getAttribute('aria-selected')).toBe('true');
            await shows(text);
            await nothingEdits(name);
        }
    }

    const reads = (route: string) => page.waitForResponse((response) => response.url().includes(route));

    // Comments: refresh, the filter and the deleted ones.
    await Promise.all([reads('/api/tasks/get'), panel.getByRole('button', { name: 'Refresh comments' }).click()]);
    await shows('Which size?');
    expect(await form.getByRole('textbox', { name: 'Add a comment' }).count()).toBe(0);
    await panel.getByTestId('comments-deleted-toggle').click();
    await expect.poll(() => panel.getByTestId('comment-deleted').innerText()).toContain('A comment to delete');
    await nothingEdits('Comments with the deleted ones');
    const chip = panel.locator('.task-panel__activity-filter-chip', { hasText: 'Comment' });
    await chip.click();
    await expect.poll(() => form.innerText()).not.toContain('A comment to read');
    await chip.click();
    await shows('A comment to read');

    await tab('Timeline').click();
    await Promise.all([reads('/api/tasks/timeline'), panel.getByRole('button', { name: 'Reload timeline' }).click()]);
    await shows('Commit to read');

    await tab('Commits').click();
    await Promise.all([reads('/api/tasks/history'), panel.getByRole('button', { name: 'Refresh commits' }).click()]);
    await shows('Commit to read');

    await tab('References').click();
    await Promise.all([reads('/api/tasks/get'), panel.getByRole('button', { name: 'Reload references' }).click()]);
    await shows('src/demo.rs');
    const popup = page.context().waitForEvent('page');
    await page.context().route('https://example.com/**', (route) => route.fulfill({ body: 'spec' }));
    await panel.getByRole('link', { name: 'https://example.com/spec' }).last().click();
    await (await popup).close();

    await tab('Relationships').click();
    await panel.locator('summary', { hasText: 'Dependency preview' }).click();
    await shows('Prerequisite');
    await panel.locator('.relationship-chips a').click();
    await expect.poll(() => panel.getByRole('heading', { level: 2 }).innerText()).toContain('Prerequisite');
}
