import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { createRequire } from 'node:module';
import os from 'node:os';
import path from 'node:path';
import test from 'node:test';
import { parse } from 'yaml';
import { distTag } from '../npm-packages.mjs';

const workflow = parse(readFileSync(new URL('../../.github/workflows/release.yml', import.meta.url), 'utf8'));
const steps = workflow.jobs['update-release-page'].steps;
const renderer = steps.find((step) => step.uses?.startsWith('actions/github-script@'));
const AsyncFunction = Object.getPrototypeOf(async function () {}).constructor;
const run = new AsyncFunction('github', 'context', 'core', 'process', 'require', renderer.with.script);
const require = createRequire(new URL('../../package.json', import.meta.url));
const revision = 'a'.repeat(40);
const rootTree = 'b'.repeat(40);
const tasksTree = 'c'.repeat(40);
const tag = 'v0.9.1';
const markerCount = (body, marker) => body.split(marker).length - 1;

function fixture({
    body = '',
    subjects = ['DEV-109 Fix backlog ordering'],
    previous = true,
    snapshotError = false,
    types = { 109: 'Feature', 62: 'Bug', 63: 'Chore' },
    attachments = {},
    images = {},
    releaseTag = tag,
} = {}) {
    const updates = [];
    const calls = [];
    const warnings = [];
    // Blob contents by SHA: ticket YAML (DEV-177) and attachment images (DEV-225).
    const blobs = new Map();
    const ticketSha = (id) => id.toString(16).padStart(40, '0');
    for (const id of [109, 62, 63]) {
        const references = (attachments[id] ?? []).map((name) => `- attachment: ${name}`);
        const yaml = [`title: Ticket ${id}`, `status: Done`, ...(types[id] ? [`type: ${types[id]}`] : [])];
        if (references.length) yaml.push('references:', ...references);
        blobs.set(ticketSha(id), Buffer.from(`${yaml.join('\n')}\n`));
    }
    const imageEntries = Object.entries(images).map(([name, bytes], index) => {
        const sha = (index + 1).toString(16).padStart(40, 'e');
        blobs.set(sha, bytes);
        return { path: `DEV/@attachments/${name}`, type: 'blob', mode: '100644', sha };
    });
    const github = {
        rest: {
            repos: {
                getReleaseByTag: async (params) => {
                    assert.deepEqual(params, { owner: 'localtaskrepo', repo: 'lotar', tag: releaseTag });
                    return { data: { id: 17, body } };
                },
                listTags: async () => {
                    throw new Error('listTags must be paginated');
                },
                compareCommits: async (params) => {
                    assert.deepEqual(params, {
                        owner: 'localtaskrepo',
                        repo: 'lotar',
                        base: 'v0.9.0',
                        head: releaseTag,
                    });
                    return { data: { commits: subjects.map((message) => ({ commit: { message } })) } };
                },
                getCommit: async (params) => {
                    calls.push({ method: 'getCommit', ...params });
                    assert.equal(params.ref, releaseTag);
                    if (snapshotError) throw new Error('Snapshot API unavailable');
                    return { data: { sha: revision, commit: { tree: { sha: rootTree } } } };
                },
                updateRelease: async (params) => {
                    updates.push(params);
                    return { data: params };
                },
            },
            git: {
                getTree: async (params) => {
                    calls.push({ method: 'getTree', ...params });
                    if (params.tree_sha === revision || params.tree_sha === rootTree) {
                        return {
                            data: {
                                truncated: false,
                                tree: [{ path: '.tasks', type: 'tree', mode: '040000', sha: tasksTree }],
                            },
                        };
                    }
                    assert.equal(params.tree_sha, tasksTree, 'read only the release snapshot task subtree');
                    return {
                        data: {
                            truncated: false,
                            tree: [
                                ...[109, 62, 63].map((id) => ({
                                    path: `DEV/${id}.yml`,
                                    type: 'blob',
                                    mode: '100644',
                                    sha: ticketSha(id),
                                })),
                                ...imageEntries,
                            ],
                        },
                    };
                },
                getBlob: async (params) => {
                    calls.push({ method: 'getBlob', ...params });
                    assert.deepEqual(Object.keys(params).sort(), ['file_sha', 'owner', 'repo']);
                    const content = blobs.get(params.file_sha);
                    if (!content) throw new Error(`unknown blob ${params.file_sha}`);
                    return { data: { encoding: 'base64', content: content.toString('base64') } };
                },
            },
        },
        paginate: async (method, params) => {
            assert.equal(method, github.rest.repos.listTags);
            assert.deepEqual(params, { owner: 'localtaskrepo', repo: 'lotar', per_page: 100 });
            return [{ name: releaseTag }, ...(previous ? [{ name: 'v0.9.0' }] : [])];
        },
    };
    return {
        updates,
        calls,
        warnings,
        async render() {
            await run(
                github,
                { repo: { owner: 'localtaskrepo', repo: 'lotar' } },
                { warning: (message) => warnings.push(message) },
                { env: { GITHUB_REF_NAME: releaseTag } },
                require,
            );
            assert.equal(updates.length, 1, 'exactly one release-body write through the mocked client');
            assert.equal(updates[0].release_id, 17);
            assert.equal(updates[0].owner, 'localtaskrepo');
            assert.equal(updates[0].repo, 'lotar');
            return updates[0].body;
        },
    };
}

