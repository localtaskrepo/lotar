import { execFileSync } from 'node:child_process';
import { chromium } from '@playwright/test';
import { afterEach, expect, it, vi } from 'vitest';
import { withPage } from '../helpers/ui.js';

afterEach(() => {
    vi.restoreAllMocks();
});

// The browser starts and works with the options under test. macOS's own script runner then takes its place in them: it
// sees the main display only when it reaches WindowServer.
it.runIf(process.platform === 'darwin')('the smoke browser cannot reach WindowServer on a Mac', async () => {
    const launch = vi.spyOn(chromium, 'launch');
    expect(await withPage('data:text/html,<title>ready</title>', (page) => page.title())).toBe('ready');

    const { executablePath, env } = launch.mock.calls[0]?.[0] ?? {};
    expect(env?.HEADLESS_SHELL).toMatch(/chrome-headless-shell$/);
    const display = execFileSync(
        executablePath ?? '',
        ['-l', 'JavaScript', '-e', 'ObjC.import("CoreGraphics"); $.CGMainDisplayID()'],
        { env: { ...process.env, HEADLESS_SHELL: '/usr/bin/osascript' }, encoding: 'utf8' },
    );
    expect(display.trim()).toBe('0');
});
