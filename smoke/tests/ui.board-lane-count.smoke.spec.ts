import { expect as playwrightExpect, type Page } from '@playwright/test';
import { describe, it } from 'vitest';
import { stringify } from 'yaml';
import { startLotarServer } from '../helpers/server.js';
import { withPage } from '../helpers/ui.js';
import { SmokeWorkspace } from '../helpers/workspace.js';

const expect = playwrightExpect.configure({ timeout: 15_000 });

// Todo 1; the stacked lane holds InProgress 3 + NeedsReview 2, over its limit of 4.
const TICKETS: Array<[status: string, priority: string]> = [
    ['Todo', 'Low'],
    ['InProgress', 'High'],
    ['InProgress', 'High'],
    ['InProgress', 'Low'],
    ['NeedsReview', 'High'],
    ['NeedsReview', 'Low'],
];

function seed(): Record<string, string> {
    const files: Record<string, string> = {
        '.tasks/config.yml': 'default.project: LAY\ndefault.reporter: Fixture\nauto.set_reporter: false\n',
        '.tasks/LAY/config.yml': stringify({
            project: { name: 'Layout' },
            issue: { states: ['Todo', 'InProgress', 'NeedsReview', 'Done'] },
        }),
    };
    TICKETS.forEach(([status, priority], index) => {
        files[`.tasks/LAY/${index + 1}.yml`] = stringify({
            title: `Card ${index + 1}`,
            status,
            priority,
            type: 'Feature',
            created: '2026-10-01T00:00:00Z',
            modified: '2026-10-01T00:00:00Z',
        });
    });
    return files;
}

const LAYOUT = JSON.stringify({
    version: 2,
    columns: [{ statuses: ['todo'] }, { statuses: ['inprogress', 'needsreview'], wipLimit: 4 }, { statuses: ['done'] }],
    hidden: [],
});

async function openBoard(page: Page, storage: Record<string, string>): Promise<void> {
    await page.evaluate(
        (entries) => {
            for (const [key, value] of Object.entries(entries)) localStorage.setItem(key, value);
        },
        { 'lotar.boardColumns::LAY': LAYOUT, ...storage },
    );
    await page.reload();
}

const rows = (page: Page, part: string) => page.locator(`.lane-breakdown [data-part="${part}"]`);

async function expectStatuses(page: Page): Promise<void> {
    await expect(rows(page, 'status')).toHaveText([/^InProgress\s*3$/, /^NeedsReview\s*2$/]);
    await expect(rows(page, 'total')).toHaveText(/^Total\s*5$/);
    await expect(rows(page, 'limit')).toHaveText(/^WIP limit \(exceeded\)\s*4$/);
}

async function expectInsideWindow(page: Page): Promise<void> {
    const box = (await page.getByRole('tooltip').boundingBox())!;
    const { width, height } = page.viewportSize()!;
    expect(box.x).toBeGreaterThanOrEqual(8);
    expect(box.y).toBeGreaterThanOrEqual(8);
    expect(box.x + box.width).toBeLessThanOrEqual(width - 8);
    expect(box.y + box.height).toBeLessThanOrEqual(height - 8);
}

describe.concurrent("UI board: a stacked lane's count (DEV-1606)", () => {
    it('shows the count per status on hover and focus, flat and in swimlanes, wide and narrow', async () => {
        const workspace = await SmokeWorkspace.create({ name: 'ui-board-lane-count-', seedFiles: seed() });
        try {
            const server = await startLotarServer(workspace);
            try {
                await withPage(`${server.url}/boards?project=LAY`, async (page) => {
                    await page.setViewportSize({ width: 1280, height: 800 });
                    await openBoard(page, {});
                    const count = page.locator('.lane-header--stacked .lane-header__count');
                    const card = page.getByRole('tooltip');
                    await expect(count).toHaveText('5 / 4');
                    // A lane with one status has nothing to break down.
                    await expect(page.locator('.lane-header .lane-count button')).toHaveCount(1);

                    await count.hover();
                    await expectStatuses(page);
                    await expect(rows(page, 'swimlane')).toHaveCount(0);
                    await expectInsideWindow(page);
                    await page.mouse.move(5, 5);
                    await expect(card).toHaveCount(0);

                    await count.getByRole('button').focus();
                    await expectStatuses(page);
                    await page.keyboard.press('Escape');
                    await expect(card).toHaveCount(0);

                    await page.getByTestId('board-groupby').selectOption('priority');
                    await expect(page.locator('.board-col-header')).toHaveCount(3);
                    await count.hover();
                    await expectStatuses(page);
                    await expect(rows(page, 'swimlane')).toHaveText([/^High\s*3$/, /^Low\s*2$/]);

                    // On a phone: the desktop board (Classic), then the one-column board.
                    await page.setViewportSize({ width: 390, height: 844 });
                    await openBoard(page, { 'lotar.preferences.layout.narrow': 'classic' });
                    await count.hover();
                    await expectStatuses(page);
                    await expectInsideWindow(page);

                    await openBoard(page, { 'lotar.preferences.layout.narrow': 'compact' });
                    await page.getByRole('tab', { name: /InProgress/ }).click();
                    await page
                        .locator('.board-compact__head')
                        .getByRole('button', { name: /count per status/ })
                        .click();
                    await expectStatuses(page);
                    await expectInsideWindow(page);
                });
            } finally {
                await server.stop();
            }
        } finally {
            await workspace.dispose();
        }
    });
});