test('release job checks out its own trusted ref without persistent credentials', () => {
    const checkout = steps.findIndex((step) => step.uses?.startsWith('actions/checkout@'));
    assert.ok(checkout >= 0 && checkout < steps.indexOf(renderer));
    assert.equal(steps[checkout].with.ref, '${{ github.ref }}');
    assert.equal(steps[checkout].with['persist-credentials'], false);
});

test('actual workflow links all known mentions to immutable release files and preserves other sections', async () => {
    const retained =
        'Handwritten highlights remain here.\n\n**Full Changelog**: https://github.com/localtaskrepo/lotar/compare/v0.9.0...v0.9.1';
    const sample = fixture({
        body: retained,
        subjects: [
            'Security Pass DEV-109 and DEV-404',
            'DEV-62, DEV-63 Fix protocol\nIgnored commit body DEV-404',
            'A maintenance change',
        ],
    });
    const body = await sample.render();
    for (const id of [109, 62, 63]) {
        assert.ok(
            body.includes(`[DEV-${id}](https://github.com/localtaskrepo/lotar/blob/${revision}/.tasks/DEV/${id}.yml)`),
        );
    }
    assert.ok(body.includes('DEV-404'));
    assert.ok(!body.includes('[DEV-404]('));
    assert.ok(!body.includes('Ignored commit body'));
    assert.ok(body.includes(retained));
    assert.ok(body.includes(`releases/download/${tag}/lotar-${tag}-macos-arm64.tar.gz`));
    assert.ok(body.includes('mallox/lotar:0.9.1'));
    // Grouped by the type of the first ticket a subject names (DEV-177).
    const order = [
        '### Features',
        '- Security Pass',
        '### Bug fixes',
        '- [DEV-62]',
        '### Other changes',
        '- A maintenance change',
    ];
    for (let i = 1; i < order.length; i += 1) {
        assert.ok(body.indexOf(order[i - 1]) < body.indexOf(order[i]), `${order[i - 1]} before ${order[i]}`);
    }
    assert.ok(!body.includes('### Chores'), 'empty sections are left out');
    assert.equal(sample.warnings.length, 0);
    assert.ok(sample.calls.some((call) => call.method === 'getCommit'));
    assert.ok(
        sample.calls
            .filter((call) => call.method === 'getTree')
            .every((call) => ![tag, 'main'].includes(call.tree_sha)),
    );
});

