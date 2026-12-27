import { describe, it } from 'vitest';
import { startLotarServer } from '../helpers/server.js';
import { withPage } from '../helpers/ui.js';
import { SmokeWorkspace } from '../helpers/workspace.js';

const SEED_RULES = `automation:
  rules:
    - name: Tag bugs
      on:
        created:
          add:
            tags: [bug]
`;

/** Two tickets, and shared rules the project has none of its own for: both YAML boxes show then. */
async function withServer(run: (url: string, ids: string[]) => Promise<void>) {
    const workspace = await SmokeWorkspace.create({ seedFiles: { '.tasks/automation.yml': SEED_RULES } });
    try {
        const first = await workspace.addTask('First ticket', { args: ['--project=NAM'] });
        const second = await workspace.addTask('Second ticket', { args: ['--project=NAM'] });
        const server = await startLotarServer(workspace);
        try {
            await run(server.url, [first.id, second.id]);
        } finally {
            await server.stop();
        }
    } finally {
        await workspace.dispose();
    }
}

// DEV-2089: fields a screen reader or an agent finds by role and name.
describe.concurrent('UI field names', () => {
    it.for([
        { layout: 'the wide table', width: 1440 },
        { layout: 'the phone layout', width: 390 },
    ])('names each bulk select checkbox after its ticket in $layout', async ({ width }, { expect }) => {
        await withServer(async (url, ids) => {
            await withPage(
                url,
                async (page) => {
                    await page.getByRole('button', { name: 'Bulk select', exact: true }).click();
                    const checkbox = (id: string) => page.getByRole('checkbox', { name: `Select ${id}`, exact: true });
                    await checkbox(ids[1]!).check();
                    expect(await checkbox(ids[1]!).isChecked()).toBe(true);
                    expect(await checkbox(ids[0]!).isChecked()).toBe(false);
                    expect(await page.locator('.task-table--compact').count()).toBe(width === 390 ? 1 : 0);
                },
                { context: { viewport: { width, height: 900 } } },
            );
        });
    });

    it('names the startup select on Preferences after its heading', async ({ expect }) => {
        await withServer(async (url) => {
            await withPage(`${url}/preferences`, async (page) => {
                const select = page.getByRole('combobox', { name: 'Startup destination', exact: true });
                await select.selectOption('boards');
                expect(await select.inputValue()).toBe('boards');
            });
        });
    });

    it('names both YAML boxes on Automations after their labels', async ({ expect }) => {
        await withServer(async (url) => {
            await withPage(`${url}/automations`, async (page) => {
                await page.locator('.rule-card').first().waitFor();
                await page.getByRole('combobox', { name: 'Project scope' }).selectOption('NAM');
                await page.getByText('Advanced YAML and rule engine settings', { exact: true }).click();

                const effective = page.getByRole('textbox', { name: 'Effective rules (read-only)', exact: true });
                await effective.waitFor();
                expect(await effective.inputValue()).toContain('Tag bugs');

                const scope = page.getByRole('textbox', { name: 'Scope YAML', exact: true });
                await page.getByText('Scope YAML', { exact: true }).click();
                expect(await scope.evaluate((box) => box === document.activeElement)).toBe(true);
                expect(await scope.isEditable()).toBe(true);
            });
        });
    });
});
