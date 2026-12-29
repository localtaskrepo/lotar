// The machine's check lock (DEV-784): full test runs share the machine's cores across agent jobs, worktrees and
// processes, so several jobs' suites don't load the machine far beyond its cores and time each other's tests out.
// lotar's own merge takes the same lock around its checks (crates/lotar-agent/src/services/agent_job_service/check_lock.rs).
//
// The lock is a budget of the machine's cores (DEV-1078): its core count, or LOTAR_CHECK_LOCK_CORES. A run takes a
// share of it (`cores`, default the whole budget), and runs whose shares fit run side by side. Each core is a listening
// socket on 127.0.0.1:47587 and up (one per core after the port of DEV-586's smoke lock, 47586), so the OS frees it when
// its holder ends or is killed; a run with the whole budget also holds 47586, which older lotar builds and scripts take
// as the whole lock, and a run with a share waits while one of those holds it. A holder answers a connection with one
// line that says who it is; a waiting run prints it.
// A test run's own processes never take the lock: they get LOTAR_CHECK_LOCK_HELD=1, whether the run holds it or is a
// targeted run that doesn't need it. A run under LOTAR_CHECK_LOCK_HELD=1 (inside lotar's merge checks, or a full
// `npm test` holding it already) doesn't wait for it again.
//
// Waiters take it in the order they started waiting (DEV-1053): each puts a file named by its start time in a queue
// folder lotar shares (/tmp/lotar-check-lock-<port>), touches it while it waits, and only the first one tries to take
// its share, so smaller runs behind a large one never pass it.
// A file nobody touched for STALE_MS belongs to a run that ended. Without the folder a run tries the port each time.
//
// A run holds it for a limited time, as lotar's (DEV-1153, DEV-1161): one that holds it past LOTAR_CHECK_LOCK_MAX
// (default 90 minutes) or whose process tree gains less than 1% of a core's CPU time for LOTAR_CHECK_LOCK_STALL (default
// 10 minutes) kills every process below it and exits with 124, which frees the lock. Its CPU time includes that of the
// children its processes waited for (DEV-1323), as lotar's (DEV-1322): a run of one short process after another spends
// it in processes no sample sees. A tree with an `sccache` process
// below it counts as progressing (DEV-1189): cargo runs rustc through that client, and its server, a daemon outside
// the tree, does the compiling. With an `xcodebuild` below it, the apps its tests run in, started since from
// the folder it builds into, count as part of the tree (DEV-2332): macOS starts them, not xcodebuild. Both take minutes, or a number
// with s, m or h; 0 sets no limit. Meanwhile its line says how long it held the lock and, after half the stall time,
// since when it made no CPU progress; waiters log a holder whose line changed.
//
// lotar's own full runs (the Rust runner, the UI and smoke suites) take the share the repository's
// `agent.merge.check_cores` in .tasks/config.yml sets (DEV-1223), as lotar's merge does, and run that many tests at once;
// without it, the whole budget.
//
// The default export is the Vitest global setup of the UI and smoke suites: full runs take the lock, runs filtered by
// file or test name don't.
import { execFileSync } from 'node:child_process';
import fs from 'node:fs';
import { createConnection, createServer } from 'node:net';
import os from 'node:os';
import path from 'node:path';
import process from 'node:process';
import { setTimeout as sleep } from 'node:timers/promises';
import { parse as parseYaml } from 'yaml';

// LOTAR_CHECK_LOCK_PORT moves it, as it does lotar's (tests hold their own).
export const CHECK_LOCK_PORT = Number(process.env.LOTAR_CHECK_LOCK_PORT) || 47_586;
export const CHECK_LOCK_HELD_ENV = 'LOTAR_CHECK_LOCK_HELD';
/** The machine's budget of cores: LOTAR_CHECK_LOCK_CORES, else its core count, as lotar reads it. */
export const CHECK_LOCK_BUDGET =
    Number.parseInt(process.env.LOTAR_CHECK_LOCK_CORES ?? '', 10) || os.availableParallelism();