test('workflow updates markers idempotently and treats replacement tokens as literal commit text', async () => {
    const retained = 'Release introduction.\n\n**Full Changelog**: https://example.com/compare';
    const subjects = ['DEV-109 Preserve $& and $1', 'DEV-62 <!-- COMMITS:END -->'];
    const once = await fixture({ body: retained, subjects }).render();
    const twice = await fixture({ body: once, subjects }).render();
    assert.equal(twice, once);
    assert.ok(twice.includes('$&'));
    assert.ok(twice.includes('$1'));
    assert.ok(twice.includes(retained));
    for (const marker of [
        '<!-- QUICK-LINKS:START -->',
        '<!-- QUICK-LINKS:END -->',
        '<!-- COMMITS:START -->',
        '<!-- COMMITS:END -->',
    ]) {
        assert.equal(markerCount(twice, marker), 1, marker);
    }
});

test('repeated commit subjects appear once on the release page (DEV-131)', async () => {
    const sample = fixture({
        subjects: [
            'DEV-118 Share automation parsing\n\nStep 1 only.',
            'DEV-62 Fix protocol',
            'DEV-118 Share automation parsing',
            'DEV-118 Share automation parsing  \nFollow-up body',
        ],
    });
    const body = await sample.render();
    assert.equal(body.split('Share automation parsing').length - 1, 1, body);
    assert.ok(body.indexOf('- [DEV-118]') < body.indexOf('- [DEV-62]'));
});

test('missing previous tag preserves first-release behavior without reading ticket files', async () => {
    const sample = fixture({ previous: false, body: 'Initial release highlights.' });
    const body = await sample.render();
    assert.ok(body.includes('_No previous tag found to compare against._'));
    assert.ok(body.includes('Initial release highlights.'));
    assert.equal(sample.calls.length, 0);
});

test('optional snapshot read failure warns but still renders downloads and commit text', async () => {
    const sample = fixture({ snapshotError: true, body: 'Keep me.' });
    const body = await sample.render();
    assert.ok(body.includes('DEV-109 Fix backlog ordering'));
    assert.ok(!body.includes('[DEV-109]('));
    assert.ok(body.includes('Download Quick Links'));
    assert.ok(body.includes('Keep me.'));
    assert.ok(sample.warnings.length > 0);
});

test('existing selection cap remains 100 subjects before alphabetical rendering', async () => {
    const subjects = Array.from({ length: 101 }, (_, index) => `DEV-109 Subject${String(index).padStart(3, '0')}`);
    const body = await fixture({ subjects }).render();
    assert.equal(
        body.split(`[DEV-109](https://github.com/localtaskrepo/lotar/blob/${revision}/.tasks/DEV/109.yml)`).length - 1,
        100,
    );
    assert.ok(!body.includes('Subject100'));
    assert.ok(body.includes('and 1 more'));
});

test('release renderer regression suite runs in the existing Node-enabled CI lanes', () => {
    const ci = parse(readFileSync(new URL('../../.github/workflows/ci.yml', import.meta.url), 'utf8'));
    for (const job of ['ui_tests', 'windows_checks']) {
        assert.ok(
            ci.jobs[job].steps.some((step) => step.run === 'npm run test:release'),
            job,
        );
    }
});

// 1x1 PNG header with a 640x120 size, and a 600x80 one for a scale-2 capture.
function png(width, height) {
    const bytes = Buffer.alloc(33);
    bytes.writeUInt32BE(0x89504e47, 0);
    bytes.writeUInt32BE(0x0d0a1a0a, 4);
    bytes.writeUInt32BE(13, 8);
    bytes.write('IHDR', 12, 'latin1');
    bytes.writeUInt32BE(width, 16);
    bytes.writeUInt32BE(height, 20);
    return bytes;
}

