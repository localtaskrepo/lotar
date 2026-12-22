import { existsSync } from 'node:fs';
import { readFile } from 'node:fs/promises';
import { join } from 'node:path';
import { describe, it } from 'vitest';
import { resolveBinaryPath } from '../helpers/binary.js';
import { startLotarServer } from '../helpers/server.js';
import { html5DragAndDrop, withBrowser } from '../helpers/ui.js';
import { SmokeWorkspace } from '../helpers/workspace.js';

const task = (title: string) => `title: ${title}
status: Todo
priority: Medium
type: Feature
created: 2026-12-02T10:00:00Z
modified: 2026-12-02T10:00:00Z
`;

/** A ticket, a release, a sprint and a sync report; every folder numbers its own from 1. */
const records = (project: string, version: string) => ({
    [`.tasks/${project}/1.yml`]: task(`${project} ticket`),
    '.tasks/@releases/1.yml': `version: ${version}\n`,
    '.tasks/@sprints/1.yml': `plan:\n  label: ${project} sprint\n  length: 1w\nactual:\n  started_at: ${new Date().toISOString()}\n`,
    [`.tasks/@reports/${project}.yml`]: `id: ${project}
created_at: 2026-12-02T10:00:00Z
status: ok
direction: pull
provider: github
remote: ${project}-remote
project: ${project}
dry_run: false
summary:
  created: 0
  updated: 0
  skipped: 0
  failed: 0
`,
});

describe.skipIf(!existsSync(resolveBinaryPath()))('hub releases, sprints and sync reports (DEV-1575)', () => {
    it("shows every folder's records and writes to the folder each belongs to", async ({ expect }) => {
        const external = await SmokeWorkspace.create({ seedFiles: records('SECOND', '1.0.0') });
        try {
            const primary = await SmokeWorkspace.create({
                seedFiles: {
                    ...records('FIRST', '2.0.0'),
                    '.tasks/config.yml': `repos:\n  external: ${JSON.stringify(external.root)}\nserver:\n  serve: [external]\n`,
                },
            });
            try {
                await Promise.all([primary.initGit(), external.initGit()]);
                const server = await startLotarServer(primary);
                try {
                    await withBrowser({}, async (context) => {
                        const page = await context.newPage();
                        const served = () => readFile(join(external.root, '.tasks/SECOND/1.yml'), 'utf8');

                        // Releases: both number 1, each with its project; a ticket joins only its own folder's.
                        await page.goto(`${server.url}/releases`);
                        const release = (version: string) =>
                            page.getByTestId('release-group').filter({
                                has: page.getByRole('heading', { name: version, exact: true }),
                            });
                        await expect
                            .poll(() => release('1.0.0').getByTestId('release-projects').innerText())
                            .toContain('SECOND');
                        expect(await release('2.0.0').getByTestId('release-projects').innerText()).toContain('FIRST');
                        const ownKey = await release('2.0.0').getAttribute('data-release-id');
                        const servedKey = await release('1.0.0').getAttribute('data-release-id');
                        const row = '[data-release-id="backlog"] tr[data-task-id="SECOND-1"]';
                        await page.locator(row).waitFor();
                        await html5DragAndDrop(page, row, `[data-release-id="${ownKey}"]`);
                        await html5DragAndDrop(page, row, `[data-release-id="${servedKey}"]`);
                        await release('1.0.0').locator('tr[data-task-id="SECOND-1"]').waitFor();
                        expect(await release('2.0.0').locator('tr[data-task-id]').count()).toBe(0);
                        expect(await served()).toMatch(/releases:\s+- 1\b/);

                        await page.getByTestId('release-create').click();
                        await page.getByTestId('release-form-version').fill('1.1.0');
                        await page.getByTestId('release-form-project').selectOption('SECOND');
                        await page.getByTestId('release-form-submit').click();
                        await release('1.1.0').waitFor();
                        expect(existsSync(join(external.root, '.tasks/@releases/2.yml'))).toBe(true);
                        expect(existsSync(join(primary.root, '.tasks/@releases/2.yml'))).toBe(false);

                        // One project's page has only its folder's releases.
                        await page.getByTestId('release-project').selectOption('FIRST');
                        await expect.poll(() => release('1.0.0').count()).toBe(0);
                        await release('2.0.0').waitFor();

                        // Sprints.
                        await page.goto(`${server.url}/sprints`);
                        const sprint = (project: string) =>
                            page.locator('[data-sprint-id]').filter({
                                has: page.getByRole('heading', { name: `${project} sprint` }),
                            });
                        await expect
                            .poll(() => sprint('SECOND').locator('.group-header').innerText())
                            .toMatch(/project\s+SECOND/i);
                        const key = async (project: string) => sprint(project).getAttribute('data-sprint-id');
                        const open = '[data-sprint-id="backlog"] tr[data-task-id="SECOND-1"]';
                        await page.locator(open).waitFor();
                        await html5DragAndDrop(page, open, `[data-sprint-id="${await key('FIRST')}"]`);
                        await html5DragAndDrop(page, open, `[data-sprint-id="${await key('SECOND')}"]`);
                        await sprint('SECOND').locator('tr[data-task-id="SECOND-1"]').waitFor();
                        expect(await sprint('FIRST').locator('tr[data-task-id]').count()).toBe(0);
                        await expect
                            .poll(() => readFile(join(external.root, '.tasks/@sprints/1.yml'), 'utf8'))
                            .toContain('SECOND-1');

                        // Sync reports.
                        await page.goto(`${server.url}/sync`);
                        await page.locator('.report-item', { hasText: 'FIRST-remote' }).waitFor();
                        await page.locator('.report-item', { hasText: 'SECOND-remote' }).click();
                        await page.locator('.report-item.active', { hasText: 'SECOND-remote' }).waitFor();
                        expect(await page.getByText('Failed to load report').count()).toBe(0);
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
