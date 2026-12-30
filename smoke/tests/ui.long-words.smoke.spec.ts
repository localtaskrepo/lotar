import { expect as playwrightExpect, type Locator } from '@playwright/test';
import { describe, it } from 'vitest';
import { startLotarServer } from '../helpers/server.js';
import { withPage } from '../helpers/ui.js';
import { SmokeWorkspace } from '../helpers/workspace.js';

const expect = playwrightExpect.configure({ timeout: 15_000 });

const LONG_WORD = 'checks_on_ci_land_the_commit_they_passed_on_and_local_ones_still_run';
const LONG_URL = `https://example.com/${'long-path-segment/'.repeat(8)}end`;
const TITLE = `Flaky test: ${LONG_WORD} hits its 60 s wait`;
const TEXT = [`The test ${LONG_WORD} fails.`, `Run \`cargo nextest run ${LONG_WORD}\`.`, LONG_URL].join('\n\n');
// A table keeps its words whole and scrolls sideways instead.
const TABLE = [
    '| Component | Responsibility | Configuration | Documentation |',
    '| --- | --- | --- | --- |',
    `| Synchronization | Reconnecting | Environment | ${LONG_WORD} |`,
].join('\n');

/** How far the text of `inner` runs past the right edge of `box`, in px (0 when it fits). */
async function overflow(inner: Locator, box: Locator): Promise<number> {
    const limit = await box.evaluate((element) => element.getBoundingClientRect().right);
    return inner.evaluate((element, right) => {
        const range = document.createRange();
        range.selectNodeContents(element);
        const end = Math.max(...[...range.getClientRects()].map((rect) => rect.right));
        return Math.max(0, Math.round(end - right));
    }, limit);
}

/** How far the end of the text of `inner` lies below the bottom edge of `box`, in px (0 when it shows). */
async function hiddenBelow(inner: Locator, box: Locator): Promise<number> {
    const limit = await box.evaluate((element) => element.getBoundingClientRect().bottom);
    return inner.evaluate((element, bottom) => {
        const range = document.createRange();
        range.selectNodeContents(element);
        return Math.max(0, Math.round(range.getBoundingClientRect().bottom - bottom));
    }, limit);
}

/** How many lines the text of `element` takes. */
function lineCount(element: Locator): Promise<number> {
    return element.evaluate((node) => {
        const range = document.createRange();
        range.selectNodeContents(node);
        return new Set([...range.getClientRects()].map((rect) => Math.round(rect.top))).size;
    });
}

