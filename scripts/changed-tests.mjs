// Runs the existing UI unit and smoke specs that exercise a branch's changes against main (DEV-1440): fix, rework and
// review jobs ran only the spec they edited, and the merge's full suites then failed on another one.
//
//   npm run test:changed                       the branch's changes (committed, staged, unstaged, untracked) against main
//   npm run test:changed -- --list             print the picks without running them
//   npm run test:changed -- --no-build         run smoke on the current build (no `npm run build:smoke` first)
//   npm run test:changed -- --base <ref>       compare against another ref than main
//   npm run test:changed -- --commit <sha>     replay one commit's change on its own tree (prints only)
//   npm run test:changed -- --files <paths…>   treat these files as wholly changed
//
// It picks:
// - UI unit specs that import a changed file, directly or through other modules (as `vitest related`);
// - smoke specs that reach the change: a changed spec; a changed smoke helper (the exports its changed lines are in) or
//   fake agent script; a changed page's route; an API path a changed view line calls (specs that watch those requests,
//   and the ones that watch every `/api/` request) or a changed HTTP route serves; agent job code (specs that run a fake
//   agent); a CSS class or test id the change removed from the UI (specs that look for it); a worker or stream a changed
//   view line opens (specs that wait for networkidle); and perf.budgets for any
//   change under view/ or the HTTP routes (it counts requests per page);
// - the spec that checks the links between the docs, for a changed page of theirs.
// It prints each pick with its reason and lists the changed files it found no spec for. Rust tests stay with nextest.
import { execFileSync, spawnSync } from 'node:child_process';
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const REPO_ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..');

