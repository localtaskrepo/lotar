import { describe, it } from 'vitest';
import { stringify } from 'yaml';
import { startLotarServer } from '../helpers/server.js';
import { withPage } from '../helpers/ui.js';
import { SmokeWorkspace } from '../helpers/workspace.js';

function seed(): Record<string, string> {
    const today = new Date().toISOString().slice(0, 10);
    const files: Record<string, string> = {
        '.tasks/config.yml': stringify({
            issue: {
                states: ['Todo', 'Done'],
                priorities: ['Low', 'Medium', 'High'],
                types: ['Feature', 'Bug', 'Chore'],
            },
            custom_fields: ['iteration', 'scope', 'sprint'],
            default: { reporter: 'Fixture' },
            auto: { set_reporter: false },
        }),
        '.tasks/FIL/config.yml': 'project.name: Filter fixture\n',
        '.tasks/ALT/config.yml': 'project.name: Alternate fixture\n',
        '.tasks/@sprints/1.yml': stringify({
            created: `${today}T00:00:00Z`,
            plan_length: '1w',
            plan: { label: 'Fixture sprint', starts_at: `${today}T00:00:00Z` },
            actual: { started_at: `${today}T00:00:00Z` },
            tasks: [{ id: 'FIL-1' }, { id: 'FIL-2' }],
        }),
    };
    for (const [id, title, iteration, deleted] of [
        ['FIL-1', 'Alpha task', 'alpha', false],
        ['FIL-2', 'Beta task', 'beta release', false],
        ['FIL-3', 'Deleted beta task', 'beta release', true],
        ['ALT-1', 'Foreign task', 'beta release', false],
    ] as const) {
        const [project, number] = id.split('-');
        files[`.tasks/${project}/${number}.yml`] = stringify({
            title,
            status: 'Todo',
            priority: 'High',
            type: 'Feature',
            reporter: 'Fixture',
            due_date: today,
            created: `${today}T00:00:00Z`,
            modified: `${today}T00:00:00Z`,
            custom_fields: { iteration, scope: 'north', sprint: id === 'FIL-2' ? 'inc-2' : 'inc-1' },
            tags: id === 'FIL-2' ? ['ui', 'api'] : ['other'],
            ...(['FIL-1', 'FIL-2'].includes(id) ? { sprints: [1] } : {}),
            ...(deleted ? { deleted_at: `${today}T00:00:00Z` } : {}),
        });
    }
    return files;
}

