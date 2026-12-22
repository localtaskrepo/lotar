import type { AgentCapabilities } from '../api/agentTypes'
import { agentsFeature } from '../features/agents'
import { registerFeature } from '../features/registry'

/** Capabilities as the server's tests pin them (`dev1214_capabilities_test.rs`), with some of its lists shortened. */
export const agentCapabilitiesFixture: AgentCapabilities = {
    enabled: true,
    runners: ['claude', 'codex', 'copilot', 'gemini', 'command', 't3'],
    runner_labels: {
        claude: 'Claude Code',
        codex: 'Codex',
        copilot: 'GitHub Copilot',
        gemini: 'Gemini',
        command: 'Command',
        t3: 'T3 Code',
    },
    efforts: ['low', 'medium', 'high', 'xhigh', 'max'],
    kinds: [
        { name: 'release', starts_first: true },
        { name: 'merge', starts_first: true },
        { name: 'review', starts_first: true },
        { name: 'fix', starts_first: false },
        { name: 'run', starts_first: false },
    ],
    holds: [
        { kind: 'memory', label: 'Memory gate', short_label: 'Memory' },
        { kind: 'memory-error', label: 'Memory reading failed', short_label: 'Memory reading' },
        { kind: 'disk', label: 'Disk gate', short_label: 'Disk' },
        { kind: 'load', label: 'Load supervisor', short_label: 'Load' },
        { kind: 'provider', label: 'Provider hold', short_label: 'Provider' },
        { kind: 'pause', label: 'Queue paused', short_label: 'Paused' },
        { kind: 'load-paused', label: 'Job paused', short_label: 'Job paused' },
        { kind: 'check-lock', label: 'Check lock', short_label: 'Check lock' },
    ],
    features: ['holds', 'hosts', 't3', 'transcript'],
}

/** The web UI of a server that runs agent jobs; without it a spec sees the core pages alone. */
export function registerAgentsFeature(capabilities: Partial<AgentCapabilities> = {}) {
    registerFeature(agentsFeature({ ...agentCapabilitiesFixture, ...capabilities }))
}
