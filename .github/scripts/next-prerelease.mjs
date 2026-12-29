// next.yml's tagger (DEV-1412): tags the newest main commit whose Quality
// Assurance run succeeded as vX.Y.Z-next.N and dispatches release.yml on the
// tag. X.Y.Z is main's Cargo version, and only a commit that carries it is
// tagged, so release.yml's tag check passes. The newest next tag is retried:
// dispatched again when its Release run never started, its failed jobs rerun
// when the run failed (DEV-1555). A newer commit's tag replaces that retry
// (DEV-1561), except when GitHub gave a job no runner: that build is retried
// first, and no tag is made while the newest one still builds, so two builds
// never compete for macOS runners (DEV-1641). Older tags are left alone.
// GitHub refuses the workflow token a tag on a commit whose workflow files
// differ from main's tip, so such a commit gets none (DEV-2247).
//
// AFTER_RUN: the failed Release run that dispatched next.yml from its last job;
// the script waits until that run has ended, as only an ended run can be rerun.
//
// --wait (next.yml's first job, DEV-1763) tags nothing: it ends when a new tag
// may follow the last one, at most one an hour and never two builds at once.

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

// jobs: the jobs of a failed run's last attempt. GitHub cancels a job it finds
// no runner for. A failed job next to it means the build itself failed:
// fail-fast also cancels a matrix job that still waits for its runner.
export function gotNoRunner(jobs) {
    return (
        jobs.some((job) => job.conclusion === 'cancelled' && job.runner_id === 0) &&
        !jobs.some((job) => ['failure', 'timed_out'].includes(job.conclusion))
    );
}

function nextNumbers(tags, version) {
    const prefix = `v${version}-next.`;
    return tags
        .filter((tag) => tag.startsWith(prefix) && /^[0-9]+$/.test(tag.slice(prefix.length)))
        .map((tag) => Number(tag.slice(prefix.length)));
}

// commits: main's first-parent history, newest first, each
// { sha, version, tagged, workflows } (tagged: a v* tag holds it; workflows:
// identifies the content of its .github/workflows).
// green: the shas whose Quality Assurance run succeeded.
// tags: every tag name. releaseRun(tag): the tag's newest Release run,
// { id, status, conclusion, attempt, noRunner }, or undefined.
// rerunRefused: GitHub refused the planned rerun, so plan without one.
// held in the result: the newest green commit, when its workflow files differ
// from the tip's. No older commit takes its place.
export function planNext({ version, commits, green, tags, releaseRun, rerunRefused = false }) {
    if (tags.includes(`v${version}`)) {
        return {
            waiting: `v${version} is released already: no next build until main's Cargo.toml carries the next version (docs/release-guide.md, Release channels).`,
        };
    }
    const numbers = nextNumbers(tags, version);
    const last = numbers.length ? Math.max(...numbers) : 0;
    let target = null;
    let held = null;
    for (const commit of commits) {
        // A tag ends the search: everything older went out already. So does a
        // commit with another version: an older one is released or would fail
        // release.yml's tag check.
        if (commit.tagged || commit.version !== version) break;
        if (green.has(commit.sha)) {
            if (commit.workflows === commits[0].workflows) target = commit.sha;
            else held = commit.sha;
            break;
        }
    }
    let retry = null;
    let rerun = null;
    if (last) {
        const tag = `v${version}-next.${last}`;
        const release = releaseRun(tag);
        const canRerun = release && failed(release) && release.attempt < MAX_ATTEMPTS && !rerunRefused;
        // Still building, or due another try at a runner: a newer tag waits.
        if (release && (release.status !== 'completed' || (canRerun && release.noRunner))) target = null;
        // Otherwise a new tag's build, which contains the last one's commits, replaces its retry.
        if (!target && !release) retry = tag;
        if (!target && canRerun) rerun = { tag, id: release.id, attempt: release.attempt + 1 };
    }
    return { held, retry, rerun, target, tag: target ? `v${version}-next.${last + 1}` : null };
}

const MINUTE = 60_000;

// Why a new tag has to wait, or null. release: the newest next build's Release
// run, { status, conclusion, attempt, createdAt, updatedAt }, or undefined.
export function holdReason(release, now) {
    if (!release) return null;
    if (release.status !== 'completed') return 'still builds';
    if (failed(release)) {
        // Its last job starts next.yml for the retry (DEV-1641), which goes
        // first. Without that start, the job after this wait retries it.
        const retryDue = release.attempt < MAX_ATTEMPTS && now - Date.parse(release.updatedAt) < 10 * MINUTE;
        return retryDue ? 'failed and is due a retry' : null;
    }
    if (release.conclusion !== 'success') return null;
    // A rerun keeps createdAt, so this is the age of the tag.
    return now - Date.parse(release.createdAt) < 60 * MINUTE ? 'is less than an hour old' : null;
}

function run(command, args) {
    return execFileSync(command, args, { encoding: 'utf8' }).trim();
}

function lines(text) {
    return text.split('\n').filter(Boolean);
}

function sleep(seconds) {
    Atomics.wait(new Int32Array(new SharedArrayBuffer(4)), 0, 0, seconds * 1000);
}

// The run ends seconds after its last job. After five minutes the plan goes on
// without waiting: it then sees a running build and leaves it to the next run.
function waitForEnd(status) {
    const seconds = Number(process.env.POLL_SECONDS ?? 5);
    for (let poll = 0; poll < 60 && status() !== 'completed'; poll += 1) {
        sleep(seconds);
    }
}

