import { readFileSync } from 'node:fs';
import { expect as playwrightExpect } from '@playwright/test';
import { describe, it } from 'vitest';
import { startLotarServer } from '../helpers/server.js';
import { withPage } from '../helpers/ui.js';
import { SmokeWorkspace } from '../helpers/workspace.js';

const expect = playwrightExpect.configure({ timeout: 15_000 });

const THEMES_CSS = readFileSync(new URL('../../view/themes.css', import.meta.url), 'utf8');
const THEMES = [...new Set([...THEMES_CSS.matchAll(/data-theme-name='([a-z-]+)'/g)].map((match) => match[1]!))];

const STATUSES = ['partial', 'failed', 'ok', 'unknown'];

/** A project name too long for the row: its pill is cut off, the status pill is not. */
const LONG_PROJECT = 'a-project-with-a-name-far-longer-than-its-report';

function report(status: string, index: number): string {
    return [
        `id: ${status}`,
        `created_at: 2026-12-1${index}T10:00:00Z`,
        `status: ${status}`,
        'direction: pull',
        'provider: github',
        'remote: example',
        `project: ${status === 'failed' ? LONG_PROJECT : 'PILLTEST'}`,
        'dry_run: false',
        'summary: { created: 1, updated: 12, skipped: 3, failed: 2 }',
        '',
    ].join('\n');
}

describe('Sync report status pills (DEV-2121)', () => {
    it('keeps every pill on one line and inside its report in each theme and width', async () => {
        const workspace = await SmokeWorkspace.create({
            seedFiles: {
                '.tasks/config.yml': 'remotes: {}\n',
                '.tasks/PILLTEST/config.yml': 'project_name: Pill test\n',
                ...Object.fromEntries(
                    STATUSES.map((status, index) => [`.tasks/@reports/${status}.yml`, report(status, index)]),
                ),
            },
        });
        try {
            const server = await startLotarServer(workspace);
            try {
                await withPage(`${server.url}/sync`, async (page) => {
                    expect(THEMES).toContain('paper');
                    const problems: string[] = [];
                    for (const width of [1920, 1440, 390]) {
                        await page.setViewportSize({ width, height: 900 });
                        // The page settles its layout for a width when it loads.
                        await page.reload();
                        await expect(page.locator('.report-item')).toHaveCount(STATUSES.length);
                        await expect(page.locator('.report-item').getByText('Some failed')).toBeVisible();
                        for (const theme of THEMES) {
                            const found = await page.evaluate((name) => {
                                document.documentElement.dataset.themeName = name;
                                return [...document.querySelectorAll('.report-item .pill')].flatMap((pill) => {
                                    const text = pill.textContent.trim();
                                    const range = document.createRange();
                                    range.selectNodeContents(pill);
                                    const lines = new Set(
                                        [...range.getClientRects()].map((rect) => Math.round(rect.top)),
                                    );
                                    const item = pill.closest('.report-item')!.getBoundingClientRect();
                                    const wrapped = lines.size === 1 ? [] : [`${text}: ${lines.size} lines`];
                                    const outside = pill.getBoundingClientRect().right > item.right;
                                    return outside ? [...wrapped, `${text}: outside its report`] : wrapped;
                                });
                            }, theme);
                            problems.push(...found.map((problem) => `${theme} ${width}: ${problem}`));
                        }
                    }
                    expect(problems).toEqual([]);
                });
            } finally {
                await server.stop();
            }
        } finally {
            await workspace.dispose();
        }
    });
});
