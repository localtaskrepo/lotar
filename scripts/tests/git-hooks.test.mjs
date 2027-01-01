// DEV-162: the git hooks are read-only and only check what is being
// committed or pushed. Each case runs the real hook script in a throwaway
// repository that reuses this repo's tool configs and node_modules.
import assert from 'node:assert/strict';
import { execFileSync, spawnSync } from 'node:child_process';
import {
    copyFileSync,
    mkdirSync,
    mkdtempSync,
    readdirSync,
    readFileSync,
    renameSync,
    rmSync,
    symlinkSync,
    writeFileSync,
} from 'node:fs';
import { tmpdir } from 'node:os';
import path from 'node:path';
import test from 'node:test';
import { fileURLToPath } from 'node:url';

const ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '../..');
const CONFIGS = [
    'rustfmt.toml',
    '.prettierrc.json',
    '.prettierignore',
    'eslint.config.mjs',
    '.oxlintrc.json',
    'oxlintrc.standard.json',
    '.gitleaks.toml',
];

function git(cwd, ...args) {
    return execFileSync('git', args, { cwd, encoding: 'utf8', env: gitEnv() });
}

function gitEnv() {
    return {
        ...process.env,
        GIT_AUTHOR_NAME: 'Hook Test',
        GIT_AUTHOR_EMAIL: 'hooks@example.invalid',
        GIT_COMMITTER_NAME: 'Hook Test',
        GIT_COMMITTER_EMAIL: 'hooks@example.invalid',
        GIT_CONFIG_GLOBAL: '/dev/null',
        GIT_CONFIG_NOSYSTEM: '1',
    };
}

function fixtureRepo() {
    const dir = mkdtempSync(path.join(tmpdir(), 'lotar-hooks-'));
    git(dir, 'init', '-q', '-b', 'main');
    git(dir, 'config', 'commit.gpgsign', 'false');
    for (const file of CONFIGS) copyFileSync(path.join(ROOT, file), path.join(dir, file));
    symlinkSync(path.join(ROOT, 'node_modules'), path.join(dir, 'node_modules'), 'dir');
    writeFileSync(path.join(dir, '.gitignore'), 'node_modules\n');
    mkdirSync(path.join(dir, 'view'), { recursive: true });
    mkdirSync(path.join(dir, 'src'), { recursive: true });
    writeFileSync(path.join(dir, 'view/ok.ts'), "export const value = 'ok'\n");
    writeFileSync(path.join(dir, 'src/lib.rs'), 'pub fn value() -> u8 {\n    1\n}\n');
    git(dir, 'add', '-A');
    git(dir, 'commit', '-q', '-m', 'init');
    return dir;
}

function scanner() {
    return spawnSync('betterleaks', ['version']).status === 0 ? 'betterleaks' : 'gitleaks';
}

function runHook(dir, hook, input = '', env = {}) {
    return spawnSync('bash', [path.join(ROOT, '.githooks', hook)], {
        cwd: dir,
        input,
        encoding: 'utf8',
        env: { ...gitEnv(), ...env },
    });
}

// A HOME whose ~/Development/standards/scripts/supply-chain.ts stands in for the shared check (DEV-1334): it records
// its arguments and refuses as the real one does for a crate under 3 days old, without asking a registry.
function fakeStandardsHome(t) {
    const home = mkdtempSync(path.join(tmpdir(), 'lotar-hooks-home-'));
    t.after(() => rmSync(home, { recursive: true, force: true }));
    const scripts = path.join(home, 'Development/standards/scripts');
    mkdirSync(scripts, { recursive: true });
    const calls = path.join(home, 'calls');
    writeFileSync(
        path.join(scripts, 'supply-chain.ts'),
        `import { appendFileSync } from 'node:fs';
appendFileSync(${JSON.stringify(calls)}, JSON.stringify(process.argv.slice(2)) + '\\n');
console.log('Cargo.lock: serde_json 1.0.200 under 3 days old');
console.log('  cargo update -p serde_json@1.0.200 --precise 1.0.199');
process.exit(1);
`,
    );
    const recorded = () => {
        try {
            return readFileSync(calls, 'utf8')
                .trim()
                .split('\n')
                .filter(Boolean)
                .map((line) => JSON.parse(line));
        } catch {
            return [];
        }
    };
    return { home, recorded };
}

