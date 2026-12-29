import type { Locator } from '@playwright/test';
import { parse, stringify } from 'yaml';
import { describe, it } from 'vitest';
import { startLotarServer } from '../helpers/server.js';
import { withPage } from '../helpers/ui.js';
import { SmokeWorkspace } from '../helpers/workspace.js';

// DEV-146: the Config page represents every settable option with a bespoke
// control. Custom fields could not be turned off for one project because a
// blank project value means "inherit"; the explicit "No custom fields" choice
// must persist as an empty list, and inherit must remove the override again.

async function inspect(url: string, project?: string) {
    const response = await fetch(`${url}/api/config/inspect${project ? `?project=${project}` : ''}`);
    if (!response.ok) throw new Error(`inspect: ${response.status}`);
    return (await response.json()).data as {
        effective: Record<string, unknown>;
        project_raw?: Record<string, unknown> | null;
    };
}

// Long UI scenarios: when the machine stalls they hit the shared 120 s cap
// first, though no single step waits too long (DEV-755, DEV-781).
describe.concurrent('UI configuration coverage (DEV-146)', { timeout: 300_000 }, () => {
    it('turns custom fields off for one project and back to inherit', async ({ expect }) => {
        const workspace = await SmokeWorkspace.create({
            name: 'dev146-config-',
            seedFiles: {
                '.tasks/config.yml': stringify({ default: { project: 'ALPHA' } }),
                '.tasks/ALPHA/config.yml': stringify({ project: { name: 'Alpha' } }),
            },
        });
        try {
            const server = await startLotarServer(workspace);
            try {
                await withPage(`${server.url}/config?section=fields`, async (page) => {
                    await page.getByLabel('Project scope').selectOption('ALPHA');
                    const mode = page.getByTestId('config-custom-fields').getByRole('combobox');
                    await expect.poll(() => mode.inputValue()).toBe('inherit');
                    const save = page.getByRole('button', { name: 'Save changes', exact: true });

                    await mode.selectOption('none');
                    let saved = page.waitForResponse((r) => new URL(r.url()).pathname === '/api/config/set');
                    await save.click();
                    expect((await saved).ok()).toBe(true);
                    await expect
                        .poll(async () => (await inspect(server.url, 'ALPHA')).project_raw?.custom_fields)
                        .toEqual([]);
                    expect((await inspect(server.url, 'ALPHA')).effective.custom_fields).toEqual([]);
                    expect(parse(await workspace.read('.tasks/ALPHA/config.yml'))).toMatchObject({
                        custom: { fields: [] },
                    });
                    // The global wildcard is untouched.
                    expect((await inspect(server.url)).effective.custom_fields).toEqual(['*']);

                    await expect.poll(() => mode.inputValue()).toBe('none');
                    await mode.selectOption('inherit');
                    saved = page.waitForResponse((r) => new URL(r.url()).pathname === '/api/config/set');
                    await save.click();
                    expect((await saved).ok()).toBe(true);
                    await expect
                        .poll(async () => (await inspect(server.url, 'ALPHA')).project_raw?.custom_fields ?? null)
                        .toBeNull();
                    expect((await inspect(server.url, 'ALPHA')).effective.custom_fields).toEqual(['*']);
                });
            } finally {
                await server.stop();
            }
        } finally {
            await workspace.dispose();
        }
    });

    it('saves previously hidden global settings through their bespoke controls', async ({ expect }) => {
        const workspace = await SmokeWorkspace.create({
            name: 'dev146-config-global-',
            seedFiles: { '.tasks/config.yml': stringify({ default: { project: 'ALPHA' } }) },
        });
        try {
            const server = await startLotarServer(workspace);
            try {
                await withPage(`${server.url}/config`, async (page) => {
                    const meta = page.locator('.floating-actions__meta');
                    // A freshly loaded page is clean.
                    await expect.poll(() => meta.textContent()).toContain('Last updated');

                    // Settings live in separate sections (DEV-19); edits survive switching.
                    const section = (id: string) => page.locator(`[data-section-link="${id}"]`).click();
                    await section('sprints');
                    await page
                        .getByTestId('config-sprints')
                        .getByLabel(/^Length/)
                        .fill('2w');
                    await page.getByLabel('Capacity (points)').fill('30');
                    await section('people');
                    const members = page.getByTestId('config-members');
                    await members.getByRole('button', { name: /add member/i }).click();
                    await members.getByRole('textbox').fill('alice');
                    await members.getByRole('textbox').press('Enter');
                    await section('storage');
                    await page.getByTestId('config-sync-reports').getByRole('switch').uncheck();
                    await section('agents');
                    await page.getByLabel('Context file extension').fill('.ctx');
                    expect(await page.locator('.config-nav__badge--dirty').count()).toBe(4);

                    const saved = page.waitForResponse((r) => new URL(r.url()).pathname === '/api/config/set');
                    await page.getByRole('button', { name: 'Save changes', exact: true }).click();
                    const response = await saved;
                    expect(response.ok()).toBe(true);
                    expect(response.request().postDataJSON().values).toEqual({
                        members: ['alice'],
                        sync_write_reports: 'false',
                        agent_context_extension: '.ctx',
                        sprints_defaults_length: '2w',
                        sprints_defaults_capacity_points: '30',
                    });
                    await expect
                        .poll(async () => {
                            const effective = (await inspect(server.url)).effective;
                            return [
                                effective.members,
                                effective.sync_write_reports,
                                effective.agent_context_extension,
                                effective.sprint_defaults,
                            ];
                        })
                        .toEqual([['alice'], false, '.ctx', { length: '2w', capacity_points: 30 }]);
                });
            } finally {
                await server.stop();
            }
        } finally {
            await workspace.dispose();
        }
    });

    // DEV-2214: an entry with a comma is one entry, also after another one is added or removed.
    it('keeps list entries that contain a comma', async ({ expect }) => {
        const pattern = '[A-Z]{2,}-\\d+';
        const lists = { members: ['Doe, Jane', 'bob'], scan: { ticket_patterns: ['[A-Z]{2,10}-[0-9]+'] } };
        const workspace = await SmokeWorkspace.create({
            name: 'dev2214-config-',
            seedFiles: {
                '.tasks/config.yml': stringify({ default: { project: 'ALPHA' }, ...lists }),
                '.tasks/ALPHA/config.yml': stringify({ project: { name: 'Alpha' }, ...lists }),
            },
        });
        try {
            const server = await startLotarServer(workspace);
            try {
                for (const [scope, file] of [
                    ['ALPHA', '.tasks/ALPHA/config.yml'],
                    ['', '.tasks/config.yml'],
                ] as const) {
                    await withPage(
                        `${server.url}/config?section=people${scope ? `&project=${scope}` : ''}`,
                        async (page) => {
                            const save = async () => {
                                const saved = page.waitForResponse(
                                    (r) => new URL(r.url()).pathname === '/api/config/set',
                                );
                                await page.getByRole('button', { name: 'Save changes', exact: true }).click();
                                expect((await saved).ok()).toBe(true);
                            };
                            const members = page.getByTestId('config-members');
                            await members.getByRole('button', { name: 'Remove Doe, Jane' }).waitFor();
                            await members.getByRole('button', { name: /add member/i }).click();
                            await members.getByRole('textbox').fill('Roe, Sam');
                            await members.getByRole('textbox').press('Enter');
                            await members.getByRole('button', { name: 'Remove bob' }).click();
                            await page.locator('[data-section-link="git"]').click();
                            const scanning = page.getByTestId('config-scanning');
                            await scanning.getByRole('button', { name: /add pattern/i }).click();
                            await scanning.getByRole('textbox').fill(pattern);
                            await scanning.getByRole('textbox').press('Enter');
                            await save();
                            expect(parse(await workspace.read(file)), scope).toMatchObject({
                                members: ['Doe, Jane', 'Roe, Sam'],
                                scan: { ticket_patterns: ['[A-Z]{2,10}-[0-9]+', pattern] },
                            });
                        },
                    );
                }
            } finally {
                await server.stop();
            }
        } finally {
            await workspace.dispose();
        }
    });

    // DEV-2333: an unset project default shows what it inherits; entering the same value stores it in one save.
    it('stores inherited defaults and aliases in a project, and inherits again once cleared', async ({ expect }) => {
        const shared = {
            default: { project: 'ALPHA', reporter: 'bot', assignee: 'ann', tags: ['ops'] },
            branch: {
                type_aliases: { feat: 'Feature' },
                status_aliases: { wip: 'InProgress' },
                priority_aliases: { hotfix: 'High' },
            },
        };
        const workspace = await SmokeWorkspace.create({
            name: 'dev2333-config-',
            seedFiles: {
                '.tasks/config.yml': stringify(shared),
                '.tasks/ALPHA/config.yml': stringify({ project: { name: 'Alpha' } }),
            },
        });
        const projectFile = async () => parse(await workspace.read('.tasks/ALPHA/config.yml'));
        try {
            const server = await startLotarServer(workspace);
            try {
                await withPage(`${server.url}/config?section=defaults&project=ALPHA`, async (page) => {
                    const save = async () => {
                        const saved = page.waitForResponse((r) => new URL(r.url()).pathname === '/api/config/set');
                        await page.getByRole('button', { name: 'Save changes', exact: true }).click();
                        const response = await saved;
                        expect(response.ok()).toBe(true);
                        return response.request().postDataJSON().values;
                    };
                    const section = (id: string) => page.locator(`[data-section-link="${id}"]`).click();
                    const defaults = page.getByTestId('config-defaults');
                    const reporter = defaults.getByLabel(/^Default reporter/);
                    const assignee = defaults.getByLabel(/^Default assignee/);
                    await expect.poll(() => reporter.getAttribute('placeholder')).toBe('Inherit global (bot)');
                    expect(await reporter.inputValue()).toBe('');
                    expect(await assignee.getAttribute('placeholder')).toBe('Inherit global (ann)');
                    await defaults.getByText('Inherit global (ops)').waitFor();

                    // Another field saved leaves the inherited ones out of the file.
                    await defaults.getByLabel(/^Default priority/).selectOption('High');
                    expect(await save()).toEqual({ default_priority: 'High' });
                    await expect
                        .poll(projectFile)
                        .toEqual({ project: { name: 'Alpha' }, default: { priority: 'High' } });

                    await expect.poll(() => page.locator('.config-nav__badge--dirty').count()).toBe(0);
                    await reporter.fill('bot');
                    await assignee.fill('ann');
                    await defaults.getByRole('button', { name: 'Add tag' }).click();
                    await defaults.getByRole('button', { name: 'ops', exact: true }).click();
                    await section('git');
                    for (const kind of ['type', 'status', 'priority']) {
                        await page.getByRole('button', { name: `Copy inherited ${kind} aliases` }).click();
                    }
                    expect(await save()).toEqual({
                        default_reporter: 'bot',
                        default_assignee: 'ann',
                        default_tags: ['ops'],
                        branch_type_aliases: '{"feat":"Feature"}',
                        branch_status_aliases: '{"wip":"InProgress"}',
                        branch_priority_aliases: '{"hotfix":"High"}',
                    });
                    await expect.poll(projectFile).toEqual({
                        project: { name: 'Alpha' },
                        default: { priority: 'High', reporter: 'bot', assignee: 'ann', tags: ['ops'] },
                        branch: shared.branch,
                    });

                    // Clear two of them, then change every shared value: only the cleared ones follow.
                    await expect.poll(() => page.locator('.config-nav__badge--dirty').count()).toBe(0);
                    await page
                        .getByRole('region', { name: 'Type aliases' })
                        .getByRole('button', { name: 'Clear overrides' })
                        .click();
                    await section('defaults');
                    await reporter.fill('');
                    expect(await save()).toEqual({ default_reporter: '', branch_type_aliases: '' });
                    await expect.poll(() => reporter.getAttribute('placeholder')).toBe('Inherit global (bot)');
                    const changed = await fetch(`${server.url}/api/config/set`, {
                        method: 'POST',
                        headers: { 'content-type': 'application/json' },
                        body: JSON.stringify({
                            global: true,
                            values: {
                                default_reporter: 'new-bot',
                                default_assignee: 'new-ann',
                                default_tags: ['new-ops'],
                                branch_type_aliases: '{"feat":"Bug"}',
                                branch_status_aliases: '{"wip":"Todo"}',
                            },
                        }),
                    });
                    expect(changed.ok).toBe(true);
                    await expect
                        .poll(async () => (await inspect(server.url, 'ALPHA')).effective)
                        .toMatchObject({
                            default_reporter: 'new-bot',
                            default_assignee: 'ann',
                            default_tags: ['ops'],
                            branch_type_aliases: { feat: 'Bug' },
                            branch_status_aliases: { wip: 'InProgress' },
                            branch_priority_aliases: { hotfix: 'High' },
                        });
                });
            } finally {
                await server.stop();
            }
        } finally {
            await workspace.dispose();
        }
    });

    // DEV-2340: the same for the scan lists and the attachment settings.
    it('stores inherited scan lists and attachment settings in a project, and inherits again once cleared', async ({
        expect,
    }) => {
        const shared = {
            attachments: { dir: '@files', max_upload_mb: 25 },
            scan: { signal_words: ['TODO', 'HACK'], ticket_patterns: ['[A-Z]{2,}-\\d+'] },
        };
        const workspace = await SmokeWorkspace.create({
            name: 'dev2340-config-',
            seedFiles: {
                '.tasks/config.yml': stringify({ default: { project: 'ALPHA' }, ...shared }),
                '.tasks/ALPHA/config.yml': stringify({ project: { name: 'Alpha' } }),
            },
        });
        const projectFile = async () => parse(await workspace.read('.tasks/ALPHA/config.yml'));
        try {
            const server = await startLotarServer(workspace);
            try {
                await withPage(`${server.url}/config?section=storage&project=ALPHA`, async (page) => {
                    const saveButton = page.getByRole('button', { name: 'Save changes', exact: true });
                    const save = async () => {
                        const saved = page.waitForResponse((r) => new URL(r.url()).pathname === '/api/config/set');
                        await saveButton.click();
                        const response = await saved;
                        expect(response.ok()).toBe(true);
                        await expect.poll(() => page.locator('.config-nav__badge--dirty').count()).toBe(0);
                        return response.request().postDataJSON().values;
                    };
                    const section = (id: string) => page.locator(`[data-section-link="${id}"]`).click();
                    const attachments = page.getByTestId('config-attachments');
                    const folder = attachments.getByLabel(/^Attachments folder/);
                    const size = attachments.getByLabel(/^Max upload size/);
                    const scanning = page.getByTestId('config-scanning');
                    const inherited = async () => {
                        await section('storage');
                        await expect.poll(() => folder.getAttribute('placeholder')).toBe('Inherit global (@files)');
                        expect(await size.getAttribute('placeholder')).toBe('Inherit global (25)');
                        expect([await folder.inputValue(), await size.inputValue()]).toEqual(['', '']);
                        await section('git');
                        await scanning.getByText('Inherit global (TODO, HACK)').waitFor();
                        await scanning.getByText('Inherit global ([A-Z]{2,}-\\d+)').waitFor();
                    };
                    await inherited();
                    expect(await saveButton.isDisabled()).toBe(true);

                    await scanning.getByRole('button', { name: 'Add word' }).click();
                    await scanning.getByRole('button', { name: 'TODO', exact: true }).click();
                    await scanning.getByRole('button', { name: 'HACK', exact: true }).click();
                    await scanning.getByRole('button', { name: 'Add pattern' }).click();
                    await scanning.getByRole('button', { name: '[A-Z]{2,}-\\d+', exact: true }).click();
                    await section('storage');
                    await folder.fill('@files');
                    await size.fill('25');
                    expect(await save()).toEqual({
                        attachments_dir: '@files',
                        attachments_max_upload_mb: '25',
                        scan_signal_words: ['TODO', 'HACK'],
                        scan_ticket_patterns: ['[A-Z]{2,}-\\d+'],
                    });
                    await expect.poll(projectFile).toEqual({ project: { name: 'Alpha' }, ...shared });

                    await folder.fill('');
                    await size.fill('');
                    await section('git');
                    for (const value of ['TODO', 'HACK', '[A-Z]{2,}-\\d+']) {
                        await scanning.getByRole('button', { name: `Remove ${value}`, exact: true }).click();
                    }
                    expect(await save()).toEqual({
                        attachments_dir: '',
                        attachments_max_upload_mb: '',
                        scan_signal_words: '',
                        scan_ticket_patterns: '',
                    });
                    await expect.poll(projectFile).toEqual({ project: { name: 'Alpha' } });
                    await inherited();
                    expect((await inspect(server.url, 'ALPHA')).effective).toMatchObject({
                        attachments_dir: '@files',
                        attachments_max_upload_mb: 25,
                        scan_signal_words: ['TODO', 'HACK'],
                        scan_ticket_patterns: ['[A-Z]{2,}-\\d+'],
                    });
                });
            } finally {
                await server.stop();
            }
        } finally {
            await workspace.dispose();
        }
    });

    // DEV-2342: a stored empty list means none; one save sets it back to inherit.
    it('sets stored empty lists and aliases of a project back to inherit in one save', async ({ expect }) => {
        const workspace = await SmokeWorkspace.create({
            name: 'dev2342-config-',
            seedFiles: {
                '.tasks/config.yml': stringify({
                    default: { project: 'ALPHA', tags: ['ops'] },
                    branch: { status_aliases: { wip: 'InProgress' } },
                    scan: { signal_words: ['TODO', 'HACK'], ticket_patterns: ['[A-Z]{2,}-\\d+'] },
                }),
                '.tasks/ALPHA/config.yml': stringify({
                    project: { name: 'Alpha' },
                    default: { tags: [] },
                    branch: { status_aliases: {} },
                    scan: { signal_words: [], ticket_patterns: [] },
                }),
            },
        });
        try {
            const server = await startLotarServer(workspace);
            try {
                expect((await inspect(server.url, 'ALPHA')).effective).toMatchObject({
                    default_tags: [],
                    branch_status_aliases: {},
                    scan_signal_words: [],
                    scan_ticket_patterns: [],
                });
                await withPage(`${server.url}/config?section=defaults&project=ALPHA`, async (page) => {
                    const save = page.getByRole('button', { name: 'Save changes', exact: true });
                    const click = (name: string) => page.getByRole('button', { name, exact: true }).click();
                    const defaults = page.getByTestId('config-defaults');
                    await defaults.getByText('No default tags').waitFor();
                    expect(await save.isDisabled()).toBe(true);
                    await click('Inherit global default tags');
                    await defaults.getByText('Inherit global (ops)').waitFor();

                    await page.locator('[data-section-link="git"]').click();
                    await click('Inherit global signal words');
                    await click('Inherit global ticket patterns');
                    await click('Clear overrides: status aliases');
                    await page.getByText('Inherit global (wip → InProgress)').waitFor();
                    const saved = page.waitForResponse((r) => new URL(r.url()).pathname === '/api/config/set');
                    await save.click();
                    const response = await saved;
                    expect(response.ok()).toBe(true);
                    expect(response.request().postDataJSON().values).toEqual({
                        default_tags: '',
                        branch_status_aliases: '',
                        scan_signal_words: '',
                        scan_ticket_patterns: '',
                    });
                });
                await expect
                    .poll(async () => parse(await workspace.read('.tasks/ALPHA/config.yml')))
                    .toEqual({ project: { name: 'Alpha' } });
                expect((await inspect(server.url, 'ALPHA')).effective).toMatchObject({
                    default_tags: ['ops'],
                    branch_status_aliases: { wip: 'InProgress' },
                    scan_signal_words: ['TODO', 'HACK'],
                    scan_ticket_patterns: ['[A-Z]{2,}-\\d+'],
                });
            } finally {
                await server.stop();
            }
        } finally {
            await workspace.dispose();
        }
    });

    // DEV-2346: a suggestion longer than the list field's box ran past its right edge on phones.
    it('wraps a long suggestion inside the list field box on a phone', async ({ expect }) => {
        const word = 'LONGSIGNALWORD'.repeat(5);
        const workspace = await SmokeWorkspace.create({
            name: 'dev2346-config-',
            seedFiles: {
                '.tasks/config.yml': stringify({ default: { project: 'ALPHA' }, scan: { signal_words: [word] } }),
                '.tasks/ALPHA/config.yml': stringify({ project: { name: 'Alpha' } }),
            },
        });
        try {
            const server = await startLotarServer(workspace);
            try {
                await withPage(
                    `${server.url}/config?section=git&project=ALPHA`,
                    async (page) => {
                        const scanning = page.getByTestId('config-scanning');
                        const right = async (locator: Locator) => {
                            const box = await locator.boundingBox();
                            if (!box) throw new Error('not visible');
                            return box.x + box.width;
                        };
                        await scanning.getByRole('button', { name: 'Add word' }).click();
                        const suggestion = scanning.getByRole('button', { name: word, exact: true });
                        await suggestion.waitFor();
                        const list = scanning.locator('.chip-field__suggestion-list');
                        expect(await right(suggestion)).toBeLessThanOrEqual((await right(list)) + 0.5);
                        // The text wraps inside the button instead of spilling out of it.
                        expect(await suggestion.evaluate((node) => node.scrollWidth - node.clientWidth)).toBe(0);
                        // Once chosen, the chip shortens the text and keeps its remove button inside.
                        await suggestion.click();
                        const remove = scanning.getByRole('button', { name: `Remove ${word}`, exact: true });
                        await remove.waitFor();
                        const chip = scanning.locator('.chip-field__chip').filter({ hasText: word });
                        expect(await right(remove)).toBeLessThanOrEqual(await right(chip));
                        // The word is over the length limit: the error that quotes it wraps too.
                        await scanning.locator('.field-error').filter({ hasText: word }).waitFor();
                        expect(await page.evaluate(() => document.scrollingElement?.scrollWidth)).toBe(390);
                    },
                    { context: { viewport: { width: 390, height: 844 } } },
                );
            } finally {
                await server.stop();
            }
        } finally {
            await workspace.dispose();
        }
    });

    // DEV-157: one control size and aligned settings rows in every section.
    it('aligns setting rows and sizes controls consistently in both scopes', async ({ expect }) => {
        const workspace = await SmokeWorkspace.create({
            name: 'dev157-config-layout-',
            seedFiles: {
                '.tasks/config.yml': stringify({ default: { project: 'ALPHA' } }),
                '.tasks/ALPHA/config.yml': stringify({ project: { name: 'Alpha' } }),
            },
        });
        try {
            const server = await startLotarServer(workspace);
            try {
                for (const scope of ['', 'ALPHA']) {
                    await withPage(
                        `${server.url}/config?section=automation${scope ? `&project=${scope}` : ''}`,
                        async (page) => {
                            await page.setViewportSize({ width: 1440, height: 1000 });
                            const rows = page.locator('[data-testid="config-automation"] .cfg-toggle');
                            await expect.poll(() => rows.count()).toBe(11);
                            const controls = await rows.evaluateAll((elements) =>
                                elements.map((row) => {
                                    const control = row.querySelector('.cfg-switch, select')!.getBoundingClientRect();
                                    const box = row.getBoundingClientRect();
                                    return {
                                        right: Math.round(control.right),
                                        centerOffset: Math.abs(
                                            control.top + control.height / 2 - (box.top + box.height / 2),
                                        ),
                                    };
                                }),
                            );
                            expect(new Set(controls.map((c) => c.right)).size).toBe(1);
                            for (const control of controls) expect(control.centerOffset).toBeLessThan(2);
                        },
                    );
                }
                for (const section of ['defaults', 'agents', 'storage', 'sprints']) {
                    await withPage(`${server.url}/config?section=${section}`, async (page) => {
                        await page.setViewportSize({ width: 1440, height: 1000 });
                        const fields = page.locator(
                            `section[data-section="${section}"] .field input.input, section[data-section="${section}"] .field select.input`,
                        );
                        await expect.poll(() => fields.count()).toBeGreaterThan(1);
                        const heights = await fields.evaluateAll((elements) =>
                            elements.map((el) => Math.round(el.getBoundingClientRect().height)),
                        );
                        expect(new Set(heights).size, `${section}: ${heights.join(',')}`).toBe(1);
                    });
                }
            } finally {
                await server.stop();
            }
        } finally {
            await workspace.dispose();
        }
    });
});