const MAX_WAIT_MS = 90 * 60_000;
const RETRY_MS = 2_000;
const HOLDER_TIMEOUT_MS = 1_000;
const STALE_MS = 30_000;
const MAX_ENV = 'LOTAR_CHECK_LOCK_MAX';
const STALL_ENV = 'LOTAR_CHECK_LOCK_STALL';
const MAX_MS = 90 * 60_000;
const STALL_MS = 10 * 60_000;
const SAMPLE_MS = 10_000;
const RECHECK_MS = 60_000;
/** The compile cache's client: cargo runs every rustc through it, and its server, a daemon, compiles (DEV-1189). */
const CACHE_CLIENT = 'sccache';
/** Xcode's command line: macOS, not xcodebuild, starts the app its tests run in, outside the tree (DEV-2332). */
const XCODEBUILD = 'xcodebuild';
/** Where Xcode builds without `-derivedDataPath`. */
const DERIVED_DATA = path.join(os.homedir(), 'Library/Developer/Xcode/DerivedData');
/** The exit code of a run the lock's limits ended, as `timeout(1)`'s and lotar's. */
export const CHECK_LOCK_ENDED = 124;
let sequence = 0;
/** lotar's own repository config, whose `agent.merge.check_cores` sets the share of its full runs (DEV-1223). */
export const REPO_CONFIG = path.join(import.meta.dirname, '..', '.tasks', 'config.yml');

/**
 * The share of the lock `config`'s `agent.merge.check_cores` sets, at most the budget; undefined when the file or the
 * setting is missing or unreadable, so the run takes the whole budget.
 */
export function checkCoresSetting(config = REPO_CONFIG, budget = CHECK_LOCK_BUDGET) {
    let cores;
    try {
        cores = parseYaml(fs.readFileSync(config, 'utf8'))?.agent?.merge?.check_cores;
    } catch {
        return undefined;
    }
    return Number.isInteger(cores) && cores > 0 ? Math.min(cores, budget) : undefined;
}

/** A limit's setting in ms: minutes, or a number with s, m or h; null for no limit (0); undefined when unreadable. */
export function readLimit(value) {
    const match = /^\s*(\d+)\s*([smh]?)\s*$/.exec(value ?? '');
    if (!match) return undefined;
    const ms = Number(match[1]) * { s: 1000, m: 60_000, h: 3_600_000, '': 60_000 }[match[2]];
    return ms > 0 ? ms : null;
}

function limitOf(env, name, fallback) {
    const limit = readLimit(env[name]);
    return limit === undefined ? fallback : limit;
}

/** A time `ps` shows ([dd-][hh:]mm:ss[.cc]) in ms. */
function psMs(text) {
    const [days, clock] = text.includes('-') ? text.split('-') : ['0', text];
    const seconds = clock.split(':').reduce((sum, part) => sum * 60 + Number(part), 0);
    return Math.round((Number(days) * 86_400 + seconds) * 1000);
}

/** macOS's proc_pid_rusage through node:ffi (Node 26) and the ns per Mach tick; null without them, undefined untried. */
let rusage;

/**
 * The CPU time, in ms, of the exited children `pid` waited for, theirs included: `cutime` and `cstime` in
 * /proc/<pid>/stat on Linux, proc_pid_rusage's on macOS (whose `ps -S` doesn't sum them); 0 where neither can be read.
 */
function exitedChildrenCpu(pid) {
    try {
        if (process.platform === 'linux') {
            const stat = fs.readFileSync(`/proc/${pid}/stat`, 'utf8');
            // The fields after the command name, which may hold spaces, start at the 3rd (state).
            const fields = stat
                .slice(stat.lastIndexOf(')') + 1)
                .trim()
                .split(/\s+/);
            // Clock ticks, 100 a second on every Linux Node runs on.
            return (Number(fields[13]) + Number(fields[14])) * 10 || 0;
        }
        if (process.platform !== 'darwin') return 0;
        rusage ??= macRusage();
        if (rusage === null) return 0;
        const info = Buffer.alloc(512);
        if (rusage.proc_pid_rusage(pid, 2, info) !== 0) return 0;
        // RUSAGE_INFO_V2's ri_child_user_time and ri_child_system_time, in Mach ticks, not ns, on Apple silicon.
        return (Number(info.readBigUInt64LE(96) + info.readBigUInt64LE(104)) * rusage.nsPerTick) / 1e6;
    } catch {
        return 0;
    }
}