function snapshot(dir) {
    return {
        status: git(dir, 'status', '--porcelain=v1'),
        index: git(dir, 'diff', '--cached'),
        stash: git(dir, 'stash', 'list'),
    };
}

test('pre-commit passes clean staged files without touching the repository', (t) => {
    const dir = fixtureRepo();
    t.after(() => rmSync(dir, { recursive: true, force: true }));
    writeFileSync(path.join(dir, 'view/ok.ts'), "export const value = 'still ok'\n");
    git(dir, 'add', 'view/ok.ts');
    const before = snapshot(dir);
    const result = runHook(dir, 'pre-commit');
    assert.equal(result.status, 0, result.stdout + result.stderr);
    assert.deepEqual(snapshot(dir), before);
});

test('pre-commit blocks a staged secret when gitleaks is installed', (t) => {
    if (spawnSync(scanner(), ['version']).status !== 0) {
        t.skip('betterleaks or gitleaks not installed');
        return;
    }
    const dir = fixtureRepo();
    t.after(() => rmSync(dir, { recursive: true, force: true }));
    writeFileSync(path.join(dir, 'view/config.ts'), `export const secret = 'GOCSPX-${'a1B2c3D4e5'.repeat(3)}'\n`);
    git(dir, 'add', '-A');
    const result = runHook(dir, 'pre-commit');
    assert.equal(result.status, 1, result.stdout + result.stderr);
    assert.match(result.stdout + result.stderr, /google-oauth-client-secret/);
});

test('pre-commit rejects unformatted Rust and TypeScript without fixing them', (t) => {
    const dir = fixtureRepo();
    t.after(() => rmSync(dir, { recursive: true, force: true }));
    const badRust = 'pub fn value()->u8{1}\n';
    const badTs = 'export const value = "double quotes";\n';
    writeFileSync(path.join(dir, 'src/lib.rs'), badRust);
    writeFileSync(path.join(dir, 'view/ok.ts'), badTs);
    git(dir, 'add', '-A');
    const before = snapshot(dir);
    const result = runHook(dir, 'pre-commit');
    assert.equal(result.status, 1);
    assert.match(result.stdout, /Rust formatting: run 'rustfmt --edition 2024 src\/lib\.rs'/);
    assert.match(result.stdout, /Frontend formatting/);
    assert.equal(readFileSync(path.join(dir, 'src/lib.rs'), 'utf8'), badRust);
    assert.equal(readFileSync(path.join(dir, 'view/ok.ts'), 'utf8'), badTs);
    assert.deepEqual(snapshot(dir), before);
});

test('pre-commit blocks trailing whitespace and conflict markers in any staged file', (t) => {
    const dir = fixtureRepo();
    t.after(() => rmSync(dir, { recursive: true, force: true }));
    writeFileSync(path.join(dir, 'notes.txt'), 'trailing space \n');
    git(dir, 'add', 'notes.txt');
    const before = snapshot(dir);
    const result = runHook(dir, 'pre-commit');
    assert.equal(result.status, 1, result.stdout + result.stderr);
    assert.match(result.stdout, /notes\.txt:1: trailing whitespace/);
    assert.deepEqual(snapshot(dir), before);
});

test('pre-commit reports oxlint findings and leaves partially staged files alone', (t) => {
    const dir = fixtureRepo();
    t.after(() => rmSync(dir, { recursive: true, force: true }));
    writeFileSync(path.join(dir, 'view/ok.ts'), "const unused = 1\nexport const value = 'ok'\n");
    git(dir, 'add', 'view/ok.ts');
    writeFileSync(path.join(dir, 'view/ok.ts'), "const unused = 2\nexport const value = 'ok'\n");
    const before = snapshot(dir);
    const result = runHook(dir, 'pre-commit');
    assert.equal(result.status, 1);
    assert.match(result.stdout, /partially staged/);
    assert.match(result.stdout + result.stderr, /no-unused-vars/);
    assert.deepEqual(snapshot(dir), before);
});