// Five hours at most, as GitHub stops a job after six.
function waitForTurn() {
    const seconds = Number(process.env.POLL_SECONDS ?? 60);
    let shown = '';
    for (let poll = 0; poll < 300; poll += 1) {
        let reason;
        try {
            const args = ['run', 'list', '--repo', process.env.GITHUB_REPOSITORY, '--workflow', 'release.yml'];
            const fields = 'headBranch,status,conclusion,attempt,createdAt,updatedAt';
            const runs = JSON.parse(run('gh', [...args, '--limit', '100', '--json', fields]));
            const release = runs.find((entry) => /^v.+-next\.[0-9]+$/.test(entry.headBranch));
            const hold = holdReason(release, Date.now());
            if (!hold) return;
            reason = `${release.headBranch} ${hold}`;
        } catch (error) {
            reason = `GitHub did not answer: ${error.message}`;
        }
        if (reason !== shown) console.log(`Waiting: ${reason}`);
        shown = reason;
        sleep(seconds);
    }
    console.log('::warning::Stopped waiting after five hours');
}

function noticeHeld(sha) {
    // Expected after a workflow change: stay green, as the next green commit ends it.
    console.log(
        `::notice::No next build of ${sha}: main has changed its workflow files since, and GitHub refuses the tag. It waits for a green commit with main's workflow files (docs/release-guide.md, Release channels).`,
    );
}

function main() {
    const repo = process.env.GITHUB_REPOSITORY;
    const git = (...args) => run('git', args);
    const gh = (...args) => run('gh', args);
    // The tree's id; empty without the directory.
    const workflows = (commit) => git('ls-tree', '--full-tree', commit, '.github/workflows');
    const afterRun = process.env.AFTER_RUN;
    if (afterRun) {
        if (!/^[0-9]+$/.test(afterRun)) throw new Error(`AFTER_RUN is not a run id: ${afterRun}`);
        waitForEnd(() => gh('api', `repos/${repo}/actions/runs/${afterRun}`, '--jq', '.status'));
    }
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
        workflows: workflows(sha),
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
    const state = {
        version,
        commits,
        green,
        tags: lines(git('tag', '--list', 'v*')),
        // Newest first; headBranch is the tag a Release run was started on.
        releaseRun: (tag) => {
            const found = releaseRuns.find((entry) => entry.headBranch === tag);
            if (!found) return undefined;
            const release = { ...found, id: found.databaseId };
            if (failed(release)) {
                // One page holds them: release.yml has about 25 jobs.
                const jobs = gh(
                    'api',
                    `repos/${repo}/actions/runs/${release.id}/jobs?filter=latest&per_page=100`,
                    '--jq',
                    '[.jobs[] | {conclusion, runner_id}]',
                );
                release.noRunner = gotNoRunner(JSON.parse(jobs));
            }
            return release;
        },
    };
    let plan = planNext(state);
    if (plan.waiting) {
        // Expected between a stable tag and the merged version bump: stay green,
        // so the repo health check does not report CI failing on main.
        console.log(`::notice::${plan.waiting}`);
        return;
    }
    if (plan.held) noticeHeld(plan.held);
    const summary = [];
    if (plan.rerun) {
        const { tag, id, attempt } = plan.rerun;
        console.log(`The Release run of ${tag} (${id}) failed: rerunning its failed jobs`);
        try {
            gh('run', 'rerun', String(id), '--repo', repo, '--failed');
            summary.push(
                `### ${tag}`,
                `Its Release run failed: started attempt ${attempt} of ${MAX_ATTEMPTS} for the failed jobs.`,
            );
        } catch (error) {
            // Such as a run too old to rerun: it must not hold newer commits back.
            plan = planNext({ ...state, rerunRefused: true });
            if (!plan.target) throw error;
            console.log(`::warning::GitHub refused to rerun the Release run of ${tag} (${id}): ${error.message}`);
        }
    }
    if (!plan.target) {
        console.log(
            `No new tag: ${plan.rerun ? 'the last one is retried' : 'no newer green commit to tag, or the last tag still builds'}.`,
        );
    } else {
        console.log(`Tagging ${plan.target} as ${plan.tag}`);
        try {
            gh('api', `repos/${repo}/git/refs`, '-f', `ref=refs/tags/${plan.tag}`, '-f', `sha=${plan.target}`);
        } catch (error) {
            // Main may have got other workflow files since the checkout.
            let changed = false;
            try {
                git('fetch', '--quiet', 'origin', 'main');
                changed = workflows('FETCH_HEAD') !== workflows(plan.target);
            } catch (fetchError) {
                console.log(`::warning::Could not compare main's workflow files: ${fetchError.message}`);
            }
            if (!changed) throw error;
            noticeHeld(plan.target);
            return;
        }
        gh('workflow', 'run', 'release.yml', '--repo', repo, '--ref', plan.tag);
        summary.push(`### ${plan.tag}`, `Tagged \`${plan.target}\` and started the Release workflow.`);
    }
    if (plan.retry) {
        console.log(`${plan.retry} has no Release run: dispatching it again`);
        gh('workflow', 'run', 'release.yml', '--repo', repo, '--ref', plan.retry);
        summary.push(`### ${plan.retry}`, 'Its Release run had not started: dispatched it again.');
    }
    if (summary.length && process.env.GITHUB_STEP_SUMMARY) {
        appendFileSync(process.env.GITHUB_STEP_SUMMARY, `${summary.join('\n')}\n`);
    }
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
    if (process.argv.includes('--wait')) waitForTurn();
    else main();
}
