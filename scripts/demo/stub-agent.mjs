#!/usr/bin/env node
// Deterministic stand-in for a coding agent, used only by the demo workspace
// (screenshots and README recordings). LoTaR starts it as the claude profile's
// `command` and talks the Agent Client Protocol (ACP) to it on stdio, so the Agents
// page renders it exactly like a real run, but it never calls a model or edits files.
//
// Optional environment (set in the agent profile):
//   DEMO_AGENT_STEP_MS    delay between log steps (default 700)
//   DEMO_AGENT_HOLD_FILE  while this file exists, pause before the final steps so a
//                         screenshot can catch the job mid-run

import { existsSync, readFileSync } from 'node:fs';
import path from 'node:path';
import readline from 'node:readline';
import { setTimeout as sleep } from 'node:timers/promises';

const stepMs = Number(process.env.DEMO_AGENT_STEP_MS || 700);
const holdFile = process.env.DEMO_AGENT_HOLD_FILE || '';
const sessionId = 'demo-session-0001';

const send = (message) => process.stdout.write(`${JSON.stringify({ jsonrpc: '2.0', ...message })}\n`);

// LoTaR logs each finished paragraph as it arrives.
function say(text) {
    send({
        method: 'session/update',
        params: {
            sessionId,
            update: { sessionUpdate: 'agent_message_chunk', content: { type: 'text', text: `${text}\n\n` } },
        },
    });
}

function ticketTitle(ticket) {
    const [project, number] = ticket.split('-');
    const tasksDir = process.env.LOTAR_TASKS_DIR || path.join(process.cwd(), '.tasks');
    try {
        const raw = readFileSync(path.join(tasksDir, project, `${number}.yml`), 'utf8');
        return (raw.match(/^title:\s*(.+)$/m) || [])[1]?.replace(/^['"]|['"]$/g, '') || '';
    } catch {
        return '';
    }
}

const backoffSteps = (ticket) => [
    `Reading ${ticket} and its linked code references.`,
    'Found the retry loop in web/src/sync/queue.ts: it retries every 5s with no backoff.',
    'Plan: exponential backoff (base 500ms, cap 30s) with full jitter; reset after a successful flush.',
    'Editing web/src/sync/queue.ts …',
    'Added nextDelay(attempt) and replaced the fixed timer.',
    'Adding unit tests in web/src/sync/queue.test.ts …',
    'Running npm test -- sync',
];

const genericSteps = (ticket, title) => [
    `Reading ${ticket}${title ? ` "${title}"` : ''} and its references.`,
    'Searching the codebase for the affected code paths …',
    'Plan: reproduce with a failing test, apply the smallest fix, then widen coverage.',
    'Wrote a failing test that reproduces the issue.',
    'Applying the fix …',
    'Updating the related docs and changelog entry.',
    'Running npm test',
];

async function runPrompt(id, prompt) {
    // LoTaR exports the ticket id to the job; fall back to the prompt text.
    const ticket = process.env.LOTAR_TICKET_ID || (prompt.match(/\b[A-Z][A-Z0-9]{1,9}-\d+\b/) || ['the ticket'])[0];
    const title = ticketTitle(ticket);
    const steps = /backoff|retr(y|ies)/i.test(title) ? backoffSteps(ticket) : genericSteps(ticket, title);
    for (const step of steps) {
        await sleep(stepMs);
        say(step);
    }
    while (holdFile && existsSync(holdFile)) {
        await sleep(200);
    }
    for (const step of ['✓ all tests passed', `Done. Changes are on branch agent/${ticket}; ready for review.`]) {
        await sleep(stepMs);
        say(step);
    }
    send({ id, result: { stopReason: 'end_turn' } });
}

const results = {
    initialize: {
        protocolVersion: 1,
        agentCapabilities: { loadSession: true, sessionCapabilities: { resume: {} } },
        agentInfo: { name: 'demo-stub', version: '1.0.0' },
        authMethods: [],
    },
    'session/new': { sessionId },
};

const input = readline.createInterface({ input: process.stdin });
input.on('line', (line) => {
    const message = JSON.parse(line);
    if (message.method === 'session/prompt') {
        const text = (message.params?.prompt ?? []).map((block) => block.text ?? '').join('\n');
        void runPrompt(message.id, text);
    } else if (message.method && message.id !== undefined) {
        send({ id: message.id, result: results[message.method] ?? {} });
    }
});
// The session is over when LoTaR closes stdin, also mid-run.
input.on('close', () => process.exit(0));
