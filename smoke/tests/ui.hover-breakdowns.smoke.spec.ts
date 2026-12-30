import { expect as playwrightExpect, type Locator, type Page } from '@playwright/test';
import { describe, it } from 'vitest';
import { stringify } from 'yaml';
import { startLotarServer } from '../helpers/server.js';
import { withPage } from '../helpers/ui.js';
import { SmokeWorkspace } from '../helpers/workspace.js';

const expect = playwrightExpect.configure({ timeout: 15_000 });

// Ticket 1 blocks the other five and is the parent of 2 and 3.
const TICKETS: Array<[status: string, priority: string]> = [
    ['Todo', 'High'],
    ['Todo', 'High'],
    ['Done', 'High'],
    ['Doing', 'High'],
    ['Todo', 'Low'],
    ['Doing', 'Low'],
];

function seed(): Record<string, string> {
    const files: Record<string, string> = {
        '.tasks/config.yml': 'default.project: HOV\ndefault.reporter: Fixture\nauto.set_reporter: false\n',
        '.tasks/HOV/config.yml': stringify({
            project: { name: 'Hover' },
            issue: { states: ['Todo', 'Doing', 'Done'], done_states: ['Done'], priorities: ['Low', 'High'] },
        }),
        '.tasks/@sprints/1.yml': stringify({
            created: '2026-10-01T00:00:00Z',
            plan: { label: 'Sprint One', capacity: { points: 4 } },
            tasks: ['HOV-1', 'HOV-2', 'HOV-3', 'HOV-4'],
        }),
    };
    TICKETS.forEach(([status, priority], index) => {
        const relationships =
            index === 0
                ? { blocks: ['HOV-2', 'HOV-3', 'HOV-4', 'HOV-5', 'HOV-6'] }
                : index < 3
                  ? { parent: 'HOV-1' }
                  : undefined;
        files[`.tasks/HOV/${index + 1}.yml`] = stringify({
            title: `Card ${index + 1}`,
            status,
            priority,
            type: 'Feature',
            effort: '1pt',
            ...(relationships ? { relationships } : {}),
            created: '2026-10-01T00:00:00Z',
            modified: '2026-10-01T00:00:00Z',
        });
    });
    return files;
}

const card = (page: Page) => page.getByRole('tooltip');
const parts = (page: Page) => card(page).locator('[data-part]');

/** Opens the card by hover, then by keyboard focus, and closes it both ways. */
async function expectParts(page: Page, count: Locator, expected: RegExp[]): Promise<void> {
    await count.hover();
    await expect(parts(page)).toHaveText(expected);
    const box = (await card(page).boundingBox())!;
    expect(box.x).toBeGreaterThanOrEqual(8);
    expect(box.x + box.width).toBeLessThanOrEqual(page.viewportSize()!.width - 8);
    await page.mouse.move(1, 1);
    await expect(card(page)).toHaveCount(0);
    await count.focus();
    await expect(parts(page)).toHaveText(expected);
    await page.keyboard.press('Escape');
    await expect(card(page)).toHaveCount(0);
    await count.blur();
}

