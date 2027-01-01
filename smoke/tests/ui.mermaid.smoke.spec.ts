import type { Locator } from '@playwright/test';
import { describe, it } from 'vitest';
import { startLotarServer } from '../helpers/server.js';
import { withBrowser, withPage } from '../helpers/ui.js';
import { SmokeWorkspace } from '../helpers/workspace.js';

const FLOWCHART = [
    '```mermaid',
    'flowchart LR',
    '  fix[Fix agent] --> review{Review}',
    '  review -- pass --> merge[Merge]',
    '```',
].join('\n');
const CRITICAL_GANTT = [
    '```mermaid',
    'gantt',
    '  dateFormat YYYY-MM-DD',
    '  Release :crit, b, 2027-01-06, 5d',
    '```',
].join('\n');
const gantt = (bars: number) =>
    [
        '```mermaid',
        'gantt',
        '  dateFormat YYYY-MM-DD',
        ...Array.from({ length: bars }, (_, n) => `  Example step ${n + 1} :s${n}, 2027-01-${10 + n * 2}, 4d`),
        '```',
    ].join('\n');
const INVALID = ['```mermaid', 'flowchart LR', '  A -->', '```'].join('\n');

/** The contrast of a gantt label with the bar drawn under its middle. Runs in the page. */
function labelContrast(diagram: Element, label: string): number {
    const text = [...diagram.querySelectorAll('text')].find((element) => element.textContent.trim() === label);
    if (!text) throw new Error(`No label ${label}`);
    const box = text.getBoundingClientRect();
    const x = box.x + box.width / 2;
    const y = box.y + box.height / 2;
    const bar = [...diagram.querySelectorAll('rect')]
        .filter((rect) => {
            const r = rect.getBoundingClientRect();
            return r.left <= x && x <= r.right && r.top <= y && y <= r.bottom;
        })
        .at(-1);
    if (!bar) throw new Error(`No bar under ${label}`);
    const luminance = (color: string) => {
        const channels = color.match(/^rgb\((\d+), (\d+), (\d+)\)$/)?.slice(1);
        if (!channels) throw new Error(`Not an opaque color: ${color}`);
        const [r, g, b] = channels.map((value) => {
            const c = Number(value) / 255;
            return c <= 0.04045 ? c / 12.92 : ((c + 0.055) / 1.055) ** 2.4;
        });
        return 0.2126 * r! + 0.7152 * g! + 0.0722 * b!;
    };
    const fills = [text, bar].map((element) => luminance(getComputedStyle(element).fill));
    return (Math.max(...fills) + 0.05) / (Math.min(...fills) + 0.05);
}

/** The heights of a gantt's texts and the gaps between its dates, in px. Runs in the page. */
function ganttText(diagram: Element): { heights: number[]; gaps: number[] } {
    const boxes = (selector: string) =>
        [...diagram.querySelectorAll(selector)].map((text) => text.getBoundingClientRect());
    const dates = boxes('.tick text');
    return {
        heights: boxes('svg text').map((box) => box.height),
        gaps: dates.slice(1).map((box, n) => box.left - dates[n]!.right),
    };
}

