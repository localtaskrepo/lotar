import { existsSync } from 'node:fs';
import { describe, it } from 'vitest';
import { resolveBinaryPath } from '../helpers/binary.js';
import { startLotarServer } from '../helpers/server.js';
import { withBrowser } from '../helpers/ui.js';
import { SmokeWorkspace } from '../helpers/workspace.js';

const task = (title: string) => `title: ${title}
status: Todo
priority: Medium
type: Feature
created: 2026-12-02T10:00:00Z
modified: 2026-12-02T10:00:00Z
`;

describe.skipIf(!existsSync(resolveBinaryPath()))('read-only hub', () => {
    it('shows tasks from both folders and opens an external task', async ({ expect }) => {
        const external = await SmokeWorkspace.create({
            seedFiles: {
                '.tasks/SECOND/1.yml': task('External hub ticket'),
                '.tasks/SECOND/@archive/2.yml': task('Archived external ticket'),
            },
        });
        try {
            const primary = await SmokeWorkspace.create({
                seedFiles: {
                    '.tasks/config.yml': `repos:\n  external: ${JSON.stringify(external.root)}\nserver:\n  serve: [external]\n`,
                    '.tasks/FIRST/1.yml': task('Local hub ticket'),
                },
            });
            try {
                await Promise.all([primary.initGit(), external.initGit()]);
                const server = await startLotarServer(primary);
                try {
                    await withBrowser({}, async (context) => {
                        const page = await context.newPage();
                        const isMac = await page.evaluate(() => /mac/i.test(navigator.platform));
                        const input = page.getByTestId('command-palette-input');
                        const option = (id: string) => page.getByTestId(`command-palette-option-${id}`);
                        // The palette's actions for the open task: copy and view always, edits only where writable.
                        const paletteOffers = async (id: string) => {
                            await page.keyboard.press(isMac ? 'Meta+k' : 'Control+k');
                            await input.waitFor({ state: 'visible' });
                            await option('task-copy-id').waitFor();
                            const offered = (await option(id).count()) > 0;
                            await page.keyboard.press('Escape');
                            await input.waitFor({ state: 'detached' });
                            return offered;
                        };
                        await page.goto(server.url);
                        await page.getByText('Local hub ticket', { exact: true }).waitFor();
                        await page.getByText('External hub ticket', { exact: true }).waitFor();
                        await page.goto(`${server.url}/task/SECOND-1`);
                        const panel = page.locator('.task-panel');
                        await expect.poll(() => panel.innerText()).toContain('SECOND-1');
                        await panel.getByText('External hub ticket', { exact: true }).waitFor();
                        await panel.getByTestId('task-panel-read-only-badge').waitFor();
                        expect(await panel.getByTestId('task-archive').count()).toBe(0);
                        expect(await paletteOffers('task-status-Done')).toBe(false);
                        expect(await paletteOffers('task-move')).toBe(false);
                        await page.goto(`${server.url}/task/SECOND-2`);
                        await panel.getByText('Archived external ticket', { exact: true }).waitFor();
                        await panel.getByTestId('task-archived-banner').waitFor();
                        await expect
                            .poll(() => panel.getByTestId('task-archived-banner').innerText())
                            .toContain('another repository');
                        expect(await panel.getByTestId('task-unarchive').count()).toBe(0);
                        await page.goto(`${server.url}/task/FIRST-1`);
                        await panel.getByText('Local hub ticket', { exact: true }).waitFor();
                        await panel.getByTestId('task-archive').waitFor();
                        expect(await panel.getByTestId('task-panel-read-only-badge').count()).toBe(0);
                        expect(await paletteOffers('task-status-Done')).toBe(true);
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
