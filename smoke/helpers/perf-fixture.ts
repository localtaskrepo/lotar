import { execa } from 'execa';
import fs from 'fs-extra';
import path from 'node:path';
import { stringify } from 'yaml';
import { initGitRepository, runGitCommand } from './git.js';
import type { SmokeWorkspace } from './workspace.js';

/**
 * The size of the standards tasks folder on 2026-12-11 (DEV-1335), the folder whose server crawled: STD with 1,654
 * tickets (27 MB), INBOX with 7,159 (65 MB, git-ignored), 2,264 job logs (138 MB, 61 KB each) and 643 commits to
 * `.tasks` in the last 30 days. The fixture rebuilds that shape, not its content.
 */
export const STANDARDS_SIZE = {
    trackedTickets: 1_650,
    trackedTicketBytes: 16_000,
    inboxTickets: 7_150,
    inboxTicketBytes: 9_000,
    jobs: 2_260,
    jobBytes: 60_000,
    commitsInLast30Days: 640,
} as const;

export type FixtureSize = { readonly [K in keyof typeof STANDARDS_SIZE]: number };

export const TRACKED_PROJECT = 'STD';
export const INBOX_PROJECT = 'INBOX';

const STATES = ['Todo', 'InProgress', 'Reviewing', 'Merging', 'HelpNeeded', 'Blocked', 'Done', 'WontDo'];
const DAY_MS = 86_400_000;
const WRITE_BATCH = 256;

const SENTENCE =
    'The gate now checks the install before it runs a command, and says which packages are behind instead of failing on a missing module. ';

function prose(bytes: number): string {
    return SENTENCE.repeat(Math.max(1, Math.ceil(bytes / SENTENCE.length))).slice(0, bytes);
}

function ticketYaml(project: string, number: number, bytes: number, now: number, revision: number): string {
    const created = new Date(now - 45 * DAY_MS + number * 1000).toISOString();
    const commentCount = 4;
    const commentBytes = Math.floor((bytes - 600) / commentCount);
    return stringify({
        title: `${project} fixture ticket ${number}: a title about as long as the real ones are`,
        status: number % 3 === 0 ? 'Done' : STATES[(number + revision) % STATES.length],
        priority: ['Low', 'Medium', 'High'][number % 3],
        type: number % 4 === 0 ? 'Bug' : 'Feature',
        reporter: 'claude',
        assignee: number % 5 === 0 ? 'mallox' : '@fix',
        created,
        modified: new Date(now - DAY_MS + revision * 1000).toISOString(),
        tags: number % 2 ? ['backend', 'health'] : ['ui'],
        relationships: number > 1 ? { related: [`${project}-${number - 1}`] } : undefined,
        comments: Array.from({ length: commentCount + (revision > 0 ? 1 : 0) }, (_, index) => ({
            date: new Date(now - 30 * DAY_MS + number * 1000 + index * 60_000).toISOString(),
            author: index % 2 ? 'claude' : 'codex',
            text: prose(commentBytes),
        })),
    });
}

