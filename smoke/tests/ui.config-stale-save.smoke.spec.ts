import { describe, expect, it } from 'vitest';
import { startLotarServer } from '../helpers/server.js';
import { withPage } from '../helpers/ui.js';
import { SmokeWorkspace } from '../helpers/workspace.js';

const config = (members: string[]) =>
    `default:\n  project: APP\nmembers:\n${members.map((name) => `  - ${name}\n`).join('')}`;

describe('Configuration page', () => {
    it('keeps a member added to the file since the page loaded (DEV-2271)', async () => {
        const workspace = await SmokeWorkspace.create({
            seedFiles: { '.tasks/config.yml': config(['alice']) },
        });
        try {
            const server = await startLotarServer(workspace);
            try {
                await withPage(`${server.url}/config?section=people`, async (page) => {
                    const members = page.getByTestId('config-members');
                    const save = page.getByRole('button', { name: 'Save changes', exact: true });
                    const addMember = async (name: string) => {
                        const input = members.getByPlaceholder('alice');
                        // The button closes the input when it is still open.
                        if (!(await input.isVisible()))
                            await members.getByRole('button', { name: 'Add member' }).click();
                        await input.fill(name);
                        await input.press('Enter');
                    };

                    await members.getByText('alice').first().waitFor({ timeout: 15_000 });
                    await addMember('mine');
                    const added = config(['alice', 'meanwhile']);
                    await workspace.write('.tasks/config.yml', added);
                    await save.click();

                    const alert = page
                        .getByRole('alert')
                        .filter({ hasText: 'settings changed since this page loaded' });
                    await alert.waitFor();
                    expect(await workspace.read('.tasks/config.yml')).toBe(added);
                    expect(await members.getByText('mine').count()).toBeGreaterThan(0);

                    await alert.getByRole('button', { name: 'Reload settings', exact: true }).click();
                    await page.getByRole('button', { name: 'Discard changes', exact: true }).click();
                    await members.getByText('meanwhile').first().waitFor();
                    expect(await alert.count()).toBe(0);

                    // Two saves in a row work without a manual reload.
                    for (const name of ['first', 'second']) {
                        await addMember(name);
                        await save.click();
                        await expect.poll(() => workspace.read('.tasks/config.yml')).toContain(name);
                        await page.getByText('Saving…').waitFor({ state: 'detached' });
                        await expect.poll(() => save.isEnabled()).toBe(false);
                    }
                    expect(await workspace.read('.tasks/config.yml')).toContain('meanwhile');
                });
            } finally {
                await server.stop();
            }
        } finally {
            await workspace.dispose();
        }
    });
});
