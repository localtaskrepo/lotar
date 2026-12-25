import path from 'node:path';
import { expect as playwrightExpect, type Page } from '@playwright/test';
import { describe, it } from 'vitest';
import { startLotarServer } from '../helpers/server.js';
import { withPage } from '../helpers/ui.js';
import { SmokeWorkspace } from '../helpers/workspace.js';

// DEV-218: colour themes with light and dark modes, chosen per person in
// Preferences or for everyone in Config, plus repository logo, name and icon.

// Playwright's 5 s default fails these polls and locator waits under
// full-suite load; 15 s matches the smoke config's poll budget (DEV-781).
const expect = playwrightExpect.configure({ timeout: 15_000 });

const ICON_SVG =
    '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 64 64"><rect width="64" height="64" rx="14" fill="#2f7d4f"/></svg>';
const DARK_LOGO_SVG =
    '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 64 64"><circle cx="32" cy="32" r="30" fill="#e4e8df"/></svg>';

function rootState(page: Page) {
    return page.evaluate(() => ({
        theme: [document.documentElement.dataset.themeName, document.documentElement.dataset.themePalette]
            .filter(Boolean)
            .join(':'),
        mode: document.documentElement.dataset.mode,
        bg: getComputedStyle(document.documentElement).getPropertyValue('--color-bg').trim().toLowerCase(),
    }));
}