const PERF_BUDGETS = 'smoke/tests/perf.budgets.smoke.spec.ts';
const DOC_LINKS = 'view/__tests__/docLinks.spec.ts';
const DOC_PAGE = /^(?:(?:docs|\.github)\/.*\.md|README\.md|AGENTS\.md)$/;
const HTTP_ROUTES = ['crates/lotar-lib/src/routes/', 'crates/lotar-lib/src/web_server.rs'];
// Rust code a spec reaches only by running an agent job: the specs that run one of the fake agents.
// The T3 Code runner is a crate of its own (DEV-1516).
const AGENT_JOB_CODE = ['crates/lotar-agent/src/services/agent_job_service/', 'crates/lotar-agent-t3/src/'];
const AGENT_FIXTURES = 'smoke/helpers/agent-fixtures.ts';
// A file reached from more pages than this is shared UI: its routes would pick most of the suite.
const MAX_ROUTES = 3;
const REQUEST_WATCH = /\.on\(\s*['"](?:request|response|requestfinished)['"]|waitForRequest|waitForResponse|\.route\(/;
// A connection a page keeps open can keep Playwright's `networkidle` from ever coming (DEV-2024).
const OPENS_CONNECTION = /new (?:SharedWorker|Worker|EventSource|WebSocket)\(/;
const ALL_API_WATCH = /['"`]\/api\/['"`]/;

/**
 * Files of the working tree, or of a commit with `ref`.
 * @param {string} [root]
 * @param {string} [ref]
 */
export function repoReader(root = REPO_ROOT, ref) {
    const cache = new Map();
    const git = (...args) => execFileSync('git', args, { cwd: root, encoding: 'utf8', maxBuffer: 64 * 1024 * 1024 });
    return {
        read(file) {
            if (!cache.has(file)) {
                let text;
                try {
                    text = ref ? git('show', `${ref}:${file}`) : fs.readFileSync(path.join(root, file), 'utf8');
                } catch {
                    text = null;
                }
                cache.set(file, text);
            }
            return cache.get(file);
        },
        list(dir) {
            const out = ref
                ? git('ls-tree', '-r', '--name-only', ref, '--', dir)
                : git('ls-files', '--cached', '--others', '--exclude-standard', '--', dir);
            return out
                .split('\n')
                .filter(Boolean)
                .filter((file) => ref || fs.existsSync(path.join(root, file)));
        },
    };
}

/**
 * Parses `git diff -U0` output into changes: path, the new file's changed line numbers and the changed lines' text.
 */
export function parseDiff(text) {
    const changes = new Map();
    let current = null;
    for (const line of text.split('\n')) {
        if (line.startsWith('diff --git ')) {
            current = null;
        } else if (line.startsWith('+++ ') || line.startsWith('--- ')) {
            const name = line.slice(4).trim();
            if (name !== '/dev/null') {
                const file = name.replace(/^[ab]\//, '');
                current = changes.get(file) ?? { path: file, lines: new Set(), text: [] };
                changes.set(file, current);
            }
        } else if (line.startsWith('@@') && current) {
            const match = /\+(\d+)(?:,(\d+))?/.exec(line);
            const start = Number(match?.[1] ?? 0);
            const count = match?.[2] === undefined ? 1 : Number(match[2]);
            if (count === 0) current.lines.add(Math.max(start, 1));
            for (let n = start; n < start + count; n += 1) current.lines.add(n);
        } else if (current && (line.startsWith('+') || line.startsWith('-'))) {
            current.text.push(line.slice(1));
        }
    }
    return [...changes.values()];
}

/** A file wholly changed: every line counts. */
export function wholeFile(file, reader) {
    const text = reader.read(file) ?? '';
    return { path: file, lines: null, text: text.split('\n') };
}

function resolveModule(from, spec, exists) {
    if (!spec.startsWith('.')) return null;
    const base = path.posix.normalize(path.posix.join(path.posix.dirname(from), spec));
    const stem = base.replace(/\.(js|mjs)$/, '');
    for (const candidate of [base, `${stem}.ts`, `${stem}.mjs`, `${base}.ts`, `${base}.vue`, `${base}/index.ts`]) {
        if (exists(candidate)) return candidate;
    }
    return null;
}

const IMPORT =
    /(?:import|export)\s[^'"`;]*?from\s*['"]([^'"]+)['"]|import\s*\(\s*['"]([^'"]+)['"]\s*\)|import\s+['"]([^'"]+)['"]|vi\.mock\(\s*['"]([^'"]+)['"]/g;

/** Module imports of each file: file -> resolved files. */
function importGraph(files, reader) {
    const known = new Set(files);
    const exists = (file) => known.has(file);
    const graph = new Map();
    for (const file of files) {
        const text = reader.read(file) ?? '';
        const deps = new Set();
        for (const match of text.matchAll(IMPORT)) {
            const target = resolveModule(file, match[1] ?? match[2] ?? match[3] ?? match[4], exists);
            if (target) deps.add(target);
        }
        graph.set(file, deps);
    }
    return graph;
}

/** The chain of imports from `start` to `target`, or null. */
function importChain(graph, start, target) {
    const parent = new Map([[start, null]]);
    const queue = [start];
    while (queue.length > 0) {
        const file = queue.shift();
        if (file === target) {
            const chain = [];
            for (let at = file; at !== null; at = parent.get(at)) chain.unshift(at);
            return chain;
        }
        for (const dep of graph.get(file) ?? []) {
            if (!parent.has(dep)) {
                parent.set(dep, file);
                queue.push(dep);
            }
        }
    }
    return null;
}

function reachable(graph, start) {
    const seen = new Set([start]);
    const queue = [start];
    while (queue.length > 0) {
        for (const dep of graph.get(queue.shift()) ?? []) {
            if (!seen.has(dep)) {
                seen.add(dep);
                queue.push(dep);
            }
        }
    }
    return seen;
}

const escape = (text) => text.replace(/[.*+?^${}()|[\]\\]/g, '\\$&');
const mentionsPath = (text, apiPath) => new RegExp(`${escape(apiPath)}(?![\\w/-])`).test(text);
const mentionsRoute = (text, route) => new RegExp(`(?<![\\w-])${escape(route)}(?![\\w-])`).test(text);
const mentionsWord = (text, word) => new RegExp(`\\b${escape(word)}\\b`).test(text);
const mentionsClass = (text, name) => new RegExp(`\\.${escape(name)}(?![\\w-])`).test(text);
const mentionsTestId = (text, id) => new RegExp(`(?:getByTestId\\(\\s*|data-testid=)['"]${escape(id)}['"]`).test(text);

/** The BEM classes (`block__part`, `block--variant`) and test ids in a text. */
function uiHooks(text) {
    return {
        classes: new Set([...text.matchAll(/(?<![\w-])[a-z][\w-]*?(?:__|--)\w[\w-]*/g)].map((match) => match[0])),
        testIds: new Set([...text.matchAll(/data-testid="([^"]+)"/g)].map((match) => match[1])),
    };
}

/**
 * The lines around a spec's request watches (`page.on('request')`, `waitForResponse`, `route`), with the constants
 * they use: the paths a spec watches, not the ones it only calls to set up.
 */
function watchedText(text) {
    const lines = text.split('\n');
    const near = new Set();
    lines.forEach((line, index) => {
        if (!REQUEST_WATCH.test(line)) return;
        for (let at = Math.max(0, index - 3); at < Math.min(lines.length, index + 8); at += 1) near.add(at);
    });
    const window = [...near].map((index) => lines[index]).join('\n');
    const constants = lines.filter((line) => {
        const name = /^\s*(?:export\s+)?const (\w+) = ['"`]/.exec(line)?.[1];
        return name !== undefined && mentionsWord(window, name);
    });
    return [window, ...constants].join('\n').trim();
}

/** API client methods and the paths they call: listTasks -> /api/tasks/list. */
function clientMethods(reader) {
    const methods = new Map();
    let method = null;
    for (const line of (reader.read('view/api/client.ts') ?? '').split('\n')) {
        const head = /^ {4}(?:async\s+)?(\w+)\s*(?:<[^>]*>)?\(/.exec(line);
        if (head) method = head[1];
        const call = /['"`](\/api\/[\w/.-]*)/.exec(line);
        if (method && call && !methods.has(method)) methods.set(method, call[1].replace(/\/$/, ''));
    }
    return methods;
}

/** API paths the changed lines of a view file call: literals and API client methods. */
function calledPaths(change, methods) {
    const paths = new Set();
    for (const line of change.text) {
        for (const match of line.matchAll(/['"`](\/api\/[\w/.-]*)/g)) {
            const apiPath = match[1].replace(/\/$/, '');
            if (apiPath !== '/api') paths.add(apiPath);
        }
        for (const match of line.matchAll(/\.(\w+)\s*\(/g)) {
            if (methods.has(match[1])) paths.add(methods.get(match[1]));
        }
    }
    return paths;
}

/** API paths an HTTP route file serves at its changed lines (the handler each changed line is in). */
function servedPaths(change, reader) {
    const handlers = [];
    (reader.read(change.path) ?? '').split('\n').forEach((line, index) => {
        const match = /register_handler\(\s*"\w+",\s*"([^"]+)"/.exec(line);
        if (match) handlers.push({ line: index + 1, path: match[1] });
    });
    if (change.lines === null) return new Set(handlers.map((handler) => handler.path));
    const paths = new Set();
    for (const line of change.lines) {
        const handler = handlers.filter((candidate) => candidate.line <= line).at(-1);
        if (handler) paths.add(handler.path);
    }
    return paths;
}

/** Top-level exports a changed line is in; null when a changed line is outside every export. */
function touchedExports(change, reader) {
    if (change.lines === null) return null;
    const lines = (reader.read(change.path) ?? '').split('\n');
    const spans = [];
    lines.forEach((line, index) => {
        if (/^\S/.test(line) && !/^[)}\]]/.test(line)) {
            const name =
                /^export\s+(?:default\s+)?(?:async\s+)?(?:function\*?|const|let|class|interface|type|enum)\s+(\w+)/.exec(
                    line,
                );
            spans.push({ start: index + 1, name: name?.[1] ?? null });
        }
    });
    const names = new Set();
    for (const line of change.lines) {
        const span = spans.filter((candidate) => candidate.start <= line).at(-1);
        if (!span?.name) return null;
        names.add(span.name);
    }
    return names;
}

/**
 * Picks the specs for `changes` ({ path, lines: Set | null, text: string[] }) from the tree `reader` reads.
 * Returns { unit, smoke }, maps of spec -> reasons, and `unmapped`, changed files no spec reaches.
 */
export function selectTests(changes, reader) {
    const unit = new Map();
    const smoke = new Map();
    const mapped = new Set();
    const pick = (map, spec, reason, file) => {
        if (!map.has(spec)) map.set(spec, new Set());
        map.get(spec).add(reason);
        mapped.add(file);
    };

    const viewFiles = reader.list('view').filter((file) => /\.(ts|vue|mjs)$/.test(file));
    const viewGraph = importGraph(viewFiles, reader);
    const unitSpecs = viewFiles.filter((file) => /^view\/__tests__\/.+\.spec\.ts$/.test(file));
    const smokeFiles = reader.list('smoke').filter((file) => !file.startsWith('smoke/fixtures/'));
    const smokeSpecs = smokeFiles.filter((file) => /^smoke\/tests\/.+\.smoke\.spec\.ts$/.test(file));
    const smokeModules = smokeFiles.filter((file) => /\.(ts|mjs)$/.test(file));
    const smokeGraph = importGraph(smokeModules, reader);
    const methods = clientMethods(reader);

    // A spec's text with the helpers it imports directly (not the index that re-exports them all).
    const specText = new Map(
        smokeSpecs.map((spec) => {
            const helpers = [...(smokeGraph.get(spec) ?? [])].filter((file) => !file.endsWith('/index.ts'));
            return [spec, [spec, ...helpers].map((file) => reader.read(file) ?? '').join('\n')];
        }),
    );
    const watched = new Map(smokeSpecs.map((spec) => [spec, watchedText(specText.get(spec))]));
    const watchers = smokeSpecs.filter((spec) => watched.get(spec) !== '');

    // Routes: page file -> route path, from the router in view/main.ts and the features that add their own.
    const routes = [];
    for (const file of viewFiles.filter((name) => /^view\/(main|features\/\w+\/index)\.ts$/.test(name))) {
        const text = reader.read(file) ?? '';
        const pageImports = new Map(
            [...text.matchAll(/import\s+(\w+)\s+from\s+'(\.\/[\w/]+\.vue)'/g)].map((m) => [m[1], m[2]]),
        );
        for (const match of text.matchAll(
            /path:\s*'([^']+)',\s*component:\s*(?:(\w+)|\(\)\s*=>\s*import\('(\.\/[\w/]+\.vue)'\))/g,
        )) {
            const page = match[3] ?? pageImports.get(match[2]);
            if (!page) continue;
            routes.push({
                route: match[1].replace(/\/:.*$/, ''),
                page: path.posix.join(path.posix.dirname(file), page),
            });
        }
    }
    const appReach = reachable(viewGraph, 'view/App.vue');
    const pageReach = new Map(routes.map(({ page }) => [page, reachable(viewGraph, page)]));

    const hooksNow = uiHooks(
        viewFiles
            .filter((file) => !file.startsWith('view/__tests__/'))
            .map((file) => reader.read(file) ?? '')
            .join('\n'),
    );

    const pickHelperUsers = (helper, names, reason, file) => {
        // Specs that use the helper (directly or through the index) and, when known, one of its changed exports.
        const queue = [{ helper, names }];
        const seen = new Set();
        while (queue.length > 0) {
            const { helper: current, names: currentNames } = queue.shift();
            const key = `${current}:${currentNames ? [...currentNames].join(',') : '*'}`;
            if (seen.has(key)) continue;
            seen.add(key);
            const base = path.posix.basename(current);
            for (const user of smokeModules) {
                if (user === current) continue;
                const text = reader.read(user) ?? '';
                const imports = (smokeGraph.get(user) ?? new Set()).has(current);
                const named = !imports && !current.endsWith('.ts') && text.includes(base);
                if (!imports && !named) continue;
                if (user.endsWith('/index.ts') && imports) {
                    queue.push({ helper: user, names: currentNames });
                    continue;
                }
                if (currentNames && ![...currentNames].some((name) => mentionsWord(text, name))) continue;
                if (smokeSpecs.includes(user)) {
                    pick(smoke, user, reason, file);
                } else if (named) {
                    // A helper that names a script by a constant: the specs that use that constant.
                    const constant = text
                        .split('\n')
                        .map((line) => new RegExp(`^export const (\\w+) = .*${escape(base)}`).exec(line)?.[1])
                        .filter(Boolean);
                    queue.push({ helper: user, names: constant.length > 0 ? new Set(constant) : null });
                } else {
                    queue.push({ helper: user, names: null });
                }
            }
        }
    };

    for (const change of changes) {
        const file = change.path;
        if (file.startsWith('view/')) {
            for (const spec of unitSpecs) {
                if (spec === file) {
                    pick(unit, spec, 'changed', file);
                    continue;
                }
                const chain = importChain(viewGraph, spec, file);
                if (chain) {
                    const via = chain.slice(1, -1);
                    pick(unit, spec, `imports ${file}${via.length > 0 ? ` via ${via.join(' > ')}` : ''}`, file);
                }
            }
            if (file.startsWith('view/__tests__/')) continue;
            pick(smoke, PERF_BUDGETS, `${file} is UI: budgets count requests per page`, file);
            if (change.text.some((line) => OPENS_CONNECTION.test(line))) {
                for (const spec of smokeSpecs.filter((name) => (reader.read(name) ?? '').includes("'networkidle'"))) {
                    pick(smoke, spec, `waits for networkidle; ${file} changes a worker or stream it opens`, file);
                }
            }
            const pages = routes.filter(({ page }) => pageReach.get(page)?.has(file));
            if (!appReach.has(file) && pages.length <= MAX_ROUTES) {
                for (const { route, page } of pages.filter(({ route }) => route !== '/')) {
                    for (const spec of smokeSpecs) {
                        if (mentionsRoute(reader.read(spec) ?? '', route)) {
                            pick(smoke, spec, `opens ${route} (${page}), which reaches ${file}`, file);
                        }
                    }
                }
            }
            const hooks = uiHooks(change.text.join('\n'));
            for (const [now, touched, mentions] of [
                [hooksNow.classes, hooks.classes, mentionsClass],
                [hooksNow.testIds, hooks.testIds, mentionsTestId],
            ]) {
                for (const name of [...touched].filter((candidate) => !now.has(candidate))) {
                    for (const spec of smokeSpecs.filter((candidate) => mentions(specText.get(candidate), name))) {
                        pick(smoke, spec, `looks for ${name}, which ${file} no longer has`, file);
                    }
                }
            }
            const called = calledPaths(change, methods);
            for (const apiPath of called) {
                for (const spec of watchers) {
                    if (mentionsPath(watched.get(spec), apiPath)) {
                        pick(smoke, spec, `watches ${apiPath} requests, which ${file} sends`, file);
                    }
                }
            }
            if (called.size > 0) {
                for (const spec of watchers.filter((candidate) => ALL_API_WATCH.test(watched.get(candidate)))) {
                    pick(smoke, spec, `counts every /api/ request; ${file} changes ${[...called].join(', ')}`, file);
                }
            }
        } else if (file.startsWith('smoke/')) {
            if (smokeSpecs.includes(file)) {
                pick(smoke, file, 'changed', file);
            } else {
                const names = file.endsWith('.ts') ? touchedExports(change, reader) : null;
                const what = names ? `${[...names].join(', ')} in ${file}` : file;
                pickHelperUsers(file, names, `uses ${what}`, file);
            }
        } else if (HTTP_ROUTES.some((prefix) => file.startsWith(prefix))) {
            pick(smoke, PERF_BUDGETS, `${file} serves HTTP: budgets count requests per page`, file);
            for (const apiPath of servedPaths(change, reader)) {
                for (const spec of smokeSpecs) {
                    if (mentionsPath(specText.get(spec), apiPath)) {
                        pick(smoke, spec, `calls ${apiPath}, which ${file} serves`, file);
                    }
                }
            }
        } else if (AGENT_JOB_CODE.some((prefix) => file.startsWith(prefix)) && file.endsWith('.rs')) {
            pickHelperUsers(AGENT_FIXTURES, null, `runs a fake agent; ${file} runs agent jobs`, file);
        } else if (DOC_PAGE.test(file)) {
            pick(unit, DOC_LINKS, `checks the links from and to ${file}`, file);
        }
    }

    const unmapped = changes.map((change) => change.path).filter((file) => !mapped.has(file));
    return { unit, smoke, unmapped };
}

function report({ unit, smoke, unmapped }, skipped, log = console.log) {
    for (const [title, map] of [
        ['UI unit specs', unit],
        ['Smoke specs', smoke],
    ]) {
        log(`${title} (${map.size}):`);
        for (const [spec, reasons] of [...map].sort(([a], [b]) => a.localeCompare(b))) {
            log(`  ${spec}`);
            for (const reason of reasons) log(`      ${reason}`);
        }
    }
    log(`Unmapped (${unmapped.length}): no UI unit or smoke spec reaches these; run their own tests (Rust: nextest)`);
    for (const file of unmapped) log(`  ${file}`);
    if (skipped > 0) log(`Skipped ${skipped} ticket file(s) under .tasks/`);
}

function parseArgs(argv) {
    /** @type {{ base: string, list: boolean, build: boolean, commit: string | null, files: string[] | null }} */
    const options = { base: 'main', list: false, build: true, commit: null, files: null };
    for (let i = 0; i < argv.length; i += 1) {
        const arg = argv[i];
        if (arg === '--list') options.list = true;
        else if (arg === '--no-build') options.build = false;
        else if (arg === '--base') options.base = argv[++i];
        else if (arg === '--commit') options.commit = argv[++i];
        else if (arg === '--files') options.files = argv.slice(i + 1);
        else throw new Error(`Unknown option ${arg}; see the header of scripts/changed-tests.mjs`);
        if (arg === '--files') break;
    }
    return options;
}

function changedFiles(options) {
    const git = (...args) =>
        execFileSync('git', args, { cwd: REPO_ROOT, encoding: 'utf8', maxBuffer: 64 * 1024 * 1024 });
    if (options.commit) {
        const reader = repoReader(REPO_ROOT, options.commit);
        return { reader, changes: parseDiff(git('diff', '-U0', '--no-renames', `${options.commit}^`, options.commit)) };
    }
    const reader = repoReader(REPO_ROOT);
    if (options.files) return { reader, changes: options.files.map((file) => wholeFile(file, reader)) };
    const base = git('merge-base', options.base, 'HEAD').trim();
    const changes = parseDiff(git('diff', '-U0', '--no-renames', base));
    const untracked = git('ls-files', '--others', '--exclude-standard').split('\n').filter(Boolean);
    return { reader, base, changes: [...changes, ...untracked.map((file) => wholeFile(file, reader))] };
}

function run(command, args) {
    console.log(`\n$ ${command} ${args.join(' ')}`);
    return spawnSync(command, args, { cwd: REPO_ROOT, stdio: 'inherit' }).status ?? 1;
}

function main() {
    const options = parseArgs(process.argv.slice(2));
    const { reader, base, changes } = changedFiles(options);
    const tickets = changes.filter((change) => change.path.startsWith('.tasks/'));
    const code = changes.filter((change) => !change.path.startsWith('.tasks/'));
    const against = options.commit
        ? `commit ${options.commit}`
        : base
          ? `${options.base} (merge base ${base.slice(0, 9)})`
          : 'the given files';
    console.log(`${code.length} changed file(s) against ${against}`);
    const selection = selectTests(code, reader);
    report(selection, tickets.length);
    if (options.list || options.commit) return 0;

    const env = ['NO_COLOR=1', 'FORCE_COLOR=0'];
    const vitest = (config, specs) =>
        run('env', [...env, 'npx', 'vitest', 'run', '--config', config, '--reporter', 'dot', ...specs]);
    let status = 0;
    if (selection.unit.size > 0) status = vitest('view/vitest.config.ts', [...selection.unit.keys()]);
    if (selection.smoke.size > 0) {
        const built = options.build ? run('npm', ['run', '-s', 'build:smoke']) : 0;
        const smoke = built === 0 ? vitest('smoke/vitest.config.ts', [...selection.smoke.keys()]) : built;
        status ||= smoke;
    }
    return status;
}

if (process.argv[1] && path.resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
    process.exitCode = main();
}
