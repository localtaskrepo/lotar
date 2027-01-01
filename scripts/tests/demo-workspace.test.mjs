import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import path from 'node:path';
import process from 'node:process';
import readline from 'node:readline';
import { test } from 'node:test';
import { demoEnvironment, STUB_AGENT_SCRIPT } from '../demo/workspace.mjs';

test('demo environment removes repository redirects and private task defaults', () => {
    const inherited = {
        PATH: 'fixture-path',
        TZ: 'UTC',
        GIT_DIR: 'private-repository',
        GIT_WORK_TREE: 'private-worktree',
        GIT_INDEX_FILE: 'private-index',
        GIT_CONFIG_COUNT: '1',
        GIT_CONFIG_KEY_0: 'core.worktree',
        GIT_CONFIG_VALUE_0: 'private-worktree',
        GIT_CONFIG_GLOBAL: 'private-config',
        GIT_CONFIG_NOSYSTEM: '0',
        LOTAR_TASKS_DIR: 'private-tasks',
        LOTAR_PROJECT: 'PRIVATE',
        LOTAR_DEFAULT_ASSIGNEE: 'private-person',
        LOTAR_DEFAULT_REPORTER: 'private-person',
    };
    const dir = path.resolve('atlas-fixture');
    const env = demoEnvironment(dir, inherited);
    assert.equal(env.PATH, inherited.PATH);
    assert.equal(env.TZ, inherited.TZ);
    assert.equal(env.LOTAR_TASKS_DIR, path.join(dir, '.tasks'));
    assert.equal(env.LOTAR_IGNORE_HOME_CONFIG, '1');
    assert.equal(env.GIT_CONFIG_GLOBAL, path.join(dir, '.demo', 'gitconfig'));
    assert.equal(env.GIT_CONFIG_NOSYSTEM, '1');
    assert.deepEqual(
        Object.keys(env)
            .filter((key) => key.startsWith('GIT_') || key.startsWith('LOTAR_'))
            .sort(),
        [
            'GIT_CONFIG_GLOBAL',
            'GIT_CONFIG_NOSYSTEM',
            'LOTAR_AGENT_QUEUE_DIR',
            'LOTAR_AUTOMATION_STATE_DIR',
            'LOTAR_DISK_FREE_GB',
            'LOTAR_IGNORE_HOME_CONFIG',
            'LOTAR_MEMORY_READING',
            'LOTAR_PUSH_STATE_DIR',
            'LOTAR_TASKS_DIR',
            'LOTAR_TASK_INDEX_DIR',
            'LOTAR_TRUST_ALL',
        ],
    );
});

test('demo environment keeps machine-wide agent state in the demo folder (DEV-1535)', () => {
    const dir = path.resolve('atlas-fixture');
    const env = demoEnvironment(dir, { HARNESSMUX_HOME: 'private', LOTAR_AGENT_QUEUE_DIR: 'private' });
    for (const key of [
        'HARNESSMUX_HOME',
        'LOTAR_AGENT_QUEUE_DIR',
        'LOTAR_AUTOMATION_STATE_DIR',
        'LOTAR_PUSH_STATE_DIR',
        'LOTAR_TASK_INDEX_DIR',
    ]) {
        assert.ok(env[key].startsWith(path.join(dir, '.demo') + path.sep), `${key}: ${env[key]}`);
    }
    assert.equal(env.LOTAR_TRUST_ALL, '1');
});

test('the stub agent runs a prompt over ACP (DEV-1535)', async () => {
    const requests = [
        { id: 1, method: 'initialize', params: { protocolVersion: 1 } },
        { id: 2, method: 'session/new', params: { cwd: '.', mcpServers: [] } },
        { id: 3, method: 'session/prompt', params: { prompt: [{ type: 'text', text: 'Work on ATLS-7' }] } },
    ];
    // The stub ends when stdin closes, so the input stays open until the prompt's result.
    const child = spawn(process.execPath, [STUB_AGENT_SCRIPT], {
        env: { PATH: process.env.PATH, DEMO_AGENT_STEP_MS: '1' },
        stdio: ['pipe', 'pipe', 'inherit'],
    });
    for (const request of requests) child.stdin.write(`${JSON.stringify({ jsonrpc: '2.0', ...request })}\n`);
    const messages = [];
    for await (const line of readline.createInterface({ input: child.stdout })) {
        messages.push(JSON.parse(line));
        if (messages.at(-1).id === 3) child.stdin.end();
    }
    assert.equal(messages[0].result.protocolVersion, 1);
    const { sessionId } = messages[1].result;
    assert.ok(sessionId);
    const updates = messages.filter((message) => message.method === 'session/update');
    assert.ok(updates.every((update) => update.params.sessionId === sessionId));
    assert.match(updates[0].params.update.content.text, /ATLS-7/);
    assert.deepEqual(messages.at(-1).result, { stopReason: 'end_turn' });
});

test('demo environment does not mutate inherited process state', () => {
    const inherited = Object.freeze({ PATH: 'fixture-path', GIT_DIR: 'private-repository', LOTAR_PROJECT: 'PRIVATE' });
    const env = demoEnvironment(path.resolve('atlas-fixture'), inherited);
    assert.notEqual(env, inherited);
    assert.deepEqual(inherited, { PATH: 'fixture-path', GIT_DIR: 'private-repository', LOTAR_PROJECT: 'PRIVATE' });
});