/** libSystem's proc_pid_rusage and the Mach timebase, null without node:ffi or when it refuses them. */
function macRusage() {
    try {
        const ffi = process.getBuiltinModule('node:ffi');
        if (ffi === undefined) return null;
        const { functions } = ffi.dlopen('/usr/lib/libSystem.B.dylib', {
            proc_pid_rusage: { arguments: ['int32', 'int32', 'buffer'], return: 'int32' },
            mach_timebase_info: { arguments: ['buffer'], return: 'int32' },
        });
        const timebase = Buffer.alloc(8);
        if (functions.mach_timebase_info(timebase) !== 0 || timebase.readUInt32LE(4) === 0) return null;
        return {
            proc_pid_rusage: functions.proc_pid_rusage,
            nsPerTick: timebase.readUInt32LE(0) / timebase.readUInt32LE(4),
        };
    } catch {
        return null;
    }
}

/** `file` as given and as resolved, without the `/private` macOS resolves /tmp and /var to. */
function spellings(file) {
    const found = [file];
    try {
        found.push(fs.realpathSync(file));
    } catch {
        // It doesn't exist.
    }
    return found.map((name) => name.replace(/^\/private\//, '/'));
}

/** The project a folder of Xcode's derived data belongs to. */
function workspacePath(folder) {
    try {
        const plist = fs.readFileSync(path.join(folder, 'info.plist'), 'utf8');
        const project = /<key>WorkspacePath<\/key>\s*<string>(.*?)<\/string>/.exec(plist)?.[1];
        return project?.replace(/^\/private\//, '/');
    } catch {
        return undefined;
    }
}

/**
 * The folders the `xcodebuild` run as `args` in `cwd` builds its tests into, as lotar's `xcode_products`: below its
 * `-derivedDataPath`, else below the folders of `derivedData` whose info.plist names its project. `ps` joins the
 * arguments with spaces, so a path that holds one isn't found.
 */
export function xcodeProducts(args, cwd, derivedData = DERIVED_DATA) {
    const flag = (name) => {
        const value = new RegExp(` ${name} (\\S+)`).exec(args)?.[1];
        return value && path.resolve(cwd, value);
    };
    const given = flag('-derivedDataPath');
    let folders = [given];
    if (given === undefined) {
        // Neither: the project, or the Swift package, in the folder it runs in.
        const projects = spellings(flag('-workspace') ?? flag('-project') ?? cwd);
        let all = [];
        try {
            all = fs.readdirSync(derivedData);
        } catch {
            // Xcode never built there, or the folder can't be read.
        }
        folders = all
            .map((name) => path.join(derivedData, name))
            .filter((folder) => {
                const built = workspacePath(folder);
                return built !== undefined && (projects.includes(built) || projects.includes(path.dirname(built)));
            });
    }
    return [...new Set(folders.flatMap(spellings))].map((folder) => `${folder}/Build/Products/`);
}

/** What `command` prints; empty when it fails. */
function output(command, args) {
    try {
        return execFileSync(command, args, {
            encoding: 'utf8',
            maxBuffer: 256 * 1024 * 1024,
            stdio: ['ignore', 'pipe', 'ignore'],
        });
    } catch {
        return '';
    }
}

/** The arguments and folder of each xcodebuild seen, by pid. */
const xcodebuilds = new Map();

/**
 * The test hosts of `build`, an XCODEBUILD of `rows`: the processes started since it did whose command line or
 * environment names a folder it builds into. An app is run from there; a simulator's app and Xcode's `xctest` get it in
 * DYLD_FRAMEWORK_PATH.
 */
function xcodeTestHosts(rows, build) {
    if (!xcodebuilds.has(build.pid)) {
        const args = output('ps', ['-ww', '-o', 'args=', '-p', String(build.pid)]).trim();
        const cwd = /^n(.*)$/m.exec(output('lsof', ['-a', '-p', String(build.pid), '-d', 'cwd', '-Fn']))?.[1];
        if (args === '' || cwd === undefined) return [];
        xcodebuilds.set(build.pid, { args, cwd });
    }
    const { args, cwd } = xcodebuilds.get(build.pid);
    const products = xcodeProducts(args, cwd);
    const recent = new Set(rows.filter((row) => row.age <= build.age && row.pid !== build.pid).map((row) => row.pid));
    if (products.length === 0 || recent.size === 0) return [];
    const hosts = new Set();
    let pid;
    // `-E` adds the environment, whose values may hold line breaks.
    for (const line of output('ps', ['-E', '-ww', '-o', 'pid=,command=', '-p', [...recent].join(',')]).split('\n')) {
        const start = Number(/^\s*(\d+) /.exec(line)?.[1]);
        if (recent.has(start)) pid = start;
        if (pid !== undefined && products.some((folder) => line.includes(folder))) hosts.add(pid);
    }
    return [...hosts];
}

/** Add every process of `rows` below those of `tree`. */
function addBelow(rows, tree) {
    for (let index = 0; index < tree.length; index += 1) {
        for (const row of rows) if (row.ppid === tree[index] && !tree.includes(row.pid)) tree.push(row.pid);
    }
}

/**
 * The processes below `root`, their CPU time with root's, that of the children they waited for and that of the test
 * hosts of an XCODEBUILD among them, in ms, and whether one of them is a CACHE_CLIENT; undefined without `ps`. `listed`
 * is the CPU time of this call's own `ps` and `lsof`, children of root when the watcher is root.
 */
function processTree(root) {
    let listing;
    const before = exitedChildrenCpu(root);
    try {
        listing = execFileSync('ps', ['-A', '-o', 'pid=,ppid=,time=,etime=,comm='], { encoding: 'utf8' });
    } catch {
        return undefined;
    }
    const rows = listing
        .split('\n')
        .map((row) => /^\s*(\d+)\s+(\d+)\s+(\S+)\s+(\S+)\s+(.*)$/.exec(row))
        .filter((row) => row !== null)
        .map(([, pid, ppid, time, age, command]) => ({
            pid: Number(pid),
            ppid: Number(ppid),
            cpu: psMs(time),
            age: psMs(age),
            name: path.basename(command.trim()),
        }));
    const tree = [root];
    addBelow(rows, tree);
    const below = tree.slice(1);
    const builds = rows.filter((row) => tree.includes(row.pid) && row.name === XCODEBUILD);
    const hosts = builds.flatMap((build) => xcodeTestHosts(rows, build));
    tree.push(...new Set(hosts.filter((pid) => !tree.includes(pid))));
    addBelow(rows, tree);
    const listed = root === process.pid ? exitedChildrenCpu(root) - before : 0;
    const inTree = rows.filter((row) => tree.includes(row.pid));
    const cpu = inTree.reduce((sum, row) => sum + row.cpu + exitedChildrenCpu(row.pid), 0);
    const compiling = inTree.some((row) => row.pid !== root && row.name === CACHE_CLIENT);
    return { below, cpu, compiling, listed };
}

/**
 * Watch this process, which holds the lock, every `sampleMs`: past `maxMs`, or without CPU progress for `stallMs`, kill
 * every process below it and `end` the run with CHECK_LOCK_ENDED. `note` gets what the holder's line adds.
 * @returns {() => void} what stops the watch
 */
function watch({ maxMs, stallMs, sampleMs, note, log, end }) {
    const started = Date.now();
    let last = { at: started, cpu: 0 };
    // The CPU time of the watch's own `ps` calls, children of this process, which is no progress of the run.
    let listing = 0;
    const timer = setInterval(() => {
        const held = Date.now() - started;
        const tree = processTree(process.pid);
        if (tree !== undefined) {
            listing += tree.listed;
            tree.cpu -= listing;
        }
        if (stallMs !== null) {
            // Compiles in the cache's server, outside the tree, are progress too.
            if (tree === undefined || tree.compiling || tree.cpu - last.cpu >= stallMs / 100)
                last = { at: Date.now(), cpu: tree?.cpu ?? 0 };
            // A process of the run ended and took its CPU time along.
            else if (tree.cpu < last.cpu) last.cpu = tree.cpu;
        }
        const idle = Date.now() - last.at;
        const since = `no CPU progress since ${new Date(last.at).toISOString().slice(11, 16)} UTC`;
        const notes = [];
        if (held >= 60_000) notes.push(`held ${minutes(held)}`);
        if (stallMs !== null && idle >= stallMs / 2) notes.push(since);
        note(notes.join(', '));
        const reason =
            maxMs !== null && held >= maxMs
                ? `it ran past ${MAX_ENV} (${minutes(maxMs)})`
                : stallMs !== null && idle >= stallMs
                  ? `${since} (${STALL_ENV}: ${minutes(stallMs)})`
                  : undefined;
        if (reason === undefined) return;
        clearInterval(timer);
        for (const pid of tree?.below ?? []) {
            try {
                process.kill(pid, 'SIGKILL');
            } catch {
                // It ended already.
            }
        }
        log(`Ended this run after ${minutes(held)}, which held the machine's check lock: ${reason}`);
        end(CHECK_LOCK_ENDED);
    }, sampleMs);
    timer.unref();
    return () => clearInterval(timer);
}

/** The machine's queue of runs waiting for the lock on `port`, as lotar's `queue_dir`. */
export function checkLockQueueDir(port) {
    return path.join(process.platform === 'win32' ? os.tmpdir() : '/tmp', `lotar-check-lock-${port}`);
}

/** Join the queue in `dir`; undefined when its folder can't be written. */
function joinQueue(dir, line) {
    const name = [
        String(Date.now()).padStart(15, '0'),
        String(process.pid).padStart(10, '0'),
        String(sequence++ % 10_000).padStart(4, '0'),
    ].join('-');
    const file = path.join(dir, name);
    // A run that leaves an empty queue removes its folder; another try makes it again.
    const joined = [0, 1, 2].some(() => {
        try {
            fs.mkdirSync(dir, { recursive: true });
            fs.writeFileSync(file, line);
            return true;
        } catch {
            return false;
        }
    });
    if (!joined) return undefined;
    /** This run's place in line, 1 when no live run waits before it; undefined when the queue can't be read. */
    const place = () => {
        try {
            const now = new Date();
            try {
                fs.utimesSync(file, now, now);
            } catch {
                // Another run took it for stale (the machine slept): back in the same place.
                fs.mkdirSync(dir, { recursive: true });
                fs.writeFileSync(file, line);
            }
            let ahead = 0;
            for (const other of fs.readdirSync(dir)) {
                if (!/^\d/.test(other) || other >= name) continue;
                const entry = path.join(dir, other);
                const touched = fs.statSync(entry, { throwIfNoEntry: false })?.mtimeMs ?? 0;
                if (now.getTime() - touched < STALE_MS) ahead += 1;
                else fs.rmSync(entry, { force: true });
            }
            return ahead + 1;
        } catch {
            return undefined;
        }
    };
    const leave = () => {
        fs.rmSync(file, { force: true });
        try {
            fs.rmdirSync(dir);
        } catch {
            // Others still wait in it.
        }
    };
    return { place, leave };
}

/** A place in line: next, 2nd, 3rd. */
export function inLine(place) {
    if (place <= 1) return 'next';
    const suffix = place % 100 >= 11 && place % 100 <= 13 ? 'th' : ({ 1: 'st', 2: 'nd', 3: 'rd' }[place % 10] ?? 'th');
    return `${place}${suffix}`;
}

/** @returns {Promise<{ server: import('node:net').Server } | { busy: true } | { error: Error }>} */
function listen(port, line) {
    return new Promise((resolve) => {
        // A probe that drops its connection unread (lotar's queue worker) resets it: ignored, else it ends the
        // run that holds the lock (DEV-1130).
        const server = createServer((socket) => socket.on('error', () => {}).end(`${line()}\n`));
        // Only a sandbox that forbids listening runs without the lock; any other error (in use, EMFILE,
        // EADDRNOTAVAIL) is tried again until MAX_WAIT_MS (DEV-1192).
        server.once('error', (/** @type {NodeJS.ErrnoException} */ error) =>
            resolve(error.code === 'EPERM' || error.code === 'EACCES' ? { error } : { busy: true }),
        );
        server.listen({ port, host: '127.0.0.1', exclusive: true }, () => {
            server.unref();
            resolve({ server });
        });
    });
}

function close(servers) {
    return Promise.all(servers.map((server) => new Promise((resolve) => server.close(() => resolve()))));
}

/** The port of each core of a budget after `port`. */
function corePorts(port, budget) {
    return Array.from({ length: Math.min(budget, 65_535 - port) }, (_, index) => port + index + 1);
}

/**
 * Take `cores` of the budget at once, or none. A run with the whole budget holds `port` too, so older lotar builds and
 * scripts wait for it; a run with a share only checks that none of those holds it.
 * @returns {Promise<{ servers: import('node:net').Server[] } | { busy: true } | { error: Error }>}
 */
async function take(port, budget, cores, line) {
    const whole = cores >= budget;
    const base = await listen(port, line);
    if (!('server' in base)) return base;
    const servers = [];
    if (whole) servers.push(base.server);
    else await close([base.server]);
    let taken = 0;
    for (const core of corePorts(port, budget)) {
        if (taken === cores) break;
        const result = await listen(core, line);
        if ('error' in result) {
            await close(servers);
            return result;
        }
        if ('server' in result) {
            servers.push(result.server);
            taken += 1;
        }
    }
    if (taken === cores) return { servers };
    await close(servers);
    return { busy: true };
}

/** Who holds the lock: a run that holds it all, else those that hold cores of it; a generic name when none says. */
async function holdersOf(port, budget) {
    const whole = await lineOf(port);
    if (whole) return whole;
    const lines = [];
    for (const core of corePorts(port, budget)) {
        const line = await lineOf(core);
        if (line && !lines.includes(line)) lines.push(line);
    }
    return lines.join(' and ') || 'another check run';
}

/** The line of the run listening on `port`, empty when none answers with one. */
function lineOf(port) {
    return new Promise((resolve) => {
        let text = '';
        const done = () => resolve(text.trim());
        const socket = createConnection({ port, host: '127.0.0.1' });
        socket.setEncoding('utf8');
        socket.setTimeout(HOLDER_TIMEOUT_MS, () => socket.destroy());
        socket.on('data', (/** @type {string} */ chunk) => {
            text += chunk;
        });
        socket.on('close', done);
        socket.on('error', () => {});
    });
}

function minutes(ms) {
    return ms < 60_000 ? `${Math.round(ms / 1000)} s` : `${Math.ceil(ms / 60_000)} min`;
}

/**
 * Take `cores` of the lock (default all of it), waiting while other runs hold too many; waiters take it in the order
 * they started waiting. Sets LOTAR_CHECK_LOCK_HELD=1 in `env` and resolves to the function that frees the lock. While
 * it holds the lock, this process is ended past the lock's limits (`maxMs`, `stallMs`; default LOTAR_CHECK_LOCK_MAX and
 * LOTAR_CHECK_LOCK_STALL; null for none).
 * @param {{ label: string, port?: number, budget?: number, cores?: number, queueDir?: string, env?: NodeJS.ProcessEnv,
 *   log?: (line: string) => void, maxWaitMs?: number, retryMs?: number, maxMs?: number | null,
 *   stallMs?: number | null, sampleMs?: number, recheckMs?: number }} options
 * @returns {Promise<() => Promise<void>>}
 */
export async function acquireCheckLock({
    label,
    port = CHECK_LOCK_PORT,
    budget: wantedBudget = CHECK_LOCK_BUDGET,
    cores: wantedCores,
    queueDir = checkLockQueueDir(port),
    env = process.env,
    log = (line) => process.stderr.write(`${line}\n`),
    maxWaitMs = MAX_WAIT_MS,
    retryMs = RETRY_MS,
    maxMs = limitOf(process.env, MAX_ENV, MAX_MS),
    stallMs = limitOf(process.env, STALL_ENV, STALL_MS),
    sampleMs = SAMPLE_MS,
    recheckMs = RECHECK_MS,
}) {
    const free = async () => {};
    if (env[CHECK_LOCK_HELD_ENV] === '1') {
        return free;
    }
    const budget = Math.max(1, Math.min(wantedBudget, 65_535 - port));
    const cores = Math.max(1, Math.min(wantedCores ?? budget, budget));
    const since = new Date().toISOString().slice(11, 16);
    const share = cores < budget ? `, with ${cores} of ${budget} cores` : '';
    const line = `${label} in ${process.cwd()} (pid ${process.pid}), since ${since} UTC${share}`;
    const wanted =
        cores < budget
            ? `${cores} of the ${budget} cores of the machine's check lock (port ${port})`
            : `the machine's check lock (port ${port})`;
    const started = Date.now();
    const queue = joinQueue(queueDir, line);
    let answer = line;
    let holder;
    let lastPlace;
    let asked = started;
    try {
        for (;;) {
            const place = queue?.place();
            const result =
                place === undefined || place <= 1 ? await take(port, budget, cores, () => answer) : { busy: true };
            if ('servers' in result) {
                if (holder !== undefined) {
                    log(`Took the check lock after ${minutes(Date.now() - started)}`);
                }
                env[CHECK_LOCK_HELD_ENV] = '1';
                const { servers } = result;
                const stop = watch({
                    maxMs,
                    stallMs,
                    sampleMs,
                    note: (note) => {
                        answer = note ? `${line}, ${note}` : line;
                    },
                    log,
                    end: (code) => process.exit(code),
                });
                return async () => {
                    stop();
                    await close(servers);
                };
            }
            if ('error' in result) {
                log(`Running without the machine's check lock: port ${port} can't be opened (${result.error.message})`);
                env[CHECK_LOCK_HELD_ENV] = '1';
                return free;
            }
            if (holder === undefined) {
                holder = await holdersOf(port, budget);
                const inQueue = place === undefined ? '' : `; ${inLine(place)} in line`;
                log(`Waiting for ${wanted}, held by ${holder}${inQueue}`);
                asked = Date.now();
            } else if (place !== undefined && lastPlace !== undefined && place < lastPlace) {
                log(`Now ${inLine(place)} in line for the machine's check lock`);
            } else if (Date.now() - asked >= recheckMs) {
                // A holder that held it long or stalled says so in its line (DEV-1153).
                asked = Date.now();
                const now = await holdersOf(port, budget);
                if (now !== holder) {
                    holder = now;
                    log(`Still waiting for the machine's check lock, held by ${holder}`);
                }
            }
            lastPlace = place ?? lastPlace;
            if (Date.now() - started > maxWaitMs) {
                throw new Error(
                    `The machine's check lock (port ${port}) stayed held for ${minutes(maxWaitMs)} by ${holder}; find it with \`lsof -i :${port}\`.`,
                );
            }
            await sleep(retryMs);
        }
    } finally {
        queue?.leave();
    }
}

/** Whether a Vitest run is filtered by file or test name. `filenamePattern` is internal: without it, a run counts as full. */
export function isFilteredRun(project) {
    return Boolean(project?.vitest?.filenamePattern?.length || project?.config?.testNamePattern);
}

export default async function setup(project) {
    if (isFilteredRun(project)) {
        process.env[CHECK_LOCK_HELD_ENV] = '1';
        return undefined;
    }
    const suite = path.basename(project?.config?.root ?? process.cwd());
    return acquireCheckLock({ label: `the Vitest suite of ${suite}/`, cores: checkCoresSetting() });
}
