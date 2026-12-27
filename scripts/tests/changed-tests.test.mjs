// `npm run test:changed` picks the existing specs a change breaks (DEV-1440): the five merges that stopped on CI
// (DEV-1357, DEV-1362, DEV-1363 twice, DEV-1364), each with the files its branch changed, on today's tree.
import assert from 'node:assert/strict';
import test from 'node:test';
import { parseDiff, repoReader, selectTests, wholeFile } from '../changed-tests.mjs';

const reader = repoReader();
const select = (...files) =>
    selectTests(
        files.map((file) => wholeFile(file, reader)),
        reader,
    );
const PERF_BUDGETS = 'smoke/tests/perf.budgets.smoke.spec.ts';

test('DEV-1363: the task store change picks the specs that watch task list requests', () => {
    const { smoke } = select('view/composables/useTaskStore.ts', 'view/pages/TasksList.vue');
    assert.ok(smoke.has('smoke/tests/ui.filter-autocomplete.smoke.spec.ts'));
    assert.ok(smoke.has('smoke/tests/ui.live-update-requests.smoke.spec.ts'));
    assert.ok(smoke.has(PERF_BUDGETS));
    const all = reader.list('smoke/tests').filter((file) => file.endsWith('.smoke.spec.ts'));
    assert.ok(smoke.size * 4 < all.length, `${smoke.size} of ${all.length} smoke specs is not a targeted run`);
});

test('DEV-1364: an Insights page and route change picks the spec that opens Insights', () => {
    const { smoke, unmapped } = select('view/pages/ProjectInsights.vue', 'crates/lotar-lib/src/routes/insights.rs');
    assert.ok(smoke.has('smoke/tests/ui.advanced.smoke.spec.ts'));
    assert.ok(smoke.has('smoke/tests/ui.insights.smoke.spec.ts'));
    assert.ok(smoke.has(PERF_BUDGETS));
    assert.deepEqual(unmapped, []);
});

test('DEV-1362: a composable change picks the unit specs that import it through components', () => {
    const { unit, smoke } = select('view/composables/useTaskStore.ts');
    assert.ok(unit.has('view/__tests__/TaskTable.spec.ts'));
    assert.ok(unit.has('view/__tests__/Calendar.spec.ts'));
    assert.ok(smoke.has(PERF_BUDGETS));
});

test('a page a feature adds picks the specs that open its route', () => {
    const { smoke } = select('view/features/agents/AgentJobDetail.vue');
    assert.ok(smoke.has('smoke/tests/ui.lazy-routes.smoke.spec.ts'));
    assert.ok(smoke.has('smoke/tests/ui.agent-jobs.smoke.spec.ts'));
});

test('DEV-1215: a class or test id gone from the UI picks the specs that look for it', () => {
    const file = 'view/components/task-panel/TaskPanelTimelineTab.vue';
    const spec = 'smoke/tests/ui.task-timeline.smoke.spec.ts';
    const pickFor = (specText, text) => {
        const old = { ...reader, read: (name) => (name === spec ? specText : reader.read(name)) };
        return selectTests([{ path: file, lines: new Set([1]), text: [text] }], old).smoke.has(spec);
    };
    assert.ok(pickFor("page.locator('.gone__item--job .actor')", `:class="{ 'gone__item--job': job }"`));
    assert.ok(pickFor("page.getByTestId('gone-run')", '<div data-testid="gone-run">'));
    assert.ok(!pickFor("page.locator('.gone__item--jobs')", `:class="{ 'gone__item--job': job }"`));
    assert.ok(!pickFor("page.locator('.timeline__item')", '<li class="timeline__item">'), 'still in the UI');
});

test('DEV-2024: a changed worker or stream picks the specs that wait for networkidle', () => {
    const waits = 'smoke/tests/ui.single-project-back.smoke.spec.ts';
    const file = 'view/composables/sharedEventSource.ts';
    const pick = (text) => selectTests([{ path: file, lines: new Set([1]), text: [text] }], reader).smoke;
    assert.ok(pick('const worker = new SharedWorker(url)').has(waits));
    assert.ok(!pick('const kinds = new Set()').has(waits));
});

test('DEV-1357: the fake ACP agent and the session code pick the agent jobs page spec', () => {
    for (const file of [
        'smoke/helpers/acp-agent.mjs',
        'crates/lotar-agent/src/services/agent_job_service/session.rs',
    ]) {
        const { smoke, unmapped } = select(file);
        assert.ok(smoke.has('smoke/tests/ui.agent-jobs.smoke.spec.ts'), file);
        assert.deepEqual(unmapped, []);
    }
});

test('a helper change picks the specs that use the export it changed', () => {
    const file = 'smoke/helpers/agent-fixtures.ts';
    const line = (reader.read(file) ?? '')
        .split('\n')
        .findIndex((text) => text.startsWith('export const ACP_AGENT_SCRIPT'));
    assert.ok(line >= 0);
    const { smoke } = selectTests([{ path: file, lines: new Set([line + 1]), text: [] }], reader);
    assert.deepEqual([...smoke.keys()], ['smoke/tests/ui.agent-jobs.smoke.spec.ts']);
});

test('DEV-1815: a changed docs page picks the spec that checks the links between the docs', () => {
    const { unit, smoke, unmapped } = select('docs/help/agent.md', '.github/copilot-instructions.md', 'AGENTS.md');
    assert.deepEqual([...unit.keys()], ['view/__tests__/docLinks.spec.ts']);
    assert.equal(smoke.size, 0);
    assert.deepEqual(unmapped, []);
});

test('a file no spec reaches is listed as unmapped', () => {
    const { unit, smoke, unmapped } = select('crates/lotar-core/src/api_types.rs');
    assert.equal(unit.size + smoke.size, 0);
    assert.deepEqual(unmapped, ['crates/lotar-core/src/api_types.rs']);
});

test('a test-only UI change does not pick perf.budgets', () => {
    const { unit, smoke } = select('view/__tests__/TaskTable.spec.ts');
    assert.deepEqual([...unit.keys()], ['view/__tests__/TaskTable.spec.ts']);
    assert.equal(smoke.size, 0);
});

test('parseDiff keeps the new file line numbers and the changed text', () => {
    const changes = parseDiff(
        [
            'diff --git a/view/a.ts b/view/a.ts',
            '--- a/view/a.ts',
            '+++ b/view/a.ts',
            '@@ -3,0 +4,2 @@ head',
            '+one',
            '+two',
            '@@ -9 +10,0 @@',
            '-gone',
            'diff --git a/view/b.ts b/view/b.ts',
            'deleted file mode 100644',
            '--- a/view/b.ts',
            '+++ /dev/null',
            '@@ -1 +0,0 @@',
            '-only',
        ].join('\n'),
    );
    assert.deepEqual(
        changes.map(({ path, lines, text }) => ({ path, lines: [...lines], text })),
        [
            { path: 'view/a.ts', lines: [4, 5, 10], text: ['one', 'two', 'gone'] },
            { path: 'view/b.ts', lines: [1], text: ['only'] },
        ],
    );
});