test('features come first, then bug fixes, chores and other changes (DEV-177)', async () => {
    const body = await fixture({
        subjects: ['DEV-63 Tidy the build', 'DEV-62 Fix a crash', 'Bump a dependency', 'DEV-109 Add themes'],
    }).render();
    const sections = [...body.matchAll(/^### (.+)$/gm)].map((match) => match[1]);
    assert.deepEqual(sections, ['Features', 'Bug fixes', 'Chores', 'Other changes']);
    assert.ok(body.indexOf('Add themes') < body.indexOf('Fix a crash'));
    assert.ok(body.indexOf('Fix a crash') < body.indexOf('Tidy the build'));
    assert.ok(body.indexOf('Tidy the build') < body.indexOf('Bump a dependency'));
});

test('tickets without a known type and unreadable tickets land in Other changes', async () => {
    const body = await fixture({ subjects: ['DEV-109 Mystery', 'DEV-62 Fix'], types: { 62: 'Bug' } }).render();
    assert.ok(body.indexOf('### Bug fixes') < body.indexOf('### Other changes'));
    assert.ok(body.indexOf('### Other changes') < body.indexOf('Mystery'));
});

test('feature tickets show up to two attached screenshots from the release snapshot (DEV-225)', async () => {
    const sample = fixture({
        subjects: ['DEV-109 Add themes', 'DEV-62 Fix a crash'],
        attachments: {
            109: ['notes.txt', 'theme-picker-2x.abc.png', 'missing.png', 'theme-dark.def.png', 'third.ghi.png'],
            62: ['crash.jkl.png'],
        },
        images: {
            'theme-picker-2x.abc.png': png(1200, 160),
            'theme-dark.def.png': png(2000, 400),
            'third.ghi.png': png(10, 10),
            'crash.jkl.png': png(10, 10),
        },
    });
    const body = await sample.render();
    const raw = `https://raw.githubusercontent.com/localtaskrepo/lotar/${revision}/.tasks/DEV/%40attachments`;
    assert.ok(body.includes(`<img src="${raw}/theme-picker-2x.abc.png" alt="DEV-109 Ticket 109" width="600">`), body);
    // Capped to the page width.
    assert.ok(body.includes(`<img src="${raw}/theme-dark.def.png" alt="DEV-109 Ticket 109" width="720">`));
    assert.ok(!body.includes('third.ghi.png'), 'at most two per feature');
    assert.ok(!body.includes('crash.jkl.png'), 'only features show screenshots');
    assert.ok(body.indexOf('Add themes') < body.indexOf('theme-picker-2x'));
    assert.equal(sample.warnings.length, 0);
});

test('screenshots are optional: an unreadable image is left out with a warning', async () => {
    const sample = fixture({
        subjects: ['DEV-109 Add themes'],
        attachments: { 109: ['broken.png'] },
        images: { 'broken.png': Buffer.from('not an image') },
    });
    const body = await sample.render();
    assert.ok(body.includes('Add themes'));
    assert.ok(!body.includes('<img'));
});

// Prereleases (DEV-290): a tag with a suffix is a GitHub prerelease, never the
// repository's latest release, and only npm `next` and Docker `next` carry it.
const isPrerelease = "${{ contains(github.ref_name, '-') }}";

test('prerelease tags are GitHub prereleases that never become the latest release', () => {
    const create = workflow.jobs['create-release'].steps.find((step) => step.uses?.startsWith('softprops/'));
    assert.equal(create.with.prerelease, isPrerelease);
    assert.equal(create.with.make_latest, "${{ !contains(github.ref_name, '-') }}");
    const uploads = workflow.jobs['build-and-release'].steps.filter((step) => step.uses?.startsWith('softprops/'));
    assert.equal(uploads.length, 1);
    for (const upload of uploads) {
        assert.equal(upload.with.prerelease, isPrerelease, upload.name);
        assert.equal(upload.with.make_latest, undefined, upload.name);
    }
});

test('the Scoop bucket and crates.io only get stable releases, a prerelease the lotar-next formula', () => {
    for (const job of ['update-scoop-bucket', 'publish-crates']) {
        assert.equal(workflow.jobs[job].if, "${{ !contains(github.ref_name, '-') }}", job);
    }
    for (const job of [
        'publish-docker-image',
        'publish-npm',
        'package-linux',
        'update-release-page',
        'update-homebrew-tap',
    ]) {
        assert.equal(workflow.jobs[job].if, undefined, job);
    }
    const meta = workflow.jobs['update-homebrew-tap'].steps.find((step) => step.run?.includes('formula='));
    assert.match(meta.run, /\*-\*\) formula=lotar-next ;;/);
    assert.match(meta.run, /\*\) formula=lotar ;;/);
});

