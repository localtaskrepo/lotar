// The machine's check lock (DEV-784): full runs never overlap, waiters take it in the order they started waiting
// (DEV-1053), runs whose shares of the cores fit run side by side (DEV-1078), a run under it doesn't wait again,
// filtered Vitest runs don't take it, a holder past the lock's limits is ended (DEV-1161), lotar's own runs take the
// share its config sets (DEV-1223).
import assert from 'node:assert/strict';
import { execFileSync, spawn } from 'node:child_process';
import fs from 'node:fs';
import { createConnection, createServer } from 'node:net';
import os from 'node:os';
import path from 'node:path';
import test from 'node:test';
import { setTimeout as sleep } from 'node:timers/promises';
import {
    acquireCheckLock,
    CHECK_LOCK_BUDGET,
    CHECK_LOCK_ENDED,
    CHECK_LOCK_HELD_ENV,
    checkCoresSetting,
    inLine,
    REPO_CONFIG,
    isFilteredRun,
    readLimit,
    xcodeProducts,
} from '../check-lock.mjs';

/** A queue folder of the test's own, removed after it. */
function queueDir(t) {
    const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'check-lock-queue-'));
    t.after(() => fs.rmSync(dir, { recursive: true, force: true }));
    return dir;
}

function isFree(port) {
    return new Promise((resolve) => {
        const server = createServer();
        server.once('error', () => resolve(false));
        server.listen({ port, host: '127.0.0.1', exclusive: true }, () => server.close(() => resolve(true)));
    });
}

/**
 * A lock port with the machine's budget of free core ports after it: a block picked at random below the ephemeral
 * range (lotar's Rust tests pick theirs from 20000 up), so other test files and the OS's outgoing ports take others.
 */
async function freePort() {
    const size = CHECK_LOCK_BUDGET + 1;
    for (let tries = 0; tries < 100; tries += 1) {
        const port = 10_000 + Math.floor(Math.random() * Math.floor(10_000 / size)) * size;
        const ports = Array.from({ length: size }, (_, index) => port + index);
        if ((await Promise.all(ports.map(isFree))).every(Boolean)) return port;
    }
    throw new Error('no free block of ports');
}

test('two runs never hold the lock at once, and the waiting one names the holder', async (t) => {
    const port = await freePort();
    const queue = queueDir(t);
    const logs = [];
    const spans = [];
    const run = async (label) => {
        const env = {};
        const release = await acquireCheckLock({
            label,
            port,
            queueDir: queue,
            env,
            log: (line) => logs.push(line),
            retryMs: 50,
        });
        assert.equal(env[CHECK_LOCK_HELD_ENV], '1', 'the run tells its processes it holds the lock');
        const start = Date.now();
        await sleep(300);
        spans.push([start, Date.now()]);
        await release();
    };
    await Promise.all([run('first run'), run('second run'), run('third run')]);
    spans.sort((a, b) => a[0] - b[0]);
    for (let i = 1; i < spans.length; i += 1) {
        assert.ok(spans[i - 1][1] <= spans[i][0], `runs overlapped: ${JSON.stringify(spans)}`);
    }
    const waits = logs.filter((line) => line.startsWith('Waiting for the machine'));
    assert.ok(waits.length > 0, 'a run waited');
    assert.ok(
        waits.every((line) =>
            /held by (first|second|third) run in .+ \(pid \d+\), since \d\d:\d\d UTC; (next|2nd|3rd) in line$/.test(
                line,
            ),
        ),
        waits.join('\n'),
    );
    assert.ok(
        logs.some((line) => line.startsWith('Took the check lock after')),
        logs.join('\n'),
    );
    assert.equal(fs.existsSync(queue), false, 'the runs left the queue and removed its folder');
});

test('three waiters take the lock in the order they started waiting', async (t) => {
    const port = await freePort();
    const queue = queueDir(t);
    const options = { port, queueDir: queue, retryMs: 20 };
    const release = await acquireCheckLock({ ...options, label: 'holder', env: {}, log: () => {} });
    const order = [];
    const logs = [];
    const waiters = [];
    for (const label of ['first', 'second', 'third']) {
        let queued;
        const inQueue = new Promise((resolve) => {
            queued = resolve;
        });
        const log = (line) => {
            logs.push(`${label}: ${line}`);
            if (line.startsWith('Waiting for')) queued();
        };
        waiters.push(
            acquireCheckLock({ ...options, label, env: {}, log }).then(async (free) => {
                order.push(label);
                // Longer than a few retries, so the one behind sees its place change.
                await sleep(200);
                await free();
            }),
        );
        // The next one starts waiting once this one is in line.
        await inQueue;
    }
    await release();
    await Promise.all(waiters);
    assert.deepEqual(order, ['first', 'second', 'third']);
    assert.ok(
        logs.some((line) => /^third: Waiting for .*; 3rd in line$/.test(line)),
        logs.join('\n'),
    );
    assert.ok(logs.includes("third: Now next in line for the machine's check lock"), logs.join('\n'));
});

