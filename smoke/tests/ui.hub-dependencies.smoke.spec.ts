import { existsSync } from 'node:fs';
import { readFile } from 'node:fs/promises';
import { join } from 'node:path';
import { describe, it } from 'vitest';
import { resolveBinaryPath } from '../helpers/binary.js';
import { startLotarServer } from '../helpers/server.js';
import { withBrowser } from '../helpers/ui.js';
import { SmokeWorkspace } from '../helpers/workspace.js';

const task = (title: string, links = '') => `title: ${title}
status: Todo
priority: Medium
type: Feature
created: 2026-12-02T10:00:00Z
modified: 2026-12-02T10:00:00Z
${links}`;

describe.skipIf(!existsSync(resolveBinaryPath()))('hub Dependencies page (DEV-2314)', () => {
    it("validates every served folder and fixes a problem in its ticket's folder", async ({ expect }) => {
        const external = await SmokeWorkspace.create({
            seedFiles: {
                '.tasks/SECOND/1.yml': task('Served dependent', 'relationships:\n  depends_on: [SECOND-2]\n'),
                '.tasks/SECOND/2.yml': task('Served prerequisite'),
            },
        });
        try {
            const primary = await SmokeWorkspace.create({
                seedFiles: {
                    '.tasks/FIRST/1.yml': task('Server ticket'),
                    '.tasks/config.yml': `repos:\n  external: ${JSON.stringify(external.root)}\nserver:\n  serve: [external]\n`,
                },
            });
            try {
                await Promise.all([primary.initGit(), external.initGit()]);
                const server = await startLotarServer(primary);
                try {
                    await withBrowser({}, async (context) => {
                        const page = await context.newPage();
                        await page.goto(`${server.url}/dependencies`);
                        const panel = page.getByRole('region', { name: 'Relationship integrity' });

                        await page.getByRole('button', { name: 'Validate workspace' }).click();
                        await panel.getByText('1 issues reported for the workspace.').waitFor();
                        await panel.getByText('Validation results (1)').click();
                        expect(await panel.getByRole('list').innerText()).toContain('SECOND-2');

                        await page.getByRole('button', { name: 'Fix relationships' }).click();
                        await panel.getByText('Pick a project to fix its relationships').waitFor();

                        const problems = page.getByRole('region', { name: 'Dependency issues', exact: true });
                        await problems.locator('summary').click();
                        await problems.locator('.dependency-problem-fix').click();
                        await panel.getByRole('button', { name: 'Confirm and apply safe repair' }).click();
                        await panel.getByText('Safe repair applied to 1 task.').waitFor();
                        expect(await readFile(join(external.root, '.tasks/SECOND/2.yml'), 'utf8')).toContain(
                            'SECOND-1',
                        );
                    });
                } finally {
                    await server.stop();
                }
            } finally {
                await primary.dispose();
            }
        } finally {
            await external.dispose();
        }
    });
});

describe.skipIf(!existsSync(resolveBinaryPath()))('Dependencies page diagram height (DEV-2483)', () => {
    it('fits its graph after a search that starts before the cards are measured', async ({ expect }) => {
        const workspace = await SmokeWorkspace.create({
            seedFiles: {
                '.tasks/SHOP/1.yml': task('Read files as text', 'relationships:\n  depends_on: [SHOP-2]\n'),
                '.tasks/SHOP/2.yml': task('Pick an encoding'),
            },
        });
        try {
            const server = await startLotarServer(workspace);
            try {
                await withBrowser({ context: { viewport: { width: 1920, height: 1000 } } }, async (context) => {
                    const page = await context.newPage();
                    // Card measurements wait until the test releases them, as when the search beats the first frame.
                    await page.addInitScript(() => {
                        const held: (() => void)[] = [];
                        let released = false;
                        const Native = window.ResizeObserver;
                        window.ResizeObserver = class extends Native {
                            constructor(callback: ResizeObserverCallback) {
                                super((entries, observer) => {
                                    if (released) callback(entries, observer);
                                    else held.push(() => callback(entries, observer));
                                });
                            }
                        };
                        Object.assign(window, {
                            releaseMeasurements: () => {
                                released = true;
                                for (const run of held.splice(0)) run();
                            },
                        });
                    });
                    await page.goto(`${server.url}/dependencies?project=SHOP`);
                    const diagram = page.locator('.dependency-diagram');
                    await diagram.waitFor();
                    const height = () => diagram.evaluate((element) => element.getBoundingClientRect().height);
                    const estimated = await height();

                    const reloaded = page.waitForResponse(
                        (response) =>
                            response.url().includes('/api/relationships/graph') && response.url().includes('files'),
                    );
                    // Typing searches by itself; Enter could open a suggested ticket instead.
                    await page.locator('.filter-bar__search-input').fill('files');
                    await reloaded;
                    await page.locator('.dependency-render:not([inert])').waitFor();
                    await page.evaluate(() =>
                        (window as unknown as { releaseMeasurements: () => void }).releaseMeasurements(),
                    );

                    const canvas = page.locator('.dependency-canvas');
                    await expect
                        .poll(() => canvas.evaluate((element) => element.getBoundingClientRect().height))
                        .toBeLessThan(estimated / 2);
                    // The box adds only the stage header and its border to the canvas.
                    const canvasHeight = await canvas.evaluate((element) => element.getBoundingClientRect().height);
                    expect((await height()) - canvasHeight).toBeLessThan(60);
                });
            } finally {
                await server.stop();
            }
        } finally {
            await workspace.dispose();
        }
    });
});
