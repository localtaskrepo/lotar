import type { Page } from '@playwright/test';
import { describe, it } from 'vitest';
import { stringify } from 'yaml';
import { startLotarServer } from '../helpers/server.js';
import { withPage } from '../helpers/ui.js';
import { SmokeWorkspace } from '../helpers/workspace.js';

// DEV-1355: the board loads 100 Done tickets per status; the rest (up to 100 more) is fetched at offset 100 and appended.
const DONE = 130;

function seed(): Record<string, string> {
    const files: Record<string, string> = {
        '.tasks/config.yml': '{}\n',
        '.tasks/PG/config.yml': stringify({
            default: { priority: 'Low' },
            issue: { states: ['Todo', 'Done'], priorities: ['Low', 'High'], types: ['Feature'], done_states: ['Done'] },
        }),
        '.tasks/PG/1.yml': stringify({
            title: 'Open card',
            status: 'Todo',
            priority: 'Low',
            type: 'Feature',
            assignee: 'amy',
            created: '2026-10-01T00:00:00Z',
            modified: '2026-10-01T00:00:00Z',
        }),
    };
    for (let index = 0; index < DONE; index += 1) {
        const minute = String(Math.floor(index / 60)).padStart(2, '0');
        const second = String(index % 60).padStart(2, '0');
        files[`.tasks/PG/${index + 2}.yml`] = stringify({
            title: `Done card ${index + 2}`,
            status: 'Done',
            priority: 'Low',
            type: 'Feature',
            assignee: index % 2 ? 'amy' : 'ben',
            created: '2026-10-01T00:00:00Z',
            modified: `2026-10-02T00:${minute}:${second}Z`,
        });
    }
    return files;
}

/**
 * PG plus CL and CX, which share the done status `Closed` that only their own
 * configs define; CX also has a few Done tickets, newer than PG's. PG-132 keeps
 * a stored `Closed` that PG's config no longer lists.
 */
function seedWithClosed(): Record<string, string> {
    const files = seed();
    const project = (prefix: string, states: string[], done: string[], day: string, extraDone = 0) => {
        files[`.tasks/${prefix}/config.yml`] = stringify({
            default: { priority: 'Low' },
            issue: { states, priorities: ['Low'], types: ['Feature'], done_states: done },
        });
        for (let index = 0; index <= CLOSED + extraDone; index += 1) {
            const second = String(index % 60).padStart(2, '0');
            files[`.tasks/${prefix}/${index + 1}.yml`] = stringify({
                title: `${prefix} card ${index + 1}`,
                status: index === 0 ? 'Todo' : index > CLOSED ? 'Done' : 'Closed',
                priority: 'Low',
                type: 'Feature',
                created: '2026-10-01T00:00:00Z',
                modified: `2026-10-${day}T00:0${Math.floor(index / 60)}:${second}Z`,
            });
        }
    };
    project('CL', ['Todo', 'Closed'], ['Closed'], '03');
    project('CX', ['Todo', 'Closed', 'Done'], ['Closed', 'Done'], '04', CX_DONE);
    files[`.tasks/PG/${DONE + 2}.yml`] = stringify({
        title: 'Stored Closed card',
        status: 'Closed',
        priority: 'Low',
        type: 'Feature',
        created: '2026-10-01T00:00:00Z',
        modified: '2026-10-05T00:00:00Z',
    });
    return files;
}
const CX_DONE = 20;
const CLOSED = 120;
/** CL's and CX's Closed tickets plus PG-132. */
const CLOSED_ALL = 2 * CLOSED + 1;

/** Every task list request the page makes, with its response status and returned status counts. */
function recordLists(page: Page): { url: URL; status: number; rows: Promise<Record<string, number>> }[] {
    const lists: { url: URL; status: number; rows: Promise<Record<string, number>> }[] = [];
    page.on('response', (response) => {
        const url = new URL(response.url());
        if (url.pathname !== '/api/tasks/list') return;
        const rows = response
            .json()
            .then((body: { data?: { tasks?: Array<{ status?: string }> } }) => {
                const counts: Record<string, number> = {};
                for (const task of body.data?.tasks ?? []) {
                    if (task.status) counts[task.status] = (counts[task.status] ?? 0) + 1;
                }
                return counts;
            })
            .catch(() => ({}));
        lists.push({ url, status: response.status(), rows });
    });
    return lists;
}

