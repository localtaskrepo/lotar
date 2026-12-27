import { writeFile } from 'node:fs/promises';
import path from 'node:path';
import { describe, it } from 'vitest';
import { startLotarServer } from '../helpers/server.js';
import { withPage } from '../helpers/ui.js';
import { SmokeWorkspace } from '../helpers/workspace.js';

describe.concurrent('Scan of files read only in part (DEV-1899)', () => {
    it('counts them on the Scan page and lists where reading stopped', async ({ expect }) => {
        const workspace = await SmokeWorkspace.create({
            seedFiles: {
                '.tasks/config.yml': 'default.project: SCAN\ndefault.reporter: fixture-user\n',
                '.tasks/SCAN/config.yml': 'project.name: Scan fixture\n',
                'src/half.ts': 'const half = total / 2;\n// TODO: after a division\n',
                'src/regex.ts': 'let a;\nconst r = /[/;\n// TODO: not read\n',
            },
        });
        try {
            const server = await startLotarServer(workspace);
            try {
                await withPage(`${server.url}/scan`, async (page) => {
                    await page.getByLabel('Paths', { exact: true }).fill('src');
                    await page.getByRole('button', { name: 'Dry run', exact: true }).click();
                    await page.getByText('after a division', { exact: true }).waitFor();
                    const partial = page.getByTestId('scan-partial');
                    const summary = partial.getByText('1 file read only in part');
                    const listed = partial.getByRole('listitem');
                    expect(await listed.isVisible()).toBe(false);
                    await summary.click();
                    await listed.waitFor();
                    expect(await listed.innerText()).toBe('src/regex.ts:2');
                });
            } finally {
                await server.stop();
            }
        } finally {
            await workspace.dispose();
        }
    });

    it('counts and lists files scan could not read (DEV-2041)', async ({ expect }) => {
        const workspace = await SmokeWorkspace.create({
            seedFiles: {
                '.tasks/config.yml': 'default.project: SCAN\ndefault.reporter: fixture-user\n',
                '.tasks/SCAN/config.yml': 'project.name: Scan fixture\n',
                'src/read.ts': '// TODO: in a readable file\n',
            },
        });
        try {
            await writeFile(path.join(workspace.root, 'src/latin.js'), Buffer.from('// TODO: caf\xe9\n', 'latin1'));
            const server = await startLotarServer(workspace);
            try {
                await withPage(`${server.url}/scan`, async (page) => {
                    await page.getByLabel('Paths', { exact: true }).fill('src');
                    await page.getByRole('button', { name: 'Dry run', exact: true }).click();
                    await page.getByText('in a readable file', { exact: true }).waitFor();
                    const unread = page.getByTestId('scan-unread');
                    await unread.getByText('1 file could not be read').click();
                    const listed = unread.getByRole('listitem');
                    await listed.waitFor();
                    expect(await listed.innerText()).toBe('src/latin.js: not valid UTF-8');
                });
            } finally {
                await server.stop();
            }
        } finally {
            await workspace.dispose();
        }
    });
});
