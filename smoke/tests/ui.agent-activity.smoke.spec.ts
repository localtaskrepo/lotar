import { describe, it } from 'vitest';
import { createFixtureAgents, createGateFixture } from '../helpers/agent-fixtures.js';
import { startLotarServer } from '../helpers/server.js';
import { withPage } from '../helpers/ui.js';
import { SmokeWorkspace } from '../helpers/workspace.js';

// DEV-249: a task an agent is working on shows an indicator on the task list,
// boards and in the task panel; hovering says what the agent reported last.
// DEV-1362: also on the calendar, the dependency graph and the release table,
// and a tap opens who works on it with a link to the job log.

describe.concurrent('UI agent activity indicator', () => {
    it('shows while a job runs and disappears when it finishes', async ({ expect }) => {
        const gate = await createGateFixture('lotar-smoke-gate-activity-');
        const agents = await createFixtureAgents(
            { worker: { script: gate.script, args: gate.agentArgs({ mode: 'lines', label: 'activity' }) } },
            'lotar-smoke-agents-activity-',
        );
        const workspace = await SmokeWorkspace.create({
            seedFiles: {
                '.tasks/config.yml': `default:\n  project: ACT\nissue:\n  states: [Todo, InProgress, Done]\nagent:\n  logs_dir: .logs\n  worktree:\n    enabled: false\n\n${agents.yaml}\n`,
            },
        });
        try {
            const today = new Date().toISOString().slice(0, 10);
            const task = await workspace.addTask('Agent activity target', { args: ['-p', 'ACT', '--due', today] });
            const quiet = await workspace.addTask('Quiet task', { args: ['-p', 'ACT'] });
            await workspace.runLotar(['task', 'relationships', 'add', '--kind', 'depends-on', task.id, quiet.id]);
            await workspace.runLotar(['release', 'create', '1.0.0']);
            await workspace.runLotar(['release', 'add', '1.0.0', task.id]);
            const server = await startLotarServer(workspace);
            try {
                await withPage(`${server.url}/?project=ACT`, async (page) => {
                    const row = page.locator('tr', { hasText: 'Agent activity target' });
                    await row.waitFor({ timeout: 20_000 });
                    expect(await page.getByTestId('agent-activity').count()).toBe(0);

                    const response = await fetch(`${server.url}/api/jobs`, {
                        method: 'POST',
                        headers: { 'Content-Type': 'application/json' },
                        body: JSON.stringify({ ticket_id: task.id, agent: 'worker', prompt: 'Work slowly' }),
                    });
                    expect(response.ok).toBe(true);
                    await gate.waitForStarted('activity', 20_000);

                    const indicator = row.getByTestId('agent-activity');
                    await indicator.waitFor({ timeout: 15_000 });
                    await expect
                        .poll(async () => indicator.getAttribute('aria-label'))
                        .toMatch(/^worker is working on this/);
                    expect(
                        await page.locator('tr', { hasText: 'Quiet task' }).getByTestId('agent-activity').count(),
                    ).toBe(0);

                    await page.goto(`${server.url}/boards?project=ACT`);
                    await page
                        .locator('[data-board-card]', { hasText: 'Agent activity target' })
                        .getByTestId('agent-activity')
                        .waitFor({
                            timeout: 15_000,
                        });

                    await page.goto(`${server.url}/?project=ACT&taskPanel=${task.id}`);
                    const panelIndicator = page.locator('.task-panel__title').getByTestId('agent-activity');
                    await panelIndicator.waitFor({ timeout: 15_000 });
                    expect(await panelIndicator.textContent()).toContain('Working');
                    await panelIndicator.click();
                    const popover = page.getByTestId('agent-activity-popover');
                    await expect.poll(async () => popover.textContent()).toMatch(/worker · Working/);
                    expect(await popover.getByRole('link', { name: 'Job log' }).getAttribute('href')).toMatch(
                        /^\/agents\?job=/,
                    );
                    // Escape closes only the popover; keyboard focus opens it again and Tab reaches its link.
                    await page.keyboard.press('Escape');
                    await popover.waitFor({ state: 'detached' });
                    await panelIndicator.waitFor({ state: 'visible' });
                    expect(await panelIndicator.evaluate((el) => el === document.activeElement)).toBe(true);
                    await page.keyboard.press('Shift+Tab');
                    await page.keyboard.press('Tab');
                    await popover.waitFor({ state: 'visible' });
                    await page.keyboard.press('Tab');
                    expect(await page.evaluate(() => document.activeElement?.textContent.trim())).toBe('Job log');
                    await page.keyboard.press('Escape');
                    await popover.waitFor({ state: 'detached' });

                    // Search results: the badge sits beside the title and opens its details, not the task.
                    const isMac = await page.evaluate(() => /mac/i.test(navigator.platform));
                    await page.keyboard.press(isMac ? 'Meta+k' : 'Control+k');
                    const input = page.getByTestId('command-palette-input');
                    await input.fill(task.id);
                    const result = page
                        .getByTestId(`command-palette-option-task-${task.id}`)
                        .getByTestId('agent-activity');
                    await result.waitFor({ timeout: 15_000 });
                    await result.click();
                    await popover.waitFor({ state: 'visible' });
                    await input.waitFor({ state: 'visible' });
                    await page.keyboard.press('Escape');
                    await popover.waitFor({ state: 'detached' });
                    await input.waitFor({ state: 'visible' });
                    await page.keyboard.press('Escape');
                    await input.waitFor({ state: 'detached' });

                    for (const [path, holder] of [
                        ['/calendar?project=ACT', 'li.task-item'],
                        [`/dependencies?root=${task.id}`, `.dependency-node[data-task-id="${task.id}"]`],
                        ['/releases', `tr[data-task-id="${task.id}"]`],
                    ] as const) {
                        await page.goto(`${server.url}${path}`);
                        await page
                            .locator(holder, { hasText: task.id.split('-')[1] })
                            .getByTestId('agent-activity')
                            .first()
                            .waitFor({ timeout: 15_000 });
                    }
                    await page.goto(`${server.url}/?project=ACT&taskPanel=${task.id}`);
                    await panelIndicator.waitFor({ timeout: 15_000 });

                    await gate.release();
                    await gate.waitForCompleted('activity', 20_000);
                    await panelIndicator.waitFor({ state: 'detached', timeout: 15_000 });
                });
            } finally {
                await server.stop();
            }
        } finally {
            await gate.drain(10_000);
            await workspace.dispose();
            await gate.dispose();
            await agents.dispose();
        }
    });
});