describe.concurrent('Unified filter search and panel (DEV-98)', () => {
    for (const viewport of [
        { label: 'desktop', width: 1600, height: 1000 },
        { label: 'mobile', width: 390, height: 844 },
    ]) {
        it(`uses one search input and preserves scoped filters on ${viewport.label}`, async ({ expect }) => {
            const workspace = await SmokeWorkspace.create({ seedFiles: seed() });
            const before = await workspace.readTaskYaml('FIL-2');
            try {
                const server = await startLotarServer(workspace);
                try {
                    await withPage(`${server.url}/`, async (page) => {
                        await page.setViewportSize(viewport);
                        const mutations: string[] = [];
                        const listQueries: string[] = [];
                        page.on('request', (request) => {
                            const url = new URL(request.url());
                            if (['POST', 'PUT', 'DELETE'].includes(request.method())) mutations.push(url.pathname);
                            if (url.pathname === '/api/tasks/list') listQueries.push(url.search);
                        });
                        const search = page.getByTestId('filter-search');
                        const toggle = page.getByTestId('filter-toggle');
                        const panel = page.getByRole('region', { name: 'Filters', exact: true });
                        const assertSharedControlHeight = async () => {
                            const input = await search.boundingBox();
                            const button = await toggle.boundingBox();
                            expect(Math.abs(input!.height - button!.height)).toBeLessThan(1);
                            expect(await search.evaluate((element) => getComputedStyle(element).boxSizing)).toBe(
                                'border-box',
                            );
                        };
                        await search.waitFor({ state: 'visible' });
                        await assertSharedControlHeight();
                        await toggle.click();
                        await page.getByTestId('filter-project').selectOption('FIL');
                        await expect.poll(() => page.getByText('Alpha task', { exact: true }).count()).toBe(1);
                        expect(await page.getByLabel('Custom filters', { exact: true }).count()).toBe(0);
                        expect(await panel.getByPlaceholder('Tags', { exact: true }).count()).toBe(0);
                        expect(await panel.getByRole('heading', { name: 'Quick picks', exact: true }).count()).toBe(1);
                        expect(await panel.getByRole('heading', { name: 'Filter fields', exact: true }).count()).toBe(
                            0,
                        );
                        const quick = panel.locator('.filter-bar__picks-column');
                        const fields = panel.getByRole('group', { name: 'Filter fields', exact: true });
                        const quickBox = await quick.boundingBox();
                        const fieldsBox = await fields.boundingBox();
                        expect(fieldsBox!.y).toBeGreaterThanOrEqual(quickBox!.y + quickBox!.height);
                        expect(Math.abs(fieldsBox!.x - quickBox!.x)).toBeLessThanOrEqual(1);
                        expect(Math.abs(fieldsBox!.width - quickBox!.width)).toBeLessThanOrEqual(1);
                        const title = quick.getByRole('heading', { name: 'Quick picks', exact: true });
                        const label = fields.locator('.filter-bar__field-label').first();
                        expect(
                            await title.evaluate((el) => [
                                getComputedStyle(el).fontSize,
                                getComputedStyle(el).fontWeight,
                                getComputedStyle(el).lineHeight,
                            ]),
                        ).toEqual(
                            await label.evaluate((el) => [
                                getComputedStyle(el).fontSize,
                                getComputedStyle(el).fontWeight,
                                getComputedStyle(el).lineHeight,
                            ]),
                        );
                        expect(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth)).toBe(
                            true,
                        );
                        const searchBounds = await search.boundingBox();
                        const toggleBounds = await toggle.boundingBox();
                        expect(Math.abs(searchBounds!.y - toggleBounds!.y)).toBeLessThanOrEqual(1);
                        expect(
                            await page
                                .locator('.filter-bar__search-hint')
                                .evaluate((el) => getComputedStyle(el).clipPath),
                        ).toBe('inset(50%)');
                        const status = page.getByTestId('filter-status');
                        await status.click();
                        const statusOptions = page.getByRole('group', { name: 'Status choices', exact: true });
                        const popup = await statusOptions.boundingBox();
                        expect(popup).not.toBeNull();
                        expect(popup!.x).toBeGreaterThanOrEqual(0);
                        expect(popup!.x + popup!.width).toBeLessThanOrEqual(viewport.width);
                        await page.keyboard.press('Escape');
                        await statusOptions.waitFor({ state: 'detached' });
                        expect(await status.evaluate((el) => el === document.activeElement)).toBe(true);

                        // DEV-251: custom fields live in one picker in the field grid, not as quick picks.
                        const customFieldPicker = panel.getByTestId('filter-custom-field');
                        const customFieldChoices = page.getByRole('group', {
                            name: 'Custom field choices',
                            exact: true,
                        });
                        const pickCustomField = async (name: string) => {
                            await customFieldPicker.click();
                            const bounds = await customFieldChoices.boundingBox();
                            expect(bounds!.x).toBeGreaterThanOrEqual(0);
                            expect(bounds!.x + bounds!.width).toBeLessThanOrEqual(viewport.width);
                            await customFieldChoices.getByRole('button', { name, exact: true }).click();
                            await customFieldChoices.waitFor({ state: 'detached' });
                        };
                        expect(await panel.locator('.filter-bar__picks-column').textContent()).not.toContain(
                            'iteration',
                        );
                        await pickCustomField('iteration');
                        expect(await search.inputValue()).toBe('field:iteration=');
                        expect(await search.evaluate((el) => el === document.activeElement)).toBe(true);
                        await expect.poll(() => page.getByText('Alpha task', { exact: true }).count()).toBe(1);
                        await search.fill('task field:iteration="beta release"');
                        await search.press('Enter');
                        await expect.poll(() => page.getByText('Alpha task', { exact: true }).count()).toBe(0);
                        await expect.poll(() => page.getByText('Beta task', { exact: true }).count()).toBe(1);
                        expect(await page.getByText('Foreign task', { exact: true }).count()).toBe(0);
                        expect(await page.getByText('Deleted beta task', { exact: true }).count()).toBe(0);
                        // The structured request can still be on its way when the rows settle under load.
                        await expect
                            .poll(() =>
                                listQueries.some(
                                    (query) => new URLSearchParams(query).get('field:iteration') === 'beta release',
                                ),
                            )
                            .toBe(true);
                        expect(await page.getByTestId('filter-chips').textContent()).toContain('beta release');
                        const clearSearch = page.getByRole('button', { name: 'Clear search', exact: true });
                        await clearSearch.click();
                        expect(await search.inputValue()).toBe('');
                        expect(await clearSearch.count()).toBe(0);
                        expect(await search.evaluate((el) => el === document.activeElement)).toBe(true);
                        expect(await page.getByTestId('filter-chips').textContent()).toContain('beta release');
                        // Clearing the text starts a new query, which shows a loader until it lands.
                        await expect.poll(() => page.getByText('Beta task', { exact: true }).count()).toBe(1);
                        await search.fill('tags:ui');
                        await search.press('Enter');
                        await expect
                            .poll(() => listQueries.some((query) => new URLSearchParams(query).get('tags') === 'ui'))
                            .toBe(true);
                        await page.getByRole('button', { name: 'Remove filter Tag ui', exact: true }).click();
                        await pickCustomField('sprint');
                        expect(await search.inputValue()).toBe('field:"sprint"=');
                        await search.fill('task field:"sprint"=inc-2 ');
                        await search.press('Enter');
                        await expect
                            .poll(() =>
                                listQueries.some((query) => new URLSearchParams(query).get('field:sprint') === 'inc-2'),
                            )
                            .toBe(true);
                        expect(listQueries.some((query) => new URLSearchParams(query).get('sprints') === 'inc-2')).toBe(
                            false,
                        );
                        await expect.poll(() => page.getByText('Beta task', { exact: true }).count()).toBe(1);
                        await page.getByRole('button', { name: 'Remove filter sprint inc-2', exact: true }).click();
                        await expect.poll(() => new URL(page.url()).searchParams.has('field:sprint')).toBe(false);
                        await search.press('Escape');
                        if (!(await panel.isVisible())) await toggle.click();
                        await expect.poll(() => customFieldPicker.count()).toBe(1);

                        await search.fill('status:Done field:iteration=');
                        // Keep this a raw incomplete draft rather than accepting a known value.
                        await search.press('Escape');
                        await search.press('Enter');
                        await page.locator('.filter-bar__search-error').waitFor({ state: 'visible' });
                        expect(await search.getAttribute('aria-invalid')).toBe('true');
                        expect(await page.getByText('Beta task', { exact: true }).count()).toBe(1);
                        expect(await page.getByText('Alpha task', { exact: true }).count()).toBe(0);
                        expect(
                            listQueries.some((query) =>
                                new URLSearchParams(query).get('q')?.includes('field:iteration='),
                            ),
                        ).toBe(false);
                        await search.fill('task');
                        await search.press('Enter');
                        await page.reload();
                        await expect.poll(() => page.getByText('Beta task', { exact: true }).count()).toBe(1);
                        expect(await page.getByText('Alpha task', { exact: true }).count()).toBe(0);
                        await page
                            .getByRole('button', { name: 'Remove filter iteration beta release', exact: true })
                            .click();
                        const snapshot = await page.evaluate(() => localStorage.getItem('lotar.tasks.filter'));
                        await expect
                            .poll(() => page.getByText('Alpha task', { exact: true }).count(), {
                                message: `${snapshot} ${listQueries.slice(-3).join(' ')}`,
                            })
                            .toBe(1);

                        // Each consumer receives the same structured field key, not a free-text q.
                        for (const route of ['/boards?project=FIL', '/calendar?project=FIL', '/sprints?project=FIL']) {
                            await page.goto(`${server.url}${route}`);
                            await search.waitFor({ state: 'visible' });
                            await assertSharedControlHeight();
                            const titles = page.locator(
                                route.startsWith('/boards')
                                    ? 'article.task .title'
                                    : route.startsWith('/calendar')
                                      ? '.task-item .task-inline > .title'
                                      : 'tr.task-row .task-title',
                            );
                            const alpha = titles.filter({ hasText: /^\s*Alpha task\s*$/ });
                            const beta = titles.filter({ hasText: /^\s*Beta task\s*$/ });
                            await expect.poll(() => alpha.count(), { message: route }).toBe(1);
                            await search.fill('field:iteration="beta release"');
                            await search.press('Enter');
                            await expect.poll(() => alpha.count()).toBe(0);
                            await expect.poll(() => beta.count()).toBe(1);
                            await toggle.click();
                            expect(await panel.getByLabel('Custom filters', { exact: true }).count()).toBe(0);
                            expect(await panel.getByPlaceholder('Tags', { exact: true }).count()).toBe(0);
                            if (route.startsWith('/sprints'))
                                expect(
                                    await panel.getByRole('heading', { name: 'View options', exact: true }).count(),
                                ).toBe(1);
                            await panel.getByRole('button', { name: 'Clear conditions', exact: true }).click();
                            await expect.poll(() => alpha.count()).toBe(1);
                            expect(await page.getByTestId('filter-project').inputValue()).toBe('FIL');
                            expect(
                                await panel.getByRole('button', { name: 'Close filters', exact: true }).count(),
                            ).toBe(0);
                            await toggle.click();
                            await panel.waitFor({ state: 'detached' });
                            expect(await toggle.evaluate((el) => el === document.activeElement)).toBe(true);
                        }
                        await page.goto(`${server.url}/dependencies?project=FIL`);
                        await search.waitFor({ state: 'visible' });
                        await assertSharedControlHeight();
                        expect(mutations).toEqual([]);
                        expect(await workspace.readTaskYaml('FIL-2')).toBe(before);
                    });
                } finally {
                    await server.stop();
                }
            } finally {
                await workspace.dispose();
            }
        });
    }
});

