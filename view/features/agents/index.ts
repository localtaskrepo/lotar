import { defineAsyncComponent, onScopeDispose } from 'vue'
import { api } from '../../api/client'
import type { AgentCapabilities } from '../../api/agentTypes'
import type { AutomationRecipe, FeatureExtension } from '../registry'
import AgentActivityIndicator from './AgentActivityIndicator.vue'
import { agentCapabilities } from './capabilities'
import { agentConfigSection } from './configSection'
import { describeDeferred } from './jobOutcome'
import { sprintAgentCost } from './sprintAgentCost'
import TaskPanelAgentCostSection from './TaskPanelAgentCostSection.vue'
import TimelineTraceLink from './TimelineTraceLink.vue'
import { AGENT_STATE_EVENTS, changesJobState, useAgentJobsFeed } from './useAgentJobsFeed'

const handBackRecipe = (pickStatus: (...needles: string[]) => string): AutomationRecipe => ({
    id: 'agent-handback',
    label: 'Hand back after an agent',
    description: 'When an agent finishes, move the task to review and give it back to the reporter',
    rule: () => ({
        name: 'Hand back after an agent',
        when: { assignee: '@agent' },
        on: {
            job_started: { set: { status: pickStatus('inprogress', 'doing') } },
            job_completed: {
                set: { status: pickStatus('review', 'done'), assignee: '@reporter' },
                comment: 'Agent finished on ${{agent.worktree_branch}}. Ready for review.',
            },
        },
    }),
})

/** Everything agents add to the web UI, for a server whose capabilities say it runs agent jobs. */
export function agentsFeature(capabilities: AgentCapabilities): FeatureExtension {
    agentCapabilities.value = capabilities
    return {
        id: 'agents',
        routes: [{ path: '/agents', component: () => import('./AgentJobs.vue') }],
        navTabs: [
            { label: 'Agents', path: '/agents', after: '/insights', group: 'Automation', icon: 'agent', goKey: 'a' },
        ],
        quickFilters: [
            {
                id: 'agent-working',
                label: 'Show tasks agents work on',
                keywords: 'agent job running queued waiting paused',
                chip: { label: 'Agent working', title: 'Tasks an agent job runs or waits in the queue for' },
                filters: { agent: 'running,queued' },
            },
        ],
        slots: {
            'task-badge': AgentActivityIndicator,
            'task-panel-cost': TaskPanelAgentCostSection,
            'timeline-head': TimelineTraceLink,
        },
        insightsLenses: [
            {
                key: 'agents',
                label: 'Agents',
                note: "For whoever pays for the agents: what lotar's agent jobs cost, in tokens and money, and how often they fail, stall or wait.",
                component: defineAsyncComponent(() => import('./AgentsLens.vue')),
                before: 'mine',
            },
        ],
        configSections: [agentConfigSection],
        timelineKinds: [
            {
                kind: 'job',
                label: 'Agent run',
                filterLabel: 'Agent runs',
                after: 'commit',
                author: (entry) => {
                    if (entry.kind !== 'job') return ''
                    return entry.job.agent ? `@${entry.job.agent}` : entry.job.runner
                },
                id: (entry) => (entry.kind === 'job' ? entry.job.id : ''),
                component: defineAsyncComponent(() => import('./TimelineJobEntry.vue')),
            },
        ],
        followTimeline: (taskId, reload) => {
            onScopeDispose(
                useAgentJobsFeed({
                    onJob: (kind, event) => {
                        if (changesJobState(kind) && event.ticket_id && event.ticket_id === taskId()) reload()
                    },
                }),
            )
        },
        assigneeProfiles: async (project) => (await api.listAgentProfiles(project)).profiles,
        taskQueries: {
            events: AGENT_STATE_EVENTS,
            affects: (filter) => Boolean(filter.agent) || /(^|[\s-])agents?:/i.test(filter.query ?? ''),
        },
        automation: {
            assignee: 'an agent',
            agentSettingsLabel: 'Agent run settings (model, prompt)',
            efforts: capabilities.efforts,
            recipes: (pickStatus) => [handBackRecipe(pickStatus)],
        },
        describeDeferred,
        sprintMeta: [sprintAgentCost],
    }
}
