import { describe, it } from 'vitest';
import { startLotarServer } from '../helpers/server.js';
import { withPage } from '../helpers/ui.js';
import { SmokeWorkspace } from '../helpers/workspace.js';

// DEV-1215: the agent UI joins only when /api/capabilities says agents are on. With them off, every core page renders
// without agent controls and asks the server nothing about agents.

const PAGES = [
    { path: '/', title: 'Tasks' },
    { path: '/sprints', title: 'Sprints' },
    { path: '/releases', title: 'Releases' },
    { path: '/boards', title: 'Boards' },
    { path: '/calendar', title: 'Calendar' },
    { path: '/dependencies', title: 'Dependencies' },
    { path: '/insights', title: 'Insights' },
    { path: '/automations', title: 'Automations' },
    { path: '/config', title: 'Configuration' },
    { path: '/preferences', title: 'Preferences' },
] as const;

const AGENT_API = /^\/api\/(jobs|agents|agent-[\w-]+|usage)(\/|$)/;

describe.concurrent('UI without agents (DEV-1215)', () => {
    it('renders every core page without agent controls or requests', async ({ expect }) => {
        const workspace = await SmokeWorkspace.create({
            seedFiles: { '.tasks/config.yml': 'default.project: CORE\nauto.set_reporter: false\n' },
        });
        try {
            const task = await workspace.addTask('Core fixture');
            const server = await startLotarServer(workspace);
            try {
                await withPage(server.url, async (page) => {
                    const agentsLink = page.locator('a.nav__link[href="/agents"]');
                    const heading = page.locator('h1.app-page-header__title');
                    await agentsLink.waitFor({ state: 'attached', timeout: 15_000 });
                    // This page has agents on and still loads their jobs: leave it before counting requests.
                    await page.goto('about:blank');

                    await page.route('**/api/capabilities', async (route) => {
                        const response = await route.fetch();
                        const body = await response.json();
                        body.data.agents.enabled = false;
                        await route.fulfill({ response, json: body });
                    });
                    const errors: string[] = [];
                    const agentRequests: string[] = [];
                    page.on('pageerror', (error) => errors.push(error.message));
                    page.on('request', (request) => {
                        const { pathname } = new URL(request.url());
                        if (AGENT_API.test(pathname)) agentRequests.push(`${page.url()}: ${pathname}`);
                    });

                    for (const { path, title } of PAGES) {
                        await page.goto(`${server.url}${path}`);
                        await heading.filter({ hasText: title }).first().waitFor({ timeout: 15_000 });
                        await page.waitForLoadState('load');
                        expect(await agentsLink.count(), path).toBe(0);
                    }
                    expect(await page.locator('#config-section-agents').count()).toBe(0);

                    await page.goto(`${server.url}/task/${task.id}`);
                    await page.getByText('Core fixture').first().waitFor({ timeout: 15_000 });

                    await page.goto(`${server.url}/agents`);
                    await page.locator('#not-found-title').waitFor({ timeout: 15_000 });

                    expect(agentRequests).toEqual([]);
                    expect(errors).toEqual([]);
                });
            } finally {
                await server.stop();
            }
        } finally {
            await workspace.dispose();
        }
    });
});