function jobLog(index: number, bytes: number, now: number): string {
    const id = `job-fixture-${String(index).padStart(5, '0')}`;
    const at = (offset: number) => new Date(now - (STANDARDS_SIZE.jobs - index) * 600_000 + offset).toISOString();
    const status = index % 12 === 0 ? 'failed' : index % 700 === 0 ? 'cancelled' : 'completed';
    const lines: object[] = [
        {
            type: 'header',
            job_id: id,
            ticket_id: `${TRACKED_PROJECT}-${(index % STANDARDS_SIZE.trackedTickets) + 1}`,
            runner: 'claude',
            created_at: at(0),
            queued_at: at(0),
            model: 'opus',
            effort: 'medium',
            agent_profile: index % 3 === 0 ? 'merge' : 'fix',
        },
        { type: 'event', kind: 'agent_job_started', at: at(1000), sequence: 1 },
        { type: 'run_inputs', at: at(2000), prompt: prose(Math.floor(bytes * 0.3)) },
    ];
    let sequence = 2;
    for (let tool = 0; tool < 25; tool++) {
        lines.push({
            type: 'event',
            kind: 'agent_job_tool',
            at: at(3000 + tool * 1000),
            message: 'Terminal',
            sequence: sequence++,
            tool: { id: `toolu_${index}_${tool}`, kind: 'execute', title: 'Terminal', status: 'completed' },
        });
    }
    // The bulk of a log is its events. The list answer carries only the summary and the last message, sized like
    // the standards server's (summary about 890 B, last message about 180 B, largest job 6.1 KB; DEV-1337).
    const large = index % 50 === 0;
    lines.push({
        type: 'event',
        kind: 'agent_job_message',
        at: at(39_000),
        message: prose(Math.floor(bytes * 0.6)),
        sequence: sequence++,
    });
    lines.push({
        type: 'event',
        kind: 'agent_job_message',
        at: at(40_000),
        message: prose(large ? 1_000 : 200),
        sequence: sequence++,
    });
    lines.push({ type: 'event', kind: `agent_job_${status}`, at: at(60_000), sequence });
    lines.push({
        type: 'status',
        status,
        at: at(60_000),
        exit_code: status === 'completed' ? 0 : 1,
        summary: prose(large ? 5_000 : 1_000),
    });
    return `${lines.map((line) => JSON.stringify(line)).join('\n')}\n`;
}

const WORDS = (
    'agent branch check comment commit config decide done fail file finding fix gate harness health issue job ' +
    'lint main merge model owner path profile prompt push question queue repo review rule run session status step ' +
    'tag test thread ticket tool when worktree before after every only never first then still'
).split(' ');

/** Prompt text with varied words, so gzip shrinks it about as much as a real prompt and not a repeated sentence. */
function promptText(seed: number, bytes: number): string {
    let state = seed + 1;
    const lines: string[] = [];
    let line = '';
    let length = 0;
    while (length < bytes) {
        state = (state * 1_103_515_245 + 12_345) % 2_147_483_648;
        const word = WORDS[state % WORDS.length] ?? 'ticket';
        if (line.length + word.length > 100) {
            lines.push(line);
            length += line.length + 1;
            line = '';
        }
        line = line ? `${line} ${word}` : word;
    }
    return lines.join('\n');
}

/**
 * Rules shaped like standards' `.tasks/automation.yml` on 2026-12-12 (DEV-1366): 91 rules whose agent actions reuse
 * a few long prompts through YAML anchors. `/api/automation/show` expands the anchors: standards' rules answer 381 KB,
 * 67 KB gzipped; these 378 KB, 74 KB gzipped. Only `created` rules with tags no fixture ticket has, so none fires.
 */
function automationYaml(): string {
    const rules = 91;
    const prompts = 6;
    const promptBytes = 3_300;
    const out = ['automation:', '  rules:'];
    for (let rule = 0; rule < rules; rule++) {
        const anchor = `agent-${rule % prompts}`;
        out.push(
            `    - name: "Fixture rule ${rule + 1}: start the agent for a tagged ticket"`,
            '      when:',
            '        all:',
            `          - tags: { any: [fixture-rule-${rule + 1}] }`,
            '          - not: { status: Blocked }',
            '      on:',
            '        created:',
            '          set:',
            '            assignee: "@fix"',
        );
        if (rule < prompts) {
            out.push(
                `          agent: &${anchor}`,
                '            model: "${{ticket.field:model}}"',
                '            prompt: |',
                ...promptText(rule, promptBytes)
                    .split('\n')
                    .map((text) => `              ${text}`),
            );
        } else {
            out.push(`          agent: *${anchor}`);
        }
    }
    return `${out.join('\n')}\n`;
}

async function writeAll(files: Iterable<[string, string]>): Promise<void> {
    let batch: Promise<void>[] = [];
    for (const [file, contents] of files) {
        batch.push(fs.writeFile(file, contents));
        if (batch.length >= WRITE_BATCH) {
            await Promise.all(batch);
            batch = [];
        }
    }
    await Promise.all(batch);
}

