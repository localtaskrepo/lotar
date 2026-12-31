import { describe, it } from 'vitest';
import { startLotarServer } from '../helpers/server.js';
import { html5DragAndDrop, withPage } from '../helpers/ui.js';
import { SmokeWorkspace } from '../helpers/workspace.js';

interface Envelope<T> {
    data: T;
}

describe.concurrent('UI releases smoke scenarios (DEV-393)', () => {
    it('creates a release, adds a ticket by drag and drop and marks it released', async ({ expect }) => {
        const workspace = await SmokeWorkspace.create();

        try {
            const task = await workspace.addTask('Release smoke ticket', { args: ['--project', 'WEB'] });
            const server = await startLotarServer(workspace);

            const releases = async () => {
                const response = await fetch(`${server.url}/api/releases/list`);
                const body = (await response.json()) as Envelope<{
                    releases: Array<{ id: number; version: string; state: string; task_count: number }>;
                }>;
                return body.data.releases;
            };
            const taskReleases = async () => {
                const response = await fetch(`${server.url}/api/tasks/get?id=${encodeURIComponent(task.id)}`);
                const body = (await response.json()) as Envelope<{ releases: number[] }>;
                return body.data.releases;
            };

            try {
                await withPage(server.url, async (page) => {
                    await page.waitForSelector('text=LoTaR', { timeout: 15_000 });
                    await page.click('a[href="/releases"]');
                    await page.waitForSelector('h1:has-text("Releases")', { timeout: 15_000 });
                    await page.waitForSelector('text=No releases yet', { timeout: 15_000 });

                    // Create a release through the dialog.
                    await page.click('[data-testid="release-create"]');
                    await page.fill('[data-testid="release-form-version"]', 'v0.15.0');
                    await page.fill('[data-testid="release-form-planned"]', '2026-12-01');
                    await page.click('[data-testid="release-form-submit"]');
                    await page.waitForSelector('[data-testid="release-group"] h2:has-text("0.15.0")', {
                        timeout: 10_000,
                    });
                    await expect
                        .poll(releases, { timeout: 10_000 })
                        .toEqual([expect.objectContaining({ version: '0.15.0', state: 'planned', task_count: 0 })]);
                    const [created] = await releases();
                    const releaseSelector = `[data-release-id="${created!.id}"]`;

                    // Backlog → release adds the ticket.
                    const sourceSelector = `[data-release-id="backlog"] tr[data-task-id="${task.id}"]`;
                    await page.waitForSelector(sourceSelector, { timeout: 10_000 });
                    await html5DragAndDrop(page, sourceSelector, releaseSelector);
                    await page.waitForSelector(`${releaseSelector} tr[data-task-id="${task.id}"]`, { timeout: 10_000 });
                    await expect.poll(taskReleases, { timeout: 10_000 }).toEqual([created!.id]);
                    await expect
                        .poll(() => page.textContent(`${releaseSelector} [data-testid="release-counts"]`), {
                            timeout: 10_000,
                        })
                        .toContain('1 open');
                    expect(await page.$(sourceSelector)).toBeNull();

                    // Mark it released.
                    await page.click(`${releaseSelector} [data-testid="release-mark-released"]`);
                    const past = `[data-testid="release-released"] ${releaseSelector}`;
                    await page.waitForSelector(past, { timeout: 10_000 });
                    await page.click(`${past} button[aria-label="Expand 0.15.0"]`);
                    await page.waitForSelector(`${past} [data-testid="release-reopen"]`, { timeout: 10_000 });
                    await page.waitForSelector(`${past} tr[data-task-id="${task.id}"]`, { timeout: 10_000 });
                    await expect
                        .poll(releases, { timeout: 10_000 })
                        .toEqual([expect.objectContaining({ version: '0.15.0', state: 'released', task_count: 1 })]);
                });
            } finally {
                await server.stop();
            }
        } finally {
            await workspace.dispose();
        }
    });

    it('keeps archived tickets in their release, marked and not draggable (DEV-1902)', async ({ expect }) => {
        const workspace = await SmokeWorkspace.create();

        try {
            const active = await workspace.addTask('Still active', { args: ['--project', 'WEB'] });
            const shipped = await workspace.addTask('Shipped and archived', { args: ['--project', 'WEB'] });
            await workspace.runLotar(['release', 'create', '1.0.0']);
            await workspace.runLotar(['release', 'add', '1.0.0', active.id, shipped.id]);
            await workspace.runLotar(['status', shipped.id, 'Done']);
            await workspace.runLotar(['task', 'archive', shipped.id]);
            const server = await startLotarServer(workspace);

            try {
                await withPage(server.url, async (page) => {
                    const group = page.locator('[data-testid="release-group"]');
                    const counts = () => group.getByTestId('release-counts').innerText();
                    for (const query of ['', '?project=WEB', '?q=archived']) {
                        await page.goto(`${server.url}/releases${query}`);
                        const row = group.locator(`tr[data-task-id="${shipped.id}"]`);
                        // Done tickets load when their list is opened; a search that finds some opens it.
                        if (!query.startsWith('?q=')) await group.getByTestId('release-done-toggle').click();
                        await row.getByTestId('task-archived').waitFor({ timeout: 15_000 });
                        expect(await row.getAttribute('draggable')).toBe('false');
                        expect(await row.locator('input').isDisabled()).toBe(true);
                        expect(await counts()).toBe('1 open · 1 done');
                    }
                    await page.goto(`${server.url}/releases`);
                    await group.getByTestId('release-delete').click();
                    await page.waitForSelector('text=2 tickets will leave it', { timeout: 10_000 });
                });
            } finally {
                await server.stop();
            }
        } finally {
            await workspace.dispose();
        }
    });

    it('names a release whose tickets fail to load and retries it, with a project selected (DEV-2384)', async ({
        expect,
    }) => {
        const workspace = await SmokeWorkspace.create();

        try {
            const task = await workspace.addTask('Ticket of the failing release', { args: ['--project', 'WEB'] });
            const waiting = await workspace.addTask('Backlog ticket', { args: ['--project', 'WEB'] });
            await workspace.runLotar(['release', 'create', '1.0.0']);
            await workspace.runLotar(['release', 'create', '2.0.0']);
            await workspace.runLotar(['release', 'add', '1.0.0', task.id]);
            const server = await startLotarServer(workspace);

            try {
                await withPage(server.url, async (page) => {
                    const group = (version: string) =>
                        page
                            .getByTestId('release-group')
                            .filter({ has: page.getByRole('heading', { name: version, exact: true }) });
                    const list = (await (await fetch(`${server.url}/api/releases/list`)).json()) as Envelope<{
                        releases: Array<{ id: number; version: string }>;
                    }>;
                    const failing = list.data.releases.find((release) => release.version === '1.0.0')!.id;
                    const isFailing = (url: URL) =>
                        url.pathname === '/api/releases/get' &&
                        [...url.searchParams.values()].includes(String(failing));

                    for (const failure of [503, 429, 'offline'] as const) {
                        await page.route(isFailing, (route) =>
                            failure === 'offline'
                                ? route.abort('connectionrefused')
                                : route.fulfill({ status: failure, body: '' }),
                        );
                        await page.goto(`${server.url}/releases?project=WEB`);
                        const error = group('1.0.0').getByRole('alert');
                        await error.waitFor({ timeout: 15_000 });
                        expect(await error.innerText()).toContain('Could not load the tickets of 1.0.0');
                        expect(await group('1.0.0').getByTestId('release-counts').innerText()).toBe('1 open · 0 done');
                        expect(await group('1.0.0').innerText()).not.toContain('tickets in this release');
                        expect(await group('2.0.0').innerText()).toContain('tickets in this release');
                        await page
                            .locator(`[data-release-id="backlog"] tr[data-task-id="${waiting.id}"]`)
                            .waitFor({ timeout: 10_000 });

                        await page.unroute(isFailing);
                        await page.getByRole('button', { name: 'Retry loading 1.0.0' }).click();
                        await group('1.0.0').locator(`tr[data-task-id="${task.id}"]`).waitFor({ timeout: 10_000 });
                        expect(await group('1.0.0').getByTestId('release-counts').innerText()).toBe('1 open · 0 done');
                        expect(await error.count()).toBe(0);
                    }

                    // With only the backlog failing, a selected ticket that left its release is no longer selected.
                    await page.check(`[data-release-id="${failing}"] input[aria-label="Select ${task.id}"]`);
                    await page.check(`[data-release-id="backlog"] input[aria-label="Select ${waiting.id}"]`);
                    const selected = page.locator('.releases-bulk__count');
                    expect(await selected.innerText()).toBe('2 selected');
                    await page.route(
                        (url) => url.pathname === '/api/releases/backlog',
                        (route) => route.fulfill({ status: 503, body: '' }),
                    );
                    await workspace.runLotar(['release', 'remove', '1.0.0', task.id]);
                    await group('1.0.0')
                        .locator(`tr[data-task-id="${task.id}"]`)
                        .waitFor({ state: 'detached', timeout: 15_000 });
                    await expect.poll(() => selected.innerText(), { timeout: 5_000 }).toBe('1 selected');
                });
            } finally {
                await server.stop();
            }
        } finally {
            await workspace.dispose();
        }
    });

    it('shows no backlog of the previous project when a project switch fails to load it (DEV-2385)', async ({
        expect,
    }) => {
        const workspace = await SmokeWorkspace.create();

        try {
            const web = await workspace.addTask('Web backlog ticket', { args: ['--project', 'WEB'] });
            const api = await workspace.addTask('Api backlog ticket', { args: ['--project', 'API'] });
            await workspace.runLotar(['release', 'create', '1.0.0']);
            const server = await startLotarServer(workspace);

            try {
                await withPage(server.url, async (page) => {
                    const backlog = page.getByTestId('release-backlog');
                    const count = page.getByTestId('release-backlog-count');
                    const row = (id: string) => backlog.locator(`tr[data-task-id="${id}"]`);
                    const failure = page.locator('.releases-error');
                    const isBacklog = (url: URL) => url.pathname === '/api/releases/backlog';

                    await page.goto(`${server.url}/releases?project=WEB`);
                    await row(web.id).waitFor({ timeout: 15_000 });
                    await page.check(`[data-release-id="backlog"] input[aria-label="Select ${web.id}"]`);

                    // A failed refresh of the same project keeps its rows and the selection.
                    await page.route(isBacklog, (route) => route.fulfill({ status: 503, body: '' }));
                    await page.getByRole('button', { name: 'Refresh releases' }).click();
                    await failure.waitFor({ timeout: 10_000 });
                    expect(await count.innerText()).toBe('1 ticket');
                    expect(await page.locator('.releases-bulk__count').innerText()).toBe('1 selected');

                    await page.getByTestId('release-project').selectOption('API');
                    await expect.poll(() => count.innerText(), { timeout: 10_000 }).toBe('Count unknown');
                    expect(await failure.count()).toBe(1);
                    expect(await backlog.locator('tr[data-task-id]').count()).toBe(0);
                    expect(await page.locator('.releases-bulk').count()).toBe(0);

                    await page.unroute(isBacklog);
                    await failure.getByRole('button', { name: 'Retry' }).click();
                    await row(api.id).waitFor({ timeout: 10_000 });
                    expect(await count.innerText()).toBe('1 ticket');
                    expect(await row(web.id).count()).toBe(0);
                    expect(await failure.count()).toBe(0);
                });
            } finally {
                await server.stop();
            }
        } finally {
            await workspace.dispose();
        }
    });

    it('offers Add to release in the row menu once a release appears (DEV-464)', async ({ expect }) => {
        const workspace = await SmokeWorkspace.create();

        try {
            const task = await workspace.addTask('Row menu release ticket', { args: ['--project', 'WEB'] });
            // The release list reloads on the stream's ready event, sent once the watcher
            // watches: a release created before then still shows (DEV-799).
            const server = await startLotarServer(workspace, { env: { LOTAR_SSE_READY: '1' } });
            const taskReleases = async () => {
                const response = await fetch(`${server.url}/api/tasks/get?id=${encodeURIComponent(task.id)}`);
                const body = (await response.json()) as Envelope<{ releases: number[] }>;
                return body.data.releases;
            };

            try {
                await withPage(server.url, async (page) => {
                    await page.waitForSelector('text=Row menu release ticket', { timeout: 15_000 });
                    await page.click('button[aria-label="Row actions"]');
                    const item = page.locator('.menu-popover .menu-item', { hasText: 'Add to release' });
                    await item.waitFor({ timeout: 10_000 });
                    expect(await item.isDisabled()).toBe(true);

                    // A release created elsewhere reaches the open page through release_changed.
                    // Under the full suite's load the server can refuse the write (DEV-615): retry
                    // until it lands, and fail with the last status and body.
                    let created = '';
                    await expect
                        .poll(
                            async () => {
                                const response = await fetch(`${server.url}/api/releases/create`, {
                                    method: 'POST',
                                    headers: { 'Content-Type': 'application/json' },
                                    body: JSON.stringify({ version: '0.16.0' }),
                                });
                                created = await response.text();
                                return response.ok ? 'created' : `${response.status} ${created}`;
                            },
                            { timeout: 15_000, interval: 500 },
                        )
                        .toBe('created');
                    const { data } = JSON.parse(created) as Envelope<{ release: { id: number } }>;
                    await expect.poll(() => item.isEnabled(), { timeout: 15_000 }).toBe(true);

                    await item.click();
                    const dialog = page.locator('form', { hasText: 'Add 1 task to release' });
                    await dialog.waitFor({ timeout: 10_000 });
                    expect(await dialog.locator('select').inputValue()).toBe(String(data.release.id));
                    await dialog.locator('button[type="submit"]').click();
                    await expect.poll(taskReleases, { timeout: 10_000 }).toEqual([data.release.id]);
                });
            } finally {
                await server.stop();
            }
        } finally {
            await workspace.dispose();
        }
    });

    it('narrows the Releases page to one project (DEV-464)', async ({ expect }) => {
        const workspace = await SmokeWorkspace.create();

        try {
            const web = await workspace.addTask('Web release ticket', { args: ['--project', 'WEB'] });
            const api = await workspace.addTask('Api release ticket', { args: ['--project', 'API'] });
            const apiBacklog = await workspace.addTask('Api backlog ticket', { args: ['--project', 'API'] });
            const server = await startLotarServer(workspace);

            try {
                const created = await fetch(`${server.url}/api/releases/create`, {
                    method: 'POST',
                    headers: { 'Content-Type': 'application/json' },
                    body: JSON.stringify({ version: '0.17.0' }),
                });
                const { data } = (await created.json()) as Envelope<{ release: { id: number } }>;
                const added = await fetch(`${server.url}/api/releases/add`, {
                    method: 'POST',
                    headers: { 'Content-Type': 'application/json' },
                    body: JSON.stringify({ release: data.release.id, tasks: [web.id, api.id] }),
                });
                expect(added.ok).toBe(true);
                const releaseSelector = `[data-release-id="${data.release.id}"]`;

                await withPage(server.url, async (page) => {
                    await page.goto(`${server.url}/releases`);
                    await page.waitForSelector(`${releaseSelector} tr[data-task-id="${web.id}"]`, { timeout: 15_000 });
                    await page.waitForSelector(`${releaseSelector} tr[data-task-id="${api.id}"]`);

                    await page.selectOption('[data-testid="release-project"]', 'API');
                    await page.waitForSelector(`${releaseSelector} tr[data-task-id="${web.id}"]`, {
                        state: 'detached',
                        timeout: 10_000,
                    });
                    expect(new URL(page.url()).searchParams.get('project')).toBe('API');
                    await page.waitForSelector(`${releaseSelector} tr[data-task-id="${api.id}"]`, { timeout: 10_000 });
                    expect(await page.textContent(`${releaseSelector} [data-testid="release-counts"]`)).toContain(
                        '1 open',
                    );
                    await page.waitForSelector(`[data-release-id="backlog"] tr[data-task-id="${apiBacklog.id}"]`);
                    expect(await page.$$('[data-release-id="backlog"] tbody tr')).toHaveLength(1);

                    await page.selectOption('[data-testid="release-project"]', '');
                    await page.waitForSelector(`${releaseSelector} tr[data-task-id="${web.id}"]`, { timeout: 10_000 });
                });
            } finally {
                await server.stop();
            }
        } finally {
            await workspace.dispose();
        }
    });

    it('lists releases newest first, searches and filters them, and moves a found ticket (DEV-1320)', async ({
        expect,
    }) => {
        const workspace = await SmokeWorkspace.create();

        try {
            const shipped = await workspace.addTask('Shipped login fix', { args: ['--project', 'WEB'] });
            const planned = await workspace.addTask('Planned export button', { args: ['--project', 'WEB'] });
            const server = await startLotarServer(workspace);
            const post = async <T>(path: string, body: unknown): Promise<T> => {
                const response = await fetch(`${server.url}${path}`, {
                    method: 'POST',
                    headers: { 'Content-Type': 'application/json' },
                    body: JSON.stringify(body),
                });
                expect(response.ok, `${path} ${response.status}`).toBe(true);
                return ((await response.json()) as Envelope<T>).data;
            };
            const create = async (body: Record<string, string>) =>
                (await post<{ release: { id: number } }>('/api/releases/create', body)).release.id;
            const taskReleases = async () => {
                const response = await fetch(`${server.url}/api/tasks/get?id=${encodeURIComponent(planned.id)}`);
                return ((await response.json()) as Envelope<{ releases: number[] }>).data.releases;
            };

            try {
                const old = await create({ version: '0.9.0', released_at: '2026-10-01' });
                const autumn = await create({ version: '0.10.0', label: 'Autumn', notes: 'Export work' });
                const next = await create({ version: '0.11.0' });
                await post('/api/releases/add', { release: old, tasks: [shipped.id] });
                await post('/api/releases/add', { release: autumn, tasks: [planned.id] });
                const titles = (page: Parameters<Parameters<typeof withPage>[1]>[0]) =>
                    page.$$eval('[data-testid="release-group"] :is(h2, h3)', (nodes) =>
                        nodes.map((node) => node.textContent.trim()),
                    );

                await withPage(server.url, async (page) => {
                    await page.goto(`${server.url}/releases`);
                    await page.waitForSelector(`[data-release-id="${autumn}"] tr[data-task-id="${planned.id}"]`, {
                        timeout: 15_000,
                    });
                    expect(await titles(page)).toEqual(['0.11.0', '0.10.0 (Autumn)', '0.9.0']);

                    // A ticket title finds the released release and opens it.
                    await page.fill('[data-testid="release-search"]', 'login');
                    await expect.poll(() => titles(page), { timeout: 10_000 }).toEqual(['0.9.0']);
                    expect(new URL(page.url()).searchParams.get('q')).toBe('login');
                    await page.waitForSelector(`[data-release-id="${old}"] tr[data-task-id="${shipped.id}"]`, {
                        timeout: 10_000,
                    });

                    // Notes find a release; the status filter narrows it further.
                    await page.fill('[data-testid="release-search"]', 'export');
                    await expect.poll(() => titles(page), { timeout: 10_000 }).toEqual(['0.10.0 (Autumn)']);
                    await page.selectOption('[data-testid="release-state-filter"]', 'released');
                    await page.waitForSelector('[data-testid="release-clear-filters"]', { timeout: 10_000 });
                    expect(new URL(page.url()).searchParams.get('state')).toBe('released');
                    await page.selectOption('[data-testid="release-state-filter"]', '');

                    // Move the found ticket to a release the search hides.
                    await page.fill('[data-testid="release-search"]', planned.id);
                    await expect.poll(() => titles(page), { timeout: 10_000 }).toEqual(['0.10.0 (Autumn)']);
                    await page.check(`[data-release-id="${autumn}"] input[aria-label="Select ${planned.id}"]`);
                    await page.selectOption('[data-testid="release-bulk-target"]', String(next));
                    await page.click('[data-testid="release-bulk-move"]');
                    await expect.poll(taskReleases, { timeout: 10_000 }).toEqual([next]);
                    await page.waitForSelector(`[data-release-id="${next}"] tr[data-task-id="${planned.id}"]`, {
                        timeout: 10_000,
                    });
                    expect(await titles(page)).toEqual(['0.11.0']);
                });
            } finally {
                await server.stop();
            }
        } finally {
            await workspace.dispose();
        }
    });

    it('takes a moved ticket out of only the release it was picked in (DEV-2200)', async ({ expect }) => {
        const workspace = await SmokeWorkspace.create();

        try {
            const add = (title: string) => workspace.addTask(title, { args: ['--project', 'WEB'] });
            const dragged = await add('Dragged fix');
            const already = await add('Already in the target');
            const picked = await add('Picked in one release');
            const both = await add('Picked in both releases');
            const waiting = await add('Picked in the backlog');
            await workspace.runLotar(['release', 'create', '1.0.0', '--released-at', '2026-10-01']);
            await workspace.runLotar(['release', 'create', '1.1.0']);
            await workspace.runLotar(['release', 'create', '1.2.0']);
            await workspace.runLotar(['release', 'add', '1.0.0', dragged.id, picked.id, both.id]);
            await workspace.runLotar(['release', 'add', '1.1.0', dragged.id, already.id, picked.id, both.id]);
            await workspace.runLotar(['release', 'add', '1.2.0', already.id]);
            const server = await startLotarServer(workspace);
            const releasesOf = async (id: string) => {
                const response = await fetch(`${server.url}/api/tasks/get?id=${encodeURIComponent(id)}`);
                return ((await response.json()) as Envelope<{ releases: number[] }>).data.releases;
            };

            try {
                await withPage(server.url, async (page) => {
                    const row = (release: number | 'backlog', id: string) =>
                        `[data-release-id="${release}"] tr[data-task-id="${id}"]`;
                    await page.goto(`${server.url}/releases`);
                    await page.waitForSelector(row(2, dragged.id), { timeout: 15_000 });
                    await page.click('[data-release-id="1"] button[aria-label="Expand 1.0.0"]');
                    await page.waitForSelector(row(1, dragged.id), { timeout: 10_000 });

                    // The shipped release keeps the ticket.
                    await html5DragAndDrop(page, row(2, dragged.id), '[data-release-id="3"]');
                    await page.waitForSelector(row(3, dragged.id), { timeout: 10_000 });
                    expect(await releasesOf(dragged.id)).toEqual([1, 3]);
                    expect(await page.locator(row(1, dragged.id)).count()).toBe(1);
                    expect(await page.locator(row(2, dragged.id)).count()).toBe(0);

                    // A ticket the target already has leaves the source and is listed once.
                    await html5DragAndDrop(page, row(2, already.id), '[data-release-id="3"]');
                    await page.waitForSelector(row(2, already.id), { state: 'detached', timeout: 10_000 });
                    expect(await releasesOf(already.id)).toEqual([3]);
                    expect(await page.locator(row(3, already.id)).count()).toBe(1);

                    // The bulk move leaves the releases each ticket was selected in.
                    await page.check(`[data-release-id="2"] input[aria-label="Select ${picked.id}"]`);
                    await page.check(`[data-release-id="1"] input[aria-label="Select ${both.id}"]`);
                    await page.check(`[data-release-id="2"] input[aria-label="Select ${both.id}"]`);
                    await page.check(`[data-release-id="backlog"] input[aria-label="Select ${waiting.id}"]`);
                    await page.selectOption('[data-testid="release-bulk-target"]', '3');
                    await page.click('[data-testid="release-bulk-move"]');
                    await page.waitForSelector('text=Moved 3 tickets to 1.2.0', { timeout: 10_000 });
                    await page.waitForSelector(row(3, waiting.id), { timeout: 10_000 });
                    expect(await releasesOf(picked.id)).toEqual([1, 3]);
                    expect(await releasesOf(both.id)).toEqual([3]);
                    expect(await releasesOf(waiting.id)).toEqual([3]);
                });
            } finally {
                await server.stop();
            }
        } finally {
            await workspace.dispose();
        }
    });
});
