import { existsSync } from 'node:fs';
import { describe, it } from 'vitest';
import { resolveBinaryPath } from '../helpers/binary.js';
import { startLotarServer } from '../helpers/server.js';
import { withBrowser } from '../helpers/ui.js';
import { SmokeWorkspace } from '../helpers/workspace.js';

const task = (title: string) => {
    const at = new Date().toISOString();
    return `title: ${title}
status: Todo
priority: Medium
type: Feature
created: ${at}
modified: ${at}
history:
- at: ${at}
  actor: tester
  changes:
  - field: created
`;
};

describe.skipIf(!existsSync(resolveBinaryPath()))('recent activity on a hub (DEV-2069)', () => {
    it("lists the changes of every served repo, not only the server's own", async ({ expect }) => {
        const external = await SmokeWorkspace.create({ seedFiles: { '.tasks/SECOND/1.yml': task('Served ticket') } });
        try {
            const primary = await SmokeWorkspace.create({
                seedFiles: {
                    '.tasks/FIRST/1.yml': task('Own ticket'),
                    '.tasks/config.yml': `repos:\n  external: ${JSON.stringify(external.root)}\nserver:\n  serve: [external]\n`,
                },
            });
            try {
                // Commits the seeded tickets too.
                await Promise.all([primary.initGit(), external.initGit()]);
                const server = await startLotarServer(primary);
                try {
                    await withBrowser({}, async (context) => {
                        const page = await context.newPage();
                        await page.goto(server.url);
                        await page.getByRole('button', { name: 'Activity', exact: true }).click();
                        const drawer = page.getByRole('dialog', { name: 'Recent activity' });
                        await drawer.getByRole('button', { name: 'SECOND-1', exact: true }).waitFor();
                        expect(await drawer.getByRole('button', { name: 'FIRST-1', exact: true }).count()).toBe(1);
                        expect(await drawer.innerText()).toContain('Served ticket');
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
