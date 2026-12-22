import { expect as playwrightExpect } from '@playwright/test';
import { describe, it } from 'vitest';
import { startLotarServer } from '../helpers/server.js';
import { withPage } from '../helpers/ui.js';
import { SmokeWorkspace } from '../helpers/workspace.js';

const expect = playwrightExpect.configure({ timeout: 15_000 });

describe('UI calendar hover card (DEV-1571)', () => {
    it('keeps a card with more content than fits inside the window, showing its start', async () => {
        const workspace = await SmokeWorkspace.create();
        try {
            const task = await workspace.addTask(`Long title ${'that keeps going '.repeat(300)}`, {
                args: ['--due=today'],
            });
            const server = await startLotarServer(workspace);
            try {
                await withPage(`${server.url}/calendar`, async (page) => {
                    await page.setViewportSize({ width: 1280, height: 800 });
                    await page.locator('.task-inline', { hasText: task.id }).hover();
                    const card = page.locator('.task-hover-card.is-open');
                    await expect(card).toBeVisible();
                    // Polled: the card moves into place, then slides in.
                    await expect.poll(async () => (await card.boundingBox())?.y).toBe(8);
                    expect((await card.boundingBox())?.height).toBe(784);
                    await expect(card.locator('.task-hover-card__id')).toBeInViewport();
                });
            } finally {
                await server.stop();
            }
        } finally {
            await workspace.dispose();
        }
    });
});
