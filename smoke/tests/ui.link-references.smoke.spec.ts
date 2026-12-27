import { expect as playwrightExpect } from '@playwright/test';
import { describe, it } from 'vitest';
import { startLotarServer } from '../helpers/server.js';
import { withPage } from '../helpers/ui.js';
import { SmokeWorkspace } from '../helpers/workspace.js';

const expect = playwrightExpect.configure({ timeout: 15_000 });

const STORED_SCRIPT_LINK = 'java\tscript:alert(1)';
const WEB_LINK = 'https://example.com/spec';

describe('DEV-1958 link references in the task panel', () => {
    it('shows a stored script link as removable text and other links as links', async () => {
        const workspace = await SmokeWorkspace.create({ name: 'link-refs-ui-' });
        try {
            const task = await workspace.addTask('Read the spec', { args: ['--project=REF', '--reporter=Smoke'] });
            const file = `.tasks/REF/${task.id.split('-')[1]}.yml`;
            await workspace.write(
                file,
                `${await workspace.read(file)}references:\n- link: ${JSON.stringify(STORED_SCRIPT_LINK)}\n- link: ${WEB_LINK}\n`,
            );
            const server = await startLotarServer(workspace);
            try {
                await withPage(`${server.url}/?project=REF&taskPanel=${task.id}`, async (page) => {
                    const chips = page.locator('.task-panel__attachment-chip');
                    await expect(chips).toHaveCount(2);
                    await expect(chips.nth(0)).toContainText('script:alert(1)');
                    await expect(chips.nth(0).locator('a')).toHaveCount(0);
                    await expect(chips.nth(1).locator('a')).toHaveAttribute('href', WEB_LINK);

                    await page.locator('.task-panel__tab', { hasText: 'References' }).click();
                    const rows = page.locator('.task-panel__reference-item');
                    await expect(rows).toHaveCount(2);
                    await expect(rows.nth(0)).toContainText('script:alert(1)');
                    await expect(rows.nth(0).locator('a')).toHaveCount(0);
                    await expect(rows.nth(1).locator('a')).toHaveAttribute('href', WEB_LINK);

                    await chips
                        .nth(0)
                        .getByRole('button', { name: /^Remove link java\s?script:alert\(1\)$/ })
                        .click();
                    await expect(chips).toHaveCount(1);
                    await expect(rows).toHaveCount(1);
                    await expect(chips.locator('a')).toHaveAttribute('href', WEB_LINK);
                });
            } finally {
                await server.stop();
            }
        } finally {
            await workspace.dispose();
        }
    });
});
