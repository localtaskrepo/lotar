import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { configDefaults, defineConfig } from 'vitest/config';
import { checkCoresSetting } from '../scripts/check-lock.mjs';

const __filename = fileURLToPath(import.meta.url);
const __dirname = path.dirname(__filename);

// The repository's share of the machine's check lock (`agent.merge.check_cores`, DEV-1223): a full run takes that many
// cores of it (scripts/check-lock.mjs), so its parallel files use as many workers. No setting: Vitest's default.
function shareOfCheckLock() {
    const cores = checkCoresSetting();
    return cores === undefined ? {} : { maxWorkers: cores };
}

// Specs that measure wall-clock time (DEV-785): each failed in a full run under
// load and passed alone. They run in the `wall-clock` project after every other
// file finished, one file at a time.
// A spec that flakes under load joins this list instead of getting its own ticket
// (AGENTS.md). DEV-1088 moved the browser specs that only flaked under load out
// again: their causes are fixed, or they run in `load-sensitive`.
const WALL_CLOCK_SPECS = [
    'tests/api.automation.smoke.spec.ts',
    'tests/api.review-policy.smoke.spec.ts',
    'tests/cli.automation.smoke.spec.ts',
    'tests/harness.agent-launcher.smoke.spec.ts',
    // Its agent_run jobs outlived their test and left a workspace behind in a grouped run at load 60 (DEV-1568).
    'tests/mcp.agent-tools.smoke.spec.ts',
    // The perf budget (DEV-1341) times endpoints and pages: alone, after the rest.
    'tests/perf.budgets.smoke.spec.ts',
    // Its keyboard-focus check lost focus in a grouped run and passed alone (DEV-1362).
    'tests/ui.agent-activity.smoke.spec.ts',
    'tests/ui.agent-jobs.smoke.spec.ts',
    // The card stayed on the board 15 s after its job ended in a full CI run and passed alone 5/5 (DEV-1909).
    'tests/ui.board-agent-filter.smoke.spec.ts',
    // It takes a page as loaded after 2 s without a request; a late release event failed it in a grouped run (DEV-1215).
    'tests/ui.live-update-requests.smoke.spec.ts',
    'tests/ui.relationships.smoke.spec.ts',
    // A file change didn't arrive within its 15 s wait in a grouped run at load 60, fseventsd busy (DEV-1568).
    'tests/ui.soft-delete.smoke.spec.ts',
    // A file change arrived after its 15 s wait in a grouped run at load 50, fseventsd busy (DEV-1215).
    'tests/ui.sse-reactivity.smoke.spec.ts',
    // A file change didn't arrive within its 15 s wait in a full run under load, fseventsd busy (DEV-1558).
    'tests/ui.waiting-for-you.smoke.spec.ts',
];

// Slow browser specs that hit their timeouts in full runs under load without a
// cause in the spec (DEV-755, DEV-775, DEV-785, DEV-811). They run three at a
// time after the parallel files, before the wall-clock ones (DEV-1088).
const LOAD_SENSITIVE_SPECS = [
    'tests/ui.config-coverage.smoke.spec.ts',
    'tests/ui.dialogs.smoke.spec.ts',
    'tests/ui.filter-autocomplete.smoke.spec.ts',
    'tests/ui.sort-export.smoke.spec.ts',
    'tests/ui.sprints-responsive.smoke.spec.ts',
    'tests/ui.sync-scope.smoke.spec.ts',
];

export default defineConfig({
    test: {
        root: __dirname,
        globals: true,
        pool: 'threads',
        maxConcurrency: 4,
        testTimeout: 120_000,
        hookTimeout: 120_000,
        // Vitest's default poll budget (1 s) also bounds the FIRST call of the
        // polled function. Under full-parallel load (load average 40+), one
        // Playwright round-trip alone can exceed it, so a poll fails with
        // "function didn't resolve in time" even when the condition already
        // holds. Polls stay condition-based; they only get a realistic budget.
        // Explicit per-poll timeouts still override this.
        expect: { poll: { timeout: 15_000 } },
        globalSetup: ['../scripts/check-lock.mjs', 'helpers/server-guard.ts', '../scripts/vitest-temp-guard.mjs'],
        setupFiles: ['helpers/setup.ts'],
        env: {
            LOTAR_TEST_SILENT: '1',
        },
        reporters: 'default',
        projects: [
            {
                extends: true,
                test: {
                    name: 'parallel',
                    include: ['tests/**/*.smoke.spec.ts'],
                    exclude: [...configDefaults.exclude, ...LOAD_SENSITIVE_SPECS, ...WALL_CLOCK_SPECS],
                    // As many files at once as the share of the check lock a full run takes (DEV-1223).
                    ...shareOfCheckLock(),
                },
            },
            {
                extends: true,
                test: {
                    name: 'load-sensitive',
                    include: LOAD_SENSITIVE_SPECS,
                    maxWorkers: 3,
                    sequence: { groupOrder: 1 },
                },
            },
            {
                extends: true,
                test: {
                    name: 'wall-clock',
                    include: WALL_CLOCK_SPECS,
                    fileParallelism: false,
                    sequence: { groupOrder: 2 },
                },
            },
        ],
    },
});