test('next.yml dispatches the release on its tag, which only a tag ref publishes', () => {
    const next = parse(readFileSync(new URL('../../.github/workflows/next.yml', import.meta.url), 'utf8'));
    const run = next.jobs['tag-next'].steps.map((step) => step.run ?? '').join('\n');
    // The workflow token's tag starts no workflow by itself (DEV-1412).
    assert.match(run, /node \.github\/scripts\/next-prerelease\.mjs/);
    const script = readFileSync(new URL('../../.github/scripts/next-prerelease.mjs', import.meta.url), 'utf8');
    assert.match(script, /gh\('workflow', 'run', 'release\.yml', '--repo', repo, '--ref', plan\.tag\)/);
    // Only the failed jobs: a full rerun would build and sign archives again that npm may already carry (DEV-1555).
    assert.match(script, /gh\('run', 'rerun', String\(id\), '--repo', repo, '--failed'\)/);
    assert.equal(next.jobs['tag-next'].permissions.actions, 'write');
    assert.ok('workflow_dispatch' in workflow.on);
    assert.equal(workflow.jobs['require-qa-green'].if, "${{ github.ref_type == 'tag' }}");
});

test('a failed next build starts next.yml from its last job, a stable release never (DEV-1641)', () => {
    const job = workflow.jobs['retry-next'];
    // After every other job, so the run ends with it and next.yml can rerun it.
    assert.deepEqual(new Set(job.needs), new Set(Object.keys(workflow.jobs).filter((name) => name !== 'retry-next')));
    // A job without a runner has the undocumented result 'abandoned' here, though the
    // API and the run page call it cancelled: v0.18.0-next.8 was not retried (DEV-1665).
    assert.equal(
        job.if,
        "${{ always() && github.ref_type == 'tag' && contains(github.ref_name, '-next.') && (contains(needs.*.result, 'failure') || contains(needs.*.result, 'cancelled') || contains(needs.*.result, 'abandoned')) }}",
    );
    assert.deepEqual(job.permissions, { actions: 'write' });
    assert.match(job.steps[0].run, /gh workflow run next\.yml .*--ref main -f after_run="\$GITHUB_RUN_ID"/);
    const next = parse(readFileSync(new URL('../../.github/workflows/next.yml', import.meta.url), 'utf8'));
    assert.ok('after_run' in next.on.workflow_dispatch.inputs);
    assert.equal(next.jobs['tag-next'].steps.at(-1).env.AFTER_RUN, '${{ inputs.after_run }}');
});

test('a green Quality Assurance run on main starts next.yml, which waits before it tags (DEV-1763)', () => {
    const read = (name) => parse(readFileSync(new URL(`../../.github/workflows/${name}`, import.meta.url), 'utf8'));
    const next = read('next.yml');
    assert.deepEqual(next.on.workflow_run, {
        workflows: [read('ci.yml').name],
        types: ['completed'],
        branches: ['main'],
    });
    assert.ok(next.on.schedule.length);
    const { wait, 'tag-next': tag } = next.jobs;
    assert.match(wait.if, /workflow_run\.event == 'push' && github\.event\.workflow_run\.conclusion == 'success'/);
    assert.match(wait.steps.at(-1).run, /next-prerelease\.mjs --wait$/);
    assert.equal(tag.needs, 'wait');
    // A retry's dispatch skips the wait; a Quality Assurance run that isn't green tags nothing.
    assert.equal(
        tag.if,
        "${{ !cancelled() && (github.event_name == 'workflow_dispatch' || needs.wait.result == 'success') }}",
    );
    // A waiting run must not hold back a retry.
    assert.equal(next.concurrency, undefined);
    assert.notEqual(wait.concurrency.group, tag.concurrency.group);
    // The write token never runs another branch's code.
    for (const job of [wait, tag]) assert.equal(job.steps[0].with.ref, 'main');
});

