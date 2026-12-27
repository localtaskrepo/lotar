import fs from 'fs-extra';
import path from 'node:path';
import type { Page, Route } from '@playwright/test';
import { describe, it } from 'vitest';
import { parse, stringify } from 'yaml';
import { startLotarServer } from '../helpers/server.js';
import { withBrowser, withPage } from '../helpers/ui.js';
import { SmokeWorkspace } from '../helpers/workspace.js';

// DEV-91 / DEV-187: Insights is computed from one live, project-scoped task
// query. It stays scoped to the selected project, updates over SSE after REST
// changes, remembers the chosen view and period, and never pulls the user back
// after they leave while it is still loading.
interface SeedSpec {
    readonly project: string;
    readonly title: string;
    readonly status?: string;
}

async function seedTask(workspace: SmokeWorkspace, spec: SeedSpec) {
    const created = await workspace.addTask(spec.title, { args: [`--project=${spec.project}`] });
    if (spec.status) {
        const yaml = parse(await fs.readFile(created.filePath, 'utf8')) as Record<string, unknown>;
        yaml.status = spec.status;
        await fs.writeFile(created.filePath, stringify(yaml));
    }
    return created;
}

async function apiMutate(server: { url: string }, route: string, body: Record<string, unknown>) {
    const res = await fetch(`${server.url}${route}`, {
        method: 'POST',
        headers: { 'Content-Type': 'application/json', Accept: 'application/json' },
        body: JSON.stringify(body),
    });
    if (!res.ok) throw new Error(`POST ${route} failed: ${res.status} ${await res.text()}`);
}

function tileValue(page: Page, label: string) {
    return page
        .locator('.stat-tile')
        .filter({
            has: page.locator('.stat-tile__label', {
                hasText: new RegExp(`^\\s*${label.replace(/[.*+?^${}()|[\]\\]/g, '\\$&')}\\s*$`),
            }),
        })
        .locator('.stat-tile__value')
        .textContent()
        .then((text) => text?.trim() ?? '');
}

/** The page's `/api/insights` requests (DEV-1364: it no longer loads the task list). */
function trackQueries(page: Page) {
    const urls: string[] = [];
    let lists = 0;
    page.on('request', (request) => {
        const { pathname } = new URL(request.url());
        if (pathname === '/api/insights') urls.push(request.url());
        if (pathname === '/api/tasks/list') lists += 1;
    });
    return {
        urls,
        lists: () => lists,
        withProject: (value: string | null) =>
            urls.filter((url) => new URL(url).searchParams.get('project') === value).length,
    };
}

/** A saved job log that ended an hour ago, as an earlier server run leaves it (DEV-1293). */
function endedJobLog(jobId: string, ticketId: string, status: 'completed' | 'failed', usage: Record<string, unknown>) {
    const at = (minutesAgo: number) => new Date(Date.now() - minutesAgo * 60_000).toISOString();
    return [
        {
            type: 'header',
            job_id: jobId,
            ticket_id: ticketId,
            runner: 'claude',
            created_at: at(70),
            queued_at: at(75),
            model: 'sonnet',
            agent_profile: status === 'failed' ? 'review' : 'fix',
        },
        { type: 'event', kind: 'agent_job_started', at: at(70) },
        { type: 'status', status, at: at(60), exit_code: status === 'failed' ? 1 : 0, usage },
    ]
        .map((line) => JSON.stringify(line))
        .join('\n');
}

