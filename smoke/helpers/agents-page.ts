import type { Page } from '@playwright/test';

/** Opens a collapsed section of the Agents page (DEV-1613), such as `agent-history`; an open one stays open. */
export async function openAgentSection(page: Page, testId: string): Promise<void> {
    const toggle = page.getByTestId(testId).getByTestId('agent-fold-toggle');
    if ((await toggle.getAttribute('aria-expanded')) === 'false') await toggle.click();
}
