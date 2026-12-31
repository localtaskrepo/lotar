import { describe, it } from 'vitest';
import { startLotarServer } from '../helpers/server.js';
import { withPage } from '../helpers/ui.js';
import { SmokeWorkspace } from '../helpers/workspace.js';

// DEV-1590: the server refuses unreadable lengths and reversed dates; the form shows why and keeps what was typed.
describe.concurrent('UI sprint form dates (DEV-1590)', () => {
    it('shows a refusal, keeps the values, and still renames an older broken sprint', async ({ expect }) => {
        const broken =
            'plan:\n  label: Old sprint\n  starts_at: 2026-06-15\n  ends_at: 2026-06-01\n  overdue_after: xx\n';
        const workspace = await SmokeWorkspace.create({
            name: 'ui-sprint-form-dates-',
            seedFiles: {
                '.tasks/config.yml': 'default.project: FORM\n',
                '.tasks/FORM/config.yml': 'project.name: Form\n',
                '.tasks/@sprints/1.yml': broken,
            },
        });
        try {
            const server = await startLotarServer(workspace);
            try {
                await withPage('about:blank', async (page) => {
                    await page.addInitScript(() => localStorage.setItem('lotar.sprints.window.v2', 'all'));
                    await page.goto(`${server.url}/sprints`);

                    await page.getByRole('button', { name: 'Create sprint', exact: true }).click();
                    const create = page.getByRole('dialog', { name: 'Create sprint', exact: true });
                    const submit = create.getByRole('button', { name: 'Create sprint', exact: true });
                    const length = create.getByLabel('Length', { exact: true });
                    await create.getByPlaceholder('Sprint name').fill('Next sprint');
                    await length.fill('banana');
                    await submit.click();
                    await page.getByText("plan_length: 'banana' is not a duration").waitFor({ state: 'visible' });
                    expect(await create.getByPlaceholder('Sprint name').inputValue()).toBe('Next sprint');
                    expect(await length.inputValue()).toBe('banana');

                    // DEV-2481: a text that is only partly a length sets no end, also when it starts as one.
                    await create.getByLabel('Planned start').fill('2026-07-10T09:00');
                    for (const text of ['1,5d', '2w foo']) {
                        await length.fill('');
                        await length.pressSequentially(text);
                        expect(await length.inputValue()).toBe(text);
                        expect(await create.getByLabel('Planned end').inputValue()).toBe('');
                        await submit.click();
                        await page.getByText(`plan_length: '${text}' is not a duration`).waitFor({ state: 'visible' });
                    }

                    await length.fill('');
                    await create.getByLabel('Planned end').fill('2026-07-01T09:00');
                    await submit.click();
                    await page.getByText(/ends_at: .* must be after starts_at/).waitFor({ state: 'visible' });
                    expect(await create.getByLabel('Planned end').inputValue()).toBe('2026-07-01T09:00');

                    // Dates that make no whole number of days: the length is left to the server.
                    await create.getByLabel('Planned end').fill('2026-07-25T11:00');
                    await submit.click();
                    await create.waitFor({ state: 'detached' });
                    expect(await workspace.read('.tasks/@sprints/2.yml')).toContain('label: Next sprint');

                    await page
                        .locator('[data-sprint-id="1"]')
                        .getByRole('button', { name: 'Edit Old sprint', exact: true })
                        .click();
                    const edit = page.getByRole('dialog', { name: 'Edit sprint', exact: true });
                    await edit.getByPlaceholder('Sprint name').fill('Renamed sprint');
                    await edit.getByRole('button', { name: 'Save changes', exact: true }).click();
                    await edit.waitFor({ state: 'detached' });
                    const renamed = await workspace.read('.tasks/@sprints/1.yml');
                    for (const kept of ['label: Renamed sprint', '2026-06-15', '2026-06-01', 'overdue_after: xx']) {
                        expect(renamed).toContain(kept);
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
