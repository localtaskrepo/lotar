// next.yml's tagger (DEV-1412): tags the newest main commit whose Quality
// Assurance run succeeded as vX.Y.Z-next.N and dispatches release.yml on the
// tag. X.Y.Z is main's Cargo version, and only a commit that carries it is
// tagged, so release.yml's tag check passes. The newest next tag is retried
// within the hour, unless this run makes a newer one: dispatched again when its
// Release run never started, its failed jobs rerun when the run failed
// (DEV-1555). Older tags are left alone.

import { execFileSync } from 'node:child_process';
import { appendFileSync } from 'node:fs';
import { pathToFileURL } from 'node:url';

export function cargoVersion(manifest) {
    const match = /^version\s*=\s*"([^"]+)"/m.exec(manifest);
    if (!match) throw new Error('Cargo.toml has no version');
    return match[1];
}

// Two reruns after the first attempt; then the tag stays without a release.
const MAX_ATTEMPTS = 3;

// 'cancelled' is left out: someone stopped that run. A job GitHub gave no
// runner is cancelled too, but its run concludes as a failure.
function failed(run) {
    return run.status === 'completed' && ['failure', 'timed_out'].includes(run.conclusion);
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
// tags: every tag name. releaseRun(tag): the tag's newest Release run,
// { id, status, conclusion, attempt }, or undefined.
export function planNext({ version, commits, green, tags, releaseRun }) {
    if (tags.includes(`v${version}`)) {
        return {
            waiting: `v${version} is released already: no next build until main's Cargo.toml carries the next version (docs/release-guide.md, Release channels).`,
        };
    }
    const numbers = nextNumbers(tags, version);
    const last = numbers.length ? Math.max(...numbers) : 0;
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
    let retry = null;
    let rerun = null;
    // A new tag's build contains the last one's commits: retrying that too would
    // only take macOS runners from it (DEV-1561).
    if (last && !target) {
        const tag = `v${version}-next.${last}`;
        const release = releaseRun(tag);
        if (!release) {
            retry = tag;
        } else if (failed(release) && release.attempt < MAX_ATTEMPTS) {
            rerun = { tag, id: release.id, attempt: release.attempt + 1 };
        }
    }
    return { retry, rerun, target, tag: target ? `v${version}-next.${last + 1}` : null };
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
    const releaseRuns = JSON.parse(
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
            'databaseId,headBranch,status,conclusion,attempt',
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
        // Newest first; headBranch is the tag a Release run was started on.
        releaseRun: (tag) => {
            const found = releaseRuns.find((entry) => entry.headBranch === tag);
            return found && { ...found, id: found.databaseId };
        },
    });
    if (plan.waiting) {
        // Expected between a stable tag and the merged version bump: stay green,
        // so the repo health check does not report CI failing on main.
        console.log(`::notice::${plan.waiting}`);
        return;
    }
    const summary = [];
    if (!plan.target) {
        console.log(`No green commit on main with version ${version} newer than the last tag.`);
    } else {
        console.log(`Tagging ${plan.target} as ${plan.tag}`);
        gh('api', `repos/${repo}/git/refs`, '-f', `ref=refs/tags/${plan.tag}`, '-f', `sha=${plan.target}`);
        gh('workflow', 'run', 'release.yml', '--repo', repo, '--ref', plan.tag);
        summary.push(`### ${plan.tag}`, `Tagged \`${plan.target}\` and started the Release workflow.`);
    }
    if (plan.retry) {
        console.log(`${plan.retry} has no Release run: dispatching it again`);
        gh('workflow', 'run', 'release.yml', '--repo', repo, '--ref', plan.retry);
        summary.push(`### ${plan.retry}`, 'Its Release run had not started: dispatched it again.');
    }
    if (plan.rerun) {
        const { tag, id, attempt } = plan.rerun;
        console.log(`The Release run of ${tag} (${id}) failed: rerunning its failed jobs`);
        gh('run', 'rerun', String(id), '--repo', repo, '--failed');
        summary.push(
            `### ${tag}`,
            `Its Release run failed: started attempt ${attempt} of ${MAX_ATTEMPTS} for the failed jobs.`,
        );
    }
    if (summary.length && process.env.GITHUB_STEP_SUMMARY) {
        appendFileSync(process.env.GITHUB_STEP_SUMMARY, `${summary.join('\n')}\n`);
    }
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) main();