test('two small runs run side by side, and the whole budget waits for them', async (t) => {
    const port = await freePort();
    const queue = queueDir(t);
    const options = { port, budget: 4, queueDir: queue, retryMs: 20 };
    const logs = [];
    const log = (line) => logs.push(line);
    const one = await acquireCheckLock({ ...options, label: 'small one', cores: 2, env: {}, log });
    const two = await acquireCheckLock({ ...options, label: 'small two', cores: 2, env: {}, log });
    assert.deepEqual(logs, [], 'neither run waited');
    assert.equal(await isFree(port), true, 'runs with a share leave the base port free');
    const whole = acquireCheckLock({ ...options, label: 'whole', env: {}, log });
    await sleep(200);
    assert.match(
        logs[0] ?? '',
        /^Waiting for the machine's check lock \(port \d+\), held by small one in .* and small two in /,
    );
    assert.match(logs[0] ?? '', /, with 2 of 4 cores and small two/);
    await one();
    await two();
    const free = await whole;
    assert.equal(await isFree(port), false, 'a run with the whole budget holds the base port');
    await free();
});

test('a large run that waits goes before the smaller runs behind it', async (t) => {
    const port = await freePort();
    const queue = queueDir(t);
    const options = { port, budget: 4, queueDir: queue, retryMs: 20 };
    const holder = await acquireCheckLock({ ...options, label: 'small holder', cores: 2, env: {}, log: () => {} });
    const order = [];
    const logs = [];
    const runs = [];
    for (const [label, cores] of [
        ['large', 4],
        ['small', 1],
    ]) {
        let queued;
        const inQueue = new Promise((resolve) => {
            queued = resolve;
        });
        const log = (line) => {
            logs.push(`${label}: ${line}`);
            if (line.startsWith('Waiting for')) queued();
        };
        runs.push(
            acquireCheckLock({ ...options, label, cores, env: {}, log }).then(async (free) => {
                order.push(label);
                await sleep(100);
                await free();
            }),
        );
        await inQueue;
    }
    // The small run's core is free all along: it waits only for the large run ahead of it.
    await sleep(300);
    assert.deepEqual(order, [], 'nobody passed the large run');
    assert.ok(
        logs.some((line) =>
            /^small: Waiting for 1 of the 4 cores .* held by small holder in .*; 2nd in line$/.test(line),
        ),
        logs.join('\n'),
    );
    await holder();
    await Promise.all(runs);
    assert.deepEqual(order, ['large', 'small']);
});

test('a stale entry does not hold up the line', async (t) => {
    const port = await freePort();
    const queue = queueDir(t);
    const stale = path.join(queue, '000000000000001-0000000001-0000');
    fs.writeFileSync(stale, 'a run that ended');
    const old = new Date(Date.now() - 120_000);
    fs.utimesSync(stale, old, old);
    const logs = [];
    const release = await acquireCheckLock({
        label: 'me',
        port,
        queueDir: queue,
        env: {},
        log: (line) => logs.push(line),
    });
    await release();
    assert.deepEqual(logs, [], 'the run did not wait');
    assert.equal(fs.existsSync(stale), false, 'the stale entry is gone');
});

test('places read as ordinals', () => {
    assert.deepEqual([1, 2, 3, 4, 11, 12, 13, 21, 22, 23, 111].map(inLine), [
        'next',
        '2nd',
        '3rd',
        '4th',
        '11th',
        '12th',
        '13th',
        '21st',
        '22nd',
        '23rd',
        '111th',
    ]);
});

