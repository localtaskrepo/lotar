import { describe, it } from 'vitest';
import { JiraStub } from '../helpers/jira-stub.js';
import { startLotarServer } from '../helpers/server.js';
import { withPage } from '../helpers/ui.js';
import { SmokeWorkspace } from '../helpers/workspace.js';

// DEV-2252: a real push from the ticket panel against a local Jira stub that first refuses the issue, then takes it.
describe.concurrent('Ticket panel Sync issue dialog', () => {
    it('stays open with the reason when the push failed, and closes once it works', async ({ expect }) => {
        const stub = await JiraStub.start({ projectKey: 'ENG' });
        stub.createRefusal = 'Reporter is required';
        const workspace = await SmokeWorkspace.create({
            name: 'panel-sync-',
            seedFiles: {
                '.tasks/config.yml': 'default_project: PNL\n',
                '.tasks/PNL/config.yml': [
                    'project_name: Panel',
                    'remotes:',
                    '  tracker:',
                    '    provider: jira',
                    '    project: ENG',
                    '    auth_profile: stub',
                    '    mapping:',
                    '      title: summary',
                    '',
                ].join('\n'),
                '.tasks/PNL/1.yml': 'title: Ticket to sync\nstatus: Todo\npriority: Medium\ntype: Feature\n',
                '.lotar': [
                    'auth_profiles:',
                    '  stub:',
                    '    provider: jira',
                    '    method: basic',
                    '    email_env: smoke@example.test',
                    '    token_env: smoke-fake-token',
                    `    api_url: ${stub.url}`,
                    '',
                ].join('\n'),
            },
        });
        try {
            const server = await startLotarServer(workspace, {
                env: { HOME: workspace.root, LOTAR_IGNORE_HOME_CONFIG: '0' },
            });
            try {
                await withPage(`${server.url}/task/PNL-1`, async (page) => {
                    await page.getByRole('button', { name: 'Sync issue' }).click();
                    const dialog = page.getByRole('dialog', { name: 'Sync issue' });
                    await dialog.getByLabel('Direction').selectOption('push');
                    await dialog.getByRole('button', { name: 'Run push' }).click();

                    const failure = dialog.getByRole('alert');
                    await failure.waitFor();
                    const text = await failure.innerText();
                    expect(text).toContain('Push to tracker failed: 0 created, 0 updated, 0 skipped, 1 failed');
                    expect(text).toContain('Reporter is required');
                    expect(await page.getByText(/Sync push complete/).count()).toBe(0);

                    stub.createRefusal = null;
                    await dialog.getByRole('button', { name: 'Run push' }).click();
                    await dialog.waitFor({ state: 'detached' });
                    await page.getByText('Sync push complete: 1 created, 0 updated, 0 skipped, 0 failed').waitFor();
                });
            } finally {
                await server.stop();
            }
        } finally {
            await stub.stop();
            await workspace.dispose();
        }
    });
});
