import { shallowRef } from 'vue'
import type { AgentCapabilities } from '../../api/agentTypes'

/** What the server says it can do with agents, set when the feature is registered. */
export const agentCapabilities = shallowRef<AgentCapabilities>({
    enabled: false,
    runners: [],
    runner_labels: {},
    efforts: [],
    kinds: [],
    holds: [],
    features: [],
})

export const hasAgentFeature = (name: string) => agentCapabilities.value.features.includes(name)

/** What the queue calls a hold of this kind. */
export const holdLabel = (kind: string) =>
    agentCapabilities.value.holds.find((entry) => entry.kind === kind)?.label ?? kind