// DEV-952: ```mermaid blocks in the description and in comments render as
// diagrams, in light and dark, at phone width; a block Mermaid can't read
// stays code with its error.
describe.concurrent('UI Mermaid diagrams', () => {
    for (const colorScheme of ['light', 'dark'] as const) {
        it(`draws diagrams in the ${colorScheme} theme`, async ({ expect }) => {
            const workspace = await SmokeWorkspace.create();
            try {
                const created = await workspace.addTask('Diagram task', {
                    args: ['--description', `How a fix ends:\n\n${FLOWCHART}`],
                });
                await workspace.runLotar(['comment', created.id, `The flow:\n\n${FLOWCHART}\n\nBroken:\n\n${INVALID}`]);
                const server = await startLotarServer(workspace);
                try {
                    await withPage(
                        `${server.url}/task/${created.id}`,
                        async (page) => {
                            await page.setViewportSize({ width: 390, height: 900 });
                            const description = page.getByRole('button', { name: 'Edit description' });
                            const diagram = description.getByTestId('markdown-mermaid');
                            await expect.poll(() => diagram.count()).toBe(1);
                            expect(await diagram.locator('svg').textContent()).toContain('Fix agent');

                            await page.getByRole('tab', { name: 'Comments', exact: true }).click();
                            const comment = page.locator('.task-panel__comment');
                            await expect.poll(() => comment.getByTestId('markdown-mermaid').count()).toBe(1);
                            const svg = comment.getByTestId('markdown-mermaid').locator('svg');
                            expect(await svg.textContent()).toContain('Merge');
                            const box = await svg.boundingBox();
                            expect(box?.width).toBeLessThanOrEqual(390);

                            const error = comment.getByTestId('markdown-mermaid-error');
                            await expect.poll(() => error.textContent()).toMatch(/^Diagram not drawn: /);
                            expect(await comment.locator('pre > code.language-mermaid').textContent()).toContain(
                                'A -->',
                            );
                        },
                        { context: { colorScheme } },
                    );
                } finally {
                    await server.stop();
                }
            } finally {
                await workspace.dispose();
            }
        });
    }

    for (const colorScheme of ['light', 'dark'] as const) {
        it(`draws a critical gantt bar's label at 4.5:1 or more in the ${colorScheme} theme (DEV-2567)`, async ({
            expect,
        }) => {
            const workspace = await SmokeWorkspace.create();
            try {
                const created = await workspace.addTask('Gantt task', { args: ['--description', CRITICAL_GANTT] });
                await workspace.runLotar(['comment', created.id, CRITICAL_GANTT]);
                const server = await startLotarServer(workspace);
                try {
                    await withPage(
                        `${server.url}/task/${created.id}`,
                        async (page) => {
                            const contrast = async (root: Locator) => {
                                const diagram = root.getByTestId('markdown-mermaid');
                                await expect.poll(() => diagram.count()).toBe(1);
                                return diagram.evaluate(labelContrast, 'Release');
                            };
                            expect(
                                await contrast(page.getByRole('button', { name: 'Edit description' })),
                            ).toBeGreaterThanOrEqual(4.5);
                            await page.getByRole('tab', { name: 'Comments', exact: true }).click();
                            expect(await contrast(page.locator('.task-panel__comment'))).toBeGreaterThanOrEqual(4.5);
                        },
                        { context: { colorScheme } },
                    );
                } finally {
                    await server.stop();
                }
            } finally {
                await workspace.dispose();
            }
        });
    }

    // DEV-2570: a gantt shrunk to the panel's width had text 4-5 px high.
    for (const width of [1440, 390]) {
        it(`draws gantt labels and dates at a readable size at ${width} px`, async ({ expect }) => {
            const workspace = await SmokeWorkspace.create();
            try {
                const created = await workspace.addTask('Gantt task', {
                    args: ['--description', `${gantt(1)}\n\n${gantt(10)}`],
                });
                const server = await startLotarServer(workspace);
                try {
                    await withPage(
                        `${server.url}/task/${created.id}`,
                        async (page) => {
                            const diagrams = page
                                .getByRole('button', { name: 'Edit description' })
                                .getByTestId('markdown-mermaid');
                            await expect.poll(() => diagrams.count()).toBe(2);
                            for (const diagram of await diagrams.all()) {
                                const { heights, gaps } = await diagram.evaluate(ganttText);
                                expect(Math.min(...heights)).toBeGreaterThanOrEqual(10);
                                expect(gaps.length).toBeGreaterThan(1);
                                expect(Math.min(...gaps)).toBeGreaterThan(0);
                            }
                            expect(await page.evaluate(() => document.scrollingElement!.scrollWidth)).toBe(width);
                        },
                        { context: { viewport: { width, height: 900 } } },
                    );
                } finally {
                    await server.stop();
                }
            } finally {
                await workspace.dispose();
            }
        });
    }

    // DEV-2573: a gantt kept the width it was first drawn at. 1441 and 1919 px give the boxes other widths, which may
    // be fractions of a pixel.
    for (const width of [1440, 1441, 1919, 1920]) {
        it(`fits gantts to the panel when it opens and switches to the large view at ${width} px`, async ({
            expect,
        }) => {
            const workspace = await SmokeWorkspace.create();
            try {
                const created = await workspace.addTask('Gantt task', { args: ['--description', gantt(1)] });
                await workspace.runLotar(['comment', created.id, gantt(10)]);
                const server = await startLotarServer(workspace);
                try {
                    await withPage(
                        `${server.url}/task/${created.id}`,
                        async (page) => {
                            await page.getByRole('tab', { name: 'Comments', exact: true }).click();
                            const diagrams = page.locator('.task-panel').getByTestId('markdown-mermaid');
                            await expect.poll(() => diagrams.count()).toBe(2);
                            /** Waits until each gantt fills its box without scrolling; returns the boxes' widths. */
                            const fitted = async () => {
                                const sizes = () =>
                                    diagrams.evaluateAll((boxes) =>
                                        boxes.map((box) => ({
                                            box: box.getBoundingClientRect().width,
                                            unused:
                                                box.getBoundingClientRect().width -
                                                box.querySelector('svg')!.getBoundingClientRect().width,
                                            scrolls: box.scrollWidth > box.clientWidth,
                                        })),
                                    );
                                await expect
                                    .poll(async () =>
                                        (await sizes()).map(
                                            ({ unused, scrolls }) => !scrolls && unused >= 0 && unused < 1,
                                        ),
                                    )
                                    .toEqual([true, true]);
                                for (const diagram of await diagrams.all()) {
                                    const { heights, gaps } = await diagram.evaluate(ganttText);
                                    expect(Math.min(...heights)).toBeGreaterThanOrEqual(10);
                                    expect(gaps.length).toBeGreaterThan(1);
                                    expect(Math.min(...gaps)).toBeGreaterThan(0);
                                }
                                return (await sizes()).map(({ box }) => box);
                            };
                            const side = await fitted();
                            await page.getByRole('button', { name: 'Switch to large view' }).click();
                            // The box has its new width at once, the gantt a moment later.
                            await expect
                                .poll(() => diagrams.first().evaluate((box) => box.clientWidth))
                                .toBeGreaterThan(side[0]! + 100);
                            await fitted();
                            await page.getByRole('button', { name: 'Switch to side panel' }).click();
                            await expect
                                .poll(() => diagrams.first().evaluate((box) => box.clientWidth))
                                .toBeLessThan(side[0]! + 10);
                            expect(await fitted()).toEqual(side);
                        },
                        { context: { viewport: { width, height: 900 } } },
                    );
                } finally {
                    await server.stop();
                }
            } finally {
                await workspace.dispose();
            }
        });
    }

    // Mermaid's core, and the flowchart code Mermaid itself loads while parsing.
    for (const [name, chunk] of [
        ['Mermaid', /\/assets\/npm-mermaid-[^/]*\.js$/],
        ['the flowchart', /\/assets\/npm-diagram-flowchart-[^/]*\.js$/],
    ] as const) {
        it(`shows a failed download of ${name} in place and draws on Try again`, async ({ expect }) => {
            const workspace = await SmokeWorkspace.create();
            try {
                const created = await workspace.addTask('Diagram task', {
                    args: ['--description', `How a fix ends:\n\n${FLOWCHART}`],
                });
                const server = await startLotarServer(workspace);
                try {
                    await withBrowser({}, async (context) => {
                        let failures = 1;
                        await context.route(chunk, async (route) => {
                            if (failures > 0) {
                                failures -= 1;
                                await route.abort();
                            } else {
                                await route.continue();
                            }
                        });
                        const page = await context.newPage();
                        let loads = 0;
                        page.on('load', () => {
                            loads += 1;
                        });
                        await page.goto(`${server.url}/task/${created.id}`);

                        const description = page.locator('.task-panel__description');
                        const error = description.getByTestId('markdown-mermaid-load-error');
                        await expect.poll(() => error.textContent()).toMatch(/Diagrams didn't load: \S/);
                        expect(await description.locator('pre > code.language-mermaid').textContent()).toContain(
                            'Fix agent',
                        );
                        // No reload, which would lose a draft.
                        expect(loads).toBe(1);

                        await error.getByRole('button', { name: 'Try again' }).click();
                        const diagram = description.getByTestId('markdown-mermaid');
                        await expect.poll(() => diagram.count()).toBe(1);
                        expect(await error.count()).toBe(0);
                        // The press stayed with Try again, not editing the description.
                        expect(await page.getByRole('button', { name: 'Edit description' }).count()).toBe(1);
                        await page.close();
                    });
                } finally {
                    await server.stop();
                }
            } finally {
                await workspace.dispose();
            }
        });
    }

    it('still reloads a stale page chunk while Mermaid loads', async ({ expect }) => {
        const workspace = await SmokeWorkspace.create();
        try {
            const created = await workspace.addTask('Diagram task', {
                args: ['--description', `How a fix ends:\n\n${FLOWCHART}`],
            });
            const server = await startLotarServer(workspace);
            try {
                await withBrowser({}, async (context) => {
                    let held = false;
                    let release = () => {};
                    const released = new Promise<void>((resolve) => {
                        release = resolve;
                    });
                    await context.route(/\/assets\/npm-mermaid-[^/]*\.js$/, async (route) => {
                        held = true;
                        await released;
                        await route.continue();
                    });
                    // The tab's Preferences chunk is gone, as after an upgrade.
                    await context.route(/\/assets\/Preferences-[^/]*\.js$/, (route) => route.abort());
                    const page = await context.newPage();
                    await page.goto(`${server.url}/task/${created.id}`);
                    await expect.poll(() => held).toBe(true);

                    await page.getByRole('button', { name: 'Close panel' }).click();
                    await page.evaluate(() => {
                        (window as { staleTab?: boolean }).staleTab = true;
                    });
                    await page.getByRole('navigation').getByRole('link', { name: 'Preferences', exact: true }).click();
                    // A reload clears what this page set.
                    await expect
                        .poll(() => page.evaluate(() => (window as { staleTab?: boolean }).staleTab))
                        .toBeUndefined();
                    release();
                    await page.close();
                });
            } finally {
                await server.stop();
            }
        } finally {
            await workspace.dispose();
        }
    });

    it('draws in the theme the page switched to while Mermaid loaded', async ({ expect }) => {
        const workspace = await SmokeWorkspace.create();
        try {
            const created = await workspace.addTask('Diagram task', {
                args: ['--description', `How a fix ends:\n\n${FLOWCHART}`],
            });
            const server = await startLotarServer(workspace);
            try {
                await withBrowser({ context: { colorScheme: 'light' } }, async (context) => {
                    // Hold Mermaid until the system theme has changed.
                    let held = false;
                    let release = () => {};
                    const released = new Promise<void>((resolve) => {
                        release = resolve;
                    });
                    await context.route(/\/assets\/npm-mermaid-[^/]*\.js$/, async (route) => {
                        held = true;
                        await released;
                        await route.continue();
                    });
                    const page = await context.newPage();
                    await page.goto(`${server.url}/task/${created.id}`);
                    await expect.poll(() => held).toBe(true);
                    await page.emulateMedia({ colorScheme: 'dark' });
                    await expect.poll(() => page.locator('html').getAttribute('data-mode')).toBe('dark');
                    release();

                    const diagram = page
                        .getByRole('button', { name: 'Edit description' })
                        .getByTestId('markdown-mermaid');
                    await expect.poll(() => diagram.getAttribute('data-mode')).toBe('dark');
                    await page.close();
                });
            } finally {
                await server.stop();
            }
        } finally {
            await workspace.dispose();
        }
    });
});
