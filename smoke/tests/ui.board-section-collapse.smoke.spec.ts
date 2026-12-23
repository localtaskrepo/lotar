import { expect as playwrightExpect, type Page } from '@playwright/test';
import { describe, it } from 'vitest';
import { parse, stringify } from 'yaml';
import { startLotarServer } from '../helpers/server.js';
import { withPage } from '../helpers/ui.js';
import { SmokeWorkspace } from '../helpers/workspace.js';

const expect = playwrightExpect.configure({ timeout: 15_000 });

const TICKETS: Array<[status: string, priority: string]> = [
    ['Todo', 'High'],
    ['Todo', 'Low'],
    ['InProgress', 'High'],
    ['InProgress', 'Low'],
    ['NeedsReview', 'High'],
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
    columns: [{ statuses: ['todo'] }, { statuses: ['inprogress', 'needsreview'] }, { statuses: ['done'] }],
    hidden: [],
});

const card = (page: Page, number: number) => page.locator('article.task', { hasText: `Card ${number}` });
const toggle = (page: Page, name: string) => page.getByRole('button', { name, exact: true });

describe.concurrent('UI board: status sections of a stacked lane collapse (DEV-1607)', () => {
    it('collapses by click and Enter, survives a reload and takes drops, flat, in swimlanes and on a phone', async () => {
        const workspace = await SmokeWorkspace.create({ name: 'ui-board-section-collapse-', seedFiles: seed() });
        const statusOf = async (id: string) => parse(await workspace.readTaskYaml(id)).status;
        try {
            const server = await startLotarServer(workspace);
            try {
                await withPage(`${server.url}/boards?project=LAY`, async (page) => {
                    await page.setViewportSize({ width: 1280, height: 800 });
                    await page.evaluate((layout) => localStorage.setItem('lotar.boardColumns::LAY', layout), LAYOUT);
                    await page.reload();

                    // Flat: click folds the section to its label and count, Enter opens it.
                    const flat = toggle(page, 'InProgress section');
                    const section = page.locator('.column-section--stacked[data-status="InProgress"]');
                    await expect(card(page, 3)).toBeVisible();
                    await flat.click();
                    await expect(flat).toHaveAttribute('aria-expanded', 'false');
                    await expect(section.locator('article.task')).toHaveCount(0);
                    await expect(section.locator('.column-section__count')).toHaveText('2');
                    await expect(card(page, 5)).toBeVisible();
                    await flat.press('Enter');
                    await expect(card(page, 3)).toBeVisible();
                    await flat.press('Enter');
                    await expect(flat).toHaveAttribute('aria-expanded', 'false');

                    await page.reload();
                    await expect(card(page, 5)).toBeVisible();
                    await expect(flat).toHaveAttribute('aria-expanded', 'false');
                    await expect(card(page, 3)).toHaveCount(0);

                    // A real drag onto the collapsed header moves the ticket there.
                    await card(page, 1).dragTo(flat);
                    await expect(section.locator('.column-section__count')).toHaveText('3');
                    await expect.poll(() => statusOf('LAY-1')).toBe('InProgress');
                    await expect(card(page, 1)).toHaveCount(0);

                    // Swimlanes: saved apart from the flat board; a status folds in each of them.
                    await page.getByTestId('board-groupby').selectOption('priority');
                    const high = toggle(page, 'InProgress in High');
                    const low = toggle(page, 'InProgress in Low');
                    await expect(card(page, 4)).toBeVisible();
                    await expect(high).toHaveAttribute('aria-expanded', 'true');
                    await low.press('Enter');
                    await expect(high).toHaveAttribute('aria-expanded', 'false');
                    await expect(low).toHaveAttribute('aria-expanded', 'false');
                    await page.reload();
                    await expect(card(page, 2)).toBeVisible();
                    await expect(low).toHaveAttribute('aria-expanded', 'false');
                    await expect(card(page, 4)).toHaveCount(0);
                    await card(page, 2).dragTo(low);
                    await expect.poll(() => statusOf('LAY-2')).toBe('InProgress');
                    // The card leaves its old cell with an animation.
                    await expect(card(page, 2)).toHaveCount(0);
                    await high.click();
                    await expect(card(page, 2)).toBeVisible();

                    // The phone board has the same toggles.
                    await page.setViewportSize({ width: 390, height: 844 });
                    await page.getByRole('tab', { name: /InProgress/ }).click();
                    await expect(card(page, 2)).toBeVisible();
                    await toggle(page, 'InProgress in High').click();
                    await expect(card(page, 2)).toHaveCount(0);
                    await expect(card(page, 5)).toBeVisible();
                });
            } finally {
                await server.stop();
            }
        } finally {
            await workspace.dispose();
        }
    });
});