test('pre-commit refuses a staged Cargo.lock the shared supply-chain check holds back (DEV-1334)', (t) => {
    const dir = fixtureRepo();
    t.after(() => rmSync(dir, { recursive: true, force: true }));
    const { home, recorded } = fakeStandardsHome(t);
    writeFileSync(path.join(dir, 'Cargo.lock'), 'version = 4\n');
    git(dir, 'add', 'Cargo.lock');
    const result = runHook(dir, 'pre-commit', '', { HOME: home, GATE_SUPPLY_CHAIN: '--urgent serde_json' });
    assert.equal(result.status, 1, result.stdout + result.stderr);
    assert.match(result.stdout, /cargo update -p serde_json@1\.0\.200 --precise 1\.0\.199/);
    assert.match(result.stdout, /Supply chain: hold back what it names/);
    assert.deepEqual(recorded(), [['--staged', '--file', 'Cargo.lock', '--urgent', 'serde_json']]);
});

test('pre-commit runs no supply-chain check without a lockfile change, and skips it without standards (DEV-1334)', (t) => {
    const dir = fixtureRepo();
    t.after(() => rmSync(dir, { recursive: true, force: true }));
    const { home, recorded } = fakeStandardsHome(t);
    writeFileSync(path.join(dir, 'view/ok.ts'), "export const value = 'still ok'\n");
    git(dir, 'add', 'view/ok.ts');
    const plain = runHook(dir, 'pre-commit', '', { HOME: home });
    assert.equal(plain.status, 0, plain.stdout + plain.stderr);
    assert.deepEqual(recorded(), []);

    const empty = mkdtempSync(path.join(tmpdir(), 'lotar-hooks-home-'));
    t.after(() => rmSync(empty, { recursive: true, force: true }));
    writeFileSync(path.join(dir, 'Cargo.lock'), 'version = 4\n');
    git(dir, 'add', 'Cargo.lock');
    const clone = runHook(dir, 'pre-commit', '', { HOME: empty });
    assert.equal(clone.status, 0, clone.stdout + clone.stderr);
    assert.match(clone.stdout, /supply-chain\.ts missing; skipped the 3-day release age check/);
});

test('pre-push skips all checks when only non-code files changed', (t) => {
    const dir = fixtureRepo();
    t.after(() => rmSync(dir, { recursive: true, force: true }));
    const base = git(dir, 'rev-parse', 'HEAD').trim();
    writeFileSync(path.join(dir, 'NOTES.md'), '# notes\n');
    git(dir, 'add', 'NOTES.md');
    git(dir, 'commit', '-q', '-m', 'docs');
    const head = git(dir, 'rev-parse', 'HEAD').trim();
    const started = Date.now();
    const result = runHook(dir, 'pre-push', `refs/heads/main ${head} refs/heads/main ${base}\n`);
    assert.equal(result.status, 0, result.stdout + result.stderr);
    assert.match(result.stdout, /nothing to check/);
    assert.ok(Date.now() - started < 5_000);
});

test('pre-push leaves the checks to CI for lotar merge/<ID> pushes only', (t) => {
    const dir = fixtureRepo();
    t.after(() => rmSync(dir, { recursive: true, force: true }));
    const base = git(dir, 'rev-parse', 'HEAD').trim();
    writeFileSync(path.join(dir, 'view/ok.ts'), 'export const value = "unformatted";\n');
    git(dir, 'commit', '-q', '-am', 'bad format');
    const head = git(dir, 'rev-parse', 'HEAD').trim();
    const merge = runHook(dir, 'pre-push', `${head} ${head} refs/heads/merge/DEV-1 ${'0'.repeat(40)}\n`);
    assert.equal(merge.status, 0, merge.stdout + merge.stderr);
    assert.match(merge.stdout, /CI runs the checks/);
    const mixed = runHook(
        dir,
        'pre-push',
        `${head} ${head} refs/heads/merge/DEV-1 ${'0'.repeat(40)}\nrefs/heads/main ${head} refs/heads/main ${base}\n`,
    );
    assert.equal(mixed.status, 1);
    assert.match(mixed.stdout, /Frontend checks failed/);
});

