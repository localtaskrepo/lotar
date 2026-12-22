import assert from 'node:assert/strict';
import test from 'node:test';
import { cargoVersion, planNext } from '../../.github/scripts/next-prerelease.mjs';

const commit = (sha, version = '0.17.0', tagged = false) => ({ sha, version, tagged });
const releaseRun = (overrides) => ({ id: 7, status: 'completed', conclusion: 'success', attempt: 1, ...overrides });
const plan = (overrides) =>
    planNext({
        version: '0.17.0',
        commits: [],
        green: new Set(),
        tags: [],
        releaseRun: () => releaseRun(),
        ...overrides,
    });

test('cargoVersion reads the package version', () => {
    assert.equal(cargoVersion('[workspace.package]\nversion = "0.17.0"\nedition = "2024"\n'), '0.17.0');
});

test('tags the newest green commit with the next number', () => {
    const result = plan({
        commits: [commit('c3'), commit('c2'), commit('c1', '0.17.0', true)],
        green: new Set(['c2', 'c1']),
        tags: ['v0.16.19', 'v0.17.0-next.9', 'v0.17.0-next.10'],
    });
    assert.deepEqual(result, { retry: null, rerun: null, target: 'c2', tag: 'v0.17.0-next.11' });
});

test('never tags a green commit that carries an older version', () => {
    // The review's case: 0.17.0 at HEAD (not green yet), 0.16.19 at the last green commit.
    const result = plan({
        commits: [commit('bump'), commit('old', '0.16.19')],
        green: new Set(['old']),
        tags: ['v0.16.19'],
    });
    assert.deepEqual(result, { retry: null, rerun: null, target: null, tag: null });
});

test('stops at a tagged commit', () => {
    const result = plan({ commits: [commit('c2'), commit('c1', '0.17.0', true)], green: new Set(['c1']) });
    assert.equal(result.target, null);
});

test('waits while Cargo.toml carries a released version', () => {
    const result = plan({ tags: ['v0.17.0', 'v0.17.0-next.4'] });
    assert.match(result.waiting, /v0\.17\.0 is released already/);
    assert.equal(result.target, undefined);
});

test('dispatches the newest next tag again when its Release run never started', () => {
    const result = plan({
        commits: [commit('c2'), commit('c1', '0.17.0', true)],
        tags: ['v0.17.0-next.1', 'v0.17.0-next.2'],
        releaseRun: (tag) => (tag === 'v0.17.0-next.2' ? undefined : releaseRun()),
    });
    assert.deepEqual(result, { retry: 'v0.17.0-next.2', rerun: null, target: null, tag: null });
});

test('a running or successful Release run is neither dispatched nor rerun', () => {
    for (const run of [
        releaseRun(),
        releaseRun({ status: 'queued', conclusion: '' }),
        releaseRun({ status: 'in_progress', conclusion: '' }),
        releaseRun({ status: 'in_progress', conclusion: '', attempt: 2 }),
        // Someone stopped it: not a failure.
        releaseRun({ conclusion: 'cancelled' }),
    ]) {
        const result = plan({ tags: ['v0.17.0-next.1'], releaseRun: () => run });
        assert.deepEqual(result, { retry: null, rerun: null, target: null, tag: null }, JSON.stringify(run));
    }
});

test("reruns the newest next tag's failed Release run, at most twice (DEV-1555)", () => {
    const rerun = (overrides) =>
        plan({ tags: ['v0.17.0-next.1'], releaseRun: () => releaseRun({ conclusion: 'failure', ...overrides }) }).rerun;
    assert.deepEqual(rerun({ attempt: 1 }), { tag: 'v0.17.0-next.1', id: 7, attempt: 2 });
    assert.deepEqual(rerun({ attempt: 2 }), { tag: 'v0.17.0-next.1', id: 7, attempt: 3 });
    assert.deepEqual(rerun({ conclusion: 'timed_out' }), { tag: 'v0.17.0-next.1', id: 7, attempt: 2 });
    assert.equal(rerun({ attempt: 3 }), null);
});

test('leaves the failed Release run of an older next tag alone', () => {
    const result = plan({
        tags: ['v0.17.0-next.9', 'v0.17.0-next.10'],
        releaseRun: (tag) => releaseRun(tag === 'v0.17.0-next.9' ? { conclusion: 'failure' } : {}),
    });
    assert.equal(result.rerun, null);
});

test('a new tag replaces the last one: its Release run is neither rerun nor dispatched (DEV-1561)', () => {
    for (const run of [
        releaseRun({ conclusion: 'failure', attempt: 1 }),
        releaseRun({ conclusion: 'failure', attempt: 3 }),
        // Never started.
        undefined,
    ]) {
        const result = plan({
            commits: [commit('c2'), commit('c1', '0.17.0', true)],
            green: new Set(['c2', 'c1']),
            tags: ['v0.17.0-next.1'],
            releaseRun: () => run,
        });
        assert.deepEqual(
            result,
            { retry: null, rerun: null, target: 'c2', tag: 'v0.17.0-next.2' },
            JSON.stringify(run),
        );
    }
});
