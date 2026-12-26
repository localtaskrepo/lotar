import { describe, it } from 'vitest';
import { startLotarServer } from '../helpers/server.js';
import { withPage } from '../helpers/ui.js';
import { SmokeWorkspace } from '../helpers/workspace.js';

// DEV-1855: a sprint planned by length was drawn one day too long, onto the first day of the next one.
describe.concurrent('UI calendar sprint length smoke scenarios', () => {
    it('back-to-back sprints share no day, a planned end is still the last day', async ({ expect }) => {
        const workspace = await SmokeWorkspace.create({
            name: 'calendar-sprint-length-',
            seedFiles: {
                '.tasks/config.yml': 'default:\n  project: DEMO\n',
                '.tasks/@sprints/1.yml': 'plan:\n  label: First\n  starts_at: 2027-01-04\n  length: 2w\n',
                '.tasks/@sprints/2.yml': 'plan:\n  label: Second\n  starts_at: 2027-01-18\n  length: 1w\n',
                '.tasks/@sprints/3.yml': 'plan:\n  label: Dated\n  starts_at: 2027-01-04\n  ends_at: 2027-01-18\n',
            },
        });
        try {
            const server = await startLotarServer(workspace);
            try {
                await withPage(`${server.url}/calendar?month=2027-01&project=DEMO&sprints=1`, async (page) => {
                    const daysOf = (id: number) =>
                        page
                            .locator(`.cell.day:has([data-sprint-id="${id}"])`)
                            .evaluateAll((cells) => cells.map((cell) => cell.getAttribute('data-date')));
                    const january = (from: number, to: number) =>
                        Array.from(
                            { length: to - from + 1 },
                            (_, index) => `2027-01-${String(from + index).padStart(2, '0')}`,
                        );
                    await page.locator('.sprint-pill').first().waitFor();
                    await expect.poll(() => daysOf(1)).toEqual(january(4, 17));
                    await expect.poll(() => daysOf(2)).toEqual(january(18, 24));
                    await expect.poll(() => daysOf(3)).toEqual(january(4, 18));
                });
            } finally {
                await server.stop();
            }
        } finally {
            await workspace.dispose();
        }
    });
});
