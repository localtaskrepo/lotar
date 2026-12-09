import { describe, it } from 'vitest';
import { parse, stringify } from 'yaml';
import { startLotarServer } from '../helpers/server.js';
import { withPage } from '../helpers/ui.js';
import { SmokeWorkspace } from '../helpers/workspace.js';

// DEV-1291: without a project the board shows every project's tasks, one
// column per status of any project, with its own saved layout.
function seed(): Record<string, string> {
    const files: Record<string, string> = {
        '.tasks/config.yml': 'default.reporter: Fixture\nauto.set_reporter: false\nauto.assign_on_status: false\n',
        '.tasks/ONE/config.yml': stringify({
            project: { name: 'First' },
            issue: { states: ['Todo', 'InProgress', 'Done'], done_states: ['Done'] },
        }),
        '.tasks/TWO/config.yml': stringify({
            project: { name: 'Second' },
            issue: { states: ['Todo', 'InProgress', 'Testing', 'Done'], done_states: ['Done'] },
        }),
    };
    const tasks: Array<[string, string, string]> = [
        ['ONE/1', 'First project task', 'Todo'],
        ['TWO/1', 'Second project task', 'Testing'],
    ];
    for (const [file, title, status] of tasks) {
        files[`.tasks/${file}.yml`] = stringify({
            title,
            status,
            priority: 'Low',
            type: 'Feature',
            reporter: 'Fixture',
            created: '2026-10-01T00:00:00Z',
            modified: '2026-10-01T00:00:00Z',
        });
    }
    return files;
}

describe.concurrent('UI all-projects board (DEV-1291)', () => {
    it('shows every project, keeps its own layout, groups by project and refuses foreign statuses', async ({
        expect,
    }) => {
        const workspace = await SmokeWorkspace.create({ name: 'ui-board-all-', seedFiles: seed() });
        try {
            const server = await startLotarServer(workspace);
            try {
                await withPage(`${server.url}/boards`, async (page) => {
                    await page.setViewportSize({ width: 1280, height: 900 });
                    const lanes = () => page.locator('.board.grid > .col.column .lane-header__title').allTextContents();
                    const cards = page.locator('article.card.task');
                    await expect.poll(lanes).toEqual(['Todo', 'InProgress', 'Testing', 'Done']);
                    await expect.poll(() => cards.count()).toBe(2);
                    const column = (status: string) =>
                        page.locator(`.board.grid > .col.column[data-status="${status}"]`);
                    expect(await column('Testing').textContent()).toContain('Second project task');

                    // ONE has no Testing: while its card is dragged that column is marked, and a drop there writes nothing.
                    const first = cards.filter({ hasText: 'First project task' });
                    await first.dispatchEvent('dragstart');
                    await expect.poll(() => column('Testing').getAttribute('class')).toContain('drop-refused');
                    await column('Testing').locator('.col-cards').dispatchEvent('drop');
                    await expect.poll(() => page.getByText('Not moved: ONE has no status Testing').count()).toBe(1);
                    expect(parse(await workspace.readTaskYaml('ONE-1')).status).toBe('Todo');
                    await first.dispatchEvent('dragstart');
                    await column('InProgress').locator('.col-cards').dispatchEvent('drop');
                    await expect
                        .poll(async () => parse(await workspace.readTaskYaml('ONE-1')).status)
                        .toBe('InProgress');

                    // Hiding a column is saved for this board only.
                    await page.getByTestId('board-columns-button').click();
                    const dialog = page.getByRole('dialog', { name: 'Board columns' });
                    await dialog.waitFor();
                    await dialog.getByLabel('Hide Testing').click();
                    await dialog.getByTestId('board-columns-apply').click();
                    await dialog.waitFor({ state: 'detached' });
                    await expect.poll(lanes).toEqual(['Todo', 'InProgress', 'Done']);
                    await page.reload();
                    await expect.poll(lanes).toEqual(['Todo', 'InProgress', 'Done']);

                    await page.getByTestId('board-groupby').selectOption('project');
                    await expect
                        .poll(() => page.locator('.swimlane-label').allTextContents())
                        .toEqual(['First (ONE)', 'Second (TWO)']);
                    await page.getByTestId('board-groupby').selectOption('none');

                    // One project's board keeps its own statuses and layout.
                    await page.goto(`${server.url}/boards?project=TWO`);
                    await expect.poll(lanes).toEqual(['Todo', 'InProgress', 'Testing', 'Done']);
                    await expect.poll(() => cards.count()).toBe(1);
                    expect(await page.getByTestId('board-groupby').locator('option[value="project"]').count()).toBe(0);
                });
            } finally {
                await server.stop();
            }
        } finally {
            await workspace.dispose();
        }
    });

    it('shows an empty state when there are no projects', async ({ expect }) => {
        const workspace = await SmokeWorkspace.create({ name: 'ui-board-none-' });
        try {
            const server = await startLotarServer(workspace);
            try {
                await withPage(`${server.url}/boards`, async (page) => {
                    await expect.poll(() => page.getByText('No projects yet').count()).toBe(1);
                    expect(await page.locator('.board.grid').count()).toBe(0);
                });
            } finally {
                await server.stop();
            }
        } finally {
            await workspace.dispose();
        }
    });
});
