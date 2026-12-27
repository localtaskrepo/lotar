import type { Page } from '@playwright/test';
import { describe, it } from 'vitest';
import { startLotarServer } from '../helpers/server.js';
import { withPage } from '../helpers/ui.js';
import { SmokeWorkspace } from '../helpers/workspace.js';

// DEV-2067: the task panel announces itself as a modal dialog, so the keyboard enters it, stays in it and goes
// back to the control that opened it.

function focusIn(page: Page, selector: string): Promise<boolean> {
    return page.evaluate((target) => !!document.activeElement?.closest(target), selector);
}

describe('UI task panel keyboard focus', () => {
    it('moves focus in, keeps Tab inside and returns focus on every way to close', async ({ expect }) => {
        const workspace = await SmokeWorkspace.create();
        try {
            const task = await workspace.addTask('Keyboard panel task', { args: ['--project=PFO'] });
            await workspace.addTask('Another panel task', { args: ['--project=PFO'] });
            const server = await startLotarServer(workspace);
            try {
                await withPage(`${server.url}/?project=PFO`, async (page) => {
                    await page.setViewportSize({ width: 1440, height: 900 });
                    const panel = page.locator('.task-panel');
                    const row = page.locator('tr[tabindex]', { hasText: 'Keyboard panel task' });
                    const open = async () => {
                        await row.focus();
                        await page.keyboard.press('Enter');
                        await panel.waitFor();
                        await panel.getByPlaceholder('Title').waitFor();
                        await expect.poll(() => focusIn(page, '.task-panel')).toBe(true);
                    };
                    const closed = async () => {
                        await panel.waitFor({ state: 'detached' });
                        await expect.poll(() => row.evaluate((el) => el === document.activeElement)).toBe(true);
                    };

                    await row.waitFor({ timeout: 20_000 });
                    await open();
                    for (const key of ['Tab', 'Shift+Tab']) {
                        const outside: string[] = [];
                        const stops = new Set<string>();
                        for (let step = 0; step < 80; step += 1) {
                            await page.keyboard.press(key);
                            const stop = await page.evaluate(() => {
                                const active = document.activeElement;
                                const name = active?.outerHTML.slice(0, 120) ?? 'nothing';
                                return { name, inside: !!active?.closest('.task-panel') };
                            });
                            stops.add(stop.name);
                            if (!stop.inside) outside.push(stop.name);
                        }
                        expect(outside, key).toEqual([]);
                        expect(stops.size, `${key} reaches the panel's controls`).toBeGreaterThan(15);
                    }

                    await page.keyboard.press('Escape');
                    await closed();

                    await open();
                    await panel.getByRole('button', { name: 'Close panel', exact: true }).click();
                    await closed();

                    await open();
                    await page.locator('.task-panel__overlay').click({ position: { x: 20, y: 450 } });
                    await closed();

                    // The panel's own dialogs take the keyboard and give it back; Escape closes only them.
                    await open();
                    for (const [opener, dialogName] of [
                        [panel.getByTestId('tags-add'), 'Manage tags'],
                        [panel.getByRole('button', { name: 'Add reference' }), 'Add reference'],
                    ] as const) {
                        if (dialogName === 'Add reference') {
                            await panel.getByRole('tab', { name: /References/ }).click();
                        }
                        await opener.click();
                        const dialog = page.getByRole('dialog', { name: dialogName });
                        await dialog.waitFor();
                        for (const key of ['Tab', 'Tab', 'Shift+Tab', 'Shift+Tab', 'Shift+Tab', 'Shift+Tab']) {
                            await page.keyboard.press(key);
                            expect(await dialog.evaluate((el) => el.contains(document.activeElement))).toBe(true);
                        }
                        await page.keyboard.press('Escape');
                        await dialog.waitFor({ state: 'detached' });
                        expect(await opener.evaluate((el) => el === document.activeElement)).toBe(true);
                        expect(await panel.isVisible()).toBe(true);
                    }

                    // The command palette opens over the panel, and Escape goes back into it.
                    await page.keyboard.press('ControlOrMeta+k');
                    const palette = page.getByTestId('command-palette');
                    await palette.waitFor();
                    expect(await focusIn(page, '[data-testid="command-palette"]')).toBe(true);
                    await page.keyboard.press('Escape');
                    await palette.waitFor({ state: 'detached' });
                    expect(await focusIn(page, '.task-panel')).toBe(true);
                    await page.keyboard.press('Escape');
                    await closed();

                    // A task opened from the palette gives focus back to where the palette was opened.
                    await page.keyboard.press('ControlOrMeta+k');
                    await page.getByTestId('command-palette-input').fill(task.id);
                    await page
                        .getByTestId('command-palette')
                        .getByRole('option', { name: /Keyboard panel/ })
                        .click();
                    await panel.waitFor();
                    await palette.waitFor({ state: 'detached' });
                    await expect.poll(() => focusIn(page, '.task-panel')).toBe(true);
                    await page.keyboard.press('Escape');
                    await closed();
                });
            } finally {
                await server.stop();
            }
        } finally {
            await workspace.dispose();
        }
    });

    // DEV-2078: the panel hides a removed attachment and offers Undo in a toast, which lies outside the panel.
    it('reaches the Undo toast with Tab after removing an attachment', async ({ expect }) => {
        const workspace = await SmokeWorkspace.create();
        try {
            const task = await workspace.addTask('Keyboard undo task', { args: ['--project=PFO'] });
            const server = await startLotarServer(workspace);
            try {
                const uploaded = await fetch(`${server.url}/api/tasks/attachments/upload`, {
                    method: 'POST',
                    headers: { 'Content-Type': 'application/json' },
                    body: JSON.stringify({
                        id: task.id,
                        filename: 'notes.txt',
                        content_base64: Buffer.from('notes').toString('base64'),
                    }),
                });
                expect(uploaded.ok).toBe(true);

                await withPage(`${server.url}/?taskPanel=${task.id}`, async (page) => {
                    const panel = page.locator('.task-panel');
                    const remove = panel.getByRole('button', { name: 'Remove attachment notes.txt' });
                    const undo = page.getByRole('button', { name: 'Undo' });
                    const undoFocused = () => undo.evaluate((el) => el === document.activeElement);
                    await remove.waitFor({ timeout: 20_000 });
                    // The toast stays until the test moves the clock, however slow the machine is.
                    await page.clock.install();
                    await page.clock.pauseAt(Date.now() + 60_000);
                    const removeWithKeyboard = async () => {
                        await remove.focus();
                        await page.keyboard.press('Enter');
                        await undo.waitFor();
                        await remove.waitFor({ state: 'detached' });
                        await expect.poll(() => focusIn(page, '.task-panel')).toBe(true);
                    };

                    await removeWithKeyboard();
                    await page.keyboard.press('Tab');
                    expect(await undoFocused()).toBe(true);
                    await page.keyboard.press('Tab');
                    expect(await focusIn(page, '.task-panel')).toBe(true);
                    await page.keyboard.press('Shift+Tab');
                    expect(await undoFocused()).toBe(true);
                    await page.keyboard.press('Enter');
                    await remove.waitFor();
                    await page.clock.runFor(1_000);
                    await undo.waitFor({ state: 'detached' });
                    await expect.poll(() => focusIn(page, '.task-panel')).toBe(true);

                    // The toast runs out while Undo has focus: the panel gets the keyboard back.
                    await removeWithKeyboard();
                    await page.keyboard.press('Tab');
                    expect(await undoFocused()).toBe(true);
                    await page.clock.runFor(7_000);
                    await undo.waitFor({ state: 'detached' });
                    await expect.poll(() => focusIn(page, '.task-panel')).toBe(true);
                    await expect.poll(() => workspace.readTaskYaml(task.id)).toContain('field: reference_removed');
                });
            } finally {
                await server.stop();
            }
        } finally {
            await workspace.dispose();
        }
    });
});
