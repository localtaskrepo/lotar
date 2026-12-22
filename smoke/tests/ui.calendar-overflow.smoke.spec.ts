import { describe, it } from 'vitest';
import { startLotarServer } from '../helpers/server.js';
import { withPage } from '../helpers/ui.js';
import { SmokeWorkspace } from '../helpers/workspace.js';

// DEV-1581: a day with more tickets than fit says how many it hides, in a row the reader can see.
const DAYS: Record<string, number> = { '2026-12-08': 3, '2026-12-09': 7, '2026-12-10': 12 };
const WIDTHS = [1920, 1440, 390];

function seedFiles(): Record<string, string> {
    const files: Record<string, string> = {
        '.tasks/config.yml': 'default:\n  project: DEMO\n',
        // Many pills on one day leave the ticket list hardly any room.
        '.tasks/@sprints/1.yml': 'plan:\n  label: Sprint 1\n  starts_at: 2026-12-10\n  ends_at: 2026-12-10\n',
    };
    for (let id = 2; id <= 6; id += 1) {
        files[`.tasks/@sprints/${id}.yml`] = files['.tasks/@sprints/1.yml']!.replace('Sprint 1', `Sprint ${id}`);
    }
    let number = 0;
    for (const [day, count] of Object.entries(DAYS)) {
        for (let index = 0; index < count; index += 1) {
            number += 1;
            files[`.tasks/DEMO/${number}.yml`] =
                `title: Example ticket ${number}\nstatus: Todo\npriority: Medium\ntype: Feature\n` +
                `created: 2026-12-01T00:00:00Z\nmodified: 2026-12-01T00:00:00Z\ndue_date: ${day}\n`;
        }
    }
    return files;
}

interface DayReport {
    shown: number;
    /** The number in the row, 0 without a row. */
    hidden: number;
    rowHeight: number;
    /** The row's whole text fits its line. */
    textFits: boolean;
    /** The row lies inside both its list and its day cell. */
    inside: boolean;
}

/** Runs in the page: what one day cell shows. */
function measureDay(date: string): DayReport {
    const cell = document.querySelector<HTMLElement>(`.cell.day[data-date="${date}"]`)!;
    const list = cell.querySelector('.tasks')!;
    const row = list.querySelector<HTMLElement>('li.more');
    const box = row?.getBoundingClientRect();
    const within = (outer: DOMRect) => !box || (box.top >= outer.top - 1 && box.bottom <= outer.bottom + 1);
    return {
        shown: list.querySelectorAll('.task-item:not(.task-list-leave-active)').length,
        hidden: Number(row?.innerText.match(/\d+/)?.[0] ?? 0),
        rowHeight: box?.height ?? 0,
        textFits: !row || row.scrollWidth <= row.clientWidth,
        inside: within(list.getBoundingClientRect()) && within(cell.getBoundingClientRect()),
    };
}

describe.concurrent('UI calendar overflow smoke scenarios', () => {
    it('shows the "more tickets" row in full, with the right count, at every width', async ({ expect }) => {
        const workspace = await SmokeWorkspace.create({ name: 'calendar-overflow-', seedFiles: seedFiles() });
        try {
            const server = await startLotarServer(workspace);
            try {
                for (const sprints of ['', '&sprints=1']) {
                    await withPage(`${server.url}/calendar?month=2026-12&project=DEMO${sprints}`, async (page) => {
                        if (sprints) await page.locator('.sprint-pill').nth(5).waitFor();
                        // Widths change on the open page, so a resize must measure again too.
                        for (const width of WIDTHS) {
                            await page.setViewportSize({ width, height: 900 });
                            for (const [day, total] of Object.entries(DAYS)) {
                                if (total === 3 && width === 390) continue;
                                const overflows = total > 3;
                                await expect
                                    .poll(
                                        async () => {
                                            const seen = await page.evaluate(measureDay, day);
                                            return {
                                                total: seen.shown + seen.hidden,
                                                overflows: seen.hidden > 0,
                                                readable: !overflows || seen.rowHeight >= 16,
                                                textFits: seen.textFits,
                                                inside: seen.inside,
                                            };
                                        },
                                        { message: `${day} at ${width} px ${sprints}`, timeout: 10_000 },
                                    )
                                    .toEqual({ total, overflows, readable: true, textFits: true, inside: true });
                            }
                        }
                        await page.locator('.cell.day[data-date="2026-12-10"] li.more').click();
                        await expect.poll(() => page.locator('.calendar-day-dialog__item').count()).toBe(12);
                    });
                }
            } finally {
                await server.stop();
            }
        } finally {
            await workspace.dispose();
        }
    });
});