describe('UI theming and repository branding (DEV-218)', () => {
    it('applies personal and repository themes, logo, name and icon', async () => {
        const workspace = await SmokeWorkspace.create();
        try {
            await workspace.addTask('Theme me');
            await workspace.write('assets/app-icon.svg', ICON_SVG);
            await workspace.write('assets/logo.svg', ICON_SVG);
            await workspace.write(
                'assets/lotar-theme.css',
                ':root { --color-bg: #fdf6e3; --color-accent: #b58900; }\n[data-mode="dark"] { --color-bg: #002b36; }\n',
            );
            const server = await startLotarServer(workspace);
            try {
                await withPage(`${server.url}/preferences`, async (page) => {
                    // Built-in default until someone picks a theme.
                    await expect.poll(async () => (await rootState(page)).theme).toBe('classic:lotar');

                    // DEV-220: a palette of the current skin, from the swatches.
                    const palettes = page.getByTestId('theme-palettes');
                    await palettes.getByRole('radio', { name: 'Ocean' }).click();
                    await page.getByLabel('Light').check();
                    await expect
                        .poll(() => rootState(page))
                        .toEqual({ theme: 'classic:ocean', mode: 'light', bg: '#f4f7fa' });
                    await page.getByLabel('Dark', { exact: true }).check();
                    await expect
                        .poll(() => rootState(page))
                        .toEqual({ theme: 'classic:ocean', mode: 'dark', bg: '#1c232c' });
                    // The built-in logo follows the mode too.
                    await expect(page.locator('img.brand__logo--dark')).toBeVisible();
                    await expect(page.locator('img.brand__logo--light')).toBeHidden();

                    // Applied before the app starts, so a reload never flashes the default.
                    await page.reload({ waitUntil: 'commit' });
                    await page.waitForFunction(() => document.documentElement.dataset.themeName !== undefined);
                    expect((await rootState(page)).theme).toBe('classic:ocean');

                    // Another skin from the select box, then one of its palettes.
                    await page.getByTestId('theme-select').click();
                    await page.getByRole('option', { name: /Terminal/ }).click();
                    await page.getByTestId('theme-palettes').getByRole('radio', { name: 'Red' }).click();
                    await expect.poll(async () => (await rootState(page)).theme).toBe('terminal:red');
                    expect(await page.evaluate(() => localStorage.getItem('lotar.themeName'))).toBe('terminal:red');

                    // Picking the configured theme follows the configuration again.
                    await page.getByTestId('theme-select').click();
                    const configured = page
                        .getByRole('listbox', { name: 'Theme' })
                        .getByRole('option', { name: /Classic/ });
                    await expect(configured.locator('.theme-select__tag')).toHaveText('Configured');
                    await configured.click();
                    expect(await page.evaluate(() => localStorage.getItem('lotar.themeName'))).toBeNull();
                    // DEV-219: the palette button can be hidden; the shortcut still works.
                    await page.getByTestId('preferences-palette-button').uncheck();
                    await expect(page.getByTestId('command-palette-trigger')).toHaveCount(0);
                    await page.getByTestId('preferences-palette-button').check();
                    await expect(page.getByTestId('command-palette-trigger')).toBeVisible();
                    await page.getByLabel('Light').check();
                    await expect.poll(async () => (await rootState(page)).theme).toBe('classic:lotar');

                    // Repository branding in Config.
                    await page.goto(`${server.url}/config`);
                    await page.locator('.config-nav__link', { hasText: 'Appearance' }).click();
                    const section = page.getByTestId('config-appearance');
                    await section.getByTestId('theme-select').click();
                    // No skin file yet, so no repository skin to pick.
                    await expect(page.getByRole('option', { name: /Repository skin/ })).toHaveCount(0);
                    await page.getByRole('option', { name: /Paper/ }).click();
                    await section.getByTestId('theme-palettes').getByRole('radio', { name: 'Green ink' }).click();
                    // Previewed live while editing, for people following the configuration.
                    await expect.poll(async () => (await rootState(page)).theme).toBe('paper:green');
                    await section.getByLabel('Name').fill('Acme Tracker');
                    await section.getByLabel('Logo', { exact: true }).fill('assets/logo.svg');
                    await section.getByLabel('App icon').fill('assets/app-icon.svg');
                    await section.getByTestId('config-ui-logo-dark-file').setInputFiles({
                        name: 'Dark Mark.svg',
                        mimeType: 'image/svg+xml',
                        buffer: Buffer.from(DARK_LOGO_SVG),
                    });
                    await expect(section.getByLabel('Logo for dark mode')).toHaveValue(
                        '.tasks/@branding/logo-dark.svg',
                    );
                    await expect(section.getByAltText('Logo for dark mode preview')).toBeVisible();
                    // The live preview already shows Paper in green ink: wait for
                    // the save itself before reading it back (DEV-1799).
                    const saved = page.waitForResponse((r) => new URL(r.url()).pathname === '/api/config/set');
                    await page.getByRole('button', { name: 'Save changes' }).click();
                    expect((await saved).ok()).toBe(true);

                    // Everyone following the configuration gets Paper in green ink.
                    await expect
                        .poll(async () => (await rootState(page)).theme, { timeout: 15_000 })
                        .toBe('paper:green');

                    // Preferences shows the new configured theme, tagged.
                    await page.goto(`${server.url}/preferences`);
                    const select = page.getByTestId('theme-select');
                    await expect(select).toContainText('Paper · Green ink');
                    await expect(select.locator('.theme-select__tag')).toHaveText('Configured');
                    await page.goto(`${server.url}/config`);
                    // In the sidebar the logo is its fold button (DEV-1399).
                    const brand = page.locator('header .brand');
                    await expect(brand).toHaveAttribute('aria-label', 'Collapse sidebar');
                    await expect(brand.locator('.brand__name')).toHaveText('Acme Tracker');
                    await expect(brand.locator('img.brand__logo--light')).toHaveAttribute(
                        'src',
                        /\/api\/branding\/logo\?v=/,
                    );
                    await expect(brand.locator('img.brand__logo--dark')).toHaveAttribute(
                        'src',
                        /\/api\/branding\/logo-dark\?v=/,
                    );
                    await expect(page).toHaveTitle('Acme Tracker');
                    await expect
                        .poll(() =>
                            page.evaluate(() =>
                                Array.from(document.querySelectorAll<HTMLLinkElement>('link[rel~="icon"]')).map(
                                    (link) => new URL(link.href).pathname,
                                ),
                            ),
                        )
                        .toContain('/api/branding/icon');

                    const logo = await page.request.get(`${server.url}/api/branding/logo`);
                    expect(logo.status()).toBe(200);
                    expect(await logo.text()).toBe(ICON_SVG);

                    // DEV-220: a repository skin, chosen as the theme.
                    await page.locator('.config-nav__link', { hasText: 'Appearance' }).click();
                    await section.getByLabel('Skin file').fill('assets/lotar-theme.css');
                    await section.getByTestId('theme-select').click();
                    await page.getByRole('option', { name: /Repository skin/ }).click();
                    await page.getByRole('button', { name: 'Save changes' }).click();
                    await expect.poll(async () => (await rootState(page)).theme, { timeout: 15_000 }).toBe('custom');
                    await expect.poll(async () => (await rootState(page)).bg, { timeout: 15_000 }).toBe('#fdf6e3');
                });
            } finally {
                await server.stop();
            }
            const saved = await workspace.read('.tasks/config.yml');
            expect(saved).toContain('theme: custom');
            expect(saved).toContain('theme_file: assets/lotar-theme.css');
            expect(saved).toContain('logo_dark: .tasks/@branding/logo-dark.svg');
        } finally {
            await workspace.dispose();
        }
    });

    // DEV-345: without a configured name and icon, the tab names the
    // repository and shows the repository's own icon.
    it("names the tab after the repository and shows the repository's icon", async () => {
        const workspace = await SmokeWorkspace.create();
        try {
            await workspace.addTask('Find me');
            await workspace.write('public/favicon.svg', ICON_SVG);
            const server = await startLotarServer(workspace);
            try {
                await withPage(`${server.url}/config`, async (page) => {
                    await expect(page).toHaveTitle(`${path.basename(workspace.root)} · LoTaR`);
                    await expect
                        .poll(() =>
                            page.evaluate(() =>
                                Array.from(document.querySelectorAll<HTMLLinkElement>('link[rel~="icon"]')).map(
                                    (link) => new URL(link.href).pathname,
                                ),
                            ),
                        )
                        .toEqual(['/api/branding/icon', '/api/branding/icon']);
                    await page.locator('.config-nav__link', { hasText: 'Appearance' }).click();
                    const section = page.getByTestId('config-appearance');
                    await expect(section.getByTestId('config-ui-icon-detected')).toContainText('public/favicon.svg');
                    await expect(section.getByAltText('App icon preview')).toBeVisible();
                });
            } finally {
                await server.stop();
            }
        } finally {
            await workspace.dispose();
        }
    });

    // DEV-1013: warning labels and messages (job log takeovers and stalls,
    // the agent activity pill) stay readable on the page, a surface and the
    // pill's warning tint in every skin, palette and mode.
    it('keeps warning text at 4.5:1 or more in every theme', async () => {
        const workspace = await SmokeWorkspace.create();
        try {
            const server = await startLotarServer(workspace);
            try {
                await withPage(server.url, async (page) => {
                    await page.waitForFunction(() => document.documentElement.dataset.themeName !== undefined);
                    const failures = await page.evaluate(() => {
                        const selectors = new Set<string>();
                        const collect = (rules: CSSRuleList) => {
                            for (const rule of rules) {
                                if (rule instanceof CSSStyleRule) {
                                    for (const match of rule.selectorText.matchAll(
                                        /\[data-theme-name=['"]?[a-z]+['"]?\](\[data-theme-palette=['"]?[a-z]+['"]?\])?/g,
                                    )) {
                                        selectors.add(match[0].replace(/['"]/g, ''));
                                    }
                                } else if ('cssRules' in rule) {
                                    collect((rule as CSSGroupingRule).cssRules);
                                }
                            }
                        };
                        for (const sheet of document.styleSheets) collect(sheet.cssRules);

                        const canvas = document.createElement('canvas');
                        canvas.width = canvas.height = 1;
                        const ctx = canvas.getContext('2d', { willReadFrequently: true });
                        const probe = document.body.appendChild(document.createElement('span'));
                        const resolve = (value: string) => {
                            probe.style.color = value;
                            return getComputedStyle(probe).color;
                        };
                        const paint = (...layers: string[]) => {
                            ctx!.clearRect(0, 0, 1, 1);
                            for (const layer of layers) {
                                ctx!.fillStyle = resolve(layer);
                                ctx!.fillRect(0, 0, 1, 1);
                            }
                            return [...ctx!.getImageData(0, 0, 1, 1).data].slice(0, 3);
                        };
                        const luminance = (rgb: number[]) => {
                            const [r, g, b] = rgb.map((v) => {
                                const c = v / 255;
                                return c <= 0.03928 ? c / 12.92 : ((c + 0.055) / 1.055) ** 2.4;
                            });
                            return 0.2126 * r! + 0.7152 * g! + 0.0722 * b!;
                        };
                        const ratio = (a: number[], b: number[]) => {
                            const [hi, lo] = [luminance(a), luminance(b)].sort((x, y) => y - x);
                            return (hi! + 0.05) / (lo! + 0.05);
                        };

                        const root = document.documentElement;
                        const out: string[] = [];
                        for (const selector of selectors) {
                            for (const mode of ['light', 'dark']) {
                                root.removeAttribute('data-theme-palette');
                                for (const [, name, value] of selector.matchAll(
                                    /\[(data-[a-z-]+)=['"]?([a-z]+)['"]?\]/g,
                                )) {
                                    root.setAttribute(name!, value!);
                                }
                                root.dataset.mode = mode;
                                const text = paint('var(--color-bg)', 'var(--color-warning-text)');
                                const backgrounds = {
                                    bg: paint('var(--color-bg)'),
                                    surface: paint('var(--color-surface)'),
                                    tint: paint(
                                        'var(--color-bg)',
                                        'color-mix(in oklab, var(--color-warning) 16%, transparent)',
                                    ),
                                };
                                for (const [name, background] of Object.entries(backgrounds)) {
                                    const value = ratio(text, background);
                                    if (!(value >= 4.5)) out.push(`${selector} ${mode} ${name}: ${value.toFixed(2)}`);
                                }
                            }
                        }
                        probe.remove();
                        return { checked: selectors.size, out };
                    });
                    expect(failures.checked).toBeGreaterThan(20);
                    expect(failures.out).toEqual([]);
                });
            } finally {
                await server.stop();
            }
        } finally {
            await workspace.dispose();
        }
    });

    // DEV-227: Retro's title bar is dark in both modes, so it always shows the
    // light-on-dark logo; other skins follow the mode.
    it("shows the logo that contrasts with each theme's top bar", async () => {
        const workspace = await SmokeWorkspace.create();
        try {
            await workspace.addTask('Logo check');
            const server = await startLotarServer(workspace);
            try {
                const visibleLogo = (page: Page) =>
                    page.evaluate(() => {
                        const shown = [...document.querySelectorAll<HTMLElement>('.brand__logo')].filter(
                            (logo) => getComputedStyle(logo).display !== 'none',
                        );
                        return shown.map((logo) => (logo.classList.contains('brand__logo--dark') ? 'dark' : 'light'));
                    });
                const cases: Array<[string, 'light' | 'dark', string]> = [
                    ['classic', 'light', 'light'],
                    ['classic', 'dark', 'dark'],
                    ['retro', 'light', 'dark'],
                    ['retro', 'dark', 'dark'],
                ];
                for (const [theme, mode, logo] of cases) {
                    await withPage(server.url, async (page) => {
                        await page.emulateMedia({ colorScheme: mode });
                        await page.evaluate((value) => localStorage.setItem('lotar.themeName', value), theme);
                        await page.reload();
                        await page.locator('.brand__logo').first().waitFor({ state: 'attached', timeout: 15_000 });
                        await expect.poll(() => visibleLogo(page)).toEqual([logo]);
                    });
                }
            } finally {
                await server.stop();
            }
        } finally {
            await workspace.dispose();
        }
    });
});
