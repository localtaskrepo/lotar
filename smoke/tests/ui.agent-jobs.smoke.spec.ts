import fs from 'fs-extra';
import { mkdtemp } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { describe, expect, it } from 'vitest';
import { ACP_AGENT_SCRIPT, createFixtureAgents, createGateFixture, nodeExecutable } from '../helpers/agent-fixtures.js';
import { gitAvailable } from '../helpers/git.js';
import { parse, stringify } from 'yaml';
import { openAgentSection } from '../helpers/agents-page.js';
import { startLotarServer } from '../helpers/server.js';
import { assigneePickerValues, pickAssignee, withPage } from '../helpers/ui.js';
import { SmokeWorkspace } from '../helpers/workspace.js';

const reviewedTemplatePath = path.resolve(
    __dirname,
    '../../crates/lotar-lib/src/cli/handlers/config/init/templates/agent-reviewed.yml',
);

interface JobRecord {
    readonly id: string;
    readonly status: string;
    readonly exit_code?: number | null;
}

function configWithAgents(
    agentsYaml: string,
    options: { maxParallelJobs?: number; memoryGate?: boolean; agentLines?: string[] } = {},
): string {
    const worktreeLines = [...(options.agentLines ?? []), '  worktree:', '    enabled: false'];
    if (options.maxParallelJobs !== undefined) {
        worktreeLines.push(`    max_parallel_jobs: ${options.maxParallelJobs}`);
    }
    if (options.memoryGate) {
        worktreeLines.push('  memory_gate:', '    enabled: true');
    }
    return `default:
  project: UIAG
issue:
  states: [Todo, InProgress, Done]
  priorities: [Low, Medium, High]
  types: [Feature, Bug]

agent:
  logs_dir: .logs
${worktreeLines.join('\n')}

${agentsYaml}`;
}

async function writeReviewedTemplateWorkflow(
    workspace: SmokeWorkspace,
    mockLauncherCommand: string,
    worktreeDir: string,
) {
    const template = parse(await fs.readFile(reviewedTemplatePath, 'utf8')) as {
        config: Record<string, unknown>;
        automation: Record<string, unknown>;
    };

    const config = template.config as {
        project?: { name?: string };
        agents?: Record<string, Record<string, unknown>>;
        agent?: { worktree?: Record<string, unknown> };
    };
    if (config.project) {
        config.project.name = 'UI Reviewed';
    }
    // The default worktree root is a sibling of the workspace, outside its
    // cleanup; the test owns this one and removes it.
    if (config.agent?.worktree) {
        config.agent.worktree.dir = worktreeDir;
    }
    for (const agentName of ['implement', 'test', 'merge']) {
        const agent = config.agents?.[agentName];
        if (!agent) {
            continue;
        }
        agent.runner = 'command';
        agent.command = mockLauncherCommand;
        agent.args = [];
    }

    await workspace.write('.tasks/UIAG/config.yml', stringify(config));
    await workspace.write('.tasks/automation.yml', stringify({ automation: template.automation }));
}

async function waitUntil(description: string, timeoutMs: number, condition: () => Promise<boolean>): Promise<void> {
    const deadline = Date.now() + timeoutMs;
    while (Date.now() < deadline) {
        if (await condition()) {
            return;
        }
        await new Promise((resolve) => setTimeout(resolve, 250));
    }
    throw new Error(`Timed out after ${timeoutMs}ms waiting for ${description}`);
}

// Waits are bounded by time, not by attempts: under full-suite load a single
// round-trip can take seconds, and a fixed attempt count then gives up early.
const WAIT_BUDGET_MS = 45_000;

/**
 * For a wait that must see agent jobs end however busy the machine is: it ends when the jobs do and the limit only
 * catches a hang (DEV-751: the reviewed workflow's jobs outlasted 20 s at a load average of 25 to 50).
 */
const JOB_END_LIMIT_MS = 240_000;

async function waitForTaskRowText(page: import('@playwright/test').Page, taskLabel: string, expected: string) {
    const row = page.locator('tr', { hasText: taskLabel }).first();
    const deadline = Date.now() + JOB_END_LIMIT_MS;
    while (Date.now() < deadline) {
        const text = await row.textContent();
        if (text?.includes(expected)) {
            return text;
        }
        await page.waitForTimeout(250);
    }
    throw new Error(`Timed out after ${JOB_END_LIMIT_MS}ms waiting for task ${taskLabel} to include ${expected}`);
}

/** The texts that a box around them in their section, or the page's edge, cuts off. */
async function cutOffTexts(texts: import('@playwright/test').Locator) {
    return texts.evaluateAll((elements) =>
        elements
            .filter((element) => {
                const range = document.createRange();
                range.selectNodeContents(element);
                const text = range.getBoundingClientRect();
                if (!text.width || text.left < 0 || text.right > document.documentElement.clientWidth) return true;
                const section = element.closest('section');
                for (let box = element.parentElement; box && box !== section; box = box.parentElement) {
                    const { left, right } = box.getBoundingClientRect();
                    if (text.left < left - 1 || text.right > right + 1) return true;
                }
                return element.scrollWidth > element.clientWidth && getComputedStyle(element).overflowX !== 'visible';
            })
            .map((element) => element.textContent),
    );
}

/** The reasons whose count sits on another line than the end of its label (DEV-1801). */
async function strayCounts(reasons: import('@playwright/test').Locator) {
    return reasons.evaluateAll((elements) =>
        elements
            .filter((element) => {
                const label = element.querySelector('.queue-state__reason-label')?.firstChild;
                const count = element.querySelector('strong');
                if (!label?.textContent || !count) return true;
                const end = document.createRange();
                end.setStart(label, label.textContent.length - 1);
                end.setEnd(label, label.textContent.length);
                return Math.abs(end.getBoundingClientRect().bottom - count.getBoundingClientRect().bottom) > 4;
            })
            .map((element) => element.textContent),
    );
}

async function waitForText(page: import('@playwright/test').Page, selector: string, expected: string) {
    const deadline = Date.now() + WAIT_BUDGET_MS;
    while (Date.now() < deadline) {
        const text = await page.textContent(selector).catch(() => null);
        if (text?.includes(expected)) {
            return text;
        }
        await page.waitForTimeout(250);
    }
    throw new Error(`Timed out waiting for ${selector} to include ${expected}`);
}

// The job drawer (DEV-1327) and its log.
const DETAIL = '[data-testid="agent-job-detail"]';
const LOG = `${DETAIL} section[aria-label="Log"]`;

// Opens the drawer of the first row in a section (running, queued or history) that shows `text`.
async function openJobRow(page: import('@playwright/test').Page, testId: string, text: string) {
    if (testId === 'agent-history-job') await openAgentSection(page, 'agent-history');
    const row = page.getByTestId(testId).filter({ hasText: text }).first();
    await row.waitFor({ state: 'visible', timeout: WAIT_BUDGET_MS });
    await row.click();
    await page.locator(DETAIL).waitFor({ state: 'visible', timeout: 15_000 });
}

// A job reads completed a moment before its ticket is free for the next one:
// its end rules run in between. A start refused as busy is tried again.
async function startJobViaApi(serverUrl: string, ticketId: string, agent: string, prompt: string) {
    const start = async () => {
        const response = await fetch(`${serverUrl}/api/jobs`, {
            method: 'POST',
            headers: { 'Content-Type': 'application/json' },
            body: JSON.stringify({ ticket_id: ticketId, agent, prompt }),
        });
        return { ok: response.ok, answer: await response.text() };
    };
    const deadline = Date.now() + WAIT_BUDGET_MS;
    let started = await start();
    while (!started.ok && started.answer.includes('already has an active job') && Date.now() < deadline) {
        await new Promise((resolve) => setTimeout(resolve, 250));
        started = await start();
    }
    expect(started.ok, started.answer).toBe(true);
}

async function fetchJobsViaApi(serverUrl: string, ticketId?: string): Promise<JobRecord[]> {
    const suffix = ticketId ? `?ticket_id=${ticketId}` : '';
    const response = await fetch(`${serverUrl}/api/jobs${suffix}`);
    expect(response.ok).toBe(true);
    const payload = (await response.json()) as {
        data?: { jobs?: Array<{ id?: string; status?: string; exit_code?: number | null }> };
    };
    return (payload.data?.jobs ?? []).map((job) => ({
        id: job.id ?? '',
        status: job.status ?? '',
        exit_code: job.exit_code,
    }));
}

/** The tickets whose jobs wait in the agent queue. */
async function fetchQueuedTicketsViaApi(serverUrl: string): Promise<string[]> {
    const response = await fetch(`${serverUrl}/api/jobs?limit=0`);
    expect(response.ok).toBe(true);
    const payload = (await response.json()) as { data: { queue: { pending: Array<{ ticket_id: string }> } } };
    return payload.data.queue.pending.map((entry) => entry.ticket_id);
}

async function waitForJobStatusViaApi(serverUrl: string, ticketId: string, expected: string): Promise<JobRecord> {
    const deadline = Date.now() + WAIT_BUDGET_MS;
    while (Date.now() < deadline) {
        const job = (await fetchJobsViaApi(serverUrl, ticketId))[0];
        if (job && job.status === expected) {
            return job;
        }
        await new Promise((resolve) => setTimeout(resolve, 250));
    }
    throw new Error(`Timed out waiting for the job of ${ticketId} to reach status ${expected}`);
}

async function createTaskViaApi(serverUrl: string, title: string, project: string, reporter: string) {
    const response = await fetch(`${serverUrl}/api/tasks/add`, {
        method: 'POST',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify({ title, project, reporter }),
    });
    expect(response.ok).toBe(true);
    const payload = (await response.json()) as {
        data?: { id?: string } | { task?: { id?: string } };
    };
    const taskId =
        'task' in (payload.data ?? {})
            ? (payload.data as { task?: { id?: string } }).task?.id
            : (payload.data as { id?: string } | undefined)?.id;
    expect(taskId).toBeTruthy();
    return taskId as string;
}

async function updateTaskViaApi(serverUrl: string, patch: Record<string, unknown>) {
    const response = await fetch(`${serverUrl}/api/tasks/update`, {
        method: 'POST',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify(patch),
    });
    expect(response.ok).toBe(true);
}

async function waitForJobCountViaApi(serverUrl: string, ticketId: string, expected: number) {
    const deadline = Date.now() + WAIT_BUDGET_MS;
    while (Date.now() < deadline) {
        const jobs = await fetchJobsViaApi(serverUrl, ticketId);
        if (jobs.length >= expected) {
            return jobs.length;
        }
        await new Promise((resolve) => setTimeout(resolve, 250));
    }
    throw new Error(`Timed out waiting for ${expected} jobs for ${ticketId}`);
}

async function waitForCompletedJobCountViaApi(serverUrl: string, ticketId: string, expected: number) {
    const deadline = Date.now() + WAIT_BUDGET_MS;
    while (Date.now() < deadline) {
        const jobs = await fetchJobsViaApi(serverUrl, ticketId);
        if (jobs.length >= expected && jobs.every((job) => job.status === 'completed')) {
            return jobs.length;
        }
        await new Promise((resolve) => setTimeout(resolve, 250));
    }
    throw new Error(`Timed out waiting for ${expected} completed jobs for ${ticketId}`);
}

