import type { Page } from '@playwright/test';
import { describe, it } from 'vitest';
import { stringify } from 'yaml';
import { startLotarServer } from '../helpers/server.js';
import { withPage } from '../helpers/ui.js';
import { SmokeWorkspace } from '../helpers/workspace.js';

// DEV-1480: the header button counts the tickets in a configured waiting
// status (issue.waiting_states; NeedsAnswer and Blocked are sample config)
// assigned to the signed-in person in every project, and opens the board of
// exactly those. DEV-1488: each project's own list applies, on the board too.
function task(title: string, status: string, assignee: string): string {
    return stringify({
        title,
        status,
        assignee,
        priority: 'Low',
        type: 'Feature',
        reporter: 'Fixture',
        created: '2026-10-01T00:00:00Z',
        modified: '2026-10-01T00:00:00Z',
    });
}

function seed(): Record<string, string> {
    return {
        '.tasks/config.yml': stringify({
            default: { reporter: 'Fixture' },
            auto: { identity: false, set_reporter: false, assign_on_status: false },
            issue: { states: ['Todo', 'NeedsAnswer', 'Blocked', 'Done'], waiting_states: ['NeedsAnswer'] },
        }),
        // TWO waits on Blocked only: its NeedsAnswer and ONE's Blocked don't count.
        '.tasks/TWO/config.yml': stringify({ issue: { waiting_states: ['Blocked'] } }),
        '.tasks/ONE/1.yml': task('Mine in one', 'NeedsAnswer', 'Fixture'),
        '.tasks/ONE/2.yml': task('Someone else waits', 'NeedsAnswer', 'other'),
        '.tasks/ONE/3.yml': task('Mine to do', 'Todo', 'Fixture'),
        '.tasks/ONE/4.yml': task('Blocked in one', 'Blocked', 'Fixture'),
        '.tasks/TWO/1.yml': task('Mine in two', 'Blocked', 'Fixture'),
        '.tasks/TWO/2.yml': task('Answer in two', 'NeedsAnswer', 'Fixture'),
    };
}

function row(page: Page, title: string) {
    return page.locator('table tbody tr[data-task-row]').filter({ hasText: title });
}

describe.concurrent('UI waiting for you (DEV-1480)', () => {
    it('counts my waiting tickets in every project, opens their board and follows changes', async ({ expect }) => {
        const workspace = await SmokeWorkspace.create({ name: 'ui-waiting-for-you-', seedFiles: seed() });
        try {
            // The poll watcher reports the other process's change when the system loses its file event (DEV-1558).
            const server = await startLotarServer(workspace, { env: { LOTAR_ENABLE_POLL_WATCH: '1' } });
            try {
                await withPage(`${server.url}/`, async (page) => {
                    await page.setViewportSize({ width: 1280, height: 900 });
                    const badge = page.getByTestId('waiting-for-you');
                    await expect.poll(() => badge.getAttribute('aria-label')).toBe('Waiting for you: 2 tickets');

                    // The expanded sidebar's button row still fits its column (DEV-1480 review).
                    const overflow = await page.evaluate(() => {
                        const row = document.querySelector('.topbar-actions');
                        const column = row?.parentElement;
                        if (!row || !column) return null;
                        return Math.round(row.getBoundingClientRect().right - column.getBoundingClientRect().right);
                    });
                    expect(overflow).not.toBeNull();
                    expect(overflow).toBeLessThanOrEqual(0);

                    await badge.click();
                    await expect.poll(() => new URL(page.url()).search).toBe('?assignee=%40me&has=waiting');
                    // Exactly the counted tickets, not those whose status waits only in the other project.
                    const cards = page.locator('article.card.task');
                    await expect
                        .poll(async () =>
                            (await cards.allTextContents())
                                .map(
                                    (text) => text.match(/Mine in (one|two)|Blocked in one|Answer in two/)?.[0] ?? text,
                                )
                                .sort((a, b) => a.localeCompare(b)),
                        )
                        .toEqual(['Mine in one', 'Mine in two']);

                    // Another process answers one: the count follows.
                    await workspace.write('.tasks/TWO/1.yml', task('Mine in two', 'Done', 'Fixture'));
                    await expect.poll(() => badge.getAttribute('aria-label')).toBe('Waiting for you: 1 ticket');
                });
            } finally {
                await server.stop();
            }
        } finally {
            await workspace.dispose();
        }
    });

    // DEV-1520: the list's and the panel's blocked mark follow each project's
    // waiting statuses, never the status name.
    it('marks a status blocked only where its project waits in it', async ({ expect }) => {
        const workspace = await SmokeWorkspace.create({ name: 'ui-waiting-mark-', seedFiles: seed() });
        try {
            const server = await startLotarServer(workspace);
            try {
                await withPage(`${server.url}/?project=ONE`, async (page) => {
                    const status = (title: string) => row(page, title).locator('.task-table__cell--status .status');
                    await expect.poll(() => status('Mine in one').getAttribute('data-kind')).toBe('blocked');
                    expect(await status('Blocked in one').getAttribute('data-kind')).toBe('open');

                    await row(page, 'Mine in one').click();
                    await expect
                        .poll(() => page.getByTestId('task-panel-status-badge').getAttribute('data-kind'))
                        .toBe('blocked');
                });
                await withPage(`${server.url}/?project=TWO`, async (page) => {
                    const status = (title: string) => row(page, title).locator('.task-table__cell--status .status');
                    await expect.poll(() => status('Mine in two').getAttribute('data-kind')).toBe('blocked');
                    expect(await status('Answer in two').getAttribute('data-kind')).toBe('open');
                });
            } finally {
                await server.stop();
            }
        } finally {
            await workspace.dispose();
        }
    });
});
