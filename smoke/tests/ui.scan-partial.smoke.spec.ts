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
});