// lotar's queue worker connects and drops the stream without reading (DEV-1076); the holder's answer then meets a
// reset, which killed the whole npm test or smoke run holding the lock (DEV-1130).
test('a probe that resets its connection leaves the holder running', async (t) => {
    const port = await freePort();
    const release = await acquireCheckLock({ label: 'holder', port, queueDir: queueDir(t), env: {}, log: () => {} });
    try {
        await new Promise((resolve, reject) => {
            const probe = createConnection({ port, host: '127.0.0.1' }, () => {
                probe.resetAndDestroy();
                resolve();
            });
            probe.once('error', reject);
        });
        await sleep(100);
        const logs = [];
        await assert.rejects(
            acquireCheckLock({
                label: 'waiter',
                port,
                queueDir: queueDir(t),
                env: {},
                log: (line) => logs.push(line),
                maxWaitMs: 0,
            }),
            /stayed held/,
        );
        assert.match(logs[0] ?? '', /held by holder in /);
    } finally {
        await release();
    }
});

test('a run under a holder does not wait for the lock again', async (t) => {
    const port = await freePort();
    const release = await acquireCheckLock({ label: 'outer', port, queueDir: queueDir(t), env: {}, log: () => {} });
    try {
        const logs = [];
        const inner = await acquireCheckLock({
            label: 'inner',
            port,
            env: { [CHECK_LOCK_HELD_ENV]: '1' },
            log: (line) => logs.push(line),
            maxWaitMs: 0,
        });
        await inner();
        assert.deepEqual(logs, []);
    } finally {
        await release();
    }
});

test('a run that waits too long fails naming the holder, and leaves the line', async (t) => {
    const port = await freePort();
    const queue = queueDir(t);
    const release = await acquireCheckLock({ label: 'the long run', port, queueDir: queue, env: {}, log: () => {} });
    try {
        await assert.rejects(
            acquireCheckLock({
                label: 'waiting',
                port,
                queueDir: queue,
                env: {},
                log: () => {},
                maxWaitMs: 100,
                retryMs: 50,
            }),
            /stayed held .* by the long run in .*lsof -i :\d+/,
        );
        assert.equal(fs.existsSync(queue), false, 'the run left the queue');
    } finally {
        await release();
    }
});

test('a holder that sends no line is another check run', async (t) => {
    const silent = createServer(() => {});
    await new Promise((resolve) => silent.listen({ port: 0, host: '127.0.0.1' }, resolve));
    const { port } = silent.address();
    const logs = [];
    try {
        await assert.rejects(
            acquireCheckLock({
                label: 'waiting',
                port,
                queueDir: queueDir(t),
                env: {},
                log: (line) => logs.push(line),
                maxWaitMs: 0,
            }),
        );
        assert.deepEqual(logs, [
            `Waiting for the machine's check lock (port ${port}), held by another check run; next in line`,
        ]);
    } finally {
        silent.close();
        silent.unref();
    }
});

test('Vitest runs filtered by file or test name count as filtered', () => {
    assert.equal(isFilteredRun({ vitest: {}, config: {} }), false);
    assert.equal(isFilteredRun({ vitest: { filenamePattern: [] }, config: {} }), false);
    assert.equal(isFilteredRun({ vitest: { filenamePattern: ['Board'] }, config: {} }), true);
    assert.equal(isFilteredRun({ vitest: {}, config: { testNamePattern: /moves/ } }), true);
});

/**
 * A fake check in a process of its own: it takes the lock with `limits`, starts `sleep 60` (or the `sleeper` command),
 * writes its pid to `pidFile` and waits. Resolves to its exit code and stderr; `held` resolves once it holds the lock.
 */
function fakeCheck({ port, queue, pidFile, limits, sleeper = ['sleep', '60'] }) {
    const script = `
        import { spawn } from 'node:child_process';
        import fs from 'node:fs';
        import { acquireCheckLock } from ${JSON.stringify(new URL('../check-lock.mjs', import.meta.url).href)};
        await acquireCheckLock({ label: 'the fake check', port: ${port}, queueDir: ${JSON.stringify(queue)}, env: {}, ...${JSON.stringify(limits)} });
        const sleep = spawn(${JSON.stringify(sleeper[0])}, ${JSON.stringify(sleeper.slice(1))}, { stdio: 'ignore' });
        fs.writeFileSync(${JSON.stringify(pidFile)}, String(sleep.pid));
        process.stdout.write('held\\n');
        setInterval(() => {}, 1000);
    `;
    const child = spawn(process.execPath, ['--input-type=module', '-e', script], { stdio: ['ignore', 'pipe', 'pipe'] });
    let stderr = '';
    child.stderr.on('data', (chunk) => {
        stderr += chunk;
    });
    const ended = new Promise((resolve) => child.on('exit', (code) => resolve({ code, stderr })));
    const held = Promise.race([new Promise((resolve) => child.stdout.once('data', resolve)), ended]);
    return { child, held, ended };
}