/**
 * Fill `workspace` with a tasks folder of the given size: tickets in a git-tracked project and a git-ignored inbox,
 * job logs, automation rules, and commits to the tracked tickets spread over the last 30 days, which the activity feed reads. The
 * commits go in with `git fast-import`, one per ticket change, so hundreds of them take a second.
 */
export async function buildPerfFixture(workspace: SmokeWorkspace, size: FixtureSize = STANDARDS_SIZE): Promise<void> {
    const now = Date.now();
    const tasks = workspace.tasksDir;
    const tracked = path.join(tasks, TRACKED_PROJECT);
    const inbox = path.join(tasks, INBOX_PROJECT);
    const logs = path.join(tasks, '@agent-logs');
    await Promise.all([fs.ensureDir(tracked), fs.ensureDir(inbox), fs.ensureDir(logs)]);
    await fs.writeFile(
        path.join(tasks, 'config.yml'),
        stringify({
            default: { project: TRACKED_PROJECT },
            issue: { states: STATES, done_states: ['Done', 'WontDo'], priorities: ['Low', 'Medium', 'High'] },
        }),
    );
    await fs.writeFile(path.join(tracked, 'config.yml'), stringify({ project_name: 'Standards' }));
    await fs.writeFile(path.join(tasks, 'automation.yml'), automationYaml());
    await fs.writeFile(path.join(inbox, 'config.yml'), stringify({ project_name: 'Inbox' }));
    // As in standards: the inbox tickets and the job logs stay out of git.
    await fs.writeFile(path.join(workspace.root, '.gitignore'), '.tasks/INBOX/[0-9]*.yml\n.tasks/@agent-logs/\n');

    function* files(): Generator<[string, string]> {
        for (let n = 1; n <= size.trackedTickets; n++) {
            yield [path.join(tracked, `${n}.yml`), ticketYaml(TRACKED_PROJECT, n, size.trackedTicketBytes, now, 0)];
        }
        for (let n = 1; n <= size.inboxTickets; n++) {
            yield [path.join(inbox, `${n}.yml`), ticketYaml(INBOX_PROJECT, n, size.inboxTicketBytes, now, 0)];
        }
        for (let n = 1; n <= size.jobs; n++) {
            yield [path.join(logs, `job-fixture-${String(n).padStart(5, '0')}.jsonl`), jobLog(n, size.jobBytes, now)];
        }
    }
    await writeAll(files());

    // The initial commit (of every tracked file) is older than the feed's default 30-day window, so only the changes
    // below show in it.
    const old = `${Math.floor((now - 40 * DAY_MS) / 1000)} +0000`;
    await initGitRepository(workspace.root, {
        initialCommitMessage: 'Fixture tickets',
        env: { ...process.env, GIT_AUTHOR_DATE: old, GIT_COMMITTER_DATE: old },
    });

    const chunks: string[] = [];
    const span = 29 * DAY_MS;
    for (let c = 0; c < size.commitsInLast30Days; c++) {
        const number = ((c * 7) % size.trackedTickets) + 1;
        const when = Math.floor((now - span + (c * span) / size.commitsInLast30Days) / 1000);
        const author = c % 2 ? 'claude <claude@example.com>' : 'codex <codex@example.com>';
        const message = `${TRACKED_PROJECT}-${number} fixture change ${c}\n`;
        const contents = ticketYaml(TRACKED_PROJECT, number, size.trackedTicketBytes, now, c + 1);
        chunks.push(
            'commit refs/heads/main\n',
            `author ${author} ${when} +0000\n`,
            `committer ${author} ${when} +0000\n`,
            `data ${Buffer.byteLength(message)}\n${message}`,
            c === 0 ? 'from refs/heads/main^0\n' : '',
            `M 100644 inline .tasks/${TRACKED_PROJECT}/${number}.yml\n`,
            `data ${Buffer.byteLength(contents)}\n${contents}\n`,
        );
    }
    await execa('git', ['fast-import', '--quiet', '--force'], { cwd: workspace.root, input: chunks.join('') });
    await runGitCommand(workspace.root, ['reset', '-q', '--hard', 'main']);
}
