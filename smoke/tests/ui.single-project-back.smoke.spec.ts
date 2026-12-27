import type { Page } from '@playwright/test';
import { describe, it } from 'vitest';
import { startLotarServer } from '../helpers/server.js';
import { withPage } from '../helpers/ui.js';
import { SmokeWorkspace } from '../helpers/workspace.js';

const PAGES = ['/boards', '/sprints', '/calendar'];
const address = (page: Page) => new URL(page.url());
const projectOf = (page: Page) => address(page).searchParams.get('project');

// DEV-1795: the filter bar selects a lone or saved project by itself; that must not add a history entry,
// or Back returns to the address without `project`, where the selection adds the next one.
describe('UI project selection and browser Back', () => {
    it('leaves a page whose lone project was selected by itself', async ({ expect }) => {
        const workspace = await SmokeWorkspace.create();
        try {
            await workspace.addTask('Only project', { args: ['--project=CBK'] });
            const server = await startLotarServer(workspace);
            try {
                for (const path of PAGES) {
                    // The second visit in the same browser restores the project from the saved filter.
                    await withPage(
                        `${server.url}/preferences`,
                        async (page) => {
                            for (const visit of ['first', 'second']) {
                                const entries = await page.evaluate(() => history.length);
                                await page.goto(`${server.url}${path}?keep=1#here`);
                                await expect
                                    .poll(() => projectOf(page), {
                                        message: `${path}, ${visit} visit`,
                                        timeout: 20_000,
                                    })
                                    .toBe('CBK');
                                await page.waitForLoadState('networkidle');
                                expect(address(page).pathname).toBe(path);
                                expect(address(page).searchParams.get('keep')).toBe('1');
                                expect(address(page).hash).toBe('#here');
                                expect(await page.evaluate(() => history.length), path).toBe(entries + 1);
                                await page.goBack();
                                await expect.poll(() => address(page).pathname, { message: path }).toBe('/preferences');
                                // Leave no forward entry, so the next visit's count starts from a full list.
                                await page.goto(`${server.url}/preferences?visited=1`);
                            }
                        },
                        { ownEventStream: true },
                    );
                }
            } finally {
                await server.stop();
            }
        } finally {
            await workspace.dispose();
        }
    });

    it('leaves a page that restored the saved one of several projects', async ({ expect }) => {
        const workspace = await SmokeWorkspace.create();
        try {
            await workspace.addTask('First project', { args: ['--project=CBK'] });
            await workspace.addTask('Other project', { args: ['--project=OTH'] });
            const server = await startLotarServer(workspace);
            try {
                for (const path of PAGES) {
                    await withPage(
                        `${server.url}${path}`,
                        async (page) => {
                            await page.getByTestId('filter-toggle').click({ timeout: 20_000 });
                            await page.getByTestId('filter-project').selectOption('OTH');
                            await expect.poll(() => projectOf(page), { message: path }).toBe('OTH');
                            await page.goto(`${server.url}/preferences`);
                            await page.goto(`${server.url}${path}`);
                            await expect.poll(() => projectOf(page), { message: path, timeout: 20_000 }).toBe('OTH');
                            await page.waitForLoadState('networkidle');
                            await page.goBack();
                            await expect.poll(() => address(page).pathname, { message: path }).toBe('/preferences');
                        },
                        { ownEventStream: true },
                    );
                }
            } finally {
                await server.stop();
            }
        } finally {
            await workspace.dispose();
        }
    });

    it('adds one entry for a picked project, and Back returns to the project before', async ({ expect }) => {
        const workspace = await SmokeWorkspace.create();
        try {
            await workspace.addTask('First project', { args: ['--project=CBK'] });
            await workspace.addTask('Other project', { args: ['--project=OTH'] });
            const server = await startLotarServer(workspace);
            try {
                for (const path of PAGES) {
                    await withPage(
                        `${server.url}${path}?project=CBK`,
                        async (page) => {
                            const select = page.getByTestId('filter-project');
                            await page.getByTestId('filter-toggle').click({ timeout: 20_000 });
                            await expect.poll(() => select.inputValue()).toBe('CBK');
                            await page.waitForLoadState('networkidle');
                            const entries = await page.evaluate(() => history.length);

                            await select.selectOption('OTH');
                            await expect.poll(() => projectOf(page), { message: path }).toBe('OTH');
                            await page.waitForLoadState('networkidle');
                            expect(await page.evaluate(() => history.length), path).toBe(entries + 1);
                            await page.goBack();
                            await expect.poll(() => projectOf(page), { message: path }).toBe('CBK');
                            await expect.poll(() => select.inputValue(), { message: path }).toBe('CBK');
                        },
                        { ownEventStream: true },
                    );
                }
            } finally {
                await server.stop();
            }
        } finally {
            await workspace.dispose();
        }
    });
});