test('Docker pushes the version, then moves the channel npm uses for its dist-tag', () => {
    const push = workflow.jobs['publish-docker-image'].steps.find((step) =>
        step.uses?.startsWith('docker/build-push-action@'),
    );
    assert.equal(push.with.tags, 'mallox/lotar:${{ steps.release_meta.outputs.version }}');
    const move = workflow.jobs['move-docker-channel'];
    assert.equal(move.needs, 'publish-docker-image');
    const tag = move.steps.find((step) => step.name === 'Move channel tag');
    assert.match(tag.run, /imagetools create --tag "mallox\/lotar:\$\{CHANNEL\}" "mallox\/lotar:\$\{VERSION\}"/);
});

test('only a next build newer than the published one moves npm, Docker and Homebrew `next` (DEV-1412)', () => {
    const gated = "${{ steps.channel.outputs.move == 'true' }}";
    const check = (job, reads) => {
        const { concurrency, steps: jobSteps } = workflow.jobs[job];
        // Check and write in one job, one next run at a time; stable tags are not queued.
        assert.equal(
            concurrency.group,
            `\${{ contains(github.ref_name, '-next.') && 'next-channel-${job.split('-')[1]}' || format('release-${job.split('-')[1]}-{0}', github.ref_name) }}`,
        );
        assert.equal(concurrency['cancel-in-progress'], false, job);
        const at = jobSteps.findIndex((step) => step.id === 'channel');
        assert.ok(at >= 0, job);
        assert.match(jobSteps[at].run, reads, job);
        assert.match(jobSteps[at].run, /node \.github\/scripts\/next-channel\.mjs "\$TAG" "\$published"/);
        return jobSteps.slice(at + 1);
    };
    const npm = check('publish-npm', /npm view @localtaskrepo\/lotar@next version/);
    assert.equal(npm.find((step) => step.name === 'Publish packages').if, gated);
    assert.equal(npm.at(-1).name, 'Wait until the registry shows the dist-tag');
    for (const step of check('move-docker-channel', /org\.opencontainers\.image\.version/)) {
        assert.equal(step.if, gated, step.name);
    }
    for (const step of check('update-homebrew-tap', /tap\/Formula\/lotar-next\.rb/)) {
        assert.equal(step.if, gated, step.name);
    }
});

