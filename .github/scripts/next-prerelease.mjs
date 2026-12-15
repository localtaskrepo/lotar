// next.yml's tagger (DEV-1412): tags the newest main commit whose Quality
// Assurance run succeeded as vX.Y.Z-next.N and dispatches release.yml on the
// tag. X.Y.Z is main's Cargo version, and only a commit that carries it is
// tagged, so release.yml's tag check passes. The newest next tag whose Release
// run never started is dispatched again: a failed dispatch is retried within
// the hour.

import { execFileSync } from 'node:child_process';
import { appendFileSync } from 'node:fs';
import { pathToFileURL } from 'node:url';

export function cargoVersion(manifest) {
    const match = /^version\s*=\s*"([^"]+)"/m.exec(manifest);
    if (!match) throw new Error('Cargo.toml has no version');
    return match[1];
}

function nextNumbers(tags, version) {
    const prefix = `v${version}-next.`;
    return tags
        .filter((tag) => tag.startsWith(prefix) && /^[0-9]+$/.test(tag.slice(prefix.length)))
        .map((tag) => Number(tag.slice(prefix.length)));
}

// commits: main's first-parent history, newest first, each
// { sha, version, tagged } (tagged: a v* tag holds it).
// green: the shas whose Quality Assurance run succeeded.
// tags: every tag name. releaseRuns(sha): whether a Release run exists for it.
// tagCommit(tag): the commit a tag points at.
export function planNext({ version, commits, green, tags, releaseRuns, tagCommit }) {
    if (tags.includes(`v${version}`)) {
        return {
            waiting: `v${version} is released already: no next build until main's Cargo.toml carries the next version (docs/release-guide.md, Release channels).`,
        };
    }
    const numbers = nextNumbers(tags, version);
    const last = numbers.length ? Math.max(...numbers) : 0;
    let retry = null;
    if (last) {
        const tag = `v${version}-next.${last}`;
        if (!releaseRuns(tagCommit(tag))) retry = tag;
    }
    let target = null;
    for (const commit of commits) {
        // A tag ends the search: everything older went out already. So does a
        // commit with another version: an older one is released or would fail
        // release.yml's tag check.
        if (commit.tagged || commit.version !== version) break;
        if (green.has(commit.sha)) {
            target = commit.sha;
            break;
        }
    }
    return { retry, target, tag: target ? `v${version}-next.${last + 1}` : null };
}

function run(command, args) {
    return execFileSync(command, args, { encoding: 'utf8' }).trim();
}

function lines(text) {
    return text.split('\n').filter(Boolean);
}

function main() {
    const repo = process.env.GITHUB_REPOSITORY;
    const git = (...args) => run('git', args);
    const gh = (...args) => run('gh', args);
    const version = cargoVersion(git('show', 'HEAD:Cargo.toml'));
    const releaseShas = new Set(
        lines(
            gh(
                'run',
                'list',
                '--repo',
                repo,
                '--workflow',
                'release.yml',
                '--limit',
                '100',
                '--json',
                'headSha',
                '--jq',
                '.[].headSha',
            ),
        ),
    );
    const commits = lines(git('rev-list', '--first-parent', '--max-count=50', 'HEAD')).map((sha) => ({
        sha,
        version: cargoVersion(git('show', `${sha}:Cargo.toml`)),
        tagged: git('tag', '--points-at', sha, '--list', 'v*') !== '',
    }));
    const green = new Set(
        lines(
            gh(
                'run',
                'list',
                '--repo',
                repo,
                '--workflow',
                'ci.yml',
                '--branch',
                'main',
                '--status',
                'success',
                '--limit',
                '100',
                '--json',
                'headSha',
                '--jq',
                '.[].headSha',
            ),
        ),
    );
    const plan = planNext({
        version,
        commits,
        green,
        tags: lines(git('tag', '--list', 'v*')),
        releaseRuns: (sha) => releaseShas.has(sha),
        tagCommit: (tag) => git('rev-list', '-n', '1', tag),
    });
    if (plan.waiting) {
        // Expected between a stable tag and the merged version bump: stay green,
        // so the repo health check does not report CI failing on main.
        console.log(`::notice::${plan.waiting}`);
        return;
    }
    const summary = [];
    if (plan.retry) {
        console.log(`${plan.retry} has no Release run: dispatching it again`);
        gh('workflow', 'run', 'release.yml', '--repo', repo, '--ref', plan.retry);
        summary.push(`### ${plan.retry}`, 'Its Release run had not started: dispatched it again.');
    }
    if (!plan.target) {
        console.log(`No green commit on main with version ${version} newer than the last tag.`);
    } else {
        console.log(`Tagging ${plan.target} as ${plan.tag}`);
        gh('api', `repos/${repo}/git/refs`, '-f', `ref=refs/tags/${plan.tag}`, '-f', `sha=${plan.target}`);
        gh('workflow', 'run', 'release.yml', '--repo', repo, '--ref', plan.tag);
        summary.push(`### ${plan.tag}`, `Tagged \`${plan.target}\` and started the Release workflow.`);
    }
    if (summary.length && process.env.GITHUB_STEP_SUMMARY) {
        appendFileSync(process.env.GITHUB_STEP_SUMMARY, `${summary.join('\n')}\n`);
    }
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) main();
