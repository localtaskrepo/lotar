// Types of what the TypeScript smoke helpers import from headless-browser.mjs (DEV-2349).
import type { LaunchOptions } from '@playwright/test';

/** Launch options for Playwright's headless shell, on a Mac without access to WindowServer. */
export function headlessLaunchOptions(args?: string[]): LaunchOptions;
