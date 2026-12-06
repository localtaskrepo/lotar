import { describe, it } from 'vitest';
import { startLotarServer } from '../helpers/server.js';
import { withPage } from '../helpers/ui.js';
import { SmokeWorkspace } from '../helpers/workspace.js';

// DEV-186: every page uses the shared header. Title-row controls line up with
// the title, second-row controls share one height and label style, and nothing
// spills out of the page card or the screen on desktop or phone widths. The
// checks allow a few pixels: they catch what a user would notice, not exact
// sizes (DEV-1090).
const PAGES = [
    '/',
    '/sprints',
    '/boards',
    '/calendar',
    '/dependencies',
    '/insights',
    '/agents',
    '/automations',
    '/sync',
    '/scan',
    '/config',
    '/preferences',
];

interface HeaderReport {
    titleTop: number;
    controlTop: number | null;
    heights: number[];
    labelColors: string[];
    outside: number;
    pageOverflow: number;
}

/** Runs in the page: where the header's title and controls sit. */
function measureHeader(): HeaderReport {
    const header = document.querySelector('.app-page-header')!;
    const box = header.getBoundingClientRect();
    const title = header.querySelector('.app-page-header__title')!.getBoundingClientRect();
    const firstControl = header.querySelector('.app-page-header__controls > *');
    const controls = [
        ...document.querySelectorAll(
            '.filter-bar__actions select, .filter-bar__actions button, .app-page-header__toolbar select, .app-page-header__toolbar button',
        ),
    ] as HTMLElement[];
    const outside = [...document.querySelectorAll('.app-page-header *, .filter-bar__actions *')].filter((el) => {
        const rect = el.getBoundingClientRect();
        return rect.width > 0 && (rect.left < box.left - 1 || rect.right > box.right + 1);
    });
    return {
        titleTop: Math.round(title.top),
        controlTop: firstControl ? Math.round(firstControl.getBoundingClientRect().top) : null,
        heights: [...new Set(controls.map((el) => Math.round(el.getBoundingClientRect().height)))],
        labelColors: [
            ...new Set([...document.querySelectorAll('.toolbar-field__label')].map((el) => getComputedStyle(el).color)),
        ],
        outside: outside.length,
        pageOverflow: document.documentElement.scrollWidth - window.innerWidth,
    };
}

/** What breaks the shared header's rules at this width; empty when it holds. */
function headerProblems(report: HeaderReport, width: number): string[] {
    const problems: string[] = [];
    if (report.outside !== 0) problems.push(`overflow: ${report.outside}`);
    if (report.pageOverflow > 1) problems.push(`page scrolls sideways by ${report.pageOverflow}px`);
    if (report.heights.length && Math.max(...report.heights) - Math.min(...report.heights) > 2) {
        problems.push(`heights ${report.heights.join(',')}`);
    }
    if (report.labelColors.length > 1) problems.push(`label colours ${report.labelColors.join(', ')}`);
    if (width > 640 && report.controlTop !== null && Math.abs(report.controlTop - report.titleTop) > 4) {
        problems.push(`control alignment ${report.controlTop} vs ${report.titleTop}`);
    }
    return problems;
}

describe.concurrent('Shared page header layout (DEV-186)', () => {
    for (const width of [1280, 390]) {
        it(`keeps header controls aligned and contained at ${width}px`, async ({ expect }) => {
            const workspace = await SmokeWorkspace.create();
            try {
                await workspace.addTask('Header layout task');
                const server = await startLotarServer(workspace);
                try {
                    await withPage(`${server.url}/`, async (page) => {
                        await page.setViewportSize({ width, height: 800 });
                        for (const path of PAGES) {
                            await page.goto(`${server.url}${path}`);
                            await page.locator('.app-page-header__title').waitFor();
                            // The header's data loads after the title: poll until the layout holds, no
                            // network-idle wait (DEV-1088).
                            await expect
                                .poll(async () => headerProblems(await page.evaluate(measureHeader), width), {
                                    message: path,
                                })
                                .toEqual([]);
                        }
                    });
                } finally {
                    await server.stop();
                }
            } finally {
                await workspace.dispose();
            }
        });
    }
});
