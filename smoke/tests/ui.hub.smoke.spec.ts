import { existsSync } from 'node:fs';
import { readFile } from 'node:fs/promises';
import { join } from 'node:path';
import { describe, it } from 'vitest';
import { resolveBinaryPath } from '../helpers/binary.js';
import { openAgentSection } from '../helpers/agents-page.js';
import { startLotarServer } from '../helpers/server.js';
import { withBrowser } from '../helpers/ui.js';
import { SmokeWorkspace } from '../helpers/workspace.js';

const task = (title: string, description?: string) => `title: ${title}
status: Todo
priority: Medium
type: Feature
created: 2026-12-02T10:00:00Z
modified: 2026-12-02T10:00:00Z
${description ? `description: ${JSON.stringify(description)}\n` : ''}`;

describe.skipIf(!existsSync(resolveBinaryPath()))('hub', () => {
    it("shows tasks from both folders and edits a served folder's task in its repository", async ({ expect }) => {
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
                        // Whether the palette offers this action for the open task.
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
                        // DEV-1029: a served folder's ticket is edited in its own repository.
                        expect(await paletteOffers('task-move')).toBe(true);
                        await page.keyboard.press(isMac ? 'Meta+k' : 'Control+k');
                        await option('task-status-Done').click();
                        const secondFile = join(external.root, '.tasks/SECOND/1.yml');
                        await expect.poll(() => readFile(secondFile, 'utf8')).toContain('status: Done');
                        expect(existsSync(join(primary.root, '.tasks/SECOND'))).toBe(false);
                        await page.goto(`${server.url}/task/SECOND-2`);
                        await panel.getByText('Archived external ticket', { exact: true }).waitFor();
                        await panel.getByTestId('task-unarchive').click();
                        await expect.poll(() => existsSync(join(external.root, '.tasks/SECOND/2.yml'))).toBe(true);
                        await page.goto(`${server.url}/task/FIRST-1`);
                        await panel.getByText('Local hub ticket', { exact: true }).waitFor();
                        await panel.getByTestId('task-archive').waitFor();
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

    // DEV-1019: both repos have a guide.md; each ticket opens its own.
    it('opens a file named in an external ticket from its own repository', async ({ expect }) => {
        const external = await SmokeWorkspace.create({
            seedFiles: {
                '.tasks/SECOND/1.yml': task('External guide ticket', 'Read guide.md first.'),
                'guide.md': '# External guide\n',
            },
        });
        try {
            const primary = await SmokeWorkspace.create({
                seedFiles: {
                    '.tasks/config.yml': `repos:\n  external: ${JSON.stringify(external.root)}\nserver:\n  serve: [external]\n`,
                    '.tasks/FIRST/1.yml': task('Local guide ticket', 'Read guide.md first.'),
                    'guide.md': '# Primary guide\n',
                },
            });
            try {
                await Promise.all([primary.initGit(), external.initGit()]);
                const server = await startLotarServer(primary);
                try {
                    await withBrowser({}, async (context) => {
                        const page = await context.newPage();
                        const openGuide = async (id: string, heading: string) => {
                            await page.goto(`${server.url}/task/${id}`);
                            const link = page.locator('.task-panel__description-display a.file-ref', {
                                hasText: 'guide.md',
                            });
                            await link.waitFor({ timeout: 15_000 });
                            await link.click();
                            const viewer = page.getByRole('dialog', { name: 'File guide.md' });
                            await viewer.getByRole('heading', { name: heading }).waitFor({ timeout: 15_000 });
                            return viewer;
                        };

                        const viewer = await openGuide('SECOND-1', 'External guide');
                        expect(new URL(page.url()).searchParams.get('fileProject')).toBe('SECOND');
                        expect(await viewer.getByRole('link', { name: 'Download' }).getAttribute('href')).toContain(
                            'project=SECOND',
                        );
                        // A reload of the shared address still shows the external file.
                        await page.reload();
                        await page
                            .getByRole('dialog', { name: 'File guide.md' })
                            .getByRole('heading', { name: 'External guide' })
                            .waitFor({ timeout: 15_000 });

                        await openGuide('FIRST-1', 'Primary guide');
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

    // DEV-1145: a job on a served folder's ticket runs in that repository.
    it("runs a job on a served folder's ticket in its repository", async ({ expect }) => {
        const agents =
            'agent:\n  worktree:\n    enabled: false\nagents:\n  run:\n    runner: command\n    command: sh\n    args: [-c, "pwd > ran.txt"]\n';
        const external = await SmokeWorkspace.create({
            seedFiles: {
                '.tasks/config.yml': agents,
                '.tasks/SECOND/1.yml': task('External job ticket'),
            },
        });
        try {
            const primary = await SmokeWorkspace.create({
                seedFiles: {
                    '.tasks/config.yml': `repos:\n  external: ${JSON.stringify(external.root)}\nserver:\n  serve: [external]\n${agents}`,
                    '.tasks/FIRST/1.yml': task('Local job ticket'),
                },
            });
            try {
                await Promise.all([primary.initGit(), external.initGit()]);
                const server = await startLotarServer(primary);
                try {
                    await withBrowser({}, async (context) => {
                        const page = await context.newPage();
                        await page.goto(`${server.url}/agents`);
                        await page.getByRole('button', { name: 'Run agent', exact: true }).click();
                        const dialog = page.getByTestId('agent-run-dialog');
                        await dialog.locator('#agent-run-ticket').fill('SECOND-1');
                        await expect
                            .poll(() => dialog.locator('#agent-run-agent').getAttribute('data-value'))
                            .toBe('@run');
                        await dialog.getByRole('button', { name: 'Start job', exact: true }).click();
                        await openAgentSection(page, 'agent-history');
                        const finished = page.getByTestId('agent-history-job').first();
                        await expect.poll(() => finished.textContent(), { timeout: 20_000 }).toContain('✓ Done');
                        await expect.poll(() => finished.textContent()).toContain('External job ticket');
                    });
                    const ran = await readFile(join(external.root, 'ran.txt'), 'utf8');
                    expect(ran.trim()).toContain(external.root.split('/').pop());
                    expect(existsSync(join(primary.root, 'ran.txt'))).toBe(false);
                    expect(existsSync(join(external.root, '.tasks/@agent-logs'))).toBe(true);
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