describe.concurrent('UI Agent Jobs page smoke tests', () => {
    it('renders page heading and queue stats', async () => {
        const agents = await createFixtureAgents(
            { mock: { description: 'Mock agent for UI tests' } },
            'lotar-smoke-agents-heading-',
        );

        try {
            const workspace = await SmokeWorkspace.create({
                seedFiles: { '.tasks/config.yml': configWithAgents(agents.yaml) },
            });

            try {
                const server = await startLotarServer(workspace);
                try {
                    await withPage(`${server.url}/agents`, async (page) => {
                        await page.waitForSelector('h1', { timeout: 15_000 });
                        const heading = await page.textContent('h1');
                        expect(heading).toContain('Agents');

                        // Each says "Loading…" until its first reply (DEV-1577).
                        await page.getByText('Nothing is running.').waitFor({ timeout: 10_000 });
                        await page.getByText('No issues').waitFor({ timeout: 10_000 });
                        expect(await page.getByTestId('agent-queue').getByTestId('agent-card-note').textContent()).toBe(
                            '0 waiting',
                        );

                        // The other sections start collapsed; what the reader opens stays open (DEV-1613).
                        const slots = page.getByTestId('agent-queue-state-slots');
                        expect(await slots.count()).toBe(0);
                        await openAgentSection(page, 'agent-waits');
                        await page.reload();
                        await slots.waitFor({ timeout: 10_000 });
                        expect(await slots.textContent()).toContain('running');
                        expect(await page.getByTestId('agent-profile-row').count()).toBe(0);
                        await openAgentSection(page, 'agent-profiles');
                        expect(await page.getByTestId('agent-profile-row').count()).toBe(1);
                    });
                } finally {
                    await server.stop();
                }
            } finally {
                await workspace.dispose();
            }
        } finally {
            await agents.dispose();
        }
    });

    it('shows the last 24 hours and lists the slow merges and the failed job in Issues (DEV-1476, DEV-1613)', async ({
        expect,
    }) => {
        const agents = await createFixtureAgents({ merge: {}, fix: {} }, 'lotar-smoke-agents-activity-');

        try {
            const workspace = await SmokeWorkspace.create({
                seedFiles: { '.tasks/config.yml': configWithAgents(agents.yaml) },
            });

            try {
                const server = await startLotarServer(workspace);
                try {
                    await withPage(`${server.url}/agents`, async (page) => {
                        const card = page.getByTestId('agent-performance');
                        const issue = (kind: string) =>
                            page.locator(`[data-testid="agent-issue"][data-kind="${kind}"]`);
                        const count = async (key: string) =>
                            (await card.getByTestId(`agent-performance-${key}`).textContent())
                                ?.replace(/\s+/g, ' ')
                                .trim();
                        await expect
                            .poll(() => count('runs').catch(() => ''), { timeout: 15_000 })
                            .toBe('0 runs in 24 h');

                        // `runs_per_hour` is newest first; the bars are oldest left.
                        const hours = (lastHour: number, total: number) => {
                            const counts = Array.from({ length: 24 }, () => 0);
                            counts[0] = lastHour;
                            counts[23] = total - lastHour;
                            return counts;
                        };
                        const profile = (lastHour: number, total: number) => ({
                            finished: total,
                            failed: 0,
                            cancelled: 0,
                            cost_usd: 0,
                            runs_per_hour: hours(lastHour, total),
                        });
                        let mergeLastHour = 1;
                        let failStatus = false;
                        await page.route('**/api/status*', async (route) => {
                            if (failStatus) {
                                return route.fulfill({
                                    status: 500,
                                    json: { error: { code: 'INTERNAL', message: 'status broke' } },
                                });
                            }
                            const response = await route.fetch();
                            const body = await response.json();
                            body.data.jobs_24h = {
                                profiles: {
                                    'a-very-long-profile-name-reviewer': profile(0, 3),
                                    fix: profile(2, 9),
                                    merge: profile(mergeLastHour, 2),
                                    idle: profile(0, 0),
                                },
                                runs_by_ticket: {},
                                failed_jobs: [
                                    {
                                        ticket_id: 'UIAG-7',
                                        profile: 'fix',
                                        finished_at: new Date().toISOString(),
                                        job_url: `${server.url}/agents?job=job-7`,
                                    },
                                ],
                            };
                            await route.fulfill({ response, json: body });
                        });
                        // Two merges wait in the queue.
                        await page.route('**/api/jobs?*', async (route) => {
                            if (!route.request().url().includes('active=true')) return route.fallback();
                            const response = await route.fetch();
                            const body = await response.json();
                            const entry = (ticket_id: string) => ({
                                ticket_id,
                                agent: 'merge',
                                kind: 'merge',
                                priority: 'High',
                                pinned: false,
                                starting: false,
                                queued_at: new Date().toISOString(),
                                attempts: 0,
                                waits_for: 'waiting for a free slot',
                            });
                            body.data.queue = {
                                worker_state: 'active',
                                pending: [entry('UIAG-1'), entry('UIAG-2')],
                                waiting_for_prerequisites: [],
                            };
                            delete body.data.queues;
                            await route.fulfill({ response, json: body });
                        });
                        await page.getByRole('button', { name: 'Refresh jobs' }).click();

                        await expect.poll(() => count('runs'), { timeout: 10_000 }).toBe('14 runs in 24 h');
                        expect(await count('last-hour')).toBe('3 last hour');
                        expect(await count('failed')).toBe('1 failed');
                        // Oldest left: 11 runs 23 hours ago, then nothing, then the last hour's 3.
                        expect(await card.getByTestId('agent-performance-bars').getAttribute('aria-label')).toBe(
                            `Runs per hour, last 24 hours, newest right: 11, ${Array.from({ length: 22 }, () => 0).join(', ')}, 3`,
                        );

                        // One merge in the last hour while two wait: slow, said in words.
                        await issue('slow').waitFor({ timeout: 10_000 });
                        expect(await issue('slow').textContent()).toMatch(
                            /Slow\s*Merges: 1 in the last hour · 2 merges wait/,
                        );
                        expect(await issue('failed').textContent()).toContain('UIAG-7 @fix failed');
                        expect(await issue('failed').getByTestId('agent-issue-link').getAttribute('href')).toBe(
                            '/agents?job=job-7',
                        );

                        // Two merges in the last hour: not slow.
                        mergeLastHour = 2;
                        await page.getByRole('button', { name: 'Refresh jobs' }).click();
                        await expect.poll(() => issue('slow').count(), { timeout: 10_000 }).toBe(0);

                        // No sideways scroll on a phone.
                        await page.setViewportSize({ width: 390, height: 844 });
                        await expect
                            .poll(() => page.evaluate(() => document.documentElement.scrollWidth), { timeout: 5_000 })
                            .toBeLessThanOrEqual(390);

                        // The status request fails: the sections it feeds say so with a retry; the rest stays.
                        failStatus = true;
                        await page.getByRole('button', { name: 'Refresh jobs' }).click();
                        const error = card.getByTestId('agent-read-error');
                        await error.waitFor({ timeout: 10_000 });
                        expect(await error.textContent()).toContain('status broke');
                        expect(await page.getByTestId('agent-issues').textContent()).not.toContain('No issues');
                        expect(await page.getByTestId('agent-queue-entry').count()).toBe(2);
                        failStatus = false;
                        await card.getByTestId('agent-retry').click();
                        await expect.poll(() => error.count(), { timeout: 10_000 }).toBe(0);
                        expect(await count('last-hour')).toBe('4 last hour');
                        // A list request can still be in its route handler.
                        await page.unrouteAll({ behavior: 'wait' });
                    });
                } finally {
                    await server.stop();
                }
            } finally {
                await workspace.dispose();
            }
        } finally {
            await agents.dispose();
        }
    });

    it("shows what's left of each provider window and updates it live when a reading changes (DEV-1475)", async () => {
        const agents = await createFixtureAgents({ mock: {} }, 'lotar-smoke-agents-usage-');
        const workspace = await SmokeWorkspace.create({
            seedFiles: { '.tasks/config.yml': configWithAgents(agents.yaml) },
        });
        try {
            // The machine-wide readings `lotar usage` shows, next to the queue files.
            const usageFile = path.join(workspace.root, '.agent-queue', 'usage.json');
            const reading = (window: string, status: string, used: number | null, resets: string) => ({
                provider: 'claude',
                account: null,
                window,
                status,
                used_percent: used,
                resets_at: resets,
                read_at: new Date().toISOString(),
                job_id: 'job-usage-1',
            });
            const week = reading('seven_day', 'allowed', 40, '2099-12-22T16:00:00Z');
            await fs.outputJson(usageFile, {
                readings: [reading('five_hour', 'allowed_warning', 81, '2099-12-20T15:00:00Z'), week],
            });
            const server = await startLotarServer(workspace);
            try {
                await withPage(`${server.url}/agents`, async (page) => {
                    // Performance names the window with the least left; "Usage details" opens them all.
                    const tightest = page.getByTestId('agent-performance-provider');
                    await tightest.waitFor({ timeout: 15_000 });
                    expect(await tightest.textContent()).toMatch(/Claude.*5 hours/);
                    await page.getByTestId('agent-usage-details').click();
                    const rows = page.getByTestId('agent-usage-row');
                    await rows.nth(1).waitFor({ timeout: 15_000 });
                    expect(await rows.count()).toBe(2);
                    expect(await rows.nth(0).textContent()).toMatch(/Claude\s*5 hours.*19% left.*warning/);
                    expect(await rows.nth(1).textContent()).toMatch(/week.*60% left.*ok/);
                    expect(await page.getByTestId('agent-usage-out').count()).toBe(0);

                    // A job that hits the limit rewrites the file; the page follows without reload.
                    await fs.outputJson(usageFile, {
                        readings: [reading('five_hour', 'rejected', null, '2099-12-20T15:00:00Z'), week],
                    });
                    await page.getByTestId('agent-usage-out').waitFor({ timeout: 15_000 });
                    expect(await page.getByTestId('agent-usage-out').textContent()).toContain('Claude out until');
                    expect(await rows.nth(0).textContent()).toMatch(/0% left.*out/);
                });
            } finally {
                await server.stop();
            }
        } finally {
            await workspace.dispose();
            await agents.dispose();
        }
    });

    it('shows this machine and each agent host with its gates, reachability and jobs (DEV-1477)', async ({
        expect,
    }) => {
        const agents = await createFixtureAgents({ fix: {} }, 'lotar-smoke-agents-hosts-');

        try {
            const workspace = await SmokeWorkspace.create({
                seedFiles: { '.tasks/config.yml': configWithAgents(agents.yaml) },
            });

            try {
                const server = await startLotarServer(workspace);
                try {
                    await withPage(`${server.url}/agents`, async (page) => {
                        const card = page.getByTestId('agent-hosts');
                        const hosts = card.getByTestId('agent-host');
                        await openAgentSection(page, 'agent-hosts');
                        // No agent host set up: this machine only, with its three gates.
                        await card.locator('[data-host="this-machine"]').waitFor({ timeout: 15_000 });
                        expect(await hosts.count()).toBe(1);
                        expect(
                            await card
                                .getByTestId('agent-host-gate')
                                .evaluateAll((els) => els.map((el) => el.getAttribute('data-gate'))),
                        ).toEqual(['load', 'memory', 'disk']);

                        let failStatus = false;
                        await page.route('**/api/status*', async (route) => {
                            if (failStatus) {
                                return route.fulfill({
                                    status: 500,
                                    json: { error: { code: 'INTERNAL', message: 'status broke' } },
                                });
                            }
                            const response = await route.fetch();
                            const body = await response.json();
                            const now = Date.now();
                            body.data.running = [
                                {
                                    job_id: 'job-1',
                                    ticket_id: 'UIAG-1',
                                    title: 'Remote work',
                                    profile: 'fix',
                                    runner: 'claude',
                                    started_at: new Date(now - 5 * 60_000).toISOString(),
                                    job_url: `${server.url}/agents?job=job-1`,
                                    ticket_url: `${server.url}/task/UIAG-1`,
                                },
                            ];
                            body.data.hosts = [
                                {
                                    name: 'studio',
                                    hours: '08:00-20:00',
                                    timezone: 'Europe/Berlin',
                                    on_demand: false,
                                    within_hours: true,
                                    reachable: false,
                                    last_seen_at: new Date(now - 20 * 60_000).toISOString(),
                                    running_job_ids: [],
                                },
                                {
                                    name: 'mini',
                                    hours: null,
                                    timezone: null,
                                    on_demand: false,
                                    within_hours: true,
                                    reachable: true,
                                    running_job_ids: ['job-1'],
                                },
                            ];
                            body.data.machine = {
                                load: { enabled: true, value: 17.6, limit: 16, holds: true, detail: 'load high' },
                                memory: { enabled: true, value: 62, limit: 30, holds: false },
                                disk: { enabled: false, holds: false },
                            };
                            await route.fulfill({ response, json: body });
                        });
                        await page.getByRole('button', { name: 'Refresh jobs' }).click();

                        await expect.poll(() => hosts.count(), { timeout: 10_000 }).toBe(3);
                        expect(await hosts.evaluateAll((els) => els.map((el) => el.getAttribute('data-host')))).toEqual(
                            ['this-machine', 'mini', 'studio'],
                        );
                        expect(await card.getByTestId('agent-fold-note').textContent()).toBe('3 · 2 need a look');
                        const mac = card.locator('[data-host="this-machine"]');
                        expect(await mac.textContent()).toContain('Holds new jobs');
                        expect(
                            await mac.locator('[data-gate="load"] [data-testid="agent-host-gate-value"]').textContent(),
                        ).toBe('17.6 of 16 · holds');
                        expect(
                            await mac.locator('[data-gate="disk"] [data-testid="agent-host-gate-value"]').textContent(),
                        ).toContain('off');
                        expect(await mac.textContent()).toContain('No jobs running.');
                        const studio = card.locator('[data-host="studio"]');
                        expect(await studio.textContent()).toContain('Unreachable');
                        expect(await studio.getByTestId('agent-host-meta').textContent()).toContain(
                            'Last seen 20 minutes ago',
                        );
                        const remoteJob = card.locator('[data-host="mini"]').getByTestId('agent-host-job');
                        expect(await remoteJob.textContent()).toBe('UIAG-1');
                        expect(await remoteJob.getAttribute('href')).toBe('/agents?job=job-1');

                        // No sideways scroll on a phone.
                        await page.setViewportSize({ width: 390, height: 844 });
                        await expect
                            .poll(() => page.evaluate(() => document.documentElement.scrollWidth), { timeout: 5_000 })
                            .toBeLessThanOrEqual(390);

                        // The status request fails: the card says so with a retry.
                        failStatus = true;
                        await page.getByRole('button', { name: 'Refresh jobs' }).click();
                        await card.getByTestId('agent-read-error').waitFor({ timeout: 10_000 });
                        expect(await card.getByTestId('agent-read-error').textContent()).toContain('status broke');
                        failStatus = false;
                        await card.getByTestId('agent-retry').click();
                        await expect
                            .poll(() => card.getByTestId('agent-read-error').count(), { timeout: 10_000 })
                            .toBe(0);
                        expect(await hosts.count()).toBe(3);
                    });
                } finally {
                    await server.stop();
                }
            } finally {
                await workspace.dispose();
            }
        } finally {
            await agents.dispose();
        }
    });

    it('lists the queue by priority with kinds and moves an entry to the top', async ({ expect }) => {
        const agents = await createFixtureAgents({ fix: {}, review: {} }, 'lotar-smoke-agents-queue-');

        try {
            const workspace = await SmokeWorkspace.create({
                // A job limit of 0 keeps every entry waiting in the queue.
                seedFiles: { '.tasks/config.yml': configWithAgents(agents.yaml, { maxParallelJobs: 0 }) },
            });
            const env = { LOTAR_AGENT_QUEUE_DISABLE_WORKER: '1' };

            try {
                const low = await workspace.addTask('Example low fix', { args: ['--priority', 'Low'] });
                const medium = await workspace.addTask('Example medium review', { args: ['--priority', 'Medium'] });
                const high = await workspace.addTask('Example high fix', { args: ['--priority', 'High'] });
                for (const [task, agent] of [
                    [low, 'fix'],
                    [medium, 'review'],
                    [high, 'fix'],
                ] as const) {
                    await workspace.runLotar(['agent', 'run', task.id, `Work ${task.id}`, '--agent', agent], { env });
                }
                const server = await startLotarServer(workspace, { env });
                try {
                    await withPage(`${server.url}/agents`, async (page) => {
                        const rows = page.locator('[data-testid="agent-queue-entry"]');
                        await expect.poll(() => rows.count(), { timeout: 15_000 }).toBe(3);
                        await page.getByTestId('agent-queue-toggle').click();
                        const order = async () =>
                            (await rows.locator('.queue-row__id').allTextContents()).map((text) => text.trim());
                        expect(await order()).toEqual([high.id, medium.id, low.id]);
                        // The stats count the same entries the list shows.
                        expect(await page.getByTestId('agent-queue').getByTestId('agent-card-note').textContent()).toBe(
                            '3 waiting · next to start',
                        );
                        const reviewRow = page.locator(
                            `[data-testid="agent-queue-entry"][data-ticket-id="${medium.id}"]`,
                        );
                        expect(await reviewRow.locator('.queue-kind').textContent()).toBe('review');
                        expect(await reviewRow.textContent()).toContain('Medium');

                        await page
                            .locator(`[data-testid="agent-queue-entry"][data-ticket-id="${low.id}"]`)
                            .getByRole('button', { name: `Move to the top: ${low.id}` })
                            .click();
                        await expect.poll(order, { timeout: 10_000 }).toEqual([low.id, high.id, medium.id]);
                    });
                } finally {
                    await server.stop();
                }
            } finally {
                await workspace.dispose();
            }
        } finally {
            await agents.dispose();
        }
    });

    it('shows why work waits: a memory hold and provider holds, and marks the affected queue entries', async ({
        expect,
    }) => {
        // DEV-1326: the memory gate reads memory pressure on this machine.
        // The server's worker records the hold when it looks at the queue;
        // a job limit of 0 keeps it from starting anything.
        const reading = { LOTAR_MEMORY_READING: 'pressure=warn' };
        const env = { ...reading, LOTAR_AGENT_QUEUE_DISABLE_WORKER: '1' };
        const workspace = await SmokeWorkspace.create({
            seedFiles: {
                '.tasks/config.yml': configWithAgents('agents:\n  review: claude\n  fix: codex\n', {
                    maxParallelJobs: 0,
                    memoryGate: true,
                }),
            },
        });
        try {
            const review = await workspace.addTask('Example review');
            const fix = await workspace.addTask('Example fix');
            const until = '2099-12-01T16:00:00+00:00';
            await workspace.runLotar(['agent', 'queue', 'hold', 'claude', '--until', until], { env });
            for (const [task, agent] of [
                [review, 'review'],
                [fix, 'fix'],
            ] as const) {
                await workspace.runLotar(['agent', 'run', task.id, `Work ${task.id}`, '--agent', agent], { env });
            }
            // The server starts the queue worker for the waiting entries.
            const server = await startLotarServer(workspace, { env: reading });
            try {
                await withPage(`${server.url}/agents`, async (page) => {
                    const holds = page.getByTestId('agent-queue-state');
                    // The header names the reasons with their counts; open it for the details.
                    const note = page.getByTestId('agent-waits').getByTestId('agent-fold-note');
                    await expect.poll(() => note.textContent(), { timeout: WAIT_BUDGET_MS }).toContain('Memory');
                    await openAgentSection(page, 'agent-waits');
                    await page.getByTestId('agent-queue-toggle').click();
                    const line = holds.getByTestId('agent-queue-state-line');
                    await waitForText(page, '[data-testid="agent-queue-state-line"]', 'Memory gate');
                    expect(await line.textContent()).toContain('Provider hold');
                    await page.setViewportSize({ width: 390, height: 844 });
                    // Seven reasons at once still fit a phone. All are set here:
                    // the worker's own holds, and with them what an entry waits for, come and go as it looks at the
                    // queue (DEV-1744: without the memory hold the fix waits for a free slot, a seventh reason).
                    let otherWaits = 0;
                    await page.route('**/api/jobs?*', async (route) => {
                        if (!route.request().url().includes('active=true')) return route.fallback();
                        const response = await route.fetch();
                        const body = await response.json();
                        const since = new Date().toISOString();
                        body.data.queue = {
                            ...body.data.queue,
                            pending: [
                                ...body.data.queue.pending.map((entry: { ticket_id: string }) =>
                                    entry.ticket_id === fix.id
                                        ? { ...entry, waits_for: 'waiting for a free slot (max_parallel_jobs 0)' }
                                        : entry,
                                ),
                                ...Array.from({ length: otherWaits }, (_, index) => ({
                                    ...body.data.queue.pending[0],
                                    ticket_id: `DEMO-${index + 10}`,
                                    waits_for: `waiting for example ${index + 1}`,
                                })),
                            ],
                            memory_error: null,
                            load_allowance: null,
                            load_paused: [],
                            memory_hold: { reason: 'macOS reports memory pressure warn', since },
                            provider_holds: [{ provider: 'claude', since, until }],
                            disk_hold: { reason: 'the disk is almost full', since },
                            check_lock: { held_by: 'DEMO-1 merge', next: null },
                            pauses: [
                                { reason: 'signing', since, next_try_at: since, message: 'gpg failed', provider: null },
                            ],
                        };
                        // One folder: the page reads `queues` over `queue` when a hub sends it.
                        delete body.data.queues;
                        await route.fulfill({ response, json: body });
                    });
                    await page.getByRole('button', { name: 'Refresh jobs' }).click();
                    await waitForText(page, '[data-testid="agent-queue-state-line"]', 'Check lock');
                    await expect
                        .poll(() => line.getByTestId('agent-queue-state-reason').count(), { timeout: 10_000 })
                        .toBe(7);
                    expect(await page.evaluate(() => document.documentElement.scrollWidth)).toBeLessThanOrEqual(390);
                    // However many reasons there are, no count is cut off, in the line or the header (DEV-1756).
                    const counts = line.locator('[data-testid="agent-queue-state-reason"] strong');
                    for (otherWaits of [1, 13]) {
                        await page.getByRole('button', { name: 'Refresh jobs' }).click();
                        await expect.poll(() => counts.count(), { timeout: 10_000 }).toBe(7 + otherWaits);
                        expect(await cutOffTexts(counts)).toEqual([]);
                        expect(await note.textContent()).toMatch(/^(.+ \d+ · ){3}\d+ more$/);
                        expect(await cutOffTexts(note)).toEqual([]);
                        expect(await page.evaluate(() => document.documentElement.scrollWidth)).toBeLessThanOrEqual(
                            390,
                        );
                        // A count never starts a line away from its label (DEV-1801).
                        for (const width of [390, 1440]) {
                            await page.setViewportSize({ width, height: 844 });
                            expect(await strayCounts(line.getByTestId('agent-queue-state-reason'))).toEqual([]);
                        }
                        await page.setViewportSize({ width: 390, height: 844 });
                    }
                    // Wait for a poll still inside the handler: a plain unroute continues it on the
                    // server, and its later fulfill rejects with "Route is already handled" (DEV-1518).
                    await page.unrouteAll({ behavior: 'wait' });
                    await page.getByRole('button', { name: 'Refresh jobs' }).click();
                    await page.setViewportSize({ width: 1280, height: 800 });
                    const memory = holds.locator('[data-kind="memory"]');
                    await memory.waitFor();
                    expect(await memory.textContent()).toContain('macOS reports memory pressure warn');
                    expect(await memory.locator('time').getAttribute('datetime')).toMatch(/Z$/);
                    const providerHold = holds.getByTestId('agent-provider-hold');
                    expect(await providerHold.textContent()).toMatch(/claude usage held until .+ since /);
                    expect(await providerHold.locator('time').getAttribute('datetime')).toBeTruthy();
                    const entry = (id: string) =>
                        page.locator(`[data-testid="agent-queue-entry"][data-ticket-id="${id}"]`);
                    expect(await entry(review.id).textContent()).toContain(`claude usage hold until ${until}`);
                    expect(await entry(fix.id).textContent()).not.toContain('claude usage hold');

                    // DEV-1010: a quota function's hold shows next to the
                    // provider's as its own line, with the function and reason.
                    const functionHold = await page.request.post(`${server.url}/api/agent-queue/hold`, {
                        data: { provider: 'claude', function: 'research', until, reason: 'research share spent' },
                    });
                    expect(functionHold.ok()).toBe(true);
                    await page.getByRole('button', { name: 'Refresh jobs' }).click();
                    const lines = holds.getByTestId('agent-provider-hold');
                    await expect.poll(() => lines.count(), { timeout: 10_000 }).toBe(2);
                    const texts = (await lines.allTextContents()).map((text) => text.replace(/\s+/g, ' ').trim());
                    expect(texts.find((text) => text.includes('research'))).toMatch(
                        /^Provider hold claude jobs of quota function research held until .+ · research share spent since /,
                    );
                    expect(texts.find((text) => !text.includes('research'))).toMatch(
                        /^Provider hold claude usage held until /,
                    );

                    for (const release of [{ provider: 'claude' }, { provider: 'claude', function: 'research' }]) {
                        const response = await page.request.post(`${server.url}/api/agent-queue/hold`, {
                            data: { ...release, until: '2000-01-01T00:00:00Z' },
                        });
                        expect(response.ok()).toBe(true);
                    }
                    await page.getByRole('button', { name: 'Refresh jobs' }).click();
                    await expect.poll(() => lines.count(), { timeout: 10_000 }).toBe(0);
                    expect(await entry(review.id).textContent()).not.toContain('claude usage hold');
                    expect(await memory.count()).toBe(1);
                });
            } finally {
                // With the queue empty, the worker exits.
                await workspace.runLotar(['agent', 'queue', 'flush'], { env });
                await server.stop();
            }
        } finally {
            await workspace.dispose();
        }
    });

    it('shows a completed job in the job list', async () => {
        const agents = await createFixtureAgents({ mock: {} }, 'lotar-smoke-agents-completed-');

        try {
            const workspace = await SmokeWorkspace.create({
                seedFiles: { '.tasks/config.yml': configWithAgents(agents.yaml) },
            });

            try {
                const task = await workspace.addTask('UI job test');
                const server = await startLotarServer(workspace);
                try {
                    await startJobViaApi(server.url, task.id, 'mock', 'Test job for UI');
                    await waitForJobStatusViaApi(server.url, task.id, 'completed');

                    await withPage(`${server.url}/agents`, async (page) => {
                        await openAgentSection(page, 'agent-history');
                        const row = page.getByTestId('agent-history-job').first();
                        await row.waitFor({ timeout: 15_000 });
                        expect(await row.textContent()).toContain('✓ Done');
                        expect(await row.textContent()).toContain(task.id);
                    });
                } finally {
                    await server.stop();
                }
            } finally {
                await workspace.dispose();
            }
        } finally {
            await agents.dispose();
        }
    });

    it('loads a long job history page by page and counts all of it (DEV-1325)', async () => {
        const agents = await createFixtureAgents({ mock: {} }, 'lotar-smoke-agents-pages-');
        const workspace = await SmokeWorkspace.create({
            seedFiles: { '.tasks/config.yml': configWithAgents(agents.yaml) },
        });
        try {
            const task = await workspace.addTask('Ticket with a long history', { args: ['-p', 'UIAG'] });
            const line = (value: Record<string, unknown>) => `${JSON.stringify(value)}\n`;
            // 55 ended jobs, one a minute; every fifth failed.
            for (let index = 0; index < 55; index += 1) {
                const id = `job-history-${String(index).padStart(2, '0')}`;
                const at = new Date(Date.UTC(2026, 11, 1, 8, index)).toISOString();
                const status = index % 5 === 0 ? 'failed' : 'completed';
                await fs.outputFile(
                    path.join(workspace.root, '.logs', `${id}.jsonl`),
                    line({
                        type: 'header',
                        job_id: id,
                        ticket_id: task.id,
                        runner: 'command',
                        created_at: at,
                        agent_profile: 'mock',
                    }) +
                        line({
                            type: 'status',
                            status,
                            at,
                            exit_code: status === 'failed' ? 1 : 0,
                            summary: `Run ${index}`,
                        }),
                );
            }
            const server = await startLotarServer(workspace);
            try {
                await withPage(`${server.url}/agents`, async (page) => {
                    await openAgentSection(page, 'agent-history');
                    const cards = page.getByTestId('agent-history-job');
                    await waitUntil('the first page of jobs', 15_000, async () => (await cards.count()) === 50);
                    const tab = (label: string) =>
                        page.locator('.filter-tab', { hasText: label }).locator('.tab-count');
                    expect(await tab('All').textContent()).toBe('55');
                    expect(await tab('Failed').textContent()).toBe('11');
                    expect(await page.locator('.history-footer').textContent()).toContain('50 of 55');
                    // Failures first (DEV-1327): the 11 failed jobs, newest first, then the rest.
                    const statuses = (await cards.locator('.job-row__status').allTextContents()).map((text) =>
                        text.trim(),
                    );
                    expect(statuses.slice(0, 11)).toEqual(Array(11).fill('✕ Failed'));
                    expect(statuses.slice(11).every((text) => text === '✓ Done')).toBe(true);
                    expect(await cards.first().getAttribute('data-job-id')).toBe('job-history-50');
                    expect(await cards.first().textContent()).toContain('Ticket with a long history');

                    await page.click('[data-testid="agent-jobs-load-more"]');
                    await waitUntil('the older jobs', 15_000, async () => (await cards.count()) === 55);
                    expect(await page.locator('[data-testid="agent-jobs-load-more"]').count()).toBe(0);

                    await page.click('.filter-tab:has-text("Failed")');
                    await waitUntil('the failed jobs', 15_000, async () => (await cards.count()) === 11);

                    // DEV-1360: the filters are in the URL, and a ticket's trace lists its jobs oldest first.
                    await page.goto(`${server.url}/agents?ticket=${task.id.toLowerCase()}&status=failed`);
                    const trace = page.getByTestId('agent-trace-job');
                    await waitUntil('the ticket trace', 15_000, async () => (await trace.count()) === 11);
                    expect(await trace.first().getAttribute('data-job-id')).toBe('job-history-00');
                    expect(await page.getByTestId('agent-history').getByRole('heading').textContent()).toContain(
                        `Jobs on ${task.id}`,
                    );
                    await page.getByLabel('Ticket', { exact: true }).fill('');
                    await waitUntil('the URL without the ticket', 15_000, async () => {
                        const params = new URL(page.url()).searchParams;
                        return !params.has('ticket') && params.get('status') === 'failed';
                    });
                    await waitUntil('the failed history', 15_000, async () => (await cards.count()) === 11);

                    await page.setViewportSize({ width: 390, height: 844 });
                    // The task panel's Timeline links to the trace and closes, so on a phone the trace is usable.
                    await page.goto(`${server.url}/?project=UIAG&taskPanel=${task.id}`);
                    await page.getByRole('tab', { name: 'Timeline', exact: true }).click();
                    await page.getByTestId('timeline-agents-trace').click();
                    await waitUntil('the trace from the panel', 15_000, async () => (await trace.count()) > 0);
                    await page.locator('.task-panel').waitFor({ state: 'detached', timeout: 15_000 });
                    await trace.first().getByTestId('agent-trace-log').click({ timeout: 5_000 });
                    await page.locator(DETAIL).waitFor({ state: 'visible', timeout: 15_000 });
                });
            } finally {
                await server.stop();
            }
        } finally {
            await workspace.dispose();
            await agents.dispose();
        }
    });

    it('shows the prompt and settings a finished job ran with behind its Instructions button', async () => {
        const agents = await createFixtureAgents({ mock: {} }, 'lotar-smoke-agents-inputs-');

        try {
            const workspace = await SmokeWorkspace.create({
                seedFiles: { '.tasks/config.yml': configWithAgents(agents.yaml) },
            });

            try {
                const task = await workspace.addTask('Run inputs test', { args: ['-p', 'UIAG'] });
                const server = await startLotarServer(workspace);
                try {
                    await startJobViaApi(server.url, task.id, 'mock', 'Inputs smoke request');
                    await waitForJobStatusViaApi(server.url, task.id, 'completed');

                    await withPage(`${server.url}/agents`, async (page) => {
                        await openJobRow(page, 'agent-history-job', task.id);
                        // While the logs load, the drawer shows its own Instructions button. This test checks the
                        // button in the loaded log's header, so wait for that header first.
                        const header = page.locator('.job-log__header');
                        await header.waitFor({ state: 'visible', timeout: 15_000 });
                        const toggle = header.getByRole('button', { name: 'Instructions', exact: true });
                        expect(await toggle.getAttribute('aria-expanded')).toBe('false');

                        const loaded = page.waitForResponse(
                            (response) => new URL(response.url()).pathname === '/api/jobs/inputs',
                        );
                        await toggle.click();
                        expect((await loaded).ok()).toBe(true);

                        const settings = page.getByRole('table', { name: 'Settings' });
                        await settings.waitFor({ state: 'visible', timeout: 15_000 });
                        // The button sits in the log's header, the panel full width below it (DEV-769).
                        expect(await page.locator('.job-log__header .run-inputs__panel').count()).toBe(0);
                        const headerBox = await header.boundingBox();
                        const panel = await page.locator('.job-log > .run-inputs__panel').boundingBox();
                        expect(headerBox && panel).toBeTruthy();
                        expect(panel!.y).toBeGreaterThanOrEqual(headerBox!.y + headerBox!.height);
                        expect(Math.abs(panel!.width - headerBox!.width)).toBeLessThan(2);
                        const setting = (name: string) =>
                            settings
                                .locator('tr')
                                .filter({ has: page.locator('th', { hasText: new RegExp(`^${name}$`) }) })
                                .locator('td')
                                .textContent();
                        expect(await setting('Runner')).toBe('command');
                        expect(await setting('Agent profile')).toBe('mock');

                        const request = page.locator('details', { hasText: 'User request' });
                        await request.locator('summary').click();
                        expect(await request.locator('pre').textContent()).toContain('Inputs smoke request');
                        expect(await page.locator('.run-inputs__panel details summary').allTextContents()).toEqual(
                            expect.arrayContaining([expect.stringContaining('Agent instructions')]),
                        );
                        await page.getByRole('button', { name: 'Copy prompt', exact: true }).waitFor();
                        await page.getByRole('button', { name: 'Copy all', exact: true }).waitFor();
                    });
                } finally {
                    await server.stop();
                }
            } finally {
                await workspace.dispose();
            }
        } finally {
            await agents.dispose();
        }
    });

    it('keeps the Instructions panel opened while the logs load open once they arrive (DEV-888)', async () => {
        const agents = await createFixtureAgents({ mock: {} }, 'lotar-smoke-agents-inputs-wait-');

        try {
            const workspace = await SmokeWorkspace.create({
                seedFiles: { '.tasks/config.yml': configWithAgents(agents.yaml) },
            });

            try {
                const task = await workspace.addTask('Run inputs while loading', { args: ['-p', 'UIAG'] });
                const server = await startLotarServer(workspace);
                try {
                    await startJobViaApi(server.url, task.id, 'mock', 'Inputs while loading');
                    await waitForJobStatusViaApi(server.url, task.id, 'completed');

                    await withPage(`${server.url}/agents`, async (page) => {
                        await openAgentSection(page, 'agent-history');
                        const row = page.getByTestId('agent-history-job').filter({ hasText: task.id });
                        await row.waitFor({ timeout: 15_000 });
                        let releaseLogs = () => {};
                        const logsHeld = new Promise<void>((resolve) => (releaseLogs = resolve));
                        await page.route('**/api/jobs/logs?**', async (route) => {
                            await logsHeld;
                            await route.continue();
                        });

                        await row.click();
                        await page.getByText('Loading logs…').waitFor();
                        await page.getByRole('button', { name: 'Instructions', exact: true }).click();
                        await page.getByRole('table', { name: 'Settings' }).waitFor({ state: 'visible' });

                        releaseLogs();
                        await page.locator('.job-log').waitFor();
                        const toggle = page.locator('.job-log__instructions');
                        expect(await toggle.textContent()).toContain('Hide instructions');
                        expect(await toggle.getAttribute('aria-expanded')).toBe('true');
                        expect(await page.locator('.job-log > .run-inputs__panel').isVisible()).toBe(true);
                    });
                } finally {
                    await server.stop();
                }
            } finally {
                await workspace.dispose();
            }
        } finally {
            await agents.dispose();
        }
    });

    it('guides setting up the first agent when none is configured', async () => {
        const workspace = await SmokeWorkspace.create({
            seedFiles: { '.tasks/config.yml': configWithAgents('') },
        });
        try {
            const server = await startLotarServer(workspace);
            try {
                await withPage(`${server.url}/agents`, async (page) => {
                    const panel = page.getByTestId('agent-setup');
                    await panel.waitFor({ timeout: 15_000 });
                    expect(await page.locator('.filter-tab').count()).toBe(0);
                    await panel.locator('#agent-setup-name').fill('helper');
                    await panel.getByRole('button', { name: 'Add agent', exact: true }).click();
                    await panel.waitFor({ state: 'detached', timeout: 10_000 });
                    await openAgentSection(page, 'agent-profiles');
                    await page
                        .locator('[data-testid="agent-profile-row"][data-profile="helper"]')
                        .waitFor({ timeout: 10_000 });
                    expect(await panel.count()).toBe(0);
                });
                const profiles = await (await fetch(`${server.url}/api/agents/profiles`)).json();
                expect(profiles.data.profiles.map((p: { name: string }) => p.name)).toEqual(['helper']);
            } finally {
                await server.stop();
            }
        } finally {
            await workspace.dispose();
        }
    });

    it('shows a profile model named in agent.models with its ID and where it came from', async ({ expect }) => {
        const longName = 'claude-opus-extended-context-review';
        const workspace = await SmokeWorkspace.create({
            seedFiles: {
                '.tasks/config.yml': configWithAgents(
                    `agents:\n  helper:\n    runner: claude\n    model: sonnet\n  long:\n    runner: claude\n    model: ${longName}\n`,
                    { agentLines: ['  models:', '    sonnet: claude-sonnet-5-5', `    ${longName}: claude-opus-5-5`] },
                ),
            },
        });
        try {
            const server = await startLotarServer(workspace, {
                env: { LOTAR_MODEL_CLAUDE_OPUS_EXTENDED_CONTEXT_REVIEW: 'claude-opus-5-5-extended-context' },
            });
            try {
                await withPage(`${server.url}/agents`, async (page) => {
                    await openAgentSection(page, 'agent-profiles');
                    const row = page.locator('[data-testid="agent-profile-row"][data-profile="helper"]');
                    await row.waitFor({ timeout: 15_000 });
                    expect(await row.locator('.profiles-table__settings').textContent()).toContain(
                        'claude-sonnet-5-5 (sonnet from agent.models)',
                    );
                    // A long env variable wraps: Run stays on screen at 390 px (DEV-1368).
                    await page.setViewportSize({ width: 390, height: 844 });
                    const long = page.locator('[data-testid="agent-profile-row"][data-profile="long"]');
                    expect(await long.locator('.profiles-table__settings').textContent()).toContain(
                        `claude-opus-5-5-extended-context (${longName} from LOTAR_MODEL_CLAUDE_OPUS_EXTENDED_CONTEXT_REVIEW)`,
                    );
                    // Polled: the table lays out again after the resize.
                    const runRight = async () => {
                        const box = await long.getByRole('button', { name: 'Run @long' }).boundingBox();
                        return box ? box.x + box.width : Infinity;
                    };
                    await expect.poll(runRight, { timeout: 5_000 }).toBeLessThanOrEqual(390);
                    expect(await page.evaluate(() => document.documentElement.scrollWidth)).toBeLessThanOrEqual(390);
                });
                const profiles = await (await fetch(`${server.url}/api/agents/profiles`)).json();
                expect(
                    profiles.data.profiles.find((profile: { name: string }) => profile.name === 'helper'),
                ).toMatchObject({
                    model: 'claude-sonnet-5-5',
                    model_name: 'sonnet',
                    model_source: 'agent.models',
                });
            } finally {
                await server.stop();
            }
        } finally {
            await workspace.dispose();
        }
    });

    it('starts a job from the Run agent dialog and shows the ticket it ran on', async ({ expect }) => {
        const agents = await createFixtureAgents({ mock: {} }, 'lotar-smoke-agents-run-dialog-');

        try {
            const workspace = await SmokeWorkspace.create({
                seedFiles: { '.tasks/config.yml': configWithAgents(agents.yaml) },
            });

            try {
                const task = await workspace.addTask('Dialog started job', { args: ['-p', 'UIAG'] });
                const server = await startLotarServer(workspace);
                try {
                    await withPage(`${server.url}/agents`, async (page) => {
                        await page.getByRole('button', { name: 'Run agent', exact: true }).click();
                        const dialog = page.getByTestId('agent-run-dialog');
                        await dialog.locator('#agent-run-ticket').fill(task.id);
                        await expect
                            .poll(() => dialog.locator('#agent-run-agent').getAttribute('data-value'))
                            .toBe('@mock');
                        await dialog.getByRole('button', { name: 'Start job', exact: true }).click();

                        await openAgentSection(page, 'agent-history');
                        const row = page.getByTestId('agent-history-job').first();
                        await expect.poll(() => row.textContent(), { timeout: 20_000 }).toContain('✓ Done');
                        // Polled: the ticket title loads after the job row (DEV-1739).
                        await expect.poll(() => row.textContent(), { timeout: 20_000 }).toContain('Dialog started job');
                        expect(await dialog.count()).toBe(0);
                    });
                    const jobs = await fetchJobsViaApi(server.url, task.id);
                    expect(jobs).toHaveLength(1);
                } finally {
                    await server.stop();
                }
            } finally {
                await workspace.dispose();
            }
        } finally {
            await agents.dispose();
        }
    });

    it('completed filter removes non-matching jobs and keeps matching ones', async () => {
        const agents = await createFixtureAgents(
            {
                ok: { description: 'Mock agent that completes' },
                broken: { args: ['--exit', '1'], description: 'Mock agent that fails' },
            },
            'lotar-smoke-agents-filter-',
        );

        try {
            const workspace = await SmokeWorkspace.create({
                seedFiles: { '.tasks/config.yml': configWithAgents(agents.yaml) },
            });

            try {
                const completedTask = await workspace.addTask('Filter completed task', { args: ['-p', 'UIAG'] });
                const failedTask = await workspace.addTask('Filter failed task', { args: ['-p', 'UIAG'] });
                const server = await startLotarServer(workspace);

                try {
                    await startJobViaApi(server.url, completedTask.id, 'ok', 'Complete the job');
                    await startJobViaApi(server.url, failedTask.id, 'broken', 'Fail the job');

                    // Wait for the deterministic terminal states before touching the UI.
                    const completedJob = await waitForJobStatusViaApi(server.url, completedTask.id, 'completed');
                    expect(completedJob.exit_code).toBe(0);
                    const failedJob = await waitForJobStatusViaApi(server.url, failedTask.id, 'failed');
                    expect(failedJob.exit_code).toBe(1);

                    await withPage(`${server.url}/agents`, async (page) => {
                        await openAgentSection(page, 'agent-history');
                        await page.waitForSelector('.filter-tab', { timeout: 15_000 });

                        const tabs = await page.$$eval('.filter-tab', (els) => els.map((el) => el.textContent.trim()));
                        expect(tabs.map((tab) => tab.replace(/\s*\d+$/, ''))).toEqual(['All', 'Failed', 'Completed']);

                        const rows = page.getByTestId('agent-history-job');
                        const completedCards = rows.filter({ hasText: '✓ Done' });
                        const failedCards = rows.filter({ hasText: '✕ Failed' });
                        await waitUntil(
                            'both job rows to render with terminal statuses',
                            20_000,
                            async () => (await completedCards.count()) === 1 && (await failedCards.count()) === 1,
                        );

                        await page.click('.filter-tab:has-text("Completed")');
                        await waitUntil(
                            'the failed job row to be removed by the Completed filter',
                            5_000,
                            async () => (await failedCards.count()) === 0,
                        );
                        expect(await completedCards.count()).toBe(1);
                        expect(await completedCards.textContent()).toContain(completedTask.id);
                        expect(await rows.filter({ hasText: failedTask.id }).count()).toBe(0);

                        // Switching back to All restores the unfiltered list.
                        await page.click('.filter-tab:has-text("All")');
                        await waitUntil(
                            'both job rows to return on the All filter',
                            5_000,
                            async () => (await completedCards.count()) === 1 && (await failedCards.count()) === 1,
                        );
                        // Failures first.
                        expect(await rows.first().textContent()).toContain(failedTask.id);
                    });
                } finally {
                    await server.stop();
                }
            } finally {
                await workspace.dispose();
            }
        } finally {
            await agents.dispose();
        }
    });

    it('streams log entries live while a job is running', async () => {
        const gate = await createGateFixture('lotar-smoke-gate-stream-');
        const agents = await createFixtureAgents(
            {
                slow: {
                    script: gate.script,
                    // The job must still be held when the test asserts its
                    // running state; the default 20 s self-release can pass
                    // first under load. The finally block releases the gate.
                    args: gate.agentArgs({ mode: 'lines', label: 'stream', holdMs: 90_000 }),
                },
            },
            'lotar-smoke-agents-stream-',
        );
        const workspace = await SmokeWorkspace.create({
            seedFiles: { '.tasks/config.yml': configWithAgents(agents.yaml) },
        });
        let bodyFailed = false;

        try {
            const task = await workspace.addTask('Streaming log test', { args: ['-p', 'UIAG'] });
            const server = await startLotarServer(workspace);

            try {
                await withPage(`${server.url}/agents`, async (page) => {
                    const jobStartedAt = Date.now();
                    await startJobViaApi(server.url, task.id, 'slow', 'Stream the logs slowly');
                    const startReturnedAfterMs = Date.now() - jobStartedAt;
                    // The running job shows in Running now; its row opens the drawer (DEV-1327).
                    await page.getByTestId('agent-running-job').waitFor({ timeout: WAIT_BUDGET_MS });
                    const cardObservedAfterMs = Date.now() - jobStartedAt;
                    await openJobRow(page, 'agent-running-job', task.id);
                    const logsOpenedAfterMs = Date.now() - jobStartedAt;

                    const liveLogText = await waitForText(page, LOG, 'phase one');
                    const phaseObservedAfterMs = Date.now() - jobStartedAt;
                    expect(liveLogText).toContain('phase one');

                    // The agent is provably mid-run: it is held on the gate,
                    // so the running status is real state rather than a race.
                    try {
                        await waitForJobStatusViaApi(server.url, task.id, 'running');
                    } catch (error) {
                        throw new Error(
                            `${(error as Error).message}; start=${startReturnedAfterMs}ms card=${cardObservedAfterMs}ms logs=${logsOpenedAfterMs}ms phase=${phaseObservedAfterMs}ms; ${gate.diagnostics('stream')}; jobs=${JSON.stringify(await fetchJobsViaApi(server.url, task.id))}`,
                            { cause: error },
                        );
                    }

                    const logSnapshot = await fetch(
                        `${server.url}/api/jobs/logs?id=${encodeURIComponent((await fetchJobsViaApi(server.url, task.id))[0]!.id)}`,
                    );
                    expect(logSnapshot.ok).toBe(true);
                    const events = (await logSnapshot.json()).data.events as Array<{
                        sequence: number;
                        at: string;
                        kind: string;
                        message?: string | null;
                    }>;
                    const sequences = events.map((event) => event.sequence);
                    expect(sequences.every((sequence) => Number.isSafeInteger(sequence) && sequence > 0)).toBe(true);
                    expect(sequences.every((sequence, index) => index === 0 || sequence > sequences[index - 1]!)).toBe(
                        true,
                    );
                    expect(events.every((event) => typeof event.at === 'string' && event.at.length > 0)).toBe(true);
                    expect(events.filter((event) => event.message === 'bash: phase one')).toHaveLength(1);

                    await gate.release();

                    const completedLogText = await waitForText(page, LOG, 'phase one / phase two done');
                    expect(completedLogText).toContain('phase one / phase two done');
                    await waitForJobStatusViaApi(server.url, task.id, 'completed');
                    await waitForText(page, `${DETAIL} [data-testid="agent-job-detail-status"]`, 'completed');
                    await page.locator(`${DETAIL} [data-detail-close]`).click();
                    await page.locator(DETAIL).waitFor({ state: 'detached' });
                    // The finished job moved to the history; reopening it loads the log again.
                    const reopenedSnapshot = page.waitForResponse(
                        (response) => new URL(response.url()).pathname === '/api/jobs/logs',
                    );
                    await openJobRow(page, 'agent-history-job', task.id);
                    expect((await reopenedSnapshot).ok()).toBe(true);
                    await waitForText(page, LOG, 'phase one / phase two done');
                    expect(
                        await page.locator('.log-message').filter({ hasText: 'phase one / phase two done' }).count(),
                    ).toBe(1);
                    expect(
                        await page
                            .locator('.log-message')
                            .filter({ hasText: /^Job started$/ })
                            .count(),
                    ).toBe(1);
                });

                // Worker finalization is awaited before any teardown.
                await waitForJobStatusViaApi(server.url, task.id, 'completed');
            } catch (error) {
                bodyFailed = true;
                throw error;
            } finally {
                await server.stop();
            }
        } finally {
            // Children finish before workspace teardown: release the gate and
            // bounded-await the agent child's completion sentinel.
            const unfinished = await gate.drain(10_000);
            await workspace.dispose();
            await gate.dispose();
            await agents.dispose();
            if (!bodyFailed && unfinished.length > 0) {
                // eslint-disable-next-line no-unsafe-finally -- only throws when the test body passed, so no failure is masked
                throw new Error(`gate children did not finish after release: ${unfinished.join(', ')}`);
            }
        }
    });

    it("shows a ticket's jobs as a chain in the drawer, with its related tickets (DEV-1327)", async ({ expect }) => {
        const agents = await createFixtureAgents({ mock: {} }, 'lotar-smoke-agents-grouped-');

        try {
            const workspace = await SmokeWorkspace.create({
                seedFiles: { '.tasks/config.yml': configWithAgents(agents.yaml) },
            });

            try {
                const parent = await workspace.addTask('Grouped jobs parent', { args: ['-p', 'UIAG'] });
                const task = await workspace.addTask('Grouped jobs test', {
                    args: ['-p', 'UIAG', '--parent', parent.id],
                });
                const server = await startLotarServer(workspace);

                try {
                    await startJobViaApi(server.url, task.id, 'mock', 'Run first grouped job');
                    expect(await waitForCompletedJobCountViaApi(server.url, task.id, 1)).toBeGreaterThanOrEqual(1);

                    await startJobViaApi(server.url, task.id, 'mock', 'Run second grouped job');
                    expect(await waitForCompletedJobCountViaApi(server.url, task.id, 2)).toBeGreaterThanOrEqual(2);

                    await withPage(`${server.url}/agents`, async (page) => {
                        await openAgentSection(page, 'agent-history');
                        const rows = page.getByTestId('agent-history-job').filter({ hasText: task.id });
                        await waitUntil('both jobs in the history', 15_000, async () => (await rows.count()) === 2);
                        const [newer, older] = await rows.evaluateAll((els) =>
                            els.map((el) => el.getAttribute('data-job-id')),
                        );
                        await rows.last().click();
                        const detail = page.locator(DETAIL);
                        await expect.poll(() => detail.getAttribute('data-job-id')).toBe(older);
                        const steps = detail.locator('.job-chain__step');
                        await expect.poll(() => steps.count()).toBe(2);
                        // The chain runs oldest first and marks the job the drawer shows.
                        expect(await steps.nth(0).getAttribute('aria-current')).toBe('true');
                        await steps.nth(1).click();
                        await expect.poll(() => detail.getAttribute('data-job-id')).toBe(newer);
                        expect(await steps.nth(1).getAttribute('aria-current')).toBe('true');

                        const related = detail.locator('.related-row');
                        await expect.poll(() => related.count()).toBe(1);
                        expect(await related.textContent()).toContain(parent.id);
                        expect(await related.textContent()).toContain('Grouped jobs parent');

                        // Open ticket closes the drawer and opens the ticket panel.
                        await detail.getByTestId('agent-job-detail-open-ticket').click();
                        await detail.waitFor({ state: 'detached' });
                        await expect
                            .poll(() => page.locator('.task-panel').textContent(), { timeout: 15_000 })
                            .toContain('Grouped jobs test');
                    });
                } finally {
                    await server.stop();
                }
            } finally {
                await workspace.dispose();
            }
        } finally {
            await agents.dispose();
        }
    });

    it('starts an agent job when the task panel picker assigns an agent profile found by typing', async ({
        expect,
    }) => {
        const agents = await createFixtureAgents(
            { fix: {}, 'fix-light': { description: 'Small fixes on a cheaper model' } },
            'lotar-smoke-agents-panel-assign-',
        );

        try {
            const workspace = await SmokeWorkspace.create({
                seedFiles: { '.tasks/config.yml': configWithAgents(agents.yaml) },
            });

            try {
                const task = await workspace.addTask('Assign from panel', { args: ['-p', 'UIAG'] });
                const server = await startLotarServer(workspace);

                try {
                    await withPage(`${server.url}/?project=UIAG&taskPanel=${task.id}`, async (page) => {
                        // DEV-768: agents are grouped by role, base profile first, each with its runner.
                        const picker = '#task-panel-assignee-select';
                        await page.locator(picker).waitFor();
                        await expect
                            .poll(() => assigneePickerValues(page, picker))
                            .toEqual(expect.arrayContaining(['', '@fix', '@fix-light']));
                        const values = await assigneePickerValues(page, picker);
                        expect(values).not.toContain('fix');
                        expect(values.indexOf('@fix')).toBe(values.indexOf('@fix-light') - 1);
                        await page.locator(picker).click();
                        const row = page.locator('[role="option"][data-value="@fix-light"]');
                        expect(await row.locator('.assignee-picker__detail').textContent()).toBe('command');
                        expect(await row.locator('.assignee-picker__description').textContent()).toBe(
                            'Small fixes on a cheaper model',
                        );
                        expect(await page.locator('[role="group"][aria-label="fix"]').count()).toBe(1);
                        await page.getByTestId('assignee-picker-search').press('Escape');

                        await pickAssignee(page, picker, 'light', '@fix-light');
                        expect(await waitForJobCountViaApi(server.url, task.id, 1)).toBeGreaterThanOrEqual(1);
                    });
                } finally {
                    await server.stop();
                }
            } finally {
                await workspace.dispose();
            }
        } finally {
            await agents.dispose();
        }
    });

    it.skipIf(!gitAvailable())(
        'advances the reviewed template workflow live without reloads',
        async () => {
            const agents = await createFixtureAgents({ mock: {} }, 'lotar-smoke-agents-reviewed-');
            const worktreeDir = await mkdtemp(path.join(tmpdir(), 'lotar-smoke-worktrees-'));

            try {
                const workspace = await SmokeWorkspace.create();

                try {
                    await workspace.initGit({ name: 'tester', email: 'tester@example.com' });
                    await writeReviewedTemplateWorkflow(workspace, agents.command('mock'), worktreeDir);

                    const taskTitle = 'UI reviewed workflow';
                    const server = await startLotarServer(workspace);

                    try {
                        await withPage(`${server.url}/`, async (tasksPage) => {
                            const taskId = await createTaskViaApi(server.url, taskTitle, 'UIAG', 'tester');
                            await tasksPage.waitForSelector(`text=${taskTitle}`, { timeout: 15_000 });
                            await updateTaskViaApi(server.url, { id: taskId, assignee: '@implement' });
                            const reviewRowText = await waitForTaskRowText(tasksPage, taskTitle, 'Review');
                            expect(reviewRowText).toContain(taskTitle);
                            expect(reviewRowText).toContain('ready-for-review');

                            expect(await waitForJobCountViaApi(server.url, taskId, 2)).toBeGreaterThanOrEqual(2);

                            // The mock agent writes nothing: the ticket's work lands on main
                            // here, or the merge fails as nothing was built (DEV-680).
                            await workspace.runGit(['commit', '-q', '--allow-empty', '-m', `${taskId} work`]);
                            await updateTaskViaApi(server.url, { id: taskId, assignee: '@merge' });
                            const doneRowText = await waitForTaskRowText(tasksPage, taskTitle, 'Done');
                            expect(doneRowText).toContain(taskTitle);
                            expect(await waitForJobCountViaApi(server.url, taskId, 3)).toBeGreaterThanOrEqual(3);
                        });
                    } finally {
                        await server.stop();
                    }
                } finally {
                    await workspace.dispose();
                }
            } finally {
                await agents.dispose();
                await fs.remove(worktreeDir);
            }
        },
        2 * JOB_END_LIMIT_MS + 60_000,
    );

    // Both scenarios below wait for an agent to start and then walk the UI:
    // under full-suite load (load average 46) that outlasts the shared 120 s
    // cap and the 15-20 s waits, though nothing hangs (DEV-775).
    it('stops queued and running jobs only after accessible confirmation', { timeout: 300_000 }, async ({ expect }) => {
        const gate = await createGateFixture('lotar-smoke-gate-stopall-');
        const agents = await createFixtureAgents(
            {
                slow: {
                    script: gate.script,
                    // Held past the 20 s default: a child that exits on its own
                    // completes its job before Stop all, which then never
                    // cancels every job. The `finally` releases it (DEV-775).
                    args: gate.agentArgs({ mode: 'hold', label: 'stop-all', holdMs: JOB_END_LIMIT_MS }),
                },
            },
            'lotar-smoke-agents-stopall-',
        );
        const workspace = await SmokeWorkspace.create({
            seedFiles: {
                '.tasks/config.yml': configWithAgents(agents.yaml, { maxParallelJobs: 1 }),
            },
        });

        try {
            const first = await workspace.addTask('Stop all one', { args: ['-p', 'UIAG'] });
            const second = await workspace.addTask('Stop all two', { args: ['-p', 'UIAG'] });
            const server = await startLotarServer(workspace);

            try {
                for (const ticketId of [first.id, second.id]) {
                    await startJobViaApi(server.url, ticketId, 'slow', 'Run until cancelled');
                }

                // Deterministic precondition: with max_parallel_jobs 1 exactly
                // one job runs while the other waits in the queue.
                await waitUntil('exactly one running and one queued job', WAIT_BUDGET_MS, async () => {
                    const jobs = await fetchJobsViaApi(server.url);
                    const queued = await fetchQueuedTicketsViaApi(server.url);
                    return jobs.length === 1 && jobs[0]?.status === 'running' && queued.length === 1;
                });

                await withPage(`${server.url}/agents`, async (page) => {
                    let cancelRequests = 0;
                    page.on('request', (request) => {
                        if (request.method() === 'POST' && new URL(request.url()).pathname === '/api/jobs/cancel-all')
                            cancelRequests += 1;
                    });
                    const trigger = page.getByRole('button', { name: 'Stop all', exact: true });
                    await page.setViewportSize({ width: 1280, height: 900 });
                    // A queued job's age fits its column instead of running into the next one. The server holds no
                    // queued job itself (the queue has them), so one is added to its answer.
                    await page.route('**/api/jobs?*', async (route) => {
                        if (!route.request().url().includes('active=true')) return route.fallback();
                        const response = await route.fetch();
                        const body = await response.json();
                        body.data.jobs.push({
                            ...body.data.jobs[0],
                            id: 'job-held',
                            status: 'queued',
                            queued_at: new Date().toISOString(),
                        });
                        await route.fulfill({ response, json: body });
                    });
                    await page.getByRole('button', { name: 'Refresh jobs' }).click();
                    const queuedAge = page.getByTestId('agent-queued-job').locator('.queue-row__waits').first();
                    await expect.poll(() => queuedAge.textContent(), { timeout: 15_000 }).toMatch(/ago$/);
                    await expect.poll(() => queuedAge.evaluate((el) => el.scrollWidth <= el.clientWidth)).toBe(true);
                    await page.unrouteAll({ behavior: 'wait' });
                    await page.getByRole('button', { name: 'Refresh jobs' }).click();
                    await expect.poll(() => page.getByTestId('agent-queued-job').count(), { timeout: 15_000 }).toBe(0);
                    await expect.poll(() => page.getByTestId('agent-queue-entry').count()).toBe(1);
                    await trigger.click();
                    const dialog = page.getByRole('dialog', { name: 'Stop all agent jobs', exact: true });
                    await dialog.waitFor({ state: 'visible' });
                    expect(
                        await dialog
                            .getByRole('button', { name: 'Cancel', exact: true })
                            .evaluate((el) => el === document.activeElement),
                    ).toBe(true);
                    expect(await dialog.ariaSnapshot()).toContain('Stop all queued and running agent jobs?');
                    await page.keyboard.press('Shift+Tab');
                    expect(await dialog.evaluate((el) => el.contains(document.activeElement))).toBe(true);
                    await page.keyboard.press('Tab');
                    await page.keyboard.press('Enter');
                    await dialog.waitFor({ state: 'detached' });
                    expect(cancelRequests).toBe(0);
                    expect(await trigger.evaluate((el) => el === document.activeElement)).toBe(true);

                    await trigger.click();
                    await dialog.waitFor({ state: 'visible' });
                    await page.keyboard.press('Escape');
                    await dialog.waitFor({ state: 'detached' });
                    expect(cancelRequests).toBe(0);
                    await trigger.click();
                    await dialog.waitFor({ state: 'visible' });
                    await page.mouse.click(4, 4);
                    await dialog.waitFor({ state: 'detached' });
                    expect(cancelRequests).toBe(0);

                    await trigger.click();
                    await page
                        .getByRole('dialog', { name: 'Stop all agent jobs', exact: true })
                        .getByRole('button', { name: 'Stop all', exact: true })
                        .click();

                    await waitUntil('stop-all to cancel every job', WAIT_BUDGET_MS, async () => {
                        const jobs = await fetchJobsViaApi(server.url);
                        return jobs.length === 1 && jobs[0]?.status === 'cancelled';
                    });
                    expect(await fetchQueuedTicketsViaApi(server.url)).toEqual([]);
                    expect(cancelRequests).toBe(1);
                });
            } finally {
                await server.stop();
            }
        } finally {
            // Cancellation kills the running child (job status `cancelled` is
            // the awaited finalization); releasing the gate is a bounded
            // safety net so a surviving child exits before workspace teardown.
            await gate.dispose();
            await workspace.dispose();
            await agents.dispose();
        }
    });

    it("shows the agent's permission question in the job view and answers it", { timeout: 300_000 }, async () => {
        // The claude runner is the harnessmux claude agent; its agents.toml
        // under HARNESSMUX_HOME runs the fake ACP agent instead (DEV-503).
        // The home is directly in /tmp: with a path as long as the run's temp
        // folder, harnessmux puts the session's socket in
        // `/tmp/harnessmux-<hash>/`, which stays when the server stops
        // (DEV-1786). Windows has named pipes instead.
        const onWindows = process.platform === 'win32';
        const harnessmuxHome = await mkdtemp(path.join(onWindows ? tmpdir() : '/tmp', 'lotar-smoke-hm-'));
        await fs.outputFile(
            path.join(harnessmuxHome, 'config', 'agents.toml'),
            `[agents.claude]\ncommand = [${JSON.stringify(nodeExecutable())}, ${JSON.stringify(ACP_AGENT_SCRIPT)}]\n`,
        );
        const workspace = await SmokeWorkspace.create({
            seedFiles: {
                '.tasks/config.yml': configWithAgents(
                    'agents:\n  asker:\n    runner: claude\n    on_permission: ask\n    env:\n      FAKE_ASK: "1"',
                ),
            },
        });
        try {
            const task = await workspace.addTask('Permission question', { args: ['-p', 'UIAG'] });
            const server = await startLotarServer(workspace, { env: { HARNESSMUX_HOME: harnessmuxHome } });
            try {
                await withPage(`${server.url}/agents`, async (page) => {
                    await startJobViaApi(server.url, task.id, 'asker', 'Edit the notes');
                    await openJobRow(page, 'agent-running-job', task.id);
                    const question = page.locator(`${DETAIL} .job-question`);
                    await question.waitFor({ timeout: WAIT_BUDGET_MS });
                    expect(await question.textContent()).toContain('The agent asks: Edit notes.md');
                    if (!onWindows) {
                        expect(await fs.readdir(path.join(harnessmuxHome, 'state', 'sockets'))).toHaveLength(1);
                    }
                    await question.getByRole('button', { name: 'Allow', exact: true }).click();
                    await waitForJobStatusViaApi(server.url, task.id, 'completed');
                    await page.locator('.job-question').waitFor({ state: 'detached', timeout: WAIT_BUDGET_MS });
                    await waitForText(page, LOG, 'Permission: allow');
                });
            } finally {
                await server.stop();
            }
        } finally {
            await workspace.dispose();
            await fs.remove(harnessmuxHome);
        }
    });

    it('shows a job another process runs live from its log, without reload', async () => {
        // DEV-765: the queue worker, `agent run --wait` and MCP sessions only
        // append to the job log; `lotar serve` streams the new lines.
        const agents = await createFixtureAgents({ mock: {} }, 'lotar-smoke-agents-elsewhere-');
        const workspace = await SmokeWorkspace.create({
            seedFiles: { '.tasks/config.yml': configWithAgents(agents.yaml) },
        });
        try {
            const task = await workspace.addTask('Job of another process', { args: ['-p', 'UIAG'] });
            const server = await startLotarServer(workspace);
            const log = path.join(workspace.root, '.logs', 'job-elsewhere-1.jsonl');
            const at = new Date().toISOString();
            const line = (value: Record<string, unknown>) => `${JSON.stringify(value)}\n`;
            const event = (kind: string, sequence: number, message?: string) =>
                line({ type: 'event', kind, at, sequence, ...(message ? { message } : {}) });
            try {
                await withPage(`${server.url}/agents`, async (page) => {
                    await page.getByTestId('agent-history').waitFor({ timeout: 15_000 });
                    // The process that runs a job leaves a record of it next to the queue; without one the jobs
                    // list counts an unfinished log as failed and the page drops the row the log's events added
                    // (DEV-1378). The record's folder shares its name's hash with the server's instance file.
                    const queueDir = path.join(workspace.root, '.agent-queue', 'agent-queue');
                    const instance = (await fs.readdir(queueDir)).find((name) => /^instance-\w+\.json$/.test(name));
                    expect(instance).toBeDefined();
                    await fs.outputJson(
                        path.join(
                            queueDir,
                            instance!.replace(/^instance-(\w+)\.json$/, 'active-$1'),
                            'job-elsewhere-1.json',
                        ),
                        {
                            job_id: 'job-elsewhere-1',
                            ticket_id: task.id,
                            runner: 'command',
                            agent: 'mock',
                            owner_pid: process.pid,
                            child_pid: process.pid,
                            started_at: at,
                            tasks_dir: await fs.realpath(workspace.tasksDir),
                        },
                    );
                    await fs.outputFile(
                        log,
                        line({
                            type: 'header',
                            job_id: 'job-elsewhere-1',
                            ticket_id: task.id,
                            runner: 'command',
                            created_at: at,
                            agent_profile: 'mock',
                        }) +
                            event('agent_job_started', 1) +
                            event('agent_job_message', 2, 'Reading the ticket'),
                    );
                    await openJobRow(page, 'agent-running-job', task.id);
                    await waitForText(page, LOG, 'Reading the ticket');

                    // Lines appended once the panel shows the log arrive only live.
                    await fs.appendFile(log, event('agent_job_progress', 3, 'Bash: npm test'));
                    await waitForText(page, LOG, 'npm test');
                    await fs.appendFile(
                        log,
                        line({ type: 'status', status: 'completed', at, exit_code: 0 }) +
                            event('agent_job_completed', 4, 'Finished elsewhere'),
                    );
                    await waitForText(page, LOG, 'Finished elsewhere');
                    await waitForText(page, `${DETAIL} [data-testid="agent-job-detail-status"]`, 'completed');
                    // The finished job left Running now for the history.
                    expect(await page.getByTestId('agent-running-job').count()).toBe(0);
                    await page.keyboard.press('Escape');
                    await openAgentSection(page, 'agent-history');
                    expect(await page.getByTestId('agent-history-job').getAttribute('data-job-id')).toBe(
                        'job-elsewhere-1',
                    );
                });
            } finally {
                await server.stop();
            }
        } finally {
            await workspace.dispose();
            await agents.dispose();
        }
    });

    it('scrolls the log to a search match deep in a long tool output (DEV-880)', async ({ expect }) => {
        const agents = await createFixtureAgents({ mock: {} }, 'lotar-smoke-agents-log-seek-');
        const workspace = await SmokeWorkspace.create({
            seedFiles: { '.tasks/config.yml': configWithAgents(agents.yaml) },
        });
        try {
            const task = await workspace.addTask('Job log seek', { args: ['-p', 'UIAG'] });
            const server = await startLotarServer(workspace);
            const log = path.join(workspace.root, '.logs', 'job-log-seek-1.jsonl');
            const at = new Date().toISOString();
            const line = (value: Record<string, unknown>) => `${JSON.stringify(value)}\n`;
            const event = (kind: string, sequence: number, fields: Record<string, unknown> = {}) =>
                line({ type: 'event', kind, at, sequence, ...fields });
            const long = [...Array.from({ length: 40 }, (_, index) => `line ${index}`), 'npm notice'].join('\n');
            const messages = Array.from({ length: 20 }, (_, index) =>
                event('agent_job_message', 2 + index, { message: `Step ${index} done.` }),
            ).join('');
            try {
                await fs.outputFile(
                    log,
                    line({
                        type: 'header',
                        job_id: 'job-log-seek-1',
                        ticket_id: task.id,
                        runner: 'claude',
                        created_at: at,
                        agent_profile: 'mock',
                    }) +
                        line({ type: 'status', status: 'completed', at }) +
                        event('agent_job_started', 1) +
                        messages +
                        event('agent_job_tool', 30, {
                            message: 'Terminal',
                            tool: {
                                id: 'a',
                                kind: 'execute',
                                title: 'Terminal',
                                status: 'completed',
                                input: 'make test',
                                started_at: at,
                                output: long,
                            },
                        }) +
                        event('agent_job_message', 31, { message: 'All green.' }),
                );
                await withPage(`${server.url}/agents?job=job-log-seek-1`, async (page) => {
                    await page.setViewportSize({ width: 1440, height: 900 });
                    await waitForText(page, LOG, 'All green.');
                    const panel = page.locator(LOG);
                    const list = panel.locator('.log-list');
                    // Scroll to the top, so the match starts below the list's visible part.
                    await list.evaluate((el) => (el.scrollTop = 0));

                    await panel.getByRole('searchbox', { name: 'Search the log' }).fill('notice');
                    await expect.poll(() => panel.locator('.job-log__matches').textContent()).toBe('1 match');
                    // The highlighted word lies inside the list's visible part.
                    await expect
                        .poll(() =>
                            list.evaluate((el) => {
                                const range = [...(CSS.highlights.get('job-log-search') ?? [])][0];
                                if (!(range instanceof Range)) return 'no highlight';
                                const box = el.getBoundingClientRect();
                                const rect = range.getBoundingClientRect();
                                return el.scrollTop > 0 && rect.top >= box.top && rect.bottom <= box.bottom
                                    ? 'visible'
                                    : `hidden at ${rect.top} in ${box.top}-${box.bottom}, scrolled ${el.scrollTop}`;
                            }),
                        )
                        .toBe('visible');
                });
            } finally {
                await server.stop();
            }
        } finally {
            await workspace.dispose();
            await agents.dispose();
        }
    });

    it('filters the log, folds its tool calls and shows what a running job does (DEV-769)', async ({ expect }) => {
        const agents = await createFixtureAgents({ mock: {} }, 'lotar-smoke-agents-log-view-');
        const workspace = await SmokeWorkspace.create({
            seedFiles: { '.tasks/config.yml': configWithAgents(agents.yaml) },
        });
        try {
            const task = await workspace.addTask('Job log views', { args: ['-p', 'UIAG'] });
            const server = await startLotarServer(workspace);
            const log = path.join(workspace.root, '.logs', 'job-log-view-1.jsonl');
            const at = new Date().toISOString();
            const line = (value: Record<string, unknown>) => `${JSON.stringify(value)}\n`;
            const event = (kind: string, sequence: number, fields: Record<string, unknown> = {}) =>
                line({ type: 'event', kind, at, sequence, ...fields });
            const tool = (sequence: number, id: string, status: string, input: string, output?: string) =>
                event('agent_job_tool', sequence, {
                    message: 'Terminal',
                    tool: { id, kind: 'execute', title: 'Terminal', status, input, started_at: at, output },
                });
            try {
                await fs.outputFile(
                    log,
                    line({
                        type: 'header',
                        job_id: 'job-log-view-1',
                        ticket_id: task.id,
                        runner: 'claude',
                        created_at: at,
                        agent_profile: 'mock',
                    }) +
                        line({ type: 'status', status: 'running', at }) +
                        event('agent_job_started', 1) +
                        event('agent_job_progress', 2, { message: 'Session lotar-x (`harnessmux attach lotar-x`).' }) +
                        event('agent_job_progress', 3, { message: 'Wrote .claude/settings.local.json in /tmp/x' }) +
                        tool(4, 'a', 'completed', 'git status', 'nothing to commit') +
                        tool(5, 'b', 'completed', 'cargo build') +
                        tool(6, 'c', 'failed', 'npm test', 'parser test FAILED') +
                        event('agent_job_message', 7, { message: 'One test fails; fixing the parser.' }) +
                        tool(8, 'd', 'running', 'npm run smoke'),
                );
                await withPage(`${server.url}/agents?job=job-log-view-1`, async (page) => {
                    // The link opens the job's log.
                    await waitForText(page, LOG, 'One test fails');
                    const panel = page.locator(LOG);
                    await expect
                        .poll(() => panel.locator('.log-group--tools .log-group__text').first().textContent())
                        .toBe('3 commands · 1 failed');
                    await expect.poll(() => panel.locator('.log-group--setup').count()).toBe(1);
                    await expect
                        .poll(() => panel.getByTestId('job-log-live').textContent())
                        .toContain('Running npm run smoke');

                    await panel.getByRole('button', { name: /^Problems/ }).click();
                    await expect.poll(() => panel.locator('.tool-call__what').allTextContents()).toEqual(['npm test']);
                    await expect.poll(() => panel.locator('.tool-call__pre').textContent()).toBe('parser test FAILED');

                    await panel.getByRole('button', { name: /^Conversation/ }).click();
                    await expect.poll(() => panel.locator('.tool-call').count()).toBe(0);
                    await expect.poll(() => panel.locator('.log-list').textContent()).toContain('fixing the parser');

                    await panel.getByRole('button', { name: /^All/ }).click();
                    await panel.getByRole('searchbox', { name: 'Search the log' }).fill('cargo');
                    await expect
                        .poll(() => panel.locator('.tool-call__what').allTextContents())
                        .toEqual(['cargo build']);

                    // A word only in a call's output opens that call and highlights it (DEV-859).
                    await panel.getByRole('searchbox', { name: 'Search the log' }).fill('commit');
                    await expect
                        .poll(() => panel.locator('.tool-call__what').allTextContents())
                        .toEqual(['git status']);
                    const output = panel.locator('.tool-call__pre', { hasText: 'nothing to commit' });
                    await expect.poll(() => output.isVisible()).toBe(true);
                    await expect
                        .poll(() =>
                            page.evaluate(() =>
                                [...(CSS.highlights.get('job-log-search') ?? [])].map((range) =>
                                    range instanceof Range ? range.toString() : '',
                                ),
                            ),
                        )
                        .toEqual(['commit']);
                });
            } finally {
                await server.stop();
            }
        } finally {
            await workspace.dispose();
            await agents.dispose();
        }
    });
});
