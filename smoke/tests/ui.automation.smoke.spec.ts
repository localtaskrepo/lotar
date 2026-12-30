import { readFile } from 'node:fs/promises';
import path from 'node:path';

import { describe, expect, it } from 'vitest';
import { parse } from 'yaml';
import { startLotarServer } from '../helpers/server.js';
import { pickAssignee, withPage } from '../helpers/ui.js';
import { SmokeWorkspace } from '../helpers/workspace.js';

const BASE_CONFIG = `default:
  project: UIAUT
issue:
  states: [Todo, InProgress, Review, Done]
  priorities: [Low, Medium, High, Critical]
  types: [Feature, Bug, Chore]
agent:
  worktree:
    enabled: false
`;

const SEED_RULES = `automation:
  rules:
    - name: Auto-tag bugs
      when:
        type: Bug
      on:
        created:
          set:
            priority: High
          add:
            tags: [bug-detected]
    - name: Review notification
      when:
        status: Review
      on:
        updated:
          comment: "Ready for review"
`;

describe.concurrent('UI Automation page smoke tests', () => {
    it('cannot save old rules while a new project load is pending or failed', async () => {
        const workspace = await SmokeWorkspace.create({
            seedFiles: { '.tasks/config.yml': BASE_CONFIG, '.tasks/automation.yml': SEED_RULES },
        });
        try {
            await workspace.addTask('Scope safety target');
            const server = await startLotarServer(workspace);
            try {
                await withPage(`${server.url}/automations`, async (page) => {
                    await page.waitForSelector('.rule-card', { timeout: 15_000 });
                    await page.getByText('Advanced YAML and rule engine settings', { exact: true }).click();
                    await page.locator('textarea:not([readonly])').fill(`${SEED_RULES}\n# unsaved global edit\n`);
                    expect(await page.getByRole('button', { name: 'Save rules', exact: true }).isEnabled()).toBe(true);
                    let release!: () => void;
                    const pending = new Promise<void>((resolve) => {
                        release = resolve;
                    });
                    const writes: string[] = [];
                    page.on('request', (request) => {
                        if (request.url().includes('/api/automation/set')) writes.push(request.postData() || '');
                    });
                    await page.route('**/api/automation/show?*', async (route) => {
                        await pending;
                        await route.fulfill({
                            status: 500,
                            contentType: 'application/json',
                            body: JSON.stringify({ error: 'Scope unavailable' }),
                        });
                    });
                    await page.selectOption('select[aria-label="Project scope"]', 'UIAUT');
                    // Unsaved edits now ask before switching scope (DEV-288).
                    await page.getByRole('button', { name: 'Discard changes', exact: true }).click();
                    await page.getByText('Loading configuration', { exact: false }).waitFor();
                    expect(await page.getByRole('button', { name: 'Save rules', exact: true }).count()).toBe(0);
                    release();
                    await page.locator('.error').waitFor();
                    expect(await page.getByRole('button', { name: 'Save rules', exact: true }).count()).toBe(0);
                    expect(writes).toEqual([]);
                });
            } finally {
                await server.stop();
            }
        } finally {
            await workspace.dispose();
        }
    });

    it('renders rules from automation.yml', async () => {
        const workspace = await SmokeWorkspace.create({
            seedFiles: {
                '.tasks/config.yml': BASE_CONFIG,
                '.tasks/automation.yml': SEED_RULES,
            },
        });

        try {
            const server = await startLotarServer(workspace);
            try {
                await withPage(`${server.url}/automations`, async (page) => {
                    await page.waitForSelector('h1', { timeout: 15_000 });
                    const heading = await page.textContent('h1');
                    expect(heading).toContain('Automations');

                    // Rules should be rendered
                    await page.waitForSelector('.rule-card', { timeout: 10_000 });
                    const ruleNames = await page.$$eval('.rule-name', (els) => els.map((el) => el.textContent.trim()));
                    expect(ruleNames).toContain('Auto-tag bugs');
                    expect(ruleNames).toContain('Review notification');
                });
            } finally {
                await server.stop();
            }
        } finally {
            await workspace.dispose();
        }
    });

    it('keeps the Scope YAML and Effective rules boxes inside their card (DEV-1379)', async () => {
        const workspace = await SmokeWorkspace.create({
            seedFiles: { '.tasks/config.yml': BASE_CONFIG, '.tasks/automation.yml': SEED_RULES },
        });
        try {
            await workspace.addTask('Layout target');
            const server = await startLotarServer(workspace);
            try {
                await withPage(`${server.url}/automations`, async (page) => {
                    await page.setViewportSize({ width: 390, height: 900 });
                    await page.waitForSelector('.rule-card', { timeout: 15_000 });
                    // The project has no rules of its own, so its effective rules differ and both boxes show.
                    await page.selectOption('select[aria-label="Project scope"]', 'UIAUT');
                    await page.getByText('Advanced YAML and rule engine settings', { exact: true }).click();
                    const boxes = page.locator('.automation-builder__yaml');
                    await expect.poll(() => boxes.count(), { timeout: 10_000 }).toBe(2);
                    const card = (await page.locator('.automation-builder__advanced-body').boundingBox())!;
                    for (const box of await boxes.all()) {
                        const rect = (await box.boundingBox())!;
                        expect(rect.x + rect.width).toBeLessThanOrEqual(card.x + card.width);
                    }
                });
            } finally {
                await server.stop();
            }
        } finally {
            await workspace.dispose();
        }
    });

    it('keeps change conditions through the rule dialog, and leaves those with operators to YAML (DEV-2368)', async () => {
        const rules = `automation:
  rules:
    - name: Picked up
      when: { changes: { assignee: { from: { exists: false }, to: bob } } }
      on: { updated: { add: { tags: [picked-up] } } }
    - name: Tagged urgent
      when: { changes: { tags: { to: [urgent] } } }
      on: { updated: { set: { priority: High } } }
`;
        const workspace = await SmokeWorkspace.create({
            seedFiles: { '.tasks/config.yml': BASE_CONFIG, '.tasks/automation.yml': rules },
        });
        try {
            const server = await startLotarServer(workspace);
            try {
                await withPage(`${server.url}/automations`, async (page) => {
                    const pickedUp = page.getByTestId('automation-rule-0');
                    await pickedUp.getByText('assignee changes from empty to bob').waitFor({ timeout: 15_000 });
                    expect(await pickedUp.getByRole('button', { name: 'Edit Picked up' }).isDisabled()).toBe(true);

                    await page.getByRole('button', { name: 'Edit Tagged urgent' }).click();
                    const field = page.getByLabel('Field that changes in condition 1');
                    expect(await field.inputValue()).toBe('tags');
                    await page.getByTestId('automation-rule-name').fill('Urgent');
                    await page.getByTestId('automation-rule-save').click();
                    await page.getByRole('button', { name: 'Save rules', exact: true }).click();
                    const file = path.join(workspace.tasksDir, 'automation.yml');
                    await expect.poll(() => readFile(file, 'utf8'), { timeout: 10_000 }).toContain('name: Urgent');
                    const saved = (parse(await readFile(file, 'utf8')) as { automation: { rules: unknown[] } })
                        .automation;
                    expect(saved.rules).toMatchObject([
                        { when: { changes: { assignee: { from: { exists: false }, to: 'bob' } } } },
                        { when: { changes: { tags: { to: ['urgent'] } } } },
                    ]);
                });
            } finally {
                await server.stop();
            }
        } finally {
            await workspace.dispose();
        }
    });

    it('edits the rules YAML of the selected project only, and refuses invalid YAML', async ({ expect }) => {
        const rulesNamed = (name: string) =>
            `automation:\n  rules:\n    - name: ${name}\n      on:\n        updated:\n          comment: Seen\n`;
        const files = {
            '.tasks/automation.yml': rulesNamed('Global rule'),
            '.tasks/ONE/automation.yml': rulesNamed('Rule of one'),
            '.tasks/TWO/automation.yml': rulesNamed('Rule of two'),
        };
        const workspace = await SmokeWorkspace.create({
            seedFiles: {
                '.tasks/config.yml': BASE_CONFIG,
                '.tasks/ONE/config.yml': 'project:\n  name: One\n',
                '.tasks/TWO/config.yml': 'project:\n  name: Two\n',
                ...files,
            },
        });
        try {
            const server = await startLotarServer(workspace);
            try {
                await withPage(`${server.url}/automations`, async (page) => {
                    const names = page.locator('.rule-name');
                    const scope = page.locator('select[aria-label="Project scope"]');
                    const shows = (name: string) =>
                        expect.poll(() => names.allTextContents(), { timeout: 15_000 }).toEqual([name]);
                    await shows('Global rule');
                    await scope.selectOption('ONE');
                    await shows('Rule of one');
                    await scope.selectOption('TWO');
                    await shows('Rule of two');

                    const yaml = page.locator('textarea:not([readonly])');
                    const save = async (text: string) => {
                        await yaml.fill(text);
                        const response = page.waitForResponse('**/api/automation/set');
                        await page.getByRole('button', { name: 'Save rules', exact: true }).click();
                        return (await response).status();
                    };
                    await page.getByText('Advanced YAML and rule engine settings', { exact: true }).click();
                    expect(await yaml.inputValue()).toContain('- name: Rule of two');

                    // The server's refusal shows, and the file and the edit stay.
                    const invalid = 'automation:\n  rules:\n    - name: Late\n      cooldown: soon\n';
                    expect(await save(invalid)).toBe(400);
                    await page.locator('.field-error').filter({ hasText: 'cooldown' }).waitFor();
                    expect(await yaml.inputValue()).toBe(invalid);
                    expect(await workspace.read('.tasks/TWO/automation.yml')).toBe(files['.tasks/TWO/automation.yml']);

                    // Text that is no YAML at all is named as such while it is typed, and refused too.
                    expect(await save('automation: [[[')).toBe(400);
                    await page.locator('.field-error').first().waitFor();
                    expect(await workspace.read('.tasks/TWO/automation.yml')).toBe(files['.tasks/TWO/automation.yml']);

                    expect(await save(rulesNamed('Changed rule'))).toBe(200);
                    await shows('Changed rule');
                    await page.reload();
                    await shows('Global rule');
                    await scope.selectOption('TWO');
                    await shows('Changed rule');
                });
                expect(await workspace.read('.tasks/TWO/automation.yml')).toContain('name: Changed rule');
                for (const file of ['.tasks/automation.yml', '.tasks/ONE/automation.yml'] as const) {
                    expect(await workspace.read(file)).toBe(files[file]);
                }
            } finally {
                await server.stop();
            }
        } finally {
            await workspace.dispose();
        }
    });

    it('simulator tab renders and shows empty state for no match', async () => {
        const workspace = await SmokeWorkspace.create({
            seedFiles: {
                '.tasks/config.yml': BASE_CONFIG,
                '.tasks/automation.yml': SEED_RULES,
            },
        });

        try {
            const task = await workspace.addTask('Simulate target');
            const server = await startLotarServer(workspace);
            try {
                await withPage(`${server.url}/automations`, async (page) => {
                    await page.waitForSelector('h1', { timeout: 15_000 });

                    // Click Simulator tab
                    await page.click('.filter-tab:has-text("Simulator")');
                    await page.waitForSelector('.simulator-card', { timeout: 5_000 });

                    const simText = await page.textContent('.simulator-card');
                    expect(simText).toContain('Test automation rules');
                    expect(simText).toContain('Simulate');

                    // Fill in the simulator form - use an event that won't match
                    await page.selectOption('select[aria-label="Event type"]', 'cancel');
                    await page.fill('input[placeholder*="PROJ-123"]', task.id);

                    // Click Simulate
                    await page.click('button:has-text("Simulate")');

                    // Wait for result
                    await page.waitForSelector('.result-card', { timeout: 10_000 });
                    const resultText = await page.textContent('.result-card');
                    expect(resultText).toContain('No rules matched');
                });
            } finally {
                await server.stop();
            }
        } finally {
            await workspace.dispose();
        }
    });

    it('simulator previews every set field and lists run-time warnings (DEV-118)', async () => {
        const rules = `automation:
  rules:
    - name: Job start preview
      on:
        job_started:
          set:
            effort: 90m
            due_date: "2026-12-01"
            assignee: "@round_robin"
            title: "Started \${{ticket.title}} after \${{previous.status}}"
`;
        const workspace = await SmokeWorkspace.create({
            seedFiles: { '.tasks/config.yml': BASE_CONFIG, '.tasks/automation.yml': rules },
        });
        try {
            const task = await workspace.addTask('Preview target');
            const server = await startLotarServer(workspace);
            try {
                await withPage(`${server.url}/automations`, async (page) => {
                    await page.waitForSelector('h1', { timeout: 15_000 });
                    await page.click('.filter-tab:has-text("Simulator")');
                    await page.selectOption('select[aria-label="Event type"]', 'job_start');
                    await page.fill('input[placeholder*="PROJ-123"]', task.id);
                    await page.click('button:has-text("Simulate")');
                    const warnings = page.getByTestId('simulation-warnings');
                    await warnings.waitFor({ timeout: 10_000 });
                    const warningText = (await warnings.textContent()) ?? '';
                    expect(warningText).toContain("Assignee '@round_robin' is chosen when the rule runs");
                    expect(warningText).toContain('previous.status');
                    const results = (await page.locator('.result-card').allTextContents()).join('\n');
                    expect(results).toContain('Job start preview');
                    expect(results).toContain("Set effort to '90m'");
                    expect(results).toContain('Started Preview target after ${{previous.status}}');
                    expect(results).toContain('Due 2026-12-01');
                    expect(results).toContain('1.50h');
                });
            } finally {
                await server.stop();
            }
        } finally {
            await workspace.dispose();
        }
    });

    it('Rules and Simulator tabs toggle content', async () => {
        const workspace = await SmokeWorkspace.create({
            seedFiles: {
                '.tasks/config.yml': BASE_CONFIG,
                '.tasks/automation.yml': SEED_RULES,
            },
        });

        try {
            const server = await startLotarServer(workspace);
            try {
                await withPage(`${server.url}/automations`, async (page) => {
                    await page.waitForSelector('.rule-card', { timeout: 15_000 });

                    // Rules tab is active by default
                    const rulesVisible = await page.isVisible('.rule-card');
                    expect(rulesVisible).toBe(true);

                    // Switch to Simulator
                    await page.click('.filter-tab:has-text("Simulator")');
                    await page.waitForSelector('.simulator-card', { timeout: 5_000 });
                    const simVisible = await page.isVisible('.simulator-card');
                    expect(simVisible).toBe(true);

                    // Switch back to Rules
                    await page.click('.filter-tab:has-text("Rules")');
                    await page.waitForSelector('.rule-card', { timeout: 5_000 });
                    const rulesBack = await page.isVisible('.rule-card');
                    expect(rulesBack).toBe(true);
                });
            } finally {
                await server.stop();
            }
        } finally {
            await workspace.dispose();
        }
    });

    it('creates a rule on one screen, tries it on a task and saves it (DEV-241)', async ({ expect }) => {
        const workspace = await SmokeWorkspace.create({
            seedFiles: { '.tasks/config.yml': BASE_CONFIG },
        });
        try {
            const task = await workspace.addTask('Try target');
            const server = await startLotarServer(workspace);
            try {
                await withPage(`${server.url}/automations`, async (page) => {
                    await page.setViewportSize({ width: 1280, height: 1000 });
                    await page.getByTestId('automation-new-rule').click();
                    const dialog = page.getByTestId('automation-rule-dialog');
                    await dialog.waitFor();
                    await dialog.getByTestId('automation-rule-name').fill('Deploy complete');
                    await dialog.getByTestId('automation-trigger-complete').click();
                    await dialog.getByTestId('automation-add-action-complete').selectOption('set:status');
                    const status = dialog.getByTestId('automation-set-status');
                    await status.fill('Done');
                    // DEV-2050: a row's controls are named by their position, a rule's buttons by the rule.
                    await dialog.getByRole('button', { name: 'Remove action 1: set status', exact: true }).waitFor();
                    // Configured statuses are offered as suggestions.
                    const listId = await status.getAttribute('list');
                    const options = await page
                        .locator(`#${listId} option`)
                        .evaluateAll((els) => els.map((el) => el.getAttribute('value')));
                    expect(options).toEqual(expect.arrayContaining(['Todo', 'InProgress', 'Review', 'Done']));
                    // DEV-768: the assignee is picked from people, agents and special values, found by their description.
                    await dialog.getByTestId('automation-add-action-complete').selectOption('set:assignee');
                    await pickAssignee(
                        page,
                        '[data-testid="automation-set-assignee"] > button',
                        'the reporter',
                        '@reporter',
                    );
                    await dialog.getByTestId('automation-add-action-complete').selectOption('comment');
                    await dialog.getByTestId('automation-comment').fill('Shipped ${{ticket.title}}');

                    await dialog.getByTestId('automation-try-task').fill(task.id);
                    await dialog.getByTestId('automation-try-task').dispatchEvent('change');
                    await dialog.getByTestId('automation-try').click();
                    const result = dialog.getByTestId('automation-try-result');
                    await result.waitFor({ timeout: 10_000 });
                    expect(await result.textContent()).toContain('Shipped Try target');
                    expect(await dialog.getByTestId('automation-comment-preview').textContent()).toContain(
                        `On ${task.id}: Shipped Try target`,
                    );
                    // DEV-2115: the result goes when what was tried changes.
                    await dialog.getByTestId('automation-try-task').fill(`${task.id}0`);
                    await result.waitFor({ state: 'detached' });

                    await dialog.getByTestId('automation-rule-save').click();
                    await dialog.waitFor({ state: 'detached' });
                    await page.getByRole('button', { name: 'Save rules', exact: true }).click();
                    await page.waitForFunction(() =>
                        [...document.querySelectorAll('button')]
                            .find((b) => b.textContent.includes('Save rules'))
                            ?.hasAttribute('disabled'),
                    );
                    await page.click('button[title="Refresh automations"]');
                    await page.waitForSelector('.rule-card', { timeout: 10_000 });
                    const summary = (await page.getByTestId('automation-rule-0').textContent()) ?? '';
                    expect(summary).toContain('Deploy complete');
                    await page.getByRole('button', { name: 'Edit Deploy complete', exact: true }).waitFor();
                    expect(summary.replace(/\s+/g, ' ')).toContain(
                        'When an agent job finishes: then set status to Done, set assignee to @reporter, comment',
                    );
                    const saved = await workspace.read('.tasks/automation.yml');
                    expect(saved).toContain('job_completed:');
                    expect(saved).toContain('status: Done');
                    expect(saved).toMatch(/assignee: ['"]?@reporter/);
                });
            } finally {
                await server.stop();
            }
        } finally {
            await workspace.dispose();
        }
    });

    it('keeps a rule that clears fields when it is edited (DEV-2047)', async ({ expect }) => {
        const rules =
            'automation:\n  rules:\n    - name: Reset\n      on:\n        updated:\n          set:\n            assignee: null\n            due_date: ~\n            tags:\n';
        const workspace = await SmokeWorkspace.create({
            seedFiles: { '.tasks/config.yml': BASE_CONFIG, '.tasks/automation.yml': rules },
        });
        try {
            const server = await startLotarServer(workspace);
            try {
                await withPage(`${server.url}/automations`, async (page) => {
                    const summary = page.getByTestId('automation-rule-0');
                    await summary.waitFor({ timeout: 15_000 });
                    expect((await summary.textContent())?.replace(/\s+/g, ' ')).toContain(
                        'then clear assignee, clear due date, clear tags',
                    );
                    await page.getByTestId('automation-edit-0').click();
                    const dialog = page.getByTestId('automation-rule-dialog');
                    await dialog.getByTestId('automation-rule-name').fill('Reset ticket');
                    await dialog.getByTestId('automation-rule-save').click();
                    await dialog.waitFor({ state: 'detached' });
                    const saved = page.waitForResponse('**/api/automation/set');
                    await page.getByRole('button', { name: 'Save rules', exact: true }).click();
                    expect((await saved).ok()).toBe(true);
                });
                const text = await workspace.read('.tasks/automation.yml');
                expect(text).toContain('name: Reset ticket');
                // A saved rule keeps its own notation for what didn't change.
                expect(text).toMatch(/set:\n\s+assignee: null\n\s+due_date: ~\n\s+tags:\s*\n/);
                expect(text).not.toContain('effort');
            } finally {
                await server.stop();
            }
        } finally {
            await workspace.dispose();
        }
    });

    it('runs a manual rule now, and a switched-off rule cannot run (DEV-241)', async ({ expect }) => {
        const rules = `automation:
  rules:
    - name: Flag finished work
      when:
        status: Done
      on:
        manual:
          add:
            tags: [flagged]
`;
        const workspace = await SmokeWorkspace.create({
            seedFiles: { '.tasks/config.yml': BASE_CONFIG, '.tasks/automation.yml': rules },
        });
        try {
            const done = await workspace.addTask('Finished one', { args: ['--status=Done'] });
            await workspace.addTask('Still open');
            const server = await startLotarServer(workspace);
            try {
                await withPage(`${server.url}/automations`, async (page) => {
                    await page.setViewportSize({ width: 1280, height: 900 });
                    await page.getByTestId('automation-run-0').click();
                    const dialog = page.getByTestId('automation-run-dialog');
                    const preview = dialog.getByTestId('automation-run-preview');
                    await preview.waitFor({ timeout: 10_000 });
                    expect(await preview.textContent()).toContain(done.id);
                    expect(await preview.textContent()).not.toContain('Still open');
                    expect(await workspace.readTaskYaml(done.id)).not.toContain('flagged');
                    await dialog.getByTestId('automation-run-confirm').click();
                    await expect
                        .poll(async () => workspace.readTaskYaml(done.id), {
                            timeout: 10_000,
                        })
                        .toContain('flagged');
                    await dialog.getByRole('button', { name: 'Close', exact: true }).click();

                    // Off: the switch marks it, and Run now waits until it is on again.
                    await page.getByTestId('automation-rule-toggle-0').uncheck();
                    expect(await page.getByTestId('automation-run-0').isDisabled()).toBe(true);
                    await page.getByRole('button', { name: 'Save rules', exact: true }).click();
                    await expect
                        .poll(async () => workspace.read('.tasks/automation.yml'), { timeout: 10_000 })
                        .toContain('enabled: false');

                    // The editor fits a phone.
                    await page.setViewportSize({ width: 390, height: 844 });
                    await page.getByTestId('automation-new-rule').click();
                    await page.getByTestId('automation-rule-dialog').waitFor();
                    await page.getByTestId('automation-recipe-agent-handback').click();
                    const overflow = await page.evaluate(
                        () => document.documentElement.scrollWidth - document.documentElement.clientWidth,
                    );
                    expect(overflow).toBeLessThanOrEqual(0);
                });
            } finally {
                await server.stop();
            }
        } finally {
            await workspace.dispose();
        }
    });

    it.for([
        { page: 'Automations', path: '/automations', save: 'Save rules' },
        { page: 'Configuration', path: '/config?section=automation', save: 'Save changes' },
    ])('$page: keeps a rule added to the file since the page loaded (DEV-2266)', async ({ path, save }, { expect }) => {
        const workspace = await SmokeWorkspace.create({
            seedFiles: { '.tasks/config.yml': BASE_CONFIG, '.tasks/automation.yml': SEED_RULES },
        });
        try {
            const server = await startLotarServer(workspace);
            try {
                await withPage(`${server.url}${path}`, async (page) => {
                    const added = `${SEED_RULES}    - name: Added meanwhile
      on:
        created:
          add:
            tags: [meanwhile]
`;
                    const saveButton = page.getByRole('button', { name: save, exact: true });
                    const yaml = page.locator('textarea:not([readonly])').first();
                    const renameRule = async (from: string, to: string) =>
                        yaml.fill((await yaml.inputValue()).replace(from, to));

                    await page.waitForSelector('.rule-card', { timeout: 15_000 });
                    await page.getByText('Advanced YAML and rule engine settings', { exact: true }).click();
                    await renameRule('Auto-tag bugs', 'My rename');
                    await workspace.write('.tasks/automation.yml', added);
                    await saveButton.click();

                    const alert = page.getByRole('alert').filter({ hasText: 'rules changed since this page loaded' });
                    await alert.waitFor();
                    expect(await workspace.read('.tasks/automation.yml')).toBe(added);
                    expect(await yaml.inputValue()).toContain('My rename');

                    await alert.getByRole('button', { name: 'Reload rules', exact: true }).click();
                    await page.getByRole('button', { name: 'Discard changes', exact: true }).click();
                    await page.getByText('Added meanwhile').first().waitFor();
                    expect(await alert.count()).toBe(0);

                    // Two saves in a row work without a manual reload.
                    await page.getByText('Advanced YAML and rule engine settings', { exact: true }).waitFor();
                    for (const [from, to] of [
                        ['Auto-tag bugs', 'First save'],
                        ['First save', 'Second save'],
                    ] as const) {
                        if (!(await yaml.isVisible()))
                            await page.getByText('Advanced YAML and rule engine settings', { exact: true }).click();
                        await renameRule(from, to);
                        await saveButton.click();
                        await expect.poll(() => workspace.read('.tasks/automation.yml')).toContain(to);
                        await page.locator('.rule-card').getByText(to).first().waitFor();
                        await expect.poll(() => saveButton.isEnabled()).toBe(false);
                        await page.getByText('Saving…').waitFor({ state: 'detached' });
                    }
                    expect(await workspace.read('.tasks/automation.yml')).toContain('Added meanwhile');
                });
            } finally {
                await server.stop();
            }
        } finally {
            await workspace.dispose();
        }
    });
});