// DEV-1781: the chip follows issue.blocked_states, never a status name.
describe.concurrent('Blocked quick pick (DEV-1781)', () => {
    it('filters by every configured blocked status on each page, and is absent without the setting', async ({
        expect,
    }) => {
        const task = (title: string, status: string) =>
            stringify({ title, status, priority: 'High', type: 'Feature', reporter: 'Fixture' });
        const workspace = await SmokeWorkspace.create({
            seedFiles: {
                '.tasks/config.yml': stringify({
                    issue: { states: ['Todo', 'Blocked', 'Unblocked', 'OnHold', 'Parked', 'Done'] },
                    auto: { set_reporter: false },
                }),
                '.tasks/HLD/config.yml': stringify({ issue: { blocked_states: ['OnHold', 'Parked'] } }),
                '.tasks/HLD/1.yml': task('Held task', 'OnHold'),
                '.tasks/HLD/2.yml': task('Parked task', 'Parked'),
                '.tasks/HLD/3.yml': task('Unblocked task', 'Unblocked'),
                '.tasks/PLN/config.yml': 'project.name: Plain fixture\n',
                '.tasks/PLN/1.yml': task('Plain task', 'Blocked'),
            },
        });
        try {
            const server = await startLotarServer(workspace);
            try {
                await withPage(`${server.url}/?project=HLD`, async (page) => {
                    const panel = page.getByRole('region', { name: 'Filters', exact: true });
                    const chip = panel.getByRole('button', { name: 'Blocked', exact: true });
                    const titles = page.locator('table tbody tr[data-task-row]');
                    await page.getByTestId('filter-toggle').click();
                    await expect.poll(() => titles.count()).toBe(3);
                    await chip.click();
                    await expect.poll(() => new URL(page.url()).searchParams.get('status')).toBe('OnHold,Parked');
                    await expect.poll(() => titles.count()).toBe(2);
                    expect(await titles.filter({ hasText: 'Unblocked task' }).count()).toBe(0);
                    await chip.click();
                    await expect.poll(() => titles.count()).toBe(3);

                    for (const route of ['/', '/sprints', '/boards', '/calendar', '/insights', '/dependencies']) {
                        for (const [project, count] of [
                            ['HLD', 1],
                            ['PLN', 0],
                        ] as const) {
                            const config = page.waitForResponse(
                                (response) =>
                                    response.url().includes('/api/config/show') &&
                                    response.url().includes(`project=${project}`),
                            );
                            await page.goto(`${server.url}${route}?project=${project}`);
                            await config;
                            await page.getByTestId('filter-toggle').click();
                            await panel.getByRole('button', { name: 'Overdue', exact: true }).waitFor();
                            await expect.poll(() => chip.count(), { message: `${route} ${project}` }).toBe(count);
                        }
                    }
                });
            } finally {
                await server.stop();
            }
        } finally {
            await workspace.dispose();
        }
    });
});