test(
    'npm waits for its dist-tag only after publishing; a rerun of an older stable passes (DEV-1436)',
    { skip: process.platform === 'win32' && 'runs the workflow steps with bash' },
    () => {
        const jobSteps = workflow.jobs['publish-npm'].steps;
        const publish = jobSteps.find((step) => step.name === 'Publish packages');
        const wait = jobSteps.find((step) => step.name === 'Wait until the registry shows the dist-tag');
        assert.equal(wait.if, `\${{ steps.publish.outputs.published == 'true' }}`);
        assert.equal(publish.id, 'publish');
        const dir = mkdtempSync(path.join(os.tmpdir(), 'lotar-npm-publish-'));
        try {
            const bin = path.join(dir, 'bin');
            mkdirSync(bin);
            // `npm view <name>@<version>` succeeds for versions in $PUBLISHED; `npm view <pkg>@<tag>`
            // prints $SHOWN; `npm publish` is logged.
            writeFileSync(
                path.join(bin, 'npm'),
                [
                    '#!/bin/sh',
                    'if [ "$1" = publish ]; then echo "publish $PWD" >> "$LOG"; exit 0; fi',
                    'case "$2" in',
                    '  *@latest|*@next) echo "$SHOWN" ;;',
                    '  *) for v in $PUBLISHED; do [ "$2" = "$v" ] && { echo ok; exit 0; }; done; exit 1 ;;',
                    'esac',
                ].join('\n'),
                { mode: 0o755 },
            );
            const runStep = (step, env) =>
                spawnSync('bash', ['-c', step.run], {
                    cwd: dir,
                    env: { ...process.env, PATH: `${bin}:${process.env.PATH}`, LOG: path.join(dir, 'log'), ...env },
                    encoding: 'utf8',
                });
            const order = (version, tag) =>
                writeFileSync(
                    path.join(dir, 'npm-dist', 'publish-order.json'),
                    JSON.stringify({
                        version,
                        distTag: tag,
                        packages: [
                            { name: '@localtaskrepo/lotar-linux-x64', dir: 'linux' },
                            { name: '@localtaskrepo/lotar', dir: 'main' },
                        ],
                    }),
                );
            for (const sub of ['npm-dist', 'linux', 'main']) mkdirSync(path.join(dir, sub));

            // Rerun of 0.17.0 after 0.18.0: nothing to publish, `latest` stays 0.18.0, no wait.
            order('0.17.0', 'latest');
            const rerunOut = path.join(dir, 'rerun.out');
            const rerun = runStep(publish, {
                GITHUB_OUTPUT: rerunOut,
                PUBLISHED: '@localtaskrepo/lotar-linux-x64@0.17.0 @localtaskrepo/lotar@0.17.0',
                SHOWN: '0.18.0',
            });
            assert.equal(rerun.status, 0, rerun.stderr);
            assert.doesNotMatch(readFileSync(rerunOut, { encoding: 'utf8', flag: 'a+' }), /published=true/);

            // A new next build publishes, then waits until `next` shows it.
            order('0.19.0-next.3', 'next');
            const nextOut = path.join(dir, 'next.out');
            const next = runStep(publish, { GITHUB_OUTPUT: nextOut, PUBLISHED: '', SHOWN: '0.19.0-next.2' });
            assert.equal(next.status, 0, next.stderr);
            assert.match(readFileSync(nextOut, 'utf8'), /^published=true$/m);
            assert.equal(readFileSync(path.join(dir, 'log'), 'utf8').trim().split('\n').length, 2);
            const waited = runStep(wait, { SHOWN: '0.19.0-next.3' });
            assert.equal(waited.status, 0, waited.stderr);
        } finally {
            rmSync(dir, { recursive: true, force: true });
        }
    },
);

test(
    'the Docker channel matches the npm dist-tag for stable and prerelease tags',
    { skip: process.platform === 'win32' && 'runs the workflow step with a POSIX shell' },
    () => {
        const meta = workflow.jobs['publish-docker-image'].steps.find((step) => step.id === 'release_meta');
        const dir = mkdtempSync(path.join(os.tmpdir(), 'lotar-release-meta-'));
        try {
            for (const tag of ['v1.2.0', 'v1.2.0-rc.1', 'v1.2.0-beta.2.x']) {
                const output = path.join(dir, `${tag}.out`);
                const run = spawnSync('sh', ['-c', meta.run], {
                    env: { ...process.env, GITHUB_REF_NAME: tag, GITHUB_OUTPUT: output },
                    encoding: 'utf8',
                });
                assert.equal(run.status, 0, run.stderr);
                const values = Object.fromEntries(
                    readFileSync(output, 'utf8')
                        .trim()
                        .split('\n')
                        .map((line) => line.split('=')),
                );
                const version = tag.slice(1);
                assert.deepEqual(values, { tag, version, channel: distTag(version) }, tag);
            }
        } finally {
            rmSync(dir, { recursive: true, force: true });
        }
    },
);

test('a prerelease page installs its own version with the install scripts', async () => {
    const stable = await fixture().render();
    assert.ok(stable.includes('`curl -fsSL https://localtaskrepo.github.io/lotar/install.sh | sh`'));
    assert.ok(stable.includes('`irm https://localtaskrepo.github.io/lotar/install.ps1 | iex`'));

    const rc = 'v1.0.0-rc.1';
    const body = await fixture({ releaseTag: rc }).render();
    assert.ok(body.includes(`install.sh | sh -s -- --version ${rc}\``), body);
    assert.ok(
        body.includes(`\`$env:LOTAR_VERSION = '${rc}'; irm https://localtaskrepo.github.io/lotar/install.ps1 | iex\``),
    );
    assert.ok(!body.includes('install.sh | sh`'));
    assert.ok(body.includes('@localtaskrepo/lotar@1.0.0-rc.1'));
    assert.ok(body.includes('mallox/lotar:1.0.0-rc.1'));
});

