import { describe, it } from 'vitest';
import { stringify } from 'yaml';
import { startLotarServer } from '../helpers/server.js';
import { withPage } from '../helpers/ui.js';
import { SmokeWorkspace } from '../helpers/workspace.js';

// DEV-2080: each row of the sprint and backlog tables has one button, its title, that opens the ticket.

function task(title: string, sprints: number[]): string {
    return stringify({
        title,
        status: 'Todo',
        priority: 'Medium',
        type: 'Feature',
        created: '2026-10-01T00:00:00Z',
        modified: '2026-10-01T00:00:00Z',
        sprints,
        history: [],
    });
}

const SEED = {
    '.tasks/config.yml': 'default.project: KEYS\ndefault.reporter: Fixture\nauto.set_reporter: false\n',
    '.tasks/KEYS/config.yml': 'project.name: Keyboard rows\n',
    '.tasks/@sprints/1.yml': stringify({
        created: '2026-10-01T00:00:00Z',
        plan: { label: 'Keyboard sprint' },
        tasks: ['KEYS-1', 'KEYS-2'],
    }),
    '.tasks/KEYS/1.yml': task('Planned ticket', [1]),
    '.tasks/KEYS/2.yml': task('Twin ticket', [1]),
    '.tasks/KEYS/3.yml': task('Twin ticket', []),
    '.tasks/KEYS/4.yml': task('Waiting ticket', []),
};

describe.concurrent('UI sprint and backlog rows from the keyboard (DEV-2080)', () => {
    it('opens tickets with Tab and Enter or Space, once per click, and still drags by the title', async ({
        expect,
    }) => {
        const workspace = await SmokeWorkspace.create({ name: 'ui-sprints-keyboard-', seedFiles: SEED });
        try {
            const server = await startLotarServer(workspace);
            try {
                await withPage('about:blank', async (page) => {
                    await page.setViewportSize({ width: 1440, height: 900 });
                    await page.addInitScript(() => {
                        localStorage.setItem('lotar.sprints.window.v2', 'all');
                        localStorage.setItem('lotar.sprints.sort', JSON.stringify({ key: 'id', dir: 'asc' }));
                    });
                    const sprint = page.locator('[data-sprint-id="1"]');
                    const backlog = page.locator('[data-sprint-id="backlog"]');
                    const panel = page.locator('.task-panel');
                    const load = async () => {
                        await page.goto(`${server.url}/sprints`);
                        await sprint.locator('tr.task-row').first().waitFor({ timeout: 15_000 });
                        await backlog.locator('tr.task-row').first().waitFor();
                    };
                    /** Tab from the table's last column header into its rows. */
                    const tabToFirstRow = async (group: typeof sprint) => {
                        await group.locator('th button').last().focus();
                        await page.keyboard.press('Tab');
                    };
                    const focused = () =>
                        page.evaluate(() => document.activeElement?.closest('tr')?.getAttribute('data-task-id'));
                    const closePanel = async () => {
                        await page.keyboard.press('Escape');
                        await panel.waitFor({ state: 'detached' });
                    };

                    await load();
                    for (const [group, ids, key] of [
                        [sprint, ['KEYS-1', 'KEYS-2'], 'Enter'],
                        [backlog, ['KEYS-3', 'KEYS-4'], 'Space'],
                    ] as const) {
                        await tabToFirstRow(group);
                        for (const [index, id] of ids.entries()) {
                            if (index > 0) await page.keyboard.press('Tab');
                            expect(await focused()).toBe(id);
                            const outline = await page.evaluate(
                                () => getComputedStyle(document.activeElement!).outlineStyle,
                            );
                            expect(outline).toBe('solid');
                            await page.keyboard.press(key);
                            await panel.waitFor();
                            await expect.poll(() => new URL(page.url()).searchParams.get('taskPanel')).toBe(id);
                            await closePanel();
                            await expect.poll(focused).toBe(id);
                        }
                    }

                    // Tickets with the same title are told apart by their ID.
                    await sprint.getByRole('button', { name: 'Twin ticket (KEYS-2)', exact: true }).waitFor();
                    await backlog.getByRole('button', { name: 'Twin ticket (KEYS-3)', exact: true }).waitFor();

                    // One click, on the title or elsewhere in the row, opens one panel: one Escape closes it.
                    const title = sprint.getByRole('button', { name: 'Planned ticket', exact: true });
                    for (const target of [title, sprint.locator('td.task-cell--status').first()]) {
                        await target.click();
                        await panel.waitFor();
                        expect(await panel.count()).toBe(1);
                        await closePanel();
                    }

                    // Dragging a row by its title moves the ticket and opens nothing.
                    await backlog
                        .getByRole('button', { name: 'Waiting ticket', exact: true })
                        .dragTo(sprint.locator('tr.task-row').first());
                    await sprint.locator('tr[data-task-id="KEYS-4"]').waitFor();
                    expect(await panel.count()).toBe(0);

                    // Without the title column the ID opens the ticket, else the first visible column.
                    for (const [columns, cell, value] of [
                        [['status', 'id'], 'id', 'KEYS 1'],
                        [['status', 'priority'], 'status', 'Todo'],
                    ] as const) {
                        await page.evaluate(
                            (value) => localStorage.setItem('lotar.sprints.columns', JSON.stringify(value)),
                            columns,
                        );
                        await load();
                        await tabToFirstRow(sprint);
                        const opener = sprint.locator(`td.task-cell--${cell} button`).first();
                        expect(await opener.evaluate((el) => el === document.activeElement)).toBe(true);
                        expect(await opener.getAttribute('aria-label')).toBe('Planned ticket');
                        expect((await opener.innerText()).replace(/\s+/g, ' ')).toBe(value);
                        await page.keyboard.press('Enter');
                        await panel.waitFor();
                        await expect.poll(() => new URL(page.url()).searchParams.get('taskPanel')).toBe('KEYS-1');
                        await closePanel();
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
