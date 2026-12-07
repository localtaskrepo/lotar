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
// The default export is the Vitest global setup of the UI and smoke suites: full runs take the lock, runs filtered by
// file or test name don't.
import fs from 'node:fs';
import { createConnection, createServer } from 'node:net';
import os from 'node:os';
import path from 'node:path';
import process from 'node:process';
import { setTimeout as sleep } from 'node:timers/promises';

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
let sequence = 0;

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
        const server = createServer((socket) => socket.on('error', () => {}).end(`${line}\n`));
        server.once('error', (/** @type {NodeJS.ErrnoException} */ error) =>
            resolve(error.code === 'EADDRINUSE' ? { busy: true } : { error }),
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
 * they started waiting. Sets LOTAR_CHECK_LOCK_HELD=1 in `env` and resolves to the function that frees the lock.
 * @param {{ label: string, port?: number, budget?: number, cores?: number, queueDir?: string, env?: NodeJS.ProcessEnv,
 *   log?: (line: string) => void, maxWaitMs?: number, retryMs?: number }} options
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
    let holder;
    let lastPlace;
    try {
        for (;;) {
            const place = queue?.place();
            const result = place === undefined || place <= 1 ? await take(port, budget, cores, line) : { busy: true };
            if ('servers' in result) {
                if (holder !== undefined) {
                    log(`Took the check lock after ${minutes(Date.now() - started)}`);
                }
                env[CHECK_LOCK_HELD_ENV] = '1';
                const { servers } = result;
                return async () => {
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
            } else if (place !== undefined && lastPlace !== undefined && place < lastPlace) {
                log(`Now ${inLine(place)} in line for the machine's check lock`);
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
    return acquireCheckLock({ label: `the Vitest suite of ${suite}/` });
}