function alive(pid) {
    try {
        process.kill(pid, 0);
        return true;
    } catch {
        return false;
    }
}

// Both limit tests fail at LIMIT_TEST_MS rather than wait on a fake check that missed its limit (DEV-1169).
const LIMIT_TEST_MS = 60_000;

test(
    'a check past LOTAR_CHECK_LOCK_MAX is ended with its processes, and the lock frees',
    { timeout: LIMIT_TEST_MS },
    async (t) => {
        const port = await freePort();
        const queue = queueDir(t);
        const pidFile = path.join(queueDir(t), 'sleep-pid');
        const { child, ended } = fakeCheck({
            port,
            queue,
            pidFile,
            limits: { maxMs: 1000, stallMs: null, sampleMs: 100 },
        });
        t.after(() => child.kill('SIGKILL'));
        const started = Date.now();
        const { code, stderr } = await ended;
        assert.equal(code, CHECK_LOCK_ENDED, stderr);
        assert.ok(Date.now() - started < 30_000, 'ended at its limit, not when its sleep did');
        assert.match(
            stderr,
            /Ended this run after \d+ s, which held the machine's check lock: it ran past LOTAR_CHECK_LOCK_MAX \(1 s\)/,
        );
        assert.equal(alive(Number(fs.readFileSync(pidFile, 'utf8'))), false, "the check's sleep was killed too");
        const release = await acquireCheckLock({
            label: 'next',
            port,
            queueDir: queue,
            env: {},
            log: () => {},
            maxWaitMs: 0,
        });
        await release();
    },
);

test('a stalled holder is named to the runs waiting for it, then ended', { timeout: LIMIT_TEST_MS }, async (t) => {
    const port = await freePort();
    const queue = queueDir(t);
    const pidFile = path.join(queueDir(t), 'sleep-pid');
    // The stall threshold (stallMs / 100: 80 ms) sits well above the watcher's own `ps` calls: 10-20 ms per 8 s at one
    // sample per 2 s on a loaded Mac, where one per 500 ms cost 20-30 ms per 4 s against 40 ms (DEV-1169).
    const limits = { maxMs: null, stallMs: 8000, sampleMs: 2000 };
    const { child, held, ended } = fakeCheck({ port, queue, pidFile, limits });
    t.after(() => child.kill('SIGKILL'));
    await held;
    const logs = [];
    const release = await acquireCheckLock({
        label: 'waiter',
        port,
        queueDir: queue,
        env: {},
        log: (line) => logs.push(line),
        retryMs: 50,
        recheckMs: 1000,
        maxWaitMs: LIMIT_TEST_MS / 2,
    });
    await release();
    const { code, stderr } = await ended;
    assert.equal(code, CHECK_LOCK_ENDED, stderr);
    assert.match(stderr, /no CPU progress since \d\d:\d\d UTC \(LOTAR_CHECK_LOCK_STALL: 8 s\)/);
    assert.ok(
        logs.some((line) =>
            /^Still waiting for the machine's check lock, held by the fake check .* no CPU progress since/.test(line),
        ),
        logs.join('\n'),
    );
});

test(
    "a holder whose compiles run in the compile cache's server is no stalled one",
    { timeout: LIMIT_TEST_MS },
    async (t) => {
        const dir = queueDir(t);
        const bash = execFileSync('sh', ['-c', 'command -v bash'], { encoding: 'utf8' }).trim();
        // The server's compile: a busy loop outside the checks' trees, a daemon (parent launchd).
        const busy =
            '(end=$(($(date +%s) + 30)); while [ $(date +%s) -lt $end ]; do :; done) >/dev/null 2>&1 & echo $!';
        const daemon = Number(execFileSync('sh', ['-c', busy], { encoding: 'utf8' }));
        t.after(() => alive(daemon) && process.kill(daemon, 'SIGKILL'));
        // The stalled holder's limits, whose threshold the watcher's own `ps` calls stay under: at 3 s and one sample a
        // second they reached it, and the check counted as progressing without its client (DEV-1189).
        const limits = { maxMs: null, stallMs: 8000, sampleMs: 2000 };
        // A check whose only child sleeps under `name`, a link to bash: uutils' multicall sleep (ubuntu-26.04) picks
        // its tool from argv[0] and exits at once under another name, and node 24 renames its main thread on Linux, so
        // ps shows it as MainThread.
        const check = async (name) => {
            const client = path.join(dir, name);
            fs.symlinkSync(bash, client);
            const pidFile = path.join(dir, `${name}-pid`);
            const sleeper = [client, '-c', 'sleep 90; :'];
            const { child, held, ended } = fakeCheck({
                port: await freePort(),
                queue: queueDir(t),
                pidFile,
                limits,
                sleeper,
            });
            t.after(() => child.kill('SIGKILL'));
            await held;
            const pid = Number(fs.readFileSync(pidFile, 'utf8'));
            t.after(() => alive(pid) && process.kill(pid, 'SIGKILL'));
            return { pid, ended };
        };
        // As Homebrew's: a link named sccache, the client that waits while its server compiles.
        const cached = await check('sccache');
        // The control: the same check with its client under another name stalls, so only the name keeps the first.
        const other = await check('not-sccache');
        const { code, stderr } = await other.ended;
        assert.equal(code, CHECK_LOCK_ENDED, stderr);
        assert.match(stderr, /no CPU progress since \d\d:\d\d UTC \(LOTAR_CHECK_LOCK_STALL: 8 s\)/);
        // It took the lock first: two more samples, and it would have ended as well.
        const result = await Promise.race([cached.ended, sleep(2 * limits.sampleMs).then(() => undefined)]);
        assert.equal(result, undefined, result?.stderr);
        assert.ok(alive(cached.pid), 'its sccache client still runs');
    },
);

