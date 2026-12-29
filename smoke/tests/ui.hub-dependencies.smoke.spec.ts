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
