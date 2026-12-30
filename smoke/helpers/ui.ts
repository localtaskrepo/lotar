import { Browser, BrowserContext, BrowserContextOptions, chromium, Locator, Page } from '@playwright/test';
import { headlessLaunchOptions } from '../../scripts/headless-browser.mjs';
import { oweCleanup } from './owed-cleanup.js';

export interface BrowserSessionOptions {
    readonly headless?: boolean;
    readonly context?: BrowserContextOptions;
    /**
     * Each tab holds its own event stream instead of sharing one through a shared worker (DEV-2024). Needed for
     * `waitForLoadState('networkidle')`: Playwright never sees the worker's script request finish, so it waits forever.
     */
    readonly ownEventStream?: boolean;
}

export interface PageVisitOptions extends BrowserSessionOptions {
    readonly waitUntil?: 'load' | 'domcontentloaded';
}

/**
 * Extra Chromium launch flags driven by the `LOTAR_SMOKE_CHROMIUM_ARGS` env var
 * (comma-separated). Empty by default so CI behavior is unchanged; set it in
 * restricted sandboxes that block the multi-process bootstrap (e.g.
 * `--no-sandbox,--no-zygote,--single-process` on macOS Mach-denied hosts).
 */
function extraLaunchArgs(): string[] {
    const raw = process.env.LOTAR_SMOKE_CHROMIUM_ARGS;
    if (!raw) {
        return [];
    }
    return raw
        .split(',')
        .map((arg) => arg.trim())
        .filter((arg) => arg.length > 0);
}

/**
 * Perform a reliable HTML5 drag-and-drop between two elements.
 *
 * Playwright's built-in `page.dragAndDrop()` uses mouse events that don't
 * always fire the full dragstart → dragenter → dragover → drop → dragend
 * sequence expected by Vue `@drag*` handlers. This helper dispatches the
 * native HTML5 DragEvent sequence inside the page instead.
 */
export async function html5DragAndDrop(
    page: Page,
    sourceSelector: string,
    targetSelector: string,
    options: { ctrlKey?: boolean; altKey?: boolean; metaKey?: boolean } = {},
): Promise<void> {
    await page.evaluate(
        ({ src, tgt, opts }) => {
            const source = document.querySelector<HTMLElement>(src);
            const target = document.querySelector<HTMLElement>(tgt);
            if (!source || !target) {
                throw new Error(`DnD: could not find source (${src}) or target (${tgt})`);
            }

            const dt = new DataTransfer();

            const eventOpts = {
                bubbles: true,
                cancelable: true,
                ctrlKey: opts.ctrlKey ?? false,
                altKey: opts.altKey ?? false,
                metaKey: opts.metaKey ?? false,
            };

            source.dispatchEvent(new DragEvent('dragstart', { ...eventOpts, dataTransfer: dt }));
            target.dispatchEvent(new DragEvent('dragenter', { ...eventOpts, dataTransfer: dt }));
            target.dispatchEvent(new DragEvent('dragover', { ...eventOpts, dataTransfer: dt }));
            target.dispatchEvent(new DragEvent('drop', { ...eventOpts, dataTransfer: dt }));
            source.dispatchEvent(new DragEvent('dragend', { ...eventOpts, dataTransfer: dt }));
        },
        { src: sourceSelector, tgt: targetSelector, opts: options },
    );
}

export async function withBrowser<T>(
    options: BrowserSessionOptions,
    callback: (context: BrowserContext, browser: Browser) => Promise<T>,
): Promise<T> {
    const args = extraLaunchArgs();
    // A browser with windows (`headless: false`) needs WindowServer; the headless one is kept away from it.
    const launching = chromium.launch(
        (options.headless ?? true) ? headlessLaunchOptions(args) : { headless: false, args },
    );
    // Owed from the launch on: a test that times out while Chromium starts (DEV-788) still closes it.
    const release = oweCleanup(() => launching.then((browser) => browser.close()));
    let browser: Browser;
    try {
        browser = await launching;
    } catch (error) {
        release();
        throw error;
    }
    try {
        const context = await browser.newContext(options.context);
        try {
            if (options.ownEventStream) {
                await context.addInitScript(() => Reflect.deleteProperty(window, 'SharedWorker'));
            }
            return await callback(context, browser);
        } finally {
            await context.close();
        }
    } finally {
        await browser.close();
        release();
    }
}

export async function withPage<T>(
    url: string,
    callback: (page: Page) => Promise<T>,
    options: PageVisitOptions = {},
): Promise<T> {
    return withBrowser(options, async (context) => {
        const page = await context.newPage();
        await page.goto(url, { waitUntil: options.waitUntil ?? 'domcontentloaded' });

        try {
            return await callback(page);
        } finally {
            await page.close();
        }
    });
}

/** The values an assignee picker (DEV-768) offers, in list order; it is closed again afterwards. */
export async function assigneePickerValues(page: Page, triggerSelector: string): Promise<string[]> {
    await page.locator(triggerSelector).click();
    const popover = page.getByTestId('assignee-picker-popover');
    await popover.waitFor({ state: 'visible' });
    const values = await popover
        .locator('[role="option"]')
        .evaluateAll((nodes) => nodes.map((node) => node.getAttribute('data-value') ?? ''));
    await page.getByTestId('assignee-picker-search').press('Escape');
    await popover.waitFor({ state: 'detached' });
    return values;
}

/** Types into an assignee picker (DEV-768) and takes the first row, as Enter does; checks the value it set. */
export async function pickAssignee(
    page: Page,
    triggerSelector: string,
    search: string,
    expected = search,
): Promise<void> {
    const trigger = page.locator(triggerSelector);
    await trigger.click();
    const input = page.getByTestId('assignee-picker-search');
    await input.fill(search);
    await input.press('Enter');
    await page.getByTestId('assignee-picker-popover').waitFor({ state: 'detached' });
    // A plain wait, not expect.poll: tests that run concurrently take `expect` from their context.
    await page.waitForFunction(
        ([selector, value]) => document.querySelector(selector)?.getAttribute('data-value') === value,
        [triggerSelector, expected] as const,
        { timeout: 10_000 },
    );
}

/**
 * The board's loaded cards in `scope`: the cards shown plus those a swimlane cell's "Show N more…" holds back
 * (DEV-1400 shows 10 per cell at first).
 */
export async function loadedBoardCards(scope: Page | Locator, cards = 'article.task'): Promise<number> {
    const shown = await scope.locator(cards).count();
    const hidden = await scope
        .locator('[data-testid="board-cell-more"]')
        .evaluateAll((nodes) => nodes.reduce((sum, node) => sum + Number(node.getAttribute('data-hidden')), 0));
    return shown + hidden;
}
