import { readFile } from 'node:fs/promises';
import path from 'node:path';
import { describe, it } from 'vitest';
import { startLotarServer } from '../helpers/server.js';
import { withPage } from '../helpers/ui.js';
import { SmokeWorkspace } from '../helpers/workspace.js';

describe('Scan of several comments on one line (DEV-2270)', () => {
    it('applies the picked finding and leaves the other on its line', async ({ expect }) => {
        const workspace = await SmokeWorkspace.create({
            seedFiles: {
                '.tasks/config.yml': 'default.project: SCAN\ndefault.reporter: fixture-user\n',
                '.tasks/SCAN/config.yml': 'project.name: Scan fixture\n',
                'src/a.c': 'int x; /* TODO: alpha */ int y; // FIXME: beta\n',
            },
        });
        try {
            const server = await startLotarServer(workspace);
            try {
                await withPage(`${server.url}/scan`, async (page) => {
                    await page.getByLabel('Paths', { exact: true }).fill('src');
                    await page.getByRole('button', { name: 'Dry run', exact: true }).click();
                    const entries = page.locator('.scan-entry');
                    const beta = entries.filter({ has: page.getByText('beta', { exact: true }) });
                    await beta.getByRole('button', { name: 'Apply', exact: true }).click();
                    await beta.getByText('Created: SCAN-1').waitFor();
                    const alpha = entries.filter({ has: page.getByText('alpha', { exact: true }) });
                    expect(await alpha.getByText('Created:').count()).toBe(0);
                    expect(await alpha.getByRole('button', { name: 'Apply', exact: true }).isVisible()).toBe(true);
                });
                const source = await readFile(path.join(workspace.root, 'src/a.c'), 'utf8');
                expect(source).toBe('int x; /* TODO: alpha */ int y; // FIXME (SCAN-1): beta\n');
            } finally {
                await server.stop();
            }
        } finally {
            await workspace.dispose();
        }
    });
});
