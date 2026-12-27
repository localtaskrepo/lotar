import { describe, it } from 'vitest';
import { stringify } from 'yaml';
import { startLotarServer } from '../helpers/server.js';
import { withPage } from '../helpers/ui.js';
import { SmokeWorkspace } from '../helpers/workspace.js';

function seed(): Record<string, string> {
    const files: Record<string, string> = { '.tasks/config.yml': stringify({ default: { reporter: 'Fixture' } }) };
    for (const [number, title, assignee] of [
        [1, 'Assigned task', 'alice'],
        [2, 'Unassigned task', undefined],
        [3, 'Old none task', 'none'],
    ] as const) {
        files[`.tasks/ALPHA/${number}.yml`] = stringify({
            title,
            status: 'Todo',
            priority: 'Medium',
            type: 'Feature',
            created: '2026-01-01T00:00:00Z',
            modified: '2026-01-01T00:00:00Z',
            ...(assignee ? { assignee } : {}),
        });
    }
    return files;
}

describe.concurrent('Search box: tickets without an assignee (DEV-1961)', () => {
    it('gives the same tickets for none, unassigned, __none__ and the No assignee filter', async ({ expect }) => {
        const workspace = await SmokeWorkspace.create({ seedFiles: seed() });
        try {
            const server = await startLotarServer(workspace);
            try {
                await withPage(`${server.url}/`, async (page) => {
                    const search = page.getByTestId('filter-search');
                    const shown = async () => {
                        const titles = ['Assigned task', 'Unassigned task', 'Old none task'];
                        const counts = await Promise.all(
                            titles.map((title) => page.getByText(title, { exact: true }).count()),
                        );
                        return titles.filter((_, index) => counts[index]);
                    };
                    const all = ['Assigned task', 'Unassigned task', 'Old none task'];
                    const unassigned = ['Unassigned task', 'Old none task'];
                    await expect.poll(shown).toEqual(all);

                    for (const word of ['none', 'unassigned', '__none__']) {
                        for (const [term, expected] of [
                            [`assignee:${word}`, unassigned],
                            [`-assignee:${word}`, ['Assigned task']],
                        ] as const) {
                            await search.fill(term);
                            await search.press('Enter');
                            await expect.poll(shown, { message: term }).toEqual(expected);
                            await page.getByRole('button', { name: /^Remove filter/ }).click();
                            await expect.poll(shown).toEqual(all);
                        }
                    }

                    await page.getByTestId('filter-toggle').click();
                    await page.getByRole('button', { name: 'No assignee', exact: true }).click();
                    await expect.poll(shown).toEqual(unassigned);
                });
            } finally {
                await server.stop();
            }
        } finally {
            await workspace.dispose();
        }
    });
});
