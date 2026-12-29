import assert from 'node:assert/strict';
import { execFileSync, spawnSync } from 'node:child_process';
import { mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import path from 'node:path';
import test from 'node:test';
import { fileURLToPath } from 'node:url';
import { cargoVersion, gotNoRunner, holdReason, planNext } from '../../.github/scripts/next-prerelease.mjs';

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
    assert.deepEqual(result, { held: null, retry: null, rerun: null, target: 'c2', tag: 'v0.17.0-next.11' });
});

test('never tags a green commit that carries an older version', () => {
    // The review's case: 0.17.0 at HEAD (not green yet), 0.16.19 at the last green commit.
    const result = plan({
        commits: [commit('bump'), commit('old', '0.16.19')],
        green: new Set(['old']),
        tags: ['v0.16.19'],
    });
    assert.deepEqual(result, { held: null, retry: null, rerun: null, target: null, tag: null });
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
    assert.deepEqual(result, { held: null, retry: 'v0.17.0-next.2', rerun: null, target: null, tag: null });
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
        assert.deepEqual(
            result,
            { held: null, retry: null, rerun: null, target: null, tag: null },
            JSON.stringify(run),
        );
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

const newerCommit = {
    commits: [commit('c2'), commit('c1', '0.17.0', true)],
    green: new Set(['c2', 'c1']),
    tags: ['v0.17.0-next.1'],
};

test('a new tag replaces a last one that failed otherwise, spent its attempts, was stopped or never started (DEV-1561)', () => {
    for (const run of [
        releaseRun(),
        releaseRun({ conclusion: 'failure', attempt: 1 }),
        releaseRun({ conclusion: 'failure', attempt: 3, noRunner: true }),
        // Someone stopped it while a job waited for a runner.
        releaseRun({ conclusion: 'cancelled', noRunner: true }),
        // Never started.
        undefined,
    ]) {
        const result = plan({ ...newerCommit, releaseRun: () => run });
        assert.deepEqual(
            result,
            { held: null, retry: null, rerun: null, target: 'c2', tag: 'v0.17.0-next.2' },
            JSON.stringify(run),
        );
    }
});

test('a build GitHub gave no runner is retried before a newer commit gets a tag (DEV-1641)', () => {
    for (const attempt of [1, 2]) {
        const run = releaseRun({ conclusion: 'failure', attempt, noRunner: true });
        assert.deepEqual(plan({ ...newerCommit, releaseRun: () => run }), {
            held: null,
            retry: null,
            rerun: { tag: 'v0.17.0-next.1', id: 7, attempt: attempt + 1 },
            target: null,
            tag: null,
        });
    }
});

test('no newer tag while the newest one is still building (DEV-1641)', () => {
    for (const status of ['queued', 'in_progress']) {
        const run = releaseRun({ status, conclusion: '', attempt: 2 });
        assert.deepEqual(plan({ ...newerCommit, releaseRun: () => run }), {
            held: null,
            retry: null,
            rerun: null,
            target: null,
            tag: null,
        });
    }
});

// GitHub refuses the workflow token a tag on a commit whose workflow files differ from main's (DEV-2247).
const workflowsChanged = {
    commits: [
        { ...commit('tip'), workflows: 'new' },
        { ...commit('c3'), workflows: 'old' },
        { ...commit('c2'), workflows: 'new' },
        { ...commit('c1', '0.17.0', true), workflows: 'old' },
    ],
    green: new Set(['c3', 'c2', 'c1']),
    tags: ['v0.17.0-next.1'],
};

test("a green commit with other workflow files than main's tip gets no tag, nor does an older one (DEV-2247)", () => {
    const none = { held: 'c3', retry: null, rerun: null, target: null, tag: null };
    assert.deepEqual(plan(workflowsChanged), none);
    // The newest next tag is retried as without a new commit.
    assert.deepEqual(plan({ ...workflowsChanged, releaseRun: () => undefined }), { ...none, retry: 'v0.17.0-next.1' });
    assert.deepEqual(plan({ ...workflowsChanged, releaseRun: () => releaseRun({ conclusion: 'failure' }) }), {
        ...none,
        rerun: { tag: 'v0.17.0-next.1', id: 7, attempt: 2 },
    });
});

test("a green commit with main's workflow files is tagged, also behind the tip (DEV-2247)", () => {
    const result = plan({ ...workflowsChanged, green: new Set(['c2', 'c1']) });
    assert.deepEqual(result, { held: null, retry: null, rerun: null, target: 'c2', tag: 'v0.17.0-next.2' });
});

test('gotNoRunner tells a missing runner from a failed job', () => {
    const job = (conclusion, runner_id = 5) => ({ conclusion, runner_id });
    assert.equal(gotNoRunner([job('success'), job('cancelled', 0), job('skipped', null)]), true);
    // fail-fast stops the waiting matrix job when the other one fails.
    assert.equal(gotNoRunner([job('failure'), job('cancelled', 0)]), false);
    assert.equal(gotNoRunner([job('timed_out'), job('cancelled', 0)]), false);
    assert.equal(gotNoRunner([job('cancelled'), job('skipped', null)]), false);
    assert.equal(gotNoRunner([job('success')]), false);
});

test('a new tag waits for the last build, its retry and the hour (DEV-1763)', () => {
    const now = Date.parse('2026-12-24T12:00:00Z');
    const hold = (overrides) =>
        holdReason(
            releaseRun({ createdAt: '2026-12-24T10:00:00Z', updatedAt: '2026-12-24T11:55:00Z', ...overrides }),
            now,
        );
    assert.equal(holdReason(undefined, now), null);
    assert.equal(hold({}), null);
    assert.match(hold({ createdAt: '2026-12-24T11:01:00Z' }), /less than an hour/);
    for (const status of ['queued', 'in_progress']) assert.match(hold({ status, conclusion: '' }), /still builds/);
    // retry-next acts on a failed run first; the wait ends if it doesn't.
    assert.match(hold({ conclusion: 'failure', attempt: 2 }), /due a retry/);
    assert.equal(hold({ conclusion: 'failure', updatedAt: '2026-12-24T11:49:00Z' }), null);
    // No retry follows, so the failed or stopped build holds nothing back.
    assert.equal(hold({ conclusion: 'failure', attempt: 3, createdAt: '2026-12-24T11:30:00Z' }), null);
    assert.equal(hold({ conclusion: 'cancelled', createdAt: '2026-12-24T11:30:00Z' }), null);
});

// Runs the script in a scratch clone: v0.17.0-next.1 on the first commit, a
// green commit after it. A stub `gh` answers from `state` and logs its calls. A
// preload sends the script's `gh` calls to it: Windows starts no script by name.
// state.newer: main has one more commit, not green yet: 'empty', or 'workflows'
// when it changes a workflow file. state.moved: it lands after the checkout.
function runScript(state, env = {}, args = []) {
    const dir = mkdtempSync(path.join(tmpdir(), 'lotar-next-'));
    try {
        const git = (...args) =>
            execFileSync('git', ['-c', 'user.name=t', '-c', 'user.email=t@example.com', ...args], {
                cwd: dir,
                encoding: 'utf8',
            }).trim();
        git('init', '-q', '-b', 'main');
        writeFileSync(path.join(dir, 'Cargo.toml'), 'version = "0.17.0"\n');
        git('add', 'Cargo.toml');
        git('-c', 'commit.gpgsign=false', 'commit', '-q', '-m', 'one');
        git('update-ref', 'refs/tags/v0.17.0-next.1', 'HEAD');
        git('-c', 'commit.gpgsign=false', 'commit', '-q', '--allow-empty', '-m', 'two');
        const head = git('rev-parse', 'HEAD');
        if (state.newer) {
            if (state.newer === 'workflows') {
                mkdirSync(path.join(dir, '.github/workflows'), { recursive: true });
                writeFileSync(path.join(dir, '.github/workflows/ci.yml'), 'name: CI\n');
                git('add', '.github');
            }
            git('-c', 'commit.gpgsign=false', 'commit', '-q', '--allow-empty', '-m', 'three');
        }
        if (state.moved) {
            git('remote', 'add', 'origin', dir);
            git('checkout', '-q', '--detach', head);
        }
        writeFileSync(path.join(dir, 'state.json'), JSON.stringify({ polls: ['completed'], ...state, head }));
        writeFileSync(
            path.join(dir, 'gh.cjs'),
            `const fs = require('node:fs');
const args = process.argv.slice(2);
const state = JSON.parse(fs.readFileSync('state.json', 'utf8'));
const line = args.join(' ');
fs.appendFileSync('calls.log', line + '\\n');
if (line.includes('ci.yml')) console.log(state.head);
else if (line.startsWith('run list') && state.lists) {
    const list = state.lists.shift();
    fs.writeFileSync('state.json', JSON.stringify(state));
    if (!list) process.exit(1);
    console.log(JSON.stringify(list));
} else if (line.startsWith('run list')) console.log(JSON.stringify([state.run]));
else if (line.includes('/jobs')) console.log(JSON.stringify(state.jobs));
else if (line.startsWith('api repos/o/r/actions/runs/')) {
    console.log(state.polls.length > 1 ? state.polls.shift() : state.polls[0]);
    fs.writeFileSync('state.json', JSON.stringify(state));
} else if (line.startsWith('run rerun') && state.refuse) process.exit(1);
else if (line.includes('git/refs') && state.refuseTag) {
    console.error('gh: Resource not accessible by integration (HTTP 403)');
    process.exit(1);
}
`,
        );
        writeFileSync(
            path.join(dir, 'preload.cjs'),
            `const childProcess = require('node:child_process');
const { execFileSync } = childProcess;
childProcess.execFileSync = (command, args, options) =>
    command === 'gh'
        ? execFileSync(process.execPath, [require.resolve('./gh.cjs'), ...args], options)
        : execFileSync(command, args, options);
require('node:module').syncBuiltinESMExports();
`,
        );
        const result = spawnSync(
            process.execPath,
            [
                '--require',
                path.join(dir, 'preload.cjs'),
                fileURLToPath(new URL('../../.github/scripts/next-prerelease.mjs', import.meta.url)),
                ...args,
            ],
            {
                cwd: dir,
                encoding: 'utf8',
                env: {
                    ...process.env,
                    GITHUB_REPOSITORY: 'o/r',
                    GITHUB_STEP_SUMMARY: '',
                    AFTER_RUN: '',
                    POLL_SECONDS: '0',
                    ...env,
                },
            },
        );
        const calls = readFileSync(path.join(dir, 'calls.log'), 'utf8').trim().split('\n');
        return {
            ...result,
            calls,
            writes: calls.filter((call) => /^run rerun|^workflow run|git\/refs/.test(call)),
            head,
        };
    } finally {
        rmSync(dir, { recursive: true, force: true });
    }
}

const failedRun = {
    databaseId: 7,
    headBranch: 'v0.17.0-next.1',
    status: 'completed',
    conclusion: 'failure',
    attempt: 1,
};
const noRunnerJobs = [
    { conclusion: 'success', runner_id: 5 },
    { conclusion: 'cancelled', runner_id: 0 },
];
const newTag = (head) => [
    `api repos/o/r/git/refs -f ref=refs/tags/v0.17.0-next.2 -f sha=${head}`,
    'workflow run release.yml --repo o/r --ref v0.17.0-next.2',
];

test('the script waits for the Release run that started it, then reruns it', () => {
    const result = runScript(
        { run: failedRun, jobs: noRunnerJobs, polls: ['in_progress', 'in_progress', 'completed'] },
        { AFTER_RUN: '7' },
    );
    assert.equal(result.status, 0, result.stderr);
    const polls = result.calls.filter((call) => call === 'api repos/o/r/actions/runs/7 --jq .status');
    assert.equal(polls.length, 3);
    assert.deepEqual(result.writes, ['run rerun 7 --repo o/r --failed']);
});

test('the script tags the newer commit when the failed run had its runners', () => {
    const result = runScript({ run: failedRun, jobs: [{ conclusion: 'failure', runner_id: 5 }] });
    assert.equal(result.status, 0, result.stderr);
    assert.deepEqual(result.writes, newTag(result.head));
});

test('a rerun GitHub refuses does not hold the newer commit back', () => {
    const result = runScript({ run: failedRun, jobs: noRunnerJobs, refuse: true });
    assert.equal(result.status, 0, result.stderr);
    assert.match(result.stdout, /::warning::/);
    assert.deepEqual(result.writes, ['run rerun 7 --repo o/r --failed', ...newTag(result.head)]);
});

const goodRun = { ...failedRun, conclusion: 'success' };
const waits = (head) => new RegExp(`^::notice::.*${head}.*waits for a green commit with main's workflow files`, 'm');

test("the script ends green with a notice when main's workflow files changed after the green commit (DEV-2247)", () => {
    const result = runScript({ run: goodRun, newer: 'workflows' });
    assert.equal(result.status, 0, result.stderr);
    assert.match(result.stdout, waits(result.head));
    assert.deepEqual(result.writes, []);
});

test("the script tags a green commit behind the tip that has main's workflow files (DEV-2247)", () => {
    const result = runScript({ run: goodRun, newer: 'empty' });
    assert.equal(result.status, 0, result.stderr);
    assert.doesNotMatch(result.stdout, /::notice::/);
    assert.deepEqual(result.writes, newTag(result.head));
});

test('a refused tag ends green when main got other workflow files after the checkout (DEV-2247)', () => {
    const result = runScript({ run: goodRun, newer: 'workflows', moved: true, refuseTag: true });
    assert.equal(result.status, 0, result.stderr);
    assert.match(result.stdout, waits(result.head));
    assert.deepEqual(result.writes, newTag(result.head).slice(0, 1));
});

test('any other refused tag fails the run with its error (DEV-2247)', () => {
    // Main moved without a workflow change, and main can't be fetched.
    for (const state of [{ newer: 'empty', moved: true }, {}]) {
        const result = runScript({ run: goodRun, refuseTag: true, ...state });
        assert.equal(result.status, 1);
        assert.match(result.stderr, /Error: Command failed: .*git\/refs[^]*HTTP 403/);
        assert.doesNotMatch(result.stdout, /::notice::/);
        assert.deepEqual(result.writes, newTag(result.head).slice(0, 1));
    }
});

test('--wait polls until the last next build is done, past stable runs and a failed call, and tags nothing (DEV-1763)', () => {
    const old = '2026-01-01T00:00:00Z';
    const building = { ...failedRun, status: 'in_progress', conclusion: '', createdAt: old, updatedAt: old };
    const stable = { ...building, headBranch: 'v0.16.19' };
    const done = { ...building, status: 'completed', conclusion: 'success' };
    const result = runScript({ lists: [[stable, building], null, [stable, building], [stable, done]] }, {}, ['--wait']);
    assert.equal(result.status, 0, result.stderr);
    assert.match(result.stdout, /Waiting: v0\.17\.0-next\.1 still builds/);
    assert.equal(result.calls.length, 4);
    assert.deepEqual(result.writes, []);
});