describe.concurrent('UI hover cards for totals (DEV-1609)', () => {
    it('explains the counts of the board, sprints and insights without a request', async () => {
        const workspace = await SmokeWorkspace.create({ name: 'ui-hover-breakdowns-', seedFiles: seed() });
        try {
            const server = await startLotarServer(workspace);
            try {
                await withPage(
                    `${server.url}/boards?project=HOV`,
                    async (page) => {
                        await page.setViewportSize({ width: 1280, height: 900 });
                        await page.evaluate(() => {
                            localStorage.setItem('lotar.boardGroupBy::HOV', 'priority');
                            localStorage.setItem('lotar.boardFields.columns::HOV', '["id","title","relationships"]');
                        });
                        await page.reload();
                        const lane = page.getByRole('button', { name: 'High: 4 tickets, count per status' });
                        await expect(lane).toBeVisible();
                        await page.waitForLoadState('networkidle');
                        const requests: string[] = [];
                        page.on('request', (request) => requests.push(request.url()));

                        await expectParts(page, lane, [/^Todo\s*2$/, /^Doing\s*1$/, /^Done\s*1$/, /^Total\s*4$/]);
                        await lane.click();
                        await expect(page.locator('.swimlane-toggle[aria-expanded="false"]')).toHaveCount(0);
                        await page.keyboard.press('Escape');

                        const more = page.getByRole('button', { name: /^HOV-1 Blocks: \+2 more$/ });
                        await more.click();
                        await expect(card(page).locator('li')).toHaveCount(5);
                        await expect(card(page).locator('li').last()).toHaveText(/HOV-6\s*Card 6\s*Doing/);
                        await expect(page).toHaveURL(/\/boards\?project=HOV$/);
                        await page.keyboard.press('Escape');
                        const children = page.getByRole('button', { name: 'HOV-1: 1 of 2 children done' });
                        await expectParts(page, children, [/^Todo\s*1$/, /^Done\s*1$/, /^Total\s*2$/]);
                        expect(requests).toEqual([]);

                        await page.goto(`${server.url}/sprints?project=HOV`);
                        const sprint = page.getByRole('button', { name: '4 tasks in Sprint One, count per status' });
                        await expectParts(page, sprint, [/^Todo\s*2$/, /^Doing\s*1$/, /^Done\s*1$/, /^Total\s*4$/]);

                        await page.goto(`${server.url}/insights?project=HOV`);
                        const open = page.locator('button.stat-tile').filter({ hasText: /^\s*Open/ });
                        await expectParts(page, open, [/^Todo\s*3$/, /^Doing\s*2$/, /^Total\s*5$/]);

                        await page.setViewportSize({ width: 390, height: 844 });
                        await expectParts(page, open, [/^Todo\s*3$/, /^Doing\s*2$/, /^Total\s*5$/]);
                        expect(await page.evaluate(() => document.scrollingElement!.scrollWidth)).toBe(390);
                    },
                    { ownEventStream: true },
                );
            } finally {
                await server.stop();
            }
        } finally {
            await workspace.dispose();
        }
    });

    it('counts spellings of a status that differ in letter case as one (DEV-2377)', async () => {
        const times = { created: '2026-10-01T00:00:00Z', modified: '2026-10-01T00:00:00Z' };
        const statuses = ['Todo', 'inprogress', 'inprogress', 'InProgress', 'Todo', 'inprogress', 'Todo'];
        const seedFiles: Record<string, string> = {
            '.tasks/config.yml': 'default.project: SPL\ndefault.reporter: Fixture\nauto.set_reporter: false\n',
            '.tasks/SPL/config.yml': stringify({
                project: { name: 'Spelling' },
                issue: { states: ['Todo', 'InProgress', 'Done'], done_states: ['Done'] },
            }),
            '.tasks/@sprints/1.yml': stringify({
                created: times.created,
                plan: { label: 'Sprint One' },
                tasks: ['SPL-2', 'SPL-3', 'SPL-4', 'SPL-5'],
            }),
            '.tasks/@releases/1.yml': 'version: 1.0.0\n',
        };
        // SPL-1 is the parent of 2 to 5, which the sprint and the release hold; the others are the backlog.
        statuses.forEach((status, index) => {
            const child = index > 0 && index < 5 ? { relationships: { parent: 'SPL-1' }, releases: [1] } : {};
            seedFiles[`.tasks/SPL/${index + 1}.yml`] = stringify({
                title: `Card ${index + 1}`,
                status,
                priority: 'Medium',
                type: 'Feature',
                ...child,
                ...times,
            });
        });
        const workspace = await SmokeWorkspace.create({ name: 'ui-hover-spelling-', seedFiles });
        try {
            const server = await startLotarServer(workspace);
            try {
                const releaseCount = /4 open · 0 done, count per status$/;
                // Opened first, the releases page has no project's config yet and asks for none to name the rows.
                await withPage('about:blank', async (page) => {
                    const requests: string[] = [];
                    page.on('request', (request) => requests.push(new URL(request.url()).pathname));
                    await page.goto(`${server.url}/releases?project=SPL`);
                    const count = page.getByRole('button', { name: releaseCount });
                    await expectParts(page, count, [/^InProgress\s*3$/, /^Todo\s*1$/, /^Total\s*4$/]);
                    expect(requests).toContain('/api/releases/get');
                    expect(requests).not.toContain('/api/config/show');
                });
                await withPage(`${server.url}/?project=SPL`, async (page) => {
                    const merged = [/^InProgress\s*3$/, /^Todo\s*1$/, /^Total\s*4$/];
                    const button = (name: string | RegExp) => page.getByRole('button', { name });
                    await expect(button('SPL-1: 0 of 4 children done')).toHaveText('0/4');
                    await expectParts(page, button('SPL-1: 0 of 4 children done'), merged);
                    await page.goto(`${server.url}/boards?project=SPL`);
                    await expectParts(page, button('SPL-1: 0 of 4 children done'), merged);
                    await page.goto(`${server.url}/sprints?project=SPL`);
                    await expectParts(page, button('4 tasks in Sprint One, count per status'), merged);
                    const backlog = [/^Todo\s*2$/, /^InProgress\s*1$/, /^Total\s*3$/];
                    await expectParts(page, button(/^Backlog: .*count per status$/), backlog);
                });
            } finally {
                await server.stop();
            }
        } finally {
            await workspace.dispose();
        }
    });
});