test(
    "a holder whose tests run in xcodebuild's test host is no stalled one",
    {
        timeout: LIMIT_TEST_MS,
        skip: process.platform !== 'darwin' && "xcodebuild runs on macOS only, and Linux's ps shows no program paths",
    },
    async (t) => {
        const dir = queueDir(t);
        const bash = execFileSync('sh', ['-c', 'command -v bash'], { encoding: 'utf8' }).trim();
        const limits = { maxMs: null, stallMs: 8000, sampleMs: 2000 };
        const xcodebuild = path.join(dir, 'xcodebuild');
        fs.symlinkSync(bash, xcodebuild);
        // A check whose only child is an idle xcodebuild that builds into `project`.
        const check = async (project) => {
            const pidFile = path.join(dir, `${project}-pid`);
            const { child, held, ended } = fakeCheck({
                port: await freePort(),
                queue: queueDir(t),
                pidFile,
                limits,
                sleeper: [xcodebuild, '-c', 'sleep 90; :', 'xcodebuild', '-derivedDataPath', path.join(dir, project)],
            });
            t.after(() => child.kill('SIGKILL'));
            await held;
            const pid = Number(fs.readFileSync(pidFile, 'utf8'));
            t.after(() => alive(pid) && process.kill(pid, 'SIGKILL'));
            return { pid, ended };
        };
        const stalled = await check('stalled');
        const testing = await check('testing');
        // The test host of one of them: a busy daemon (parent launchd), started after both.
        const products = path.join(dir, 'testing', 'Build', 'Products', 'Debug');
        fs.mkdirSync(products, { recursive: true });
        const host = path.join(products, 'App');
        fs.symlinkSync(bash, host);
        const busy = `'${host}' -c 'while :; do :; done' >/dev/null 2>&1 & echo $!`;
        const daemon = Number(execFileSync('sh', ['-c', busy], { encoding: 'utf8' }));
        t.after(() => alive(daemon) && process.kill(daemon, 'SIGKILL'));
        // The control: another project's busy app is no progress.
        const { code, stderr } = await stalled.ended;
        assert.equal(code, CHECK_LOCK_ENDED, stderr);
        // Three more samples, and the other would have ended as well.
        const result = await Promise.race([testing.ended, sleep(3 * limits.sampleMs).then(() => undefined)]);
        assert.equal(result, undefined, result?.stderr);
        assert.ok(alive(testing.pid), 'its xcodebuild still runs');
    },
);

test("xcodebuild's products are those of its project", (t) => {
    const derived = queueDir(t);
    for (const [name, project] of [
        ['App-abc', '/work/one/App.xcodeproj'],
        ['App-def', '/work/two/App.xcodeproj'],
    ]) {
        fs.mkdirSync(path.join(derived, name));
        const plist = `<dict>\n<key>WorkspacePath</key>\n\t<string>${project}</string>\n</dict>`;
        fs.writeFileSync(path.join(derived, name, 'info.plist'), plist);
    }
    const names = (args, cwd) => [
        ...new Set(xcodeProducts(args, cwd, derived).map((folder) => folder.split('/').at(-4))),
    ];
    assert.deepEqual(names('xcodebuild test -project App.xcodeproj', '/work/one'), ['App-abc']);
    assert.deepEqual(names('xcodebuild test', '/work/two'), ['App-def'], 'the project in its folder');
    assert.deepEqual(names('xcodebuild test', '/work'), [], "another folder's");
    assert.deepEqual(xcodeProducts('xcodebuild -derivedDataPath build test', '/work/one', derived), [
        '/work/one/build/Build/Products/',
    ]);
});

