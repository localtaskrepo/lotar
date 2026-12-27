import { expect as playwrightExpect } from '@playwright/test';
import { describe, it } from 'vitest';
import { startLotarServer } from '../helpers/server.js';
import { withPage } from '../helpers/ui.js';
import { SmokeWorkspace } from '../helpers/workspace.js';

const expect = playwrightExpect.configure({ timeout: 15_000 });

describe('UI overdue text contrast (DEV-2088)', () => {
    it('shows an overdue ticket on the Calendar at 4.5:1 or more in the default light theme', async () => {
        const workspace = await SmokeWorkspace.create();
        try {
            const task = await workspace.addTask('Renew the certificate', { args: ['--due=2026-06-15'] });
            const server = await startLotarServer(workspace);
            try {
                await withPage(
                    server.url,
                    async (page) => {
                        await page.clock.setFixedTime(new Date(2026, 5, 17, 12));
                        await page.goto(`${server.url}/calendar`);
                        const item = page.locator('.task-item.is-overdue', { hasText: task.id });
                        await expect(item).toBeVisible();
                        const root = page.locator('html');
                        await expect(root).toHaveAttribute('data-theme-name', 'classic');
                        await expect(root).toHaveAttribute('data-mode', 'light');

                        for (const part of ['.id', '.title']) {
                            const ratio = await item.locator(part).evaluate((element) => {
                                const canvas = document.createElement('canvas');
                                canvas.width = canvas.height = 1;
                                const ctx = canvas.getContext('2d', { willReadFrequently: true })!;
                                const layers: string[] = [];
                                for (let node: Element | null = element; node; node = node.parentElement) {
                                    layers.unshift(getComputedStyle(node).backgroundColor);
                                }
                                const paint = (colors: string[]) => {
                                    for (const color of colors) {
                                        ctx.fillStyle = color;
                                        ctx.fillRect(0, 0, 1, 1);
                                    }
                                    const [r, g, b] = [...ctx.getImageData(0, 0, 1, 1).data].map((v) => {
                                        const c = v / 255;
                                        return c <= 0.04045 ? c / 12.92 : ((c + 0.055) / 1.055) ** 2.4;
                                    });
                                    return 0.2126 * r! + 0.7152 * g! + 0.0722 * b!;
                                };
                                const background = paint(['#ffffff', ...layers]);
                                const text = paint([getComputedStyle(element).color]);
                                return (Math.max(background, text) + 0.05) / (Math.min(background, text) + 0.05);
                            });
                            expect(ratio, part).toBeGreaterThanOrEqual(4.5);
                        }
                    },
                    { context: { colorScheme: 'light' } },
                );
            } finally {
                await server.stop();
            }
        } finally {
            await workspace.dispose();
        }
    });
});
