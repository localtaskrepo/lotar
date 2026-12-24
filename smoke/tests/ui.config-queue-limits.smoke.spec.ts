import fs from 'fs-extra';
import path from 'node:path';
import { parse } from 'yaml';
import { describe, it } from 'vitest';
import { openAgentSection } from '../helpers/agents-page.js';
import { startLotarServer } from '../helpers/server.js';
import { withPage } from '../helpers/ui.js';
import { SmokeWorkspace } from '../helpers/workspace.js';

// DEV-1595: the queue's limits are edited on the Config page (Agents), beside
// what each is compared with now, and saved to the global config.

describe.concurrent('UI config queue limits', { timeout: 300_000 }, () => {
    it('reaches the card from the Agents page, saves limits and restores a default', async ({ expect }) => {
        const workspace = await SmokeWorkspace.create({
            seedFiles: {
                '.tasks/config.yml':
                    'default:\n  project: QUL\nagent:\n  provider_gate:\n    max_parallel_jobs: 5\n  memory_gate:\n    enabled: true\nagents:\n  helper:\n    runner: claude\n',
            },
        });
        const configPath = path.join(workspace.tasksDir, 'config.yml');
        const saved = async () => (parse(await fs.readFile(configPath, 'utf8')) as { agent?: object }).agent;
        try {
            await workspace.addTask('Seed', { args: ['-p', 'QUL'] });
            await fs.outputJson(path.join(workspace.root, '.agent-queue', 'usage.json'), {
                readings: [
                    {
                        provider: 'claude',
                        account: null,
                        window: 'seven_day',
                        status: 'allowed',
                        used_percent: 40,
                        resets_at: '2099-12-22T16:00:00Z',
                        read_at: new Date().toISOString(),
                        job_id: 'job-usage-1',
                    },
                ],
            });
            const server = await startLotarServer(workspace, {
                env: { LOTAR_MEMORY_READING: 'pressure=normal,swap=4.2/10,free=55,load=18/10' },
            });
            try {
                await withPage(`${server.url}/agents`, async (page) => {
                    await openAgentSection(page, 'agent-hosts');
                    await page.getByTestId('agent-hosts-limits').click();
                    const limit = (key: string) => page.getByTestId(`queue-limit-${key}`);
                    const jobs = limit('agent_provider_gate_max_parallel_jobs');
                    const swap = limit('agent_memory_gate_max_swap_percent');
                    await swap.getByText('42%').waitFor({ timeout: 20_000 });
                    expect(await limit('agent_provider_gate_max_used_percent').textContent()).toContain(
                        '40% of 7 days',
                    );
                    expect(await jobs.getByRole('textbox').inputValue()).toBe('5');
                    expect(
                        await page.getByTestId('config-queue-limits').evaluate((card) => {
                            const { top, bottom } = card.getBoundingClientRect();
                            return top < window.innerHeight && bottom > 0;
                        }),
                    ).toBe(true);

                    // A refused value stays in the form and is not saved.
                    const save = page.getByRole('button', { name: 'Save changes', exact: true });
                    await swap.getByRole('textbox').fill('300');
                    await save.click();
                    await swap.getByText('Enter a whole number from 0 to 100').waitFor();
                    expect(await saved()).toEqual({
                        provider_gate: { max_parallel_jobs: 5 },
                        memory_gate: { enabled: true },
                    });

                    await swap.getByRole('textbox').fill('70');
                    await jobs.getByRole('textbox').fill('');
                    await page.getByRole('button', { name: 'Use the default for Watch memory and load' }).click();
                    await page.getByRole('button', { name: 'Add a provider' }).click();
                    await page.getByLabel('Provider', { exact: true }).selectOption('claude');
                    await page.getByLabel('Tickets it may start').fill('tag:spare');
                    await page.getByLabel('Start by adding tag').fill('go');
                    await save.click();
                    await expect.poll(saved).toEqual({
                        memory_gate: { max_swap_percent: 70 },
                        planner: { claude: expect.objectContaining({ eligible: 'tag:spare', start: { tag: 'go' } }) },
                    });

                    await page.reload();
                    await page.getByText('40% of 7 days').waitFor({ timeout: 20_000 });
                    expect(await swap.getByRole('textbox').inputValue()).toBe('70');
                    expect(await jobs.getByRole('textbox').inputValue()).toBe('3');
                    expect(await page.getByTestId('queue-planner-now').textContent()).toContain('claude 40% used');

                    // The limits are the machine's: a project's scope has none.
                    await page.getByLabel('Project scope').selectOption('QUL');
                    await page.getByTestId('config-queue-limits').waitFor({ state: 'detached' });
                });
            } finally {
                await server.stop();
            }
        } finally {
            await workspace.dispose();
        }
    });
});