// Where check-lock.mjs reads exited children's CPU: /proc on Linux, node:ffi (Node 26) on macOS (DEV-1324).
const exitedChildrenCpuReadable =
    process.platform === 'linux' ||
    (process.platform === 'darwin' && process.getBuiltinModule('node:ffi') !== undefined);

test(
    'a holder whose CPU goes to short children that exit between two samples is no stalled one',
    {
        timeout: LIMIT_TEST_MS,
        skip: !exitedChildrenCpuReadable && `exited children's CPU is unreadable here (macOS needs node:ffi, Node 26)`,
    },
    async (t) => {
        // One short busy child after another (DEV-1323): ~50 ms of CPU each, a sample sees at most one of them live,
        // under the stall threshold (stallMs / 100: 80 ms); together ~180 ms between two samples, above it.
        const busy = 'i=0; while [ $i -lt 20000 ]; do i=$((i + 1)); done';
        const sleeper = ['sh', '-c', `while :; do sh -c '${busy}'; sleep 0.5; done`];
        const limits = { maxMs: null, stallMs: 8000, sampleMs: 2000 };
        const pidFile = path.join(queueDir(t), 'loop-pid');
        const { child, held, ended } = fakeCheck({
            port: await freePort(),
            queue: queueDir(t),
            pidFile,
            limits,
            sleeper,
        });
        t.after(() => child.kill('SIGKILL'));
        await held;
        const pid = Number(fs.readFileSync(pidFile, 'utf8'));
        t.after(() => alive(pid) && process.kill(pid, 'SIGKILL'));
        const result = await Promise.race([ended, sleep(limits.stallMs + 3 * limits.sampleMs).then(() => undefined)]);
        assert.equal(result, undefined, result?.stderr);
    },
);

test('the limits read in minutes or with a unit, 0 for none', () => {
    assert.equal(readLimit('90'), 90 * 60_000);
    assert.equal(readLimit('30s'), 30_000);
    assert.equal(readLimit('2h'), 7_200_000);
    assert.equal(readLimit('0'), null);
    assert.equal(readLimit('soon'), undefined);
    assert.equal(readLimit(undefined), undefined);
});

/** A `.tasks/config.yml` of the test's own with `content`. */
function configFile(t, content) {
    const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'check-lock-config-'));
    t.after(() => fs.rmSync(dir, { recursive: true, force: true }));
    const file = path.join(dir, 'config.yml');
    if (content !== undefined) fs.writeFileSync(file, content);
    return file;
}

test("lotar's runs take the share agent.merge.check_cores sets, at most the budget; else the whole budget", (t) => {
    const share = (content, budget = 14) => checkCoresSetting(configFile(t, content), budget);
    assert.equal(share('agent:\n  merge:\n    check_cores: 10\n'), 10);
    assert.equal(share('agent:\n  merge:\n    check_cores: 20\n'), 14);
    assert.equal(share(undefined), undefined, 'no file');
    assert.equal(share('agent:\n  merge:\n    checks: [npm test]\n'), undefined, 'no setting');
    assert.equal(share('agent:\n  merge:\n    check_cores: ten\n'), undefined, 'not a number');
    assert.equal(share('agent:\n  merge:\n    check_cores: 0\n'), undefined, 'not a share');
    assert.equal(share('agent: [unclosed\n'), undefined, 'unreadable');
    // The owner's pick, 2026-12-09.
    assert.equal(checkCoresSetting(REPO_CONFIG, 14), 10);
});

test("a run with lotar's share takes the lock at once beside a 2-core holder", async (t) => {
    const port = await freePort();
    const options = { port, budget: 4, queueDir: queueDir(t), retryMs: 20 };
    const holder = await acquireCheckLock({ ...options, label: 'a 2-core check', cores: 2, env: {}, log: () => {} });
    const logs = [];
    const cores = checkCoresSetting(configFile(t, 'agent:\n  merge:\n    check_cores: 2\n'), 4);
    const run = await acquireCheckLock({
        ...options,
        label: 'the Rust suite',
        cores,
        env: {},
        log: (l) => logs.push(l),
    });
    assert.deepEqual(logs, [], 'it did not wait');
    await run();
    await holder();
});
