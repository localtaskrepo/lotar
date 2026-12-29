import { describe, it } from 'vitest';
import { startLotarServer } from '../helpers/server.js';
import { withPage } from '../helpers/ui.js';
import { SmokeWorkspace } from '../helpers/workspace.js';

describe.concurrent('UI sprint form while it saves (DEV-2111)', () => {
    it('stays open on Escape and a click beside it, keeps the values after a failure, and saves again', async ({
        expect,
    }) => {
        const workspace = await SmokeWorkspace.create({
            name: 'ui-sprint-form-saving-',
            seedFiles: {
                '.tasks/config.yml': 'default.project: FORM\n',
                '.tasks/FORM/config.yml': 'project.name: Form\n',
                '.tasks/@sprints/1.yml': 'plan:\n  label: First sprint\n',
            },
        });
        try {
            const server = await startLotarServer(workspace);
            try {
                await withPage('about:blank', async (page) => {
                    let fail!: () => void;
                    const answer = new Promise<void>((resolve) => {
                        fail = resolve;
                    });
                    await page.route(
                        '**/api/sprints/update',
                        async (route) => {
                            await answer;
                            await route.fulfill({ status: 500, json: { error: { message: 'Disk full' } } });
                        },
                        { times: 1 },
                    );
                    await page.addInitScript(() => localStorage.setItem('lotar.sprints.window.v2', 'all'));
                    await page.goto(`${server.url}/sprints`);

                    await page.getByRole('button', { name: 'Edit First sprint', exact: true }).click();
                    const form = page.getByRole('dialog', { name: 'Edit sprint', exact: true });
                    const label = form.getByPlaceholder('Sprint name');
                    await label.fill('Renamed sprint');
                    await form.getByRole('button', { name: 'Save changes', exact: true }).click();
                    await form.getByRole('button', { name: 'Saving…', exact: true }).waitFor();

                    await page.keyboard.press('Escape');
                    await page.mouse.click(5, 5);
                    expect(await form.getByRole('button', { name: 'Close dialog', exact: true }).isDisabled()).toBe(
                        true,
                    );
                    expect(await label.inputValue()).toBe('Renamed sprint');

                    fail();
                    await page.getByText('Disk full').waitFor();
                    expect(await label.inputValue()).toBe('Renamed sprint');
                    await form.getByRole('button', { name: 'Save changes', exact: true }).click();
                    await form.waitFor({ state: 'detached' });
                    await page.getByRole('button', { name: 'Edit Renamed sprint', exact: true }).click();
                    await page.keyboard.press('Escape');
                    await form.waitFor({ state: 'detached' });
                });
            } finally {
                await server.stop();
            }
        } finally {
            await workspace.dispose();
        }
    });

    it('keeps what someone else changed since the form opened (DEV-2283)', async ({ expect }) => {
        const workspace = await SmokeWorkspace.create({
            name: 'ui-sprint-form-stale-',
            seedFiles: {
                '.tasks/config.yml': 'default.project: FORM\n',
                '.tasks/FORM/config.yml': 'project.name: Form\n',
                '.tasks/@sprints/1.yml': 'plan:\n  label: First sprint\n  goal: old goal\n',
            },
        });
        try {
            const server = await startLotarServer(workspace);
            try {
                await withPage('about:blank', async (page) => {
                    await page.addInitScript(() => localStorage.setItem('lotar.sprints.window.v2', 'all'));
                    await page.goto(`${server.url}/sprints`);
                    await page.getByRole('button', { name: 'Edit First sprint', exact: true }).click();
                    const form = page.getByRole('dialog', { name: 'Edit sprint', exact: true });
                    await form.getByPlaceholder('Sprint name').fill('Renamed sprint');

                    const elsewhere = { goal: 'new goal', notes: 'added by agent', capacity_points: 20 };
                    const response = await page.request.post(`${server.url}/api/sprints/update`, {
                        data: { sprint: 1, ...elsewhere },
                    });
                    expect(response.ok()).toBe(true);

                    await form.getByRole('button', { name: 'Save changes', exact: true }).click();
                    await form.waitFor({ state: 'detached' });
                    const list = await (await page.request.get(`${server.url}/api/sprints/list`)).json();
                    expect(list.data.sprints[0]).toMatchObject({ label: 'Renamed sprint', ...elsewhere });
                });
            } finally {
                await server.stop();
            }
        } finally {
            await workspace.dispose();
        }
    });
});
