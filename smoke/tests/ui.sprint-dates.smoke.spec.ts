import { describe, expect, it } from 'vitest';
import { startLotarServer } from '../helpers/server.js';
import { withBrowser } from '../helpers/ui.js';
import { SmokeWorkspace } from '../helpers/workspace.js';

describe.concurrent('sprint dates in another time zone (DEV-1799)', () => {
    it('shows a date as given and a timestamp in the browser zone', async () => {
        const workspace = await SmokeWorkspace.create({
            name: 'sprint-dates-',
            seedFiles: {
                '.tasks/config.yml': 'default.project: DAY\n',
                '.tasks/DAY/config.yml': 'project.name: Days\n',
                '.tasks/@sprints/1.yml':
                    'plan:\n  label: Dates\n  starts_at: 2026-12-21\n  ends_at: 2026-12-25\nactual:\n  started_at: 2026-12-21\n',
                '.tasks/@sprints/2.yml':
                    'plan:\n  label: Times\n  starts_at: 2026-12-21T00:00:00+01:00\n  ends_at: 2026-12-25T00:00:00+01:00\n',
            },
        });
        try {
            const server = await startLotarServer(workspace, { env: { TZ: 'Europe/Berlin' } });
            try {
                await withBrowser({}, async (_context, browser) => {
                    const context = await browser.newContext({ timezoneId: 'America/Los_Angeles', locale: 'en-US' });
                    try {
                        const page = await context.newPage();
                        await page.goto(`${server.url}/sprints`);
                        const meta = (id: number) => page.locator(`[data-sprint-id="${id}"] .group-meta`).first();
                        await meta(1).waitFor({ state: 'visible', timeout: 15_000 });
                        const dates = await meta(1).innerText();
                        expect(dates).toContain('Dec 21, 2026');
                        expect(dates).toContain('Dec 25, 2026');
                        const times = await meta(2).innerText();
                        expect(times).toContain('Dec 20, 2026');
                        expect(times).toContain('Dec 24, 2026');
                    } finally {
                        await context.close();
                    }
                });
            } finally {
                await server.stop();
            }
        } finally {
            await workspace.dispose();
        }
    });
});