test('pre-push runs the frontend checks when frontend files changed', (t) => {
    const dir = fixtureRepo();
    t.after(() => rmSync(dir, { recursive: true, force: true }));
    const base = git(dir, 'rev-parse', 'HEAD').trim();
    writeFileSync(path.join(dir, 'view/ok.ts'), 'export const value = "unformatted";\n');
    git(dir, 'commit', '-q', '-am', 'bad format');
    const head = git(dir, 'rev-parse', 'HEAD').trim();
    const result = runHook(dir, 'pre-push', `refs/heads/main ${head} refs/heads/main ${base}\n`);
    assert.equal(result.status, 1);
    assert.match(result.stdout, /Frontend checks failed/);
    assert.doesNotMatch(result.stdout, /Rust/);
});

test('pre-push checks Rust from TMPDIR when the checkout is read-only', (t) => {
    const dir = fixtureRepo();
    const home = mkdtempSync(path.join(tmpdir(), 'lotar-hooks-home-'));
    const tmp = mkdtempSync(path.join(tmpdir(), 'lotar-hooks-tmp-'));
    t.after(() => {
        for (const made of [dir, home, tmp]) rmSync(made, { recursive: true, force: true });
    });
    const repo = path.join(home, 'repo');
    writeFileSync(
        path.join(dir, 'Cargo.toml'),
        '[package]\nname = "fixture"\nversion = "0.0.0"\nedition = "2024"\n\n[workspace]\n',
    );
    writeFileSync(path.join(dir, 'Cargo.lock'), 'version = 4\n\n[[package]]\nname = "fixture"\nversion = "0.0.0"\n');
    mkdirSync(path.join(dir, 'crates/a/tests'), { recursive: true });
    writeFileSync(path.join(dir, 'crates/a/tests/a.rs'), 'fn a() {}\n');
    git(dir, 'add', '-A');
    git(dir, 'commit', '-q', '-m', 'rust');
    renameSync(dir, repo);
    const base = git(repo, 'rev-parse', 'HEAD~1').trim();
    const push = `refs/heads/main ${git(repo, 'rev-parse', 'HEAD').trim()} refs/heads/main ${base}\n`;
    const prePush = () => {
        // CI sets CARGO_TERM_COLOR=always; the matches below are on plain text.
        const env = { ...gitEnv(), TMPDIR: tmp, CARGO_TERM_COLOR: 'never' };
        delete env.CARGO_TARGET_DIR;
        const hook = path.join(ROOT, '.githooks/pre-push');
        const result = spawnSync('bash', [hook], { cwd: repo, input: push, encoding: 'utf8', env });
        return { status: result.status, output: result.stdout + result.stderr };
    };
    const target = path.join(repo, 'target');

    const writable = prePush();
    assert.equal(writable.status, 0, writable.output);
    assert.ok(readdirSync(target).includes('debug'), 'builds in target when it can');

    // As in lotar's check_sandbox: no writes to target, no reads of the home folder's Cargo config.
    rmSync(target, { recursive: true });
    mkdirSync(target, { mode: 0o555 });
    mkdirSync(path.join(home, '.cargo'));
    writeFileSync(path.join(home, '.cargo/config.toml'), '', { mode: 0o000 });
    const readOnly = prePush();
    assert.equal(readOnly.status, 0, readOnly.output);
    assert.match(readOnly.output, /✓ Rust/);
    assert.deepEqual(readdirSync(target), []);

    writeFileSync(path.join(repo, 'src/lib.rs'), 'pub fn value() -> bool {\n    return true;\n}\n');
    const finding = prePush();
    assert.equal(finding.status, 1, finding.output);
    assert.match(finding.output, /src\/lib\.rs:2:5: error: unneeded `return`/);
    assert.deepEqual(readdirSync(tmp), []);
});