describe.concurrent('UI Insights (DEV-91)', () => {
    it('stays project-scoped and only widens when the user picks all projects', async ({ expect }) => {
        const workspace = await SmokeWorkspace.create();
        try {
            await seedTask(workspace, { project: 'BASE', title: 'Insights base todo' });
            await seedTask(workspace, { project: 'FRESH', title: 'Insights fresh todo' });
            const server = await startLotarServer(workspace);
            try {
                await withBrowser({}, async (context) => {
                    // Track before navigating so the very first query is seen.
                    const page = await context.newPage();
                    const lists = trackQueries(page);
                    await page.goto(`${server.url}/insights?project=BASE`, { waitUntil: 'domcontentloaded' });
                    await expect.poll(() => tileValue(page, 'Open')).toBe('1');
                    expect(lists.urls.length).toBeGreaterThan(0);
                    expect(lists.withProject('BASE')).toBe(lists.urls.length);
                    expect(lists.lists()).toBe(0);

                    await page.getByRole('button', { name: 'Toggle filters', exact: true }).click();
                    await page.getByTestId('filter-project').selectOption('');
                    await expect.poll(() => tileValue(page, 'Open')).toBe('2');
                    expect(lists.withProject(null)).toBeGreaterThan(0);
                    expect(lists.withProject('FRESH')).toBe(0);
                    await page.close();
                });
            } finally {
                await server.stop();
            }
        } finally {
            await workspace.dispose();
        }
    });

    it('asks once per visit: a lone project, and a saved filter with ?project= (DEV-1364)', async ({ expect }) => {
        const workspace = await SmokeWorkspace.create();
        try {
            await seedTask(workspace, { project: 'ONE', title: 'Insights lone todo' });
            await seedTask(workspace, { project: 'ONE', title: 'Insights lone doing', status: 'InProgress' });
            const server = await startLotarServer(workspace);
            try {
                await withBrowser({}, async (context) => {
                    const page = await context.newPage();
                    const queries = trackQueries(page);
                    // Waits until no request went out for `ms`.
                    const settle = async (ms = 1_500) => {
                        let seen = -1;
                        while (seen !== queries.urls.length) {
                            seen = queries.urls.length;
                            await page.waitForTimeout(ms);
                        }
                    };
                    await page.goto(`${server.url}/insights`, { waitUntil: 'domcontentloaded' });
                    await expect.poll(() => tileValue(page, 'Open')).toBe('2');
                    await settle();
                    expect(queries.urls).toHaveLength(1);
                    expect(queries.withProject('ONE')).toBe(1);

                    // A saved Status filter, restored on the next visit to ?project=ONE.
                    await page.evaluate(() => {
                        const saved = JSON.parse(localStorage.getItem('lotar.insights.filter') ?? '{}');
                        localStorage.setItem('lotar.insights.filter', JSON.stringify({ ...saved, status: 'Todo' }));
                    });
                    queries.urls.length = 0;
                    await page.goto(`${server.url}/insights?project=ONE`, { waitUntil: 'domcontentloaded' });
                    await expect.poll(() => tileValue(page, 'Open')).toBe('1');
                    await settle();
                    expect(queries.urls).toHaveLength(1);
                    expect(new URL(queries.urls[0]!).searchParams.get('status')).toBe('Todo');
                    await page.close();
                });
            } finally {
                await server.stop();
            }
        } finally {
            await workspace.dispose();
        }
    });

    it("opens the open bugs by each project's own bug types (DEV-1891)", async ({ expect }) => {
        const workspace = await SmokeWorkspace.create();
        try {
            const bugTypes = { CNT: ['Defect'], NOT: ['Bug'] };
            for (const [project, bugs] of Object.entries(bugTypes)) {
                const { filePath } = await seedTask(workspace, { project, title: `Defect in ${project}` });
                const yaml = parse(await fs.readFile(filePath, 'utf8')) as Record<string, unknown>;
                await fs.writeFile(filePath, stringify({ ...yaml, type: 'Defect' }));
                const issue = { types: ['Feature', 'Bug', 'Defect'], bug_types: bugs };
                await fs.writeFile(path.join(path.dirname(filePath), 'config.yml'), stringify({ issue }));
            }
            const server = await startLotarServer(workspace);
            try {
                await withPage(`${server.url}/insights`, async (page) => {
                    await page.getByTestId('insights-tab-quality').click();
                    await expect.poll(() => tileValue(page, 'Open bugs')).toBe('1');
                    await page.locator('.stat-tile').filter({ hasText: 'Open bugs' }).click();
                    await page.getByText('Defect in CNT').first().waitFor();
                    expect(new URL(page.url()).searchParams.get('has')).toBe('bug,open');
                    expect(await page.getByText('Defect in NOT').count()).toBe(0);
                });
            } finally {
                await server.stop();
            }
        } finally {
            await workspace.dispose();
        }
    });

    it("opens open and waiting work by each project's own statuses (DEV-1894)", async ({ expect }) => {
        const workspace = await SmokeWorkspace.create();
        try {
            const states = ['Todo', 'Shipped', 'Parked', 'Done'];
            const roles = {
                CNT: { states, done_states: ['Done'], blocked_states: ['Parked'] },
                NOT: { states, done_states: ['Done', 'Shipped'] },
            };
            for (const [project, issue] of Object.entries(roles)) {
                for (const status of ['Shipped', 'Parked']) {
                    const { filePath } = await seedTask(workspace, {
                        project,
                        title: `${status} in ${project}`,
                        status,
                    });
                    await fs.writeFile(path.join(path.dirname(filePath), 'config.yml'), stringify({ issue }));
                }
            }
            const server = await startLotarServer(workspace);
            try {
                await withPage(`${server.url}/insights`, async (page) => {
                    const seeded = ['Shipped in CNT', 'Parked in CNT', 'Shipped in NOT', 'Parked in NOT'];
                    // The link first: Insights itself also shows some of these titles.
                    const opened = async (has: string, titles: string[]) => {
                        await expect.poll(() => new URL(page.url()).searchParams.get('has')).toBe(has);
                        const listed = async () => {
                            const counts = await Promise.all(seeded.map((title) => page.getByText(title).count()));
                            return seeded.filter((_, index) => counts[index]);
                        };
                        await expect.poll(listed).toEqual(titles);
                        await page.goBack();
                    };
                    await expect.poll(() => tileValue(page, 'Open')).toBe('3');
                    await page
                        .locator('.stat-tile')
                        .filter({ hasText: /^\s*Open/ })
                        .click();
                    await opened('open', ['Shipped in CNT', 'Parked in CNT', 'Parked in NOT']);

                    await page.locator('.bar-list__item').filter({ hasText: 'Shipped' }).first().click();
                    await opened('open', ['Shipped in CNT']);

                    await page.getByTestId('insights-tab-delivery').click();
                    await expect.poll(() => tileValue(page, 'Waiting')).toBe('1');
                    await page
                        .locator('.stat-tile')
                        .filter({ hasText: /^\s*Waiting/ })
                        .click();
                    await opened('on_hold,open', ['Parked in CNT']);
                });
            } finally {
                await server.stop();
            }
        } finally {
            await workspace.dispose();
        }
    });

    it('shows a tag once whatever its letter case, and opens as many tickets as it counts (DEV-2184)', async ({
        expect,
    }) => {
        const workspace = await SmokeWorkspace.create();
        try {
            for (const [index, tags] of [['infra'], ['INFRA', 'infra'], ['Infra'], ['docs']].entries()) {
                const { filePath } = await seedTask(workspace, { project: 'TAGS', title: `Tagged ${index + 1}` });
                const yaml = parse(await fs.readFile(filePath, 'utf8')) as Record<string, unknown>;
                await fs.writeFile(filePath, stringify({ ...yaml, tags }));
            }
            const config = path.join(workspace.tasksDir, 'TAGS', 'config.yml');
            await fs.writeFile(config, stringify({ issue: { tags: ['Infra', '*'] } }));
            const server = await startLotarServer(workspace);
            try {
                await withPage(`${server.url}/insights?project=TAGS`, async (page) => {
                    await expect.poll(() => tileValue(page, 'Open')).toBe('4');
                    await page.getByTestId('insights-tab-planning').click();
                    const tags = page.getByRole('list', { name: 'Open tasks per tag' }).locator('.bar-list__item');
                    await expect.poll(() => tags.allInnerTexts()).toHaveLength(2);
                    expect((await tags.first().innerText()).split(/\s+/)).toEqual(['Infra', '3']);
                    await tags.first().click();
                    await page.waitForURL((url) => url.pathname !== '/insights');
                    await expect.poll(() => page.getByText(/^Tagged \d$/).count()).toBe(3);
                    expect(await page.getByText('Tagged 4').count()).toBe(0);
                });
            } finally {
                await server.stop();
            }
        } finally {
            await workspace.dispose();
        }
    });

    it('updates live after a REST change, across every view', async ({ expect }) => {
        const workspace = await SmokeWorkspace.create();
        try {
            const first = await seedTask(workspace, { project: 'LIVE', title: 'Insights live one' });
            await seedTask(workspace, { project: 'LIVE', title: 'Insights live two' });
            const server = await startLotarServer(workspace);
            try {
                await withPage(`${server.url}/insights?project=LIVE`, async (page) => {
                    await expect.poll(() => tileValue(page, 'Open')).toBe('2');
                    expect(await tileValue(page, 'Completed')).toBe('0');

                    await apiMutate(server, '/api/tasks/update', { id: first.id, status: 'Done' });
                    await expect.poll(() => tileValue(page, 'Completed')).toBe('1');
                    expect(await tileValue(page, 'Open')).toBe('1');

                    await page.getByTestId('insights-tab-delivery').click();
                    await expect.poll(() => tileValue(page, 'Lead time (median)')).not.toBe('—');
                    for (const lens of ['team', 'planning', 'quality', 'agents', 'mine']) {
                        await page.getByTestId(`insights-tab-${lens}`).click();
                        await page.locator(`#insights-panel-${lens}`).waitFor();
                    }
                });
            } finally {
                await server.stop();
            }
        } finally {
            await workspace.dispose();
        }
    });

    it('shows agent cost in the Agents lens, on the ticket (DEV-1293) and per sprint (DEV-1297)', async ({
        expect,
    }) => {
        const workspace = await SmokeWorkspace.create();
        try {
            const done = await seedTask(workspace, { project: 'AGT', title: 'Insights agent ticket', status: 'Done' });
            await workspace.runLotar(['sprint', 'create', '--label', 'Agent Sprint']);
            await workspace.runLotar(['sprint', 'add', done.id, '--sprint', '1']);
            await workspace.write(
                '.tasks/@agent-logs/job-20261201T100000.000Z-1.jsonl',
                endedJobLog('job-20261201T100000.000Z-1', done.id, 'completed', {
                    input_tokens: 1000,
                    cached_input_tokens: 800,
                    output_tokens: 200,
                    list_price_cost_usd: 1.25,
                }),
            );
            await workspace.write(
                '.tasks/@agent-logs/job-20261201T100000.000Z-2.jsonl',
                endedJobLog('job-20261201T100000.000Z-2', done.id, 'failed', { list_price_cost_usd: 0.25 }),
            );
            const server = await startLotarServer(workspace);
            try {
                const report = await (await fetch(`${server.url}/api/agent-usage?project=AGT&group=kind`)).json();
                expect(report.data.totals).toMatchObject({
                    jobs: 2,
                    failed: 1,
                    fix_jobs: 1,
                    review_jobs: 1,
                    rework_jobs: 0,
                });
                // The first read keeps every ended job in a history that outlives log cleanup.
                expect(await fs.pathExists(`${workspace.root}/.tasks/@agent-logs/usage-history.jsonl`)).toBe(true);
                const bySprint = await (await fetch(`${server.url}/api/agent-usage?group=sprint`)).json();
                expect(bySprint.data.rows).toMatchObject([{ key: '1', label: 'Agent Sprint', jobs: 2 }]);

                await withPage(`${server.url}/insights?project=AGT&view=agents`, async (page) => {
                    await expect.poll(() => tileValue(page, 'Jobs')).toBe('2');
                    expect(await tileValue(page, 'Cost')).toBe('$1.50');
                    expect(await tileValue(page, 'Failed')).toBe('50%');
                    expect(await tileValue(page, 'Cached input')).toBe('80%');
                    await expect
                        .poll(() => page.getByTestId('insights-agents-done-tickets').textContent())
                        .toContain(done.id);
                    // DEV-1465: cost per round, the list price from the saved prices (no model price configured).
                    const rounds = page.getByTestId('insights-agents-cost-by-round');
                    await expect.poll(() => rounds.textContent()).toContain('Fix');
                    expect(await rounds.textContent()).toContain('$1.25');
                    expect(await page.getByTestId('insights-agents-cost-by-model').textContent()).toContain('$1.50');

                    await page.goto(`${server.url}/task/${done.id}`);
                    await expect
                        .poll(() => page.getByTestId('task-panel-agent-cost-total').textContent())
                        .toBe('$1.50');

                    await page.goto(`${server.url}/sprints`);
                    await expect
                        .poll(() =>
                            page.locator('[data-sprint-id="1"] [data-testid="sprint-agent-cost"]').textContent(),
                        )
                        .toContain('$1.50 · 2 jobs');
                });
            } finally {
                await server.stop();
            }
        } finally {
            await workspace.dispose();
        }
    });

    it('opens exactly the tickets a tag row counts, not those with a longer tag (DEV-2190)', async ({ expect }) => {
        const workspace = await SmokeWorkspace.create();
        try {
            for (const tag of ['ui', 'guide']) {
                const { filePath } = await seedTask(workspace, { project: 'ROWS', title: `Tagged ${tag}` });
                const yaml = parse(await fs.readFile(filePath, 'utf8')) as Record<string, unknown>;
                await fs.writeFile(filePath, stringify({ ...yaml, tags: [tag] }));
            }
            const server = await startLotarServer(workspace);
            try {
                await withPage(`${server.url}/insights?project=ROWS`, async (page) => {
                    const titles = ['Tagged ui', 'Tagged guide'];
                    const listed = async () => {
                        const counts = await Promise.all(titles.map((title) => page.getByText(title).count()));
                        return titles.filter((_, index) => counts[index]);
                    };
                    const openRow = async (list: string) => {
                        const row = page
                            .getByRole('list', { name: list })
                            .locator('.bar-list__item')
                            .filter({ has: page.getByText('ui', { exact: true }) });
                        await expect.poll(() => row.innerText().then((text) => text.replace(/\s+/g, ' '))).toBe('ui 1');
                        await row.click();
                        await page.waitForURL((url) => url.pathname !== '/insights');
                        await expect.poll(listed).toEqual(['Tagged ui']);
                        await page.goBack();
                    };
                    await expect.poll(() => tileValue(page, 'Open')).toBe('2');
                    await page.getByTestId('insights-open-dimension').selectOption('tag');
                    await openRow('Open tasks by tag');
                    await page.getByTestId('insights-tab-planning').click();
                    await openRow('Open tasks per tag');

                    // A typed tag still finds every tag that contains it.
                    await page.goto(`${server.url}/?project=ROWS&tags=ui`);
                    await expect.poll(listed).toEqual(['Tagged ui', 'Tagged guide']);
                });
            } finally {
                await server.stop();
            }
        } finally {
            await workspace.dispose();
        }
    });

    it('remembers the chosen view and period', async ({ expect }) => {
        const workspace = await SmokeWorkspace.create();
        try {
            await seedTask(workspace, { project: 'KEEP', title: 'Insights keep' });
            const server = await startLotarServer(workspace);
            try {
                await withPage(`${server.url}/insights?project=KEEP`, async (page) => {
                    await expect.poll(() => tileValue(page, 'Open')).toBe('1');
                    await page.getByTestId('insights-tab-planning').click();
                    await page.getByTestId('insights-period').selectOption('90d');
                    await expect.poll(() => new URL(page.url()).searchParams.get('view')).toBe('planning');
                    expect(new URL(page.url()).searchParams.get('period')).toBe('90d');

                    const nav = page.getByRole('navigation');
                    await nav.getByRole('link', { name: 'Tasks', exact: true }).click();
                    await page.waitForURL((url) => url.pathname === '/');
                    await nav.getByRole('link', { name: 'Insights', exact: true }).click();
                    await expect
                        .poll(() => page.getByTestId('insights-tab-planning').getAttribute('aria-selected'))
                        .toBe('true');
                    expect(await page.getByTestId('insights-period').inputValue()).toBe('90d');
                });
            } finally {
                await server.stop();
            }
        } finally {
            await workspace.dispose();
        }
    });

    it('never pulls the user back after they leave during the first load (DEV-187)', async ({ expect }) => {
        const workspace = await SmokeWorkspace.create();
        try {
            await seedTask(workspace, { project: 'SLOW', title: 'Insights slow' });
            const server = await startLotarServer(workspace);
            try {
                await withBrowser({ ownEventStream: true }, async (context) => {
                    let release!: () => void;
                    const held = new Promise<void>((resolve) => (release = resolve));
                    let heldOnce = false;
                    await context.route('**/api/insights**', async (route: Route) => {
                        // Hold Insights' first query.
                        if (!heldOnce) {
                            heldOnce = true;
                            await held;
                        }
                        await route.continue();
                    });
                    const page = await context.newPage();
                    await page.goto(`${server.url}/insights?project=SLOW`, { waitUntil: 'domcontentloaded' });
                    await page.locator('.app-page-header__title').waitFor();
                    await expect.poll(() => heldOnce).toBe(true);

                    // Leave while Insights is still waiting for its data.
                    await page.getByRole('navigation').getByRole('link', { name: 'Sprints', exact: true }).click();
                    await page.waitForURL((url) => url.pathname === '/sprints');
                    const finished = page.waitForResponse((response) => response.url().includes('/api/insights'));
                    release();
                    await finished;
                    await page.waitForLoadState('networkidle');
                    expect(new URL(page.url()).pathname).toBe('/sprints');
                    await page.close();
                });
            } finally {
                await server.stop();
            }
        } finally {
            await workspace.dispose();
        }
    });

    it('keeps the tag filter of the page when a tag row is clicked (DEV-2197)', async ({ expect }) => {
        const workspace = await SmokeWorkspace.create();
        try {
            for (const tags of [['guide'], ['ui'], ['guide', 'ui'], ['guide', 'ui-kit']]) {
                const { filePath } = await seedTask(workspace, {
                    project: 'TAGS',
                    title: `Tagged ${tags.join(' and ')}`,
                });
                const yaml = parse(await fs.readFile(filePath, 'utf8')) as Record<string, unknown>;
                await fs.writeFile(filePath, stringify({ ...yaml, tags }));
            }
            const server = await startLotarServer(workspace);
            try {
                await withPage(`${server.url}/insights?project=TAGS`, async (page) => {
                    const listed = () => page.getByText(/^Tagged /).allInnerTexts();
                    await expect.poll(() => tileValue(page, 'Open')).toBe('4');
                    const search = page.getByRole('combobox', { name: 'Search tasks with filter syntax' });
                    await search.fill('tags:guide');
                    await search.press('Enter');
                    await expect.poll(() => tileValue(page, 'Open')).toBe('3');
                    await page.getByTestId('insights-tab-planning').click();
                    const row = page
                        .getByRole('list', { name: 'Open tasks per tag' })
                        .locator('.bar-list__item')
                        .filter({ has: page.getByText('ui', { exact: true }) });
                    await expect.poll(() => row.innerText().then((text) => text.replace(/\s+/g, ' '))).toBe('ui 1');
                    await row.click();
                    await page.waitForURL((url) => url.pathname !== '/insights');
                    await expect.poll(listed).toEqual(['Tagged guide and ui']);

                    // Committing the search box again keeps the term.
                    await search.press('Enter');
                    await page.reload();
                    await expect.poll(listed).toEqual(['Tagged guide and ui']);
                });
            } finally {
                await server.stop();
            }
        } finally {
            await workspace.dispose();
        }
    });
});
