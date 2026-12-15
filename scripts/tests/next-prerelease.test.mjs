import assert from 'node:assert/strict';
import test from 'node:test';
import { cargoVersion, planNext } from '../../.github/scripts/next-prerelease.mjs';

const commit = (sha, version = '0.17.0', tagged = false) => ({ sha, version, tagged });
const plan = (overrides) =>
    planNext({
        version: '0.17.0',
        commits: [],
        green: new Set(),
        tags: [],
        releaseRuns: () => true,
        tagCommit: (tag) => `sha-of-${tag}`,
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
    assert.deepEqual(result, { retry: null, target: 'c2', tag: 'v0.17.0-next.11' });
});

test('never tags a green commit that carries an older version', () => {
    // The review's case: 0.17.0 at HEAD (not green yet), 0.16.19 at the last green commit.
    const result = plan({
        commits: [commit('bump'), commit('old', '0.16.19')],
        green: new Set(['old']),
        tags: ['v0.16.19'],
    });
    assert.deepEqual(result, { retry: null, target: null, tag: null });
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
        releaseRuns: (sha) => sha !== 'sha-of-v0.17.0-next.2',
    });
    assert.deepEqual(result, { retry: 'v0.17.0-next.2', target: null, tag: null });
});

test('a started Release run is not dispatched again', () => {
    const result = plan({ tags: ['v0.17.0-next.1'] });
    assert.equal(result.retry, null);
});
