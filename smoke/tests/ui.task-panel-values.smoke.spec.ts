import fs from 'fs-extra';
import { describe, it } from 'vitest';
import { parse, stringify } from 'yaml';
import { startLotarServer } from '../helpers/server.js';
import { assigneePickerValues, withPage } from '../helpers/ui.js';
import { SmokeWorkspace } from '../helpers/workspace.js';

// DEV-545: the task panel suggests the people of the project's tasks from
// `/api/tasks/values`, not from a list of 200 whole tasks.
describe('UI task panel suggestions', () => {
    it('offers the names of other tasks without listing whole tasks', async ({ expect }) => {
        const workspace = await SmokeWorkspace.create();
        try {
            const opened = await workspace.addTask('Opened task', { args: ['--assignee=opened@example.com'] });
            await workspace.addTask('Other task', { args: ['--assignee=elsewhere@example.com'] });
            const server = await startLotarServer(workspace);
            try {
                await withPage(server.url, async (page) => {
                    const requests: string[] = [];
                    page.on('request', (request) => {
                        const url = new URL(request.url());
                        if (url.pathname.startsWith('/api/tasks/')) requests.push(url.pathname + url.search);
                    });
                    await page.goto(`${server.url}/task/${opened.id}`);
                    await page.locator('#task-panel-assignee-select').waitFor();
                    await expect
                        .poll(() => assigneePickerValues(page, '#task-panel-assignee-select'))
                        .toContain('elsewhere@example.com');
                    expect(requests.some((entry) => entry.startsWith('/api/tasks/values'))).toBe(true);
                    expect(requests.filter((entry) => entry.includes('limit=200'))).toEqual([]);
                });
            } finally {
                await server.stop();
            }
        } finally {
            await workspace.dispose();
        }
    });
});

// DEV-2002: a default the project's list lacks left its select empty, and the
// browser then refused the form.
describe('UI create panel defaults', () => {
    it.for([
        { name: 'no default set', defaults: {}, priority: 'Low' },
        {
            name: 'a default status the list lacks',
            defaults: { default: { status: 'Backlog', priority: 'High' } },
            priority: 'High',
        },
    ])('creates a task without picking a priority or status: $name', async ({ defaults, priority }, { expect }) => {
        const workspace = await SmokeWorkspace.create({
            name: 'panel-defaults-',
            seedFiles: {
                '.tasks/config.yml': '{}\n',
                '.tasks/PDF/config.yml': stringify({
                    issue: { states: ['Open', 'Done'], priorities: ['Low', 'High'] },
                    ...defaults,
                }),
            },
        });
        try {
            const server = await startLotarServer(workspace);
            try {
                await withPage(`${server.url}/?project=PDF`, async (page) => {
                    await page.getByTestId('global-new-task').click();
                    const panel = page.getByRole('dialog', { name: 'Create task', exact: true });
                    await panel.locator('input[placeholder="Title"]').fill('Created in the panel');
                    const create = panel.getByRole('button', { name: 'Create task', exact: true });
                    await expect.poll(() => create.isEnabled()).toBe(true);
                    await create.click();
                    await expect.poll(() => fs.pathExists(workspace.getTaskFilePath('PDF-1'))).toBe(true);
                    expect(parse(await workspace.readTaskYaml('PDF-1'))).toMatchObject({
                        title: 'Created in the panel',
                        status: 'Open',
                        priority,
                    });
                });
            } finally {
                await server.stop();
            }
        } finally {
            await workspace.dispose();
        }
    });
});

// DEV-2061: the side panel shows no visible labels, so its selects had only
// their values and no accessible names.
describe('UI task panel select names', () => {
    it('names the property selects in the side panel and the large view', async ({ expect }) => {
        const workspace = await SmokeWorkspace.create();
        try {
            const task = await workspace.addTask('Named selects');
            const server = await startLotarServer(workspace);
            try {
                await withPage(`${server.url}/task/${task.id}`, async (page) => {
                    const panel = page.getByRole('dialog');
                    const toggle = panel.getByTestId('task-view-toggle');
                    await toggle.waitFor();
                    for (const pressed of ['false', 'true']) {
                        await expect.poll(() => toggle.getAttribute('aria-pressed')).toBe(pressed);
                        for (const name of ['Project', 'Type', 'Status', 'Priority']) {
                            const select = panel.getByRole('combobox', { name, exact: true });
                            await expect.poll(() => select.count(), { message: `${name}, large: ${pressed}` }).toBe(1);
                        }
                        if (pressed === 'false') await toggle.click();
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

// DEV-2386: no option equals a value stored in other letter case, so its
// select was blank.
describe('UI task panel values in other letter case', () => {
    it('shows the configured option and writes the file only on a pick', async ({ expect }) => {
        const stored = { title: 'Lower case', status: 'inprogress', priority: 'HIGH', type: 'bug' };
        const workspace = await SmokeWorkspace.create({
            name: 'panel-letter-case-',
            seedFiles: {
                '.tasks/config.yml': '{}\n',
                '.tasks/PLC/config.yml': stringify({
                    issue: {
                        states: ['Todo', 'InProgress', 'Done'],
                        priorities: ['Low', 'High'],
                        types: ['Feature', 'Bug'],
                    },
                }),
                '.tasks/PLC/1.yml': stringify({
                    ...stored,
                    created: '2026-01-01T00:00:00Z',
                    modified: '2026-01-01T00:00:00Z',
                }),
            },
        });
        try {
            const before = await workspace.readTaskYaml('PLC-1');
            const server = await startLotarServer(workspace);
            try {
                await withPage(`${server.url}/task/PLC-1`, async (page) => {
                    const select = (name: string) =>
                        page.getByRole('dialog').getByRole('combobox', { name, exact: true });
                    await expect.poll(() => select('Status').inputValue()).toBe('InProgress');
                    expect(await select('Type').inputValue()).toBe('Bug');
                    expect(await select('Priority').inputValue()).toBe('High');
                    expect(await workspace.readTaskYaml('PLC-1')).toBe(before);

                    await select('Status').selectOption('Done');
                    await expect
                        .poll(async () => parse(await workspace.readTaskYaml('PLC-1')) as unknown)
                        .toMatchObject({ ...stored, status: 'Done' });
                });
            } finally {
                await server.stop();
            }
        } finally {
            await workspace.dispose();
        }
    });
});