describe('UI long words without spaces (DEV-2439)', () => {
    it('wraps them in the task panel and the calendar hover card, and keeps table words whole', async () => {
        const workspace = await SmokeWorkspace.create();
        try {
            const task = await workspace.addTask(TITLE, {
                args: ['--due=today', `--description=${TEXT}\n\n${TABLE}`],
            });
            await workspace.runLotar(['comment', task.id, '-m', TEXT]);
            const server = await startLotarServer(workspace);
            try {
                await withPage(`${server.url}/task/${task.id}`, async (page) => {
                    const panel = page.locator('.task-panel');
                    const heading = panel.locator('.task-panel__title h2');
                    const actions = panel.locator('.task-panel__header-actions');
                    const texts = panel.locator('.markdown-content', { hasText: LONG_WORD });
                    for (const width of [390, 768, 1440]) {
                        await page.setViewportSize({ width, height: 900 });
                        await expect(heading).toHaveText(TITLE);
                        // The description and the comment.
                        await expect(texts).toHaveCount(2);
                        await expect
                            .poll(() => overflow(heading, panel.locator('.task-panel__title')), `title at ${width} px`)
                            .toBe(0);
                        const title = (await heading.boundingBox())!;
                        const buttons = (await actions.boundingBox())!;
                        expect(
                            title.x + title.width <= buttons.x || title.y + title.height <= buttons.y,
                            `title clear of the buttons at ${width} px`,
                        ).toBe(true);
                        for (const text of await texts.all()) {
                            for (const paragraph of await text.locator('p').all()) {
                                expect(await overflow(paragraph, text), `text at ${width} px`).toBe(0);
                            }
                        }
                        for (const cell of await texts.locator('th, td').all()) {
                            expect(await lineCount(cell), `table cell at ${width} px`).toBe(1);
                        }
                    }

                    await page.goto(`${server.url}/calendar`);
                    await page.locator('.task-inline', { hasText: task.id }).hover();
                    const card = page.locator('.task-hover-card.is-open');
                    await expect(card).toBeVisible();
                    await expect(card.locator('.task-hover-card__title')).toHaveText(TITLE);
                    expect(await overflow(card.locator('.task-hover-card__title'), card)).toBe(0);
                });
            } finally {
                await server.stop();
            }
        } finally {
            await workspace.dispose();
        }
    });

    it('keeps a title of many lines, the panel body and the buttons reachable on a short screen', async () => {
        const workspace = await SmokeWorkspace.create();
        try {
            const title = `Check https://example.com/files/${'AbcD1234'.repeat(96)}`;
            const task = await workspace.addTask(title, { args: ['--due=today'] });
            const server = await startLotarServer(workspace);
            try {
                await withPage(
                    `${server.url}/task/${task.id}`,
                    async (page) => {
                        const heading = page.locator('.task-panel__title h2');
                        for (const [width, height] of [
                            [768, 390],
                            [390, 844],
                        ] as const) {
                            const size = `${width}x${height}`;
                            await page.setViewportSize({ width, height });
                            await expect(heading).toHaveText(title);
                            await expect
                                .poll(async () => (await page.locator('.task-panel__body').boundingBox())?.y, size)
                                .toBeLessThan(height * 0.6);
                            await expect(page.getByRole('button', { name: 'Close panel' })).toBeInViewport({
                                ratio: 1,
                            });
                            await heading.hover();
                            await page.mouse.wheel(0, 5000);
                            await expect.poll(() => hiddenBelow(heading, heading), size).toBe(0);
                        }

                        await page.setViewportSize({ width: 768, height: 390 });
                        await page.goto(`${server.url}/calendar`);
                        await page.locator('.task-inline', { hasText: task.id }).hover();
                        const card = page.locator('.task-hover-card.is-open');
                        await expect(card).toBeVisible();
                        await expect.poll(async () => (await card.boundingBox())?.y).toBe(8);
                        // The pointer can move onto a card that is cut off, to scroll it.
                        await card.hover();
                        await page.mouse.wheel(0, 5000);
                        await expect.poll(() => hiddenBelow(card.locator('.task-hover-card__title'), card)).toBe(0);
                        // A click on it opens the task, as on the entry it may cover.
                        await card.click();
                        const close = page.getByRole('button', { name: 'Close panel' });
                        // The card is gone and the panel takes the input: a click fails on a covered button.
                        await expect(heading).toHaveText(title);
                        await expect(card).toHaveCount(0);
                        await close.click();
                        await expect(heading).toHaveCount(0);

                        // On a phone the card covers its entry: a tap opens the task, not the card over it.
                        await page.setViewportSize({ width: 390, height: 844 });
                        const entry = page.locator('.task-inline', { hasText: task.id });
                        await entry.tap();
                        await expect(heading).toHaveText(title);
                        await expect(card).toHaveCount(0);
                        await close.tap();
                        await expect(heading).toHaveCount(0);

                        // The same with the keyboard while the pointer holds the card open.
                        await page.setViewportSize({ width: 768, height: 390 });
                        await page.mouse.move(0, 0);
                        await entry.hover();
                        await expect(card).toBeVisible();
                        await page.locator('.task-item', { hasText: task.id }).press('Enter');
                        await expect(heading).toHaveText(title);
                        await expect(card).toHaveCount(0);
                        await close.click();
                        await expect(heading).toHaveCount(0);
                    },
                    { context: { hasTouch: true } },
                );
            } finally {
                await server.stop();
            }
        } finally {
            await workspace.dispose();
        }
    });
});