async function totalRowsFor(
    lists: ReadonlyArray<{ rows: Promise<Record<string, number>> }>,
    status: string,
): Promise<number> {
    const counts = await Promise.all(lists.map((entry) => entry.rows));
    return counts.reduce((sum, map) => sum + (map[status] ?? 0), 0);
}

/** Offsets and limits of every Done list request the page makes. */
function recordDonePages(page: Page): string[] {
    const pages: string[] = [];
    page.on('request', (request) => {
        const url = new URL(request.url());
        if (url.pathname !== '/api/tasks/list' || url.searchParams.get('status') !== 'Done') return;
        pages.push(`${url.searchParams.get('offset') ?? '0'}+${url.searchParams.get('limit')}`);
    });
    return pages;
}

describe.concurrent('Board Done paging (DEV-1355)', () => {
    it('loads the next Done page on grouped desktop and phone boards and from Show more', async ({ expect }) => {
        const workspace = await SmokeWorkspace.create({ seedFiles: seed() });
        try {
            const server = await startLotarServer(workspace);
            try {
                await withPage(`${server.url}/boards?project=PG`, async (page) => {
                    await page.setViewportSize({ width: 1280, height: 900 });
                    const donePages = recordDonePages(page);
                    const doneCards = () => page.locator('[data-status="Done"] article.task').count();
                    await page.getByTestId('board-groupby').selectOption('assignee');
                    await expect.poll(doneCards).toBe(100);
                    const more = page.getByTestId('board-load-more');
                    await expect.poll(() => more.textContent()).toContain('Show 30 more Done');
                    await more.click();
                    await expect.poll(doneCards).toBe(DONE);
                    await expect.poll(() => more.count()).toBe(0);
                    await expect.poll(() => donePages.slice(-1)).toEqual(['100+30']);

                    // Ungrouped "Show more" pages through loaded cards, then fetches only the rest.
                    await page.reload();
                    await page.getByTestId('board-groupby').selectOption('none');
                    const doneColumn = page.locator('[data-status="Done"]');
                    const showMore = doneColumn.getByRole('button', { name: /^Show \d+ more/ });
                    await expect.poll(() => doneColumn.locator('article.task').count()).toBe(30);
                    donePages.length = 0;
                    for (const shown of [60, 90]) {
                        await showMore.click();
                        await expect.poll(() => doneColumn.locator('article.task').count()).toBe(shown);
                    }
                    expect(donePages).toEqual([]);
                    // 120 is past the 100 loaded: the next page loads, then 120 cards show.
                    await showMore.click();
                    await expect.poll(() => donePages).toEqual(['100+30']);
                    await expect.poll(() => doneColumn.locator('article.task').count()).toBe(120);
                    await showMore.click();
                    await expect.poll(() => doneColumn.locator('article.task').count()).toBe(DONE);
                    await expect.poll(() => donePages).toEqual(['100+30']);
                });

                await withPage(`${server.url}/boards?project=PG`, async (page) => {
                    await page.setViewportSize({ width: 390, height: 844 });
                    const donePages = recordDonePages(page);
                    await expect.poll(() => page.getByTestId('board-compact').count()).toBe(1);
                    // Phone toolbars hide the group menu: group by the saved preference instead.
                    await page.evaluate(() => localStorage.setItem('lotar.boardGroupBy::PG', 'assignee'));
                    await page.reload();
                    await page.locator('.board-tab').filter({ hasText: 'Done' }).click();
                    const lane = page.locator('.board-compact__lane');
                    await expect.poll(() => lane.locator('article.task').count()).toBe(100);
                    const more = page.getByTestId('board-load-more');
                    await expect.poll(() => more.textContent()).toContain('Show 30 more Done');
                    await more.click();
                    await expect.poll(() => lane.locator('article.task').count()).toBe(DONE);
                    await expect.poll(() => more.count()).toBe(0);
                    await expect.poll(() => donePages.slice(-1)).toEqual(['100+30']);
                });
            } finally {
                await server.stop();
            }
        } finally {
            await workspace.dispose();
        }
    });

    it('caps a done status two projects share across both, and loads a failed project once, in full', async ({
        expect,
    }) => {
        const workspace = await SmokeWorkspace.create({ seedFiles: seedWithClosed() });
        try {
            const server = await startLotarServer(workspace);
            try {
                await withPage(`${server.url}/boards`, async (page) => {
                    await page.setViewportSize({ width: 1280, height: 900 });
                    const lists = recordLists(page);
                    const column = (status: string) =>
                        page.locator(`.board.grid > .col.column[data-status="${status}"]`);
                    const count = (status: string) => column(status).locator('.lane-header__count').textContent();
                    // 30 cards show; the rest of the 100 loaded plus the server's uncounted rest wait behind Show more.
                    const more = (status: string) => column(status).getByRole('button', { name: /^Show \d+ more/ });
                    await expect.poll(() => more('Closed').textContent()).toContain(`Show ${CLOSED_ALL - 30} more`);
                    await expect.poll(() => more('Done').textContent()).toContain(`Show ${DONE + CX_DONE - 30} more`);
                    expect(await count('Closed')).toContain(String(CLOSED_ALL));
                    expect(await count('Done')).toContain(String(DONE + CX_DONE));
                    expect(lists.filter(({ status }) => status !== 200)).toEqual([]);
                    // One page of 100 Closed across all projects, not one per project.
                    const closed = lists.filter(({ url }) => url.searchParams.get('status') === 'Closed');
                    expect(closed.map(({ url }) => url.searchParams.get('project'))).toEqual([null]);
                    expect(closed.map(({ url }) => url.searchParams.get('limit'))).toEqual(['100']);
                    expect(await totalRowsFor(lists, 'Closed')).toBe(100);
                    expect(await totalRowsFor(lists, 'Done')).toBe(100);
                    // PG-132's stored Closed, which PG's config no longer lists, stays on the board.
                    await expect.poll(() => column('Closed').getByText('Stored Closed card').count()).toBe(1);

                    // Grouped, Closed shows the newest 100 across projects, then the next 100.
                    await page.getByTestId('board-groupby').selectOption('assignee');
                    const closedCards = () => page.locator('[data-status="Closed"] article.task').count();
                    await expect.poll(closedCards).toBe(100);
                    const next = page.locator('[data-testid="board-load-more"][data-status="Closed"]');
                    await expect.poll(() => next.textContent()).toContain('Show 100 more Closed');
                    lists.length = 0;
                    await next.click();
                    await expect.poll(closedCards).toBe(200);
                    await expect.poll(() => next.textContent()).toContain(`Show ${CLOSED_ALL - 200} more Closed`);
                    const pages = () =>
                        lists.map(({ url }) =>
                            ['project', 'offset', 'limit'].map((key) => url.searchParams.get(key)).join(' '),
                        );
                    await expect.poll(pages).toEqual([' 100 100']);
                });

                // CX's config fails: CX loads once, in full, and Done counts each ticket once.
                await withPage(`${server.url}/boards`, async (page) => {
                    await page.setViewportSize({ width: 1280, height: 900 });
                    const column = (status: string) =>
                        page.locator(`.board.grid > .col.column[data-status="${status}"]`);
                    await page.route(
                        (url) => url.pathname === '/api/config/show' && url.searchParams.get('project') === 'CX',
                        (route) => route.fulfill({ status: 500, contentType: 'application/json', body: '{}' }),
                    );
                    const lists = recordLists(page);
                    await page.goto(`${server.url}/boards`);
                    const fullCx = () =>
                        lists.filter(({ url }) => url.searchParams.get('project') === 'CX').map(({ status }) => status);
                    await expect.poll(fullCx).toEqual([200]);
                    await expect
                        .poll(() => column('Done').locator('.lane-header__count').textContent())
                        .toContain(String(DONE + CX_DONE));
                    await expect
                        .poll(() => column('Closed').locator('.lane-header__count').textContent())
                        .toContain(String(CLOSED_ALL));
                    expect(lists.filter(({ status }) => status !== 200)).toEqual([]);
                    const done = lists.filter(({ url }) => url.searchParams.get('status') === 'Done');
                    expect(done.length).toBeGreaterThan(0);
                    expect(done.every(({ url }) => url.searchParams.get('limit') === '100')).toBe(true);
                    // Every other query leaves CX out.
                    const others = lists.filter(({ url }) => !url.searchParams.get('project'));
                    expect(others.every(({ url }) => url.searchParams.get('query')?.includes('-project=CX'))).toBe(
                        true,
                    );
                    const full = lists.filter(({ url }) => url.searchParams.get('project') === 'CX');
                    expect(
                        full.every(({ url }) => !url.searchParams.has('status') && !url.searchParams.has('query')),
                    ).toBe(true);
                });
            } finally {
                await server.stop();
            }
        } finally {
            await workspace.dispose();
        }
    });
});
