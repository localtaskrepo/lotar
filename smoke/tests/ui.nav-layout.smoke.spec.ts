import { describe, it } from 'vitest';
import { startLotarServer } from '../helpers/server.js';
import { withPage } from '../helpers/ui.js';
import { SmokeWorkspace } from '../helpers/workspace.js';

// DEV-1319: on wide screens Preferences switches the navigation between the
// sidebar and the top bar, and the sidebar folds into an icon strip. Both
// choices survive a reload; phones keep their top bar either way. The logo
// folds the sidebar; in the top bar it links home (DEV-1399).
describe('Navigation layout on wide screens', () => {
    it('switches sidebar and top bar, and collapses the sidebar', async ({ expect }) => {
        const workspace = await SmokeWorkspace.create({
            name: 'nav-layout-',
            seedFiles: {
                '.tasks/config.yml': 'default.project: NAV\ndefault.reporter: Fixture\nauto.set_reporter: false\n',
                '.tasks/NAV/config.yml': 'project.name: Nav fixture\n',
            },
        });
        try {
            await workspace.addTask('Nav layout task', { args: ['--project=NAV'] });
            const server = await startLotarServer(workspace);
            try {
                await withPage('about:blank', async (page) => {
                    await page.setViewportSize({ width: 1440, height: 900 });
                    await page.goto(`${server.url}/insights`);
                    const nav = page.getByRole('navigation', { name: 'Main' });
                    const toggle = page.getByRole('button', { name: /^(Collapse|Expand) sidebar$/ });
                    const navWidth = async () => (await nav.boundingBox())!.width;
                    const mainLeft = async () => (await page.locator('main').boundingBox())!.x;

                    // The default sidebar, with its group labels.
                    await expect.poll(() => toggle.getAttribute('aria-expanded')).toBe('true');
                    await expect.poll(() => toggle.getAttribute('class')).toContain('brand');
                    await expect.poll(() => nav.getByText('Overview', { exact: true }).isVisible()).toBe(true);
                    const expandedLeft = await mainLeft();

                    // Collapse: icons only, each named; the page moves into the freed width.
                    await toggle.focus();
                    await page.keyboard.press('Enter');
                    await expect.poll(() => toggle.getAttribute('aria-expanded')).toBe('false');
                    // Link labels turn into tooltips and accessible names.
                    await expect.poll(() => nav.getByText('Insights', { exact: true }).isVisible()).toBe(false);
                    await expect.poll(() => nav.getByRole('link', { name: 'Insights' }).isVisible()).toBe(true);
                    await expect
                        .poll(() => nav.getByRole('link', { name: 'Insights' }).getAttribute('title'))
                        .toBe('Insights');
                    await expect.poll(navWidth).toBeLessThan(64);
                    await expect.poll(mainLeft).toBeLessThan(expandedLeft - 100);
                    await expect.poll(() => page.locator('main .page-version').isVisible()).toBe(true);

                    await page.reload();
                    await expect.poll(() => toggle.getAttribute('aria-expanded')).toBe('false');
                    await toggle.click();
                    await expect.poll(() => toggle.getAttribute('aria-expanded')).toBe('true');
                    await expect.poll(() => nav.getByText('Overview', { exact: true }).isVisible()).toBe(true);
                    await page.reload();
                    await expect.poll(() => toggle.getAttribute('aria-expanded')).toBe('true');

                    // Top bar from Preferences: one row across the top, no sidebar toggle.
                    await page.goto(`${server.url}/preferences`);
                    await page.getByTestId('preferences-nav-layout').selectOption('topbar');
                    await expect.poll(() => toggle.count()).toBe(0);
                    await expect.poll(() => page.locator('header .brand').getAttribute('href')).toBe('/');
                    await expect
                        .poll(async () => (await page.locator('header.topbar').boundingBox())!.height)
                        .toBeLessThan(80);
                    await expect.poll(mainLeft).toBeLessThan(10);
                    await expect.poll(() => nav.getByText('Overview', { exact: true }).isVisible()).toBe(false);
                    await expect.poll(() => nav.getByRole('link', { name: 'Preferences' }).isVisible()).toBe(true);
                    await expect.poll(() => page.locator('main .page-version').isVisible()).toBe(true);

                    await page.reload();
                    await expect.poll(() => page.getByTestId('preferences-nav-layout').inputValue()).toBe('topbar');
                    await expect.poll(() => toggle.count()).toBe(0);
                    await expect.poll(() => page.locator('header .brand').getAttribute('href')).toBe('/');
                    await expect.poll(mainLeft).toBeLessThan(10);

                    // A narrower wide window: the buttons stay clear of the links, which scroll instead.
                    await page.setViewportSize({ width: 1100, height: 900 });
                    await expect
                        .poll(async () => {
                            const trigger = (await page.getByTestId('command-palette-trigger').boundingBox())!;
                            const firstLink = (await nav.getByRole('link').first().boundingBox())!;
                            return firstLink.x - (trigger.x + trigger.width);
                        })
                        .toBeGreaterThanOrEqual(0);
                    await page.setViewportSize({ width: 1440, height: 900 });

                    // Phones keep the top bar whatever the preferences say.
                    await page.getByTestId('preferences-nav-layout').selectOption('sidebar');
                    await expect.poll(() => toggle.isVisible()).toBe(true);
                    await page.setViewportSize({ width: 390, height: 844 });
                    await expect.poll(() => toggle.count()).toBe(0);
                    await expect.poll(() => page.locator('header .brand').getAttribute('href')).toBe('/');
                    await expect.poll(mainLeft).toBeLessThan(10);
                });
            } finally {
                await server.stop();
            }
        } finally {
            await workspace.dispose();
        }
    });
});
