import { describe, it } from 'vitest';
import { createFixtureAgents, createGateFixture, indentBlock, nodeRunActionYaml } from '../helpers/agent-fixtures.js';
import { startLotarServer } from '../helpers/server.js';
import { withPage } from '../helpers/ui.js';
import { SmokeWorkspace } from '../helpers/workspace.js';

// DEV-1292: `agent:running,queued` on the all-projects board shows only the
// tasks an agent works on, and a task leaves once its job ends, also while the
// job's end rules still run (DEV-2210).

describe.concurrent('UI board agent filter (DEV-1292)', () => {
    it('shows only the task with a job and drops it when the job ends', async ({ expect }) => {
        const gate = await createGateFixture('lotar-smoke-gate-agentfilter-');
        const endRule = await createGateFixture('lotar-smoke-gate-agentfilter-end-');
        const agents = await createFixtureAgents(
            { worker: { script: gate.script, args: gate.agentArgs({ mode: 'hold', label: 'filter' }) } },
            'lotar-smoke-agents-agentfilter-',
        );
        const workspace = await SmokeWorkspace.create({
            seedFiles: {
                '.tasks/config.yml': `issue:\n  states: [Todo, InProgress, Done]\nagent:\n  logs_dir: .logs\n  worktree:\n    enabled: false\n\n${agents.yaml}\n`,
                '.tasks/automation.yml': `automation:
  rules:
    - name: Slow end rule
      on:
        job_completed:
${indentBlock(nodeRunActionYaml([endRule.script, ...endRule.agentArgs({ mode: 'plain', label: 'end-rule', holdMs: 60_000 })]), 10)}
`,
            },
        });
        try {
            const target = await workspace.addTask('Agent filter target', { args: ['-p', 'AFA'] });
            await workspace.addTask('Idle task same project', { args: ['-p', 'AFA'] });
            await workspace.addTask('Idle task other project', { args: ['-p', 'AFB'] });
            const server = await startLotarServer(workspace);
            try {
                const response = await fetch(`${server.url}/api/jobs`, {
                    method: 'POST',
                    headers: { 'Content-Type': 'application/json' },
                    body: JSON.stringify({ ticket_id: target.id, agent: 'worker', prompt: 'Hold' }),
                });
                expect(response.ok).toBe(true);
                await gate.waitForStarted('filter', 20_000);

                await withPage(`${server.url}/boards`, async (page) => {
                    const cards = page.locator('article.card.task');
                    await expect.poll(() => cards.count(), { timeout: 15_000 }).toBe(3);

                    const search = page.getByTestId('filter-search');
                    await search.fill('agent:running,queued');
                    await search.press('Enter');
                    await expect.poll(() => cards.count(), { timeout: 15_000 }).toBe(1);
                    expect(await cards.first().textContent()).toContain('Agent filter target');

                    await gate.release();
                    await gate.waitForCompleted('filter', 20_000);
                    await endRule.waitForStarted('end-rule', 20_000);
                    await expect.poll(() => cards.count(), { timeout: 15_000 }).toBe(0);
                    expect(endRule.completedExists('end-rule')).toBe(false);
                });
            } finally {
                await endRule.drain(10_000);
                await server.stop();
            }
        } finally {
            await gate.drain(10_000);
            await workspace.dispose();
            await gate.dispose();
            await endRule.dispose();
            await agents.dispose();
        }
    });
});
