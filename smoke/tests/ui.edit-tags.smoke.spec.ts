import { describe, expect, it } from 'vitest';
import { startLotarServer } from '../helpers/server.js';
import { withPage } from '../helpers/ui.js';
import { SmokeWorkspace } from '../helpers/workspace.js';

// Regression coverage for the "edit tags" row action.
//
// Previously the row-menu "Edit tags" only rendered an inline editor that
// required the `tags` column to be visible, so it silently did nothing when the
// column was hidden. It now opens the task panel's tag-management dialog
// regardless of column visibility. This suite reproduces the original failure
// condition (tags column hidden) and asserts the dialog still opens.
describe.concurrent('UI edit-tags row action', () => {
    it('opens the tag-management dialog even when the tags column is hidden', async () => {
        const workspace = await SmokeWorkspace.create();
        const tag = 'smoke-edit-tags';
        const taskTitle = 'Edit Tags Regression Task';

        try {
            await workspace.addTask(taskTitle, { args: ['--tag', tag] });

            const server = await startLotarServer(workspace);

            try {
                await withPage(server.url, async (page) => {
                    await page.waitForSelector(`text=${taskTitle}`, { timeout: 15_000 });

                    // Sanity: the tags column is visible and shows our tag.
                    await page.waitForSelector('.task-table__cell--tags', { timeout: 15_000 });
                    expect(await page.locator('.task-table__cell--tags', { hasText: tag }).count()).toBeGreaterThan(0);

                    // Hide the tags column through the "Configure columns" control
                    // (the exact path a user takes) to reproduce the bug condition.
                    await page.locator('button[title="Configure columns"]').click();
                    await page.waitForSelector('.columns-popover', { timeout: 10_000 });
                    await page
                        .locator('.columns-popover .column-option', { hasText: 'Tags' })
                        .locator('input[type="checkbox"]')
                        .uncheck();
                    await page.click('.columns-popover button:has-text("Close")');

                    // The regression condition: the tags column is gone.
                    await page.waitForSelector('.task-table__cell--tags', {
                        state: 'detached',
                        timeout: 10_000,
                    });
                    expect(await page.locator('.task-table__cell--tags').count()).toBe(0);

                    // Open the row actions menu and trigger "Edit tags".
                    await page.click('button[aria-label="Row actions"]');
                    await page.waitForSelector('.menu-popover', { timeout: 10_000 });
                    await page.click('.menu-popover .menu-item:has-text("Edit tags")');

                    // The fix: the tag-management dialog opens even with the column hidden.
                    await page.waitForSelector('[data-testid="tag-dialog"]', {
                        timeout: 15_000,
                    });
                    const heading = await page.locator('[data-testid="tag-dialog"] h2').textContent();
                    expect(heading).toBe('Manage tags');

                    // The existing tag travels into the panel context.
                    expect(await page.locator('.task-panel__tag-label', { hasText: tag }).count()).toBeGreaterThan(0);

                    // DEV-144: the modal hides the panel's tag list, so the dialog
                    // lists the task's tags itself, including newly added ones.
                    const current = page.getByTestId('tag-dialog-current');
                    await current.locator('.task-panel__tag-label', { hasText: tag }).waitFor();
                    await page.fill('#task-panel-tags-input', 'smoke-added');
                    await page.keyboard.press('Enter');
                    await current
                        .locator('.task-panel__tag--recent .task-panel__tag-label', { hasText: 'smoke-added' })
                        .waitFor({ timeout: 10_000 });
                    expect(await current.locator('.task-panel__tag').count()).toBe(2);
                });
            } finally {
                await server.stop();
            }
        } finally {
            await workspace.dispose();
        }
    });
});

// DEV-1713: a project that lists its tags takes no others.
describe.concurrent('UI tags of a project with a closed tag list', () => {
    const CLOSED_LIST = 'default:\n  project: DEMO\nissue:\n  tags: [backend, ui]\n';

    it('suggests only listed tags, shows a refused one and keeps the saved tags', async ({ expect }) => {
        const workspace = await SmokeWorkspace.create();
        try {
            await workspace.write('.tasks/config.yml', 'default:\n  project: DEMO\n');
            const task = await workspace.addTask('Closed tag list', { args: ['--tag', 'ui'] });
            await workspace.addTask('Holds a former tag', { args: ['--tag', 'legacy'] });
            await workspace.write('.tasks/config.yml', CLOSED_LIST);
            const server = await startLotarServer(workspace);
            try {
                await withPage(server.url, async (page) => {
                    const input = page.locator('#task-panel-tags-input');
                    const labels = page.getByTestId('tag-dialog-current').locator('.task-panel__tag-label');
                    const openDialog = async () => {
                        await page.goto(`${server.url}/task/${task.id}`);
                        await page.getByTestId('tags-add').click();
                        await expect.poll(() => labels.allTextContents()).toEqual(['ui']);
                    };

                    await openDialog();
                    await input.fill('legacy');
                    await page.locator('.task-panel__tag-hint', { hasText: 'isn’t configured' }).waitFor();
                    expect(await page.locator('.task-panel__tag-suggestion').count()).toBe(0);

                    // A page loaded before the list was closed still takes any tag.
                    await page.route('**/api/config/show*', async (route) => {
                        const response = await route.fetch();
                        const body = (await response.json()) as { data: { tags: string[] } };
                        body.data.tags = ['*'];
                        await route.fulfill({ response, json: body });
                    });
                    await openDialog();
                    await input.fill('bakend');
                    await input.press('Enter');
                    await page
                        .locator('.toast-card', { hasText: "Tag 'bakend' is not allowed in this project" })
                        .waitFor({ timeout: 10_000 });
                    await expect.poll(() => labels.allTextContents()).toEqual(['ui']);
                    expect(await workspace.readTaskYaml(task.id)).not.toContain('bakend');

                    await input.fill('backend');
                    await input.press('Enter');
                    await expect.poll(() => workspace.readTaskYaml(task.id)).toContain('backend');
                    await expect.poll(() => labels.allTextContents()).toEqual(['ui', 'backend']);
                });
            } finally {
                await server.stop();
            }
        } finally {
            await workspace.dispose();
        }
    });

    // DEV-1745: the page follows a list that changes while the dialog is open.
    it('stops suggesting a tag removed from the list without a reload', async ({ expect }) => {
        const workspace = await SmokeWorkspace.create();
        try {
            await workspace.write(
                '.tasks/config.yml',
                'default:\n  project: DEMO\nissue:\n  tags: [backend, bakery, ui]\n',
            );
            const task = await workspace.addTask('Open tag dialog', { args: ['--tag', 'ui'] });
            const server = await startLotarServer(workspace);
            try {
                await withPage(server.url, async (page) => {
                    const suggestions = page.locator('.task-panel__tag-suggestion');
                    await page.goto(`${server.url}/task/${task.id}`);
                    await page.getByTestId('tags-add').click();
                    await page.locator('#task-panel-tags-input').fill('ba');
                    await expect.poll(() => suggestions.count()).toBe(2);

                    await workspace.write('.tasks/config.yml', CLOSED_LIST);
                    await expect.poll(() => suggestions.count(), { timeout: 15_000 }).toBe(1);
                    expect((await suggestions.textContent())?.replace(/\s/g, '')).toBe('backend');
                });
            } finally {
                await server.stop();
            }
        } finally {
            await workspace.dispose();
        }
    });
});
