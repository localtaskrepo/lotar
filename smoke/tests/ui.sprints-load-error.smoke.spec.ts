import type { Page } from '@playwright/test';
import { describe, expect, it } from 'vitest';
import { stringify } from 'yaml';
import { startLotarServer } from '../helpers/server.js';
import { withPage } from '../helpers/ui.js';
import { SmokeWorkspace } from '../helpers/workspace.js';

function task(title: string, sprints: number[]) {
    return stringify({
        title,
        status: 'Todo',
        priority: 'Medium',
        task_type: 'Feature',
        reporter: 'Fixture',
        created: '2026-10-01T00:00:00Z',
        modified: '2026-10-01T00:00:00Z',
        sprints,
    });
}

const SEED_FILES = {
    '.tasks/config.yml': 'default.project: UX\ndefault.reporter: Fixture\nauto.set_reporter: false\n',
    '.tasks/UX/config.yml': 'project.name: Load error fixture\n',
    '.tasks/UX/1.yml': task('Task in the sprint', [1]),
    '.tasks/UX/2.yml': task('Task in the backlog', []),
    '.tasks/@sprints/1.yml': stringify({
        created: '2026-10-01T00:00:00Z',
        plan: { label: 'Fixture sprint' },
        tasks: ['UX-1'],
    }),
};

/** Answer 503 on `path` until the returned function is called. */
async function failRequests(page: Page, path: string): Promise<() => void> {
    let failing = true;
    await page.route(
        (url) => url.pathname === path,
        async (route) => {
            if (!failing) return route.fallback();
            await route.fulfill({
                status: 503,
                contentType: 'application/json',
                body: JSON.stringify({ error: { code: 'UNAVAILABLE', message: 'Service unavailable' } }),
            });
        },
    );
    return () => {
        failing = false;
    };
}

/** Open the seeded workspace's Sprints page, `path` answering 503; `recover` ends that. */
async function withFailingPage(
    seedFiles: Record<string, string>,
    path: string,
    check: (page: Page, recover: () => void) => Promise<void>,
): Promise<void> {
    const workspace = await SmokeWorkspace.create({ seedFiles });
    try {
        const server = await startLotarServer(workspace);
        try {
            await withPage(`${server.url}/`, async (page) => {
                await page.addInitScript(() => localStorage.setItem('lotar.sprints.window.v2', 'all'));
                const recover = await failRequests(page, path);
                await page.goto(`${server.url}/sprints?project=UX`);
                await check(page, recover);
            });
        } finally {
            await server.stop();
        }
    } finally {
        await workspace.dispose();
    }
}

const ORDER_PATH = '/api/sprints/backlog/order';
const ORDER_ALERT = 'backlog-order-load-error';
const SPRINT_ROW = '[data-sprint-id="1"] tr.task-row';
const BACKLOG_ROW = '#backlog tr.task-row';

describe.concurrent('Sprints page load errors (DEV-1547)', () => {
    const cases = [
        { path: '/api/sprints/list', testid: 'sprints-load-error', shown: [BACKLOG_ROW], missing: [SPRINT_ROW] },
        {
            path: '/api/tasks/list',
            testid: 'sprint-tasks-load-error',
            shown: ['[data-sprint-id="1"] h2'],
            missing: [SPRINT_ROW, BACKLOG_ROW],
        },
        {
            path: ORDER_PATH,
            testid: ORDER_ALERT,
            shown: [SPRINT_ROW, BACKLOG_ROW],
            missing: [],
        },
    ];
    for (const { path, testid, shown, missing } of cases) {
        it(`shows a failed ${path} inline and loads it on retry`, async () => {
            await withFailingPage(SEED_FILES, path, async (page, recover) => {
                const alert = page.getByTestId(testid);
                await alert.waitFor({ state: 'visible' });
                expect(await alert.textContent()).toContain('Service unavailable');
                for (const selector of shown) await page.locator(selector).first().waitFor();
                for (const selector of missing) expect(await page.locator(selector).count()).toBe(0);
                for (const text of ['No sprints yet', 'No tasks in this sprint.', 'Backlog is clear.'])
                    expect(await page.getByText(text).count(), text).toBe(0);

                recover();
                await alert.getByRole('button', { name: /^Retry/ }).click();
                await alert.waitFor({ state: 'detached' });
                await page.locator(SPRINT_ROW).waitFor();
                await page.locator(BACKLOG_ROW).waitFor();
            });
        });
    }

    it('keeps a failed backlog order and its retry visible while the backlog is collapsed', async () => {
        await withFailingPage(SEED_FILES, ORDER_PATH, async (page, recover) => {
            await page.getByRole('button', { name: 'Collapse backlog' }).click();
            await page.locator(BACKLOG_ROW).waitFor({ state: 'hidden' });
            const alert = page.getByTestId(ORDER_ALERT);
            expect(await alert.isVisible()).toBe(true);

            recover();
            await alert.getByRole('button', { name: /^Retry/ }).click();
            await alert.waitFor({ state: 'detached' });
            expect(await page.locator(BACKLOG_ROW).isVisible()).toBe(false);
        });
    });

    it('shows no empty message beside a failed backlog order until it has loaded', async () => {
        const { '.tasks/config.yml': config, '.tasks/UX/config.yml': project } = SEED_FILES;
        const empty = { '.tasks/config.yml': config, '.tasks/UX/config.yml': project };
        await withFailingPage(empty, ORDER_PATH, async (page, recover) => {
            const alert = page.getByTestId(ORDER_ALERT);
            await alert.waitFor({ state: 'visible' });
            await page.getByText('0 tasks').waitFor();
            const messages = ['No sprints yet', 'Backlog is clear.'];
            for (const text of messages) expect(await page.getByText(text).count(), text).toBe(0);

            recover();
            await alert.getByRole('button', { name: /^Retry/ }).click();
            await alert.waitFor({ state: 'detached' });
            for (const text of messages) await page.getByText(text).waitFor();
        });
    });
});
