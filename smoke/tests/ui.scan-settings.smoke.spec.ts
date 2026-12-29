import fs from 'fs-extra';
import path from 'node:path';
import { describe, expect, it } from 'vitest';
import { startLotarServer } from '../helpers/server.js';
import { withPage } from '../helpers/ui.js';
import { SmokeWorkspace } from '../helpers/workspace.js';

// DEV-264: the Scan page's "Global" save writes the global config, sends only
// the setting that changed, and leaves counted-repetition regexes intact.
describe('Scan page scanner settings', () => {
    it('saves a Global change to the global config only, without pinning other values', async () => {
        const workspace = await SmokeWorkspace.create({
            seedFiles: {
                '.tasks/config.yml':
                    'default.project: SCAN\nscan:\n  ticket_patterns:\n  - "[A-Z]{2,5}-\\\\d+"\n  enable_mentions: true\n',
                '.tasks/SCAN/config.yml': 'project.name: Scan fixture\n',
            },
        });
        try {
            const server = await startLotarServer(workspace);
            try {
                await withPage(`${server.url}/scan`, async (page) => {
                    const requests: Record<string, unknown>[] = [];
                    page.on('request', (request) => {
                        if (new URL(request.url()).pathname === '/api/config/set')
                            requests.push(request.postDataJSON());
                    });
                    const patterns = page.getByTestId('scan-ticket-patterns');
                    await expect.poll(() => patterns.inputValue(), { timeout: 15_000 }).toBe('[A-Z]{2,5}-\\d+');

                    await page.locator('#scan-mentions').uncheck();
                    await page.getByRole('button', { name: 'Save', exact: true }).click();
                    await expect.poll(() => requests.length, { timeout: 10_000 }).toBe(1);
                    expect(requests[0]).toEqual({
                        values: { scan_enable_mentions: 'false' },
                        global: true,
                        expected_version: expect.any(String),
                    });

                    const globalPath = path.join(workspace.tasksDir, 'config.yml');
                    await expect
                        .poll(async () => fs.readFile(globalPath, 'utf8'), { timeout: 10_000 })
                        .toMatch(/enable_mentions: false/);
                    // Only the changed key is rewritten; the hand-written pattern stays (DEV-811).
                    expect(await fs.readFile(globalPath, 'utf8')).toContain('  - "[A-Z]{2,5}-\\\\d+"\n');
                    const projectConfig = await fs.readFile(
                        path.join(workspace.tasksDir, 'SCAN', 'config.yml'),
                        'utf8',
                    );
                    expect(projectConfig).not.toContain('scan');
                    expect(await page.getByTestId('scan-settings-error').count()).toBe(0);
                });
            } finally {
                await server.stop();
            }
        } finally {
            await workspace.dispose();
        }
    });

    it('keeps the project picker when the settings of a project cannot be loaded', async () => {
        const workspace = await SmokeWorkspace.create({
            seedFiles: {
                '.tasks/config.yml': 'default.project: SCAN\n',
                '.tasks/SCAN/config.yml': 'project.name: Scan fixture\n',
                '.tasks/BAD/config.yml': 'issue: [oops\n',
            },
        });
        try {
            const server = await startLotarServer(workspace);
            try {
                await withPage(`${server.url}/scan`, async (page) => {
                    const picker = page.getByTestId('scan-settings').getByLabel('Project');
                    const loadError = page.getByTestId('scan-config-error');
                    const patterns = page.getByTestId('scan-ticket-patterns');
                    await patterns.waitFor({ timeout: 15_000 });

                    await picker.selectOption('BAD');
                    await loadError.waitFor({ timeout: 10_000 });
                    expect(await loadError.textContent()).toContain('Invalid config YAML');
                    expect(await patterns.count()).toBe(0);
                    expect(await picker.inputValue()).toBe('BAD');

                    await picker.selectOption('SCAN');
                    await patterns.waitFor({ timeout: 10_000 });
                    expect(await loadError.count()).toBe(0);
                    expect(await picker.inputValue()).toBe('SCAN');
                });
            } finally {
                await server.stop();
            }
        } finally {
            await workspace.dispose();
        }
    });

    it('keeps a setting added to the file since the page loaded (DEV-2271)', async () => {
        const workspace = await SmokeWorkspace.create({
            seedFiles: { '.tasks/config.yml': 'default.project: SCAN\nscan:\n  signal_words: [TODO]\n' },
        });
        try {
            const server = await startLotarServer(workspace);
            try {
                await withPage(`${server.url}/scan`, async (page) => {
                    const mentions = page.locator('#scan-mentions');
                    const save = page.getByRole('button', { name: 'Save', exact: true });
                    // The box shows unchecked until the settings are loaded.
                    await expect.poll(() => mentions.isChecked(), { timeout: 15_000 }).toBe(true);
                    await mentions.uncheck();
                    const added = 'default.project: SCAN\nscan:\n  signal_words: [TODO, MEANWHILE]\n';
                    await workspace.write('.tasks/config.yml', added);
                    await save.click();

                    const alert = page
                        .getByRole('alert')
                        .filter({ hasText: 'settings changed since this page loaded' });
                    await alert.waitFor();
                    expect(await workspace.read('.tasks/config.yml')).toBe(added);
                    expect(await mentions.isChecked()).toBe(false);

                    await alert.getByRole('button', { name: 'Reload settings', exact: true }).click();
                    await alert.waitFor({ state: 'detached' });
                    await expect.poll(() => mentions.isChecked()).toBe(true);
                    await mentions.uncheck();
                    await save.click();
                    await expect.poll(() => workspace.read('.tasks/config.yml')).toContain('enable_mentions: false');
                    expect(await workspace.read('.tasks/config.yml')).toContain('MEANWHILE');
                });
            } finally {
                await server.stop();
            }
        } finally {
            await workspace.dispose();
        }
    });
});
