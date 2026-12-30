// How the smoke tests and scripts here start Playwright's headless browser: chromium.launch(headlessLaunchOptions())
import { createRequire } from 'node:module';
import { fileURLToPath } from 'node:url';

/**
 * Launch options for Playwright's headless shell. On a Mac it starts through no-windowserver.sh: macOS's WindowServer
 * loses ports for good to a headless browser that reaches it, and when they run out, macOS logs the user out (DEV-2349).
 * @param {string[]} [args] extra browser flags
 */
export function headlessLaunchOptions(args = []) {
    if (process.platform !== 'darwin') return { args };
    // Playwright's public executablePath() names the full Chromium, not the headless shell it starts.
    const { registry } = createRequire(import.meta.url)('playwright-core/lib/coreBundle');
    return {
        args,
        executablePath: fileURLToPath(new URL('no-windowserver.sh', import.meta.url)),
        env: {
            ...process.env,
            HEADLESS_SHELL: registry.registry
                .findExecutable('chromium-headless-shell')
                .executablePathOrDie('javascript'),
        },
    };
}