// Docker image (DEV-289): git-backed commands need git, a mounted repository
// owned by another UID must be trusted, and tasks must stay inside the repo.
const dockerfile = readFileSync(new URL('../../Dockerfile', import.meta.url), 'utf8');
const entrypoint = readFileSync(new URL('../../packaging/docker-entrypoint.sh', import.meta.url), 'utf8');

test('the Docker image ships git, trusts mounted repositories, and runs as any UID', () => {
    const runtime = dockerfile.slice(dockerfile.indexOf(' AS runtime'));
    assert.ok(!/^FROM scratch/m.test(dockerfile), 'a scratch image has no git and no /bin/sh');
    assert.match(runtime, /apk add --no-cache git\b/);
    assert.match(runtime, /git config --system --add safe\.directory '\*'/);
    assert.match(runtime, /chmod 1777 \/home\/lotar/);
    assert.match(runtime, /^ENV HOME=\/home\/lotar$/m);
    assert.match(runtime, /COPY --chmod=0755 packaging\/docker-entrypoint\.sh \/usr\/local\/bin\/docker-entrypoint/);
    assert.match(runtime, /^ENTRYPOINT \["\/usr\/local\/bin\/docker-entrypoint"\]$/m);
    // An anonymous /tasks volume would always look mounted to the entrypoint.
    assert.match(runtime, /^VOLUME \["\/workspace"\]$/m);
    assert.ok(!/LOTAR_TASKS_DIR/.test(runtime), 'tasks are found in the mounted repository');
    assert.match(entrypoint, /^exec \/usr\/local\/bin\/lotar "\$@"$/m);
});

test(
    'the Docker entrypoint uses /tasks only when it is mounted and the repository has no tasks',
    { skip: process.platform === 'win32' && 'runs the entrypoint with a POSIX shell' },
    () => {
        const dir = mkdtempSync(path.join(os.tmpdir(), 'lotar-entrypoint-'));
        try {
            const mounts = path.join(dir, 'mountinfo');
            const mounted = '36 35 0:30 / /tasks rw,relatime - virtiofs tasks rw\n';
            const unmounted = '36 35 0:30 / /workspace rw,relatime - virtiofs workspace rw\n';
            // The script with its mount table and lotar swapped for test doubles.
            const script = entrypoint
                .replace('/proc/self/mountinfo', '"$MOUNTINFO"')
                .replace('exec /usr/local/bin/lotar "$@"', 'printf "%s|%s" "${LOTAR_TASKS_DIR:-}" "$*"');
            const repo = path.join(dir, 'repo');
            const nested = path.join(repo, 'src');
            const bare = path.join(dir, 'bare');
            for (const folder of [path.join(repo, '.tasks'), nested, bare]) mkdirSync(folder, { recursive: true });
            writeFileSync(path.join(repo, '.tasks', 'config.yml'), '');
            const run = (cwd, table, env = {}) => {
                writeFileSync(mounts, table);
                const result = spawnSync('sh', ['-c', script, 'docker-entrypoint', 'list', '--format', 'json'], {
                    cwd,
                    env: { PATH: process.env.PATH, MOUNTINFO: mounts, ...env },
                    encoding: 'utf8',
                });
                assert.equal(result.status, 0, result.stderr);
                return result.stdout;
            };
            assert.equal(run(bare, mounted), '/tasks|list --format json');
            assert.equal(run(bare, unmounted), '|list --format json');
            assert.equal(run(repo, mounted), '|list --format json');
            assert.equal(run(nested, mounted), '|list --format json', 'a parent .tasks counts');
            assert.equal(run(bare, mounted, { LOTAR_TASKS_DIR: '/data' }), '/data|list --format json');
        } finally {
            rmSync(dir, { recursive: true, force: true });
        }
    },
);
