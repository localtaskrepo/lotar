import type { AgentInstructionsValue } from '../../api/agentTypes'
import type { ConfigFormState, ToggleValue } from '../../composables/useConfigForm'
import {
    list,
    requiredTextError,
    text,
    toggle,
    wholeNumberError,
    type ConfigFieldRule,
    type PopulateContext,
} from '../../utils/configFieldRules'
import type { FeatureConfigSection } from '../registry'
import ConfigAgentSection from './ConfigAgentSection.vue'
import { initialQueueLimits, queueLimitChecks, queueLimitRules, type LimitField, type PlannerRow } from './queueLimits'

/** Where agent instructions come from; `inherit` is project scope only. */
export type AgentInstructionsMode = 'inherit' | 'builtin' | 'inline' | 'file'

declare module '../../composables/useConfigForm' {
    interface ConfigFormState extends Record<LimitField, string> {
        agentContextEnabled: ToggleValue
        agentContextExtension: string
        agentLogsDir: string
        agentInstructionsMode: AgentInstructionsMode
        agentInstructions: string
        agentInstructionsFile: string
        agentWorktreeEnabled: ToggleValue
        agentWorktreeDir: string
        agentWorktreeBranchPrefix: string
        /** DEV-153: job limit and cleanup after jobs. */
        agentWorktreeMaxParallelJobs: string
        agentWorktreeCleanupOnDone: ToggleValue
        agentWorktreeCleanupOnFailure: ToggleValue
        agentWorktreeCleanupOnCancel: ToggleValue
        agentWorktreeCleanupDeleteBranches: ToggleValue
        agentWorktreeCleanupIgnoredFiles: ToggleValue
        agentWorktreeCleanupPaths: string[]
        /** DEV-1595: whether the queue watches memory and load. */
        queueMemoryEnabled: ToggleValue
        queuePlanner: PlannerRow[]
    }
}

/** Where agent instructions come from: one source at a time, inline text and file path share a setting. */
const agentInstructions: ConfigFieldRule = {
    fields: ['agentInstructionsMode', 'agentInstructions', 'agentInstructionsFile'],
    populate: (form, { raw, effective }) => {
        const value: AgentInstructionsValue = raw ? raw.agent_instructions : effective.agent_instructions
        const unsetMode: AgentInstructionsMode = raw ? 'inherit' : 'builtin'
        form.agentInstructions = ''
        form.agentInstructionsFile = ''
        if (typeof value === 'string') {
            form.agentInstructionsMode = 'inline'
            form.agentInstructions = value
        } else if (value && typeof value === 'object' && typeof value.file === 'string') {
            form.agentInstructionsMode = 'file'
            form.agentInstructionsFile = value.file
        } else {
            form.agentInstructionsMode = unsetMode
        }
    },
    build: ({ current, base, payload }) => {
        const saved = (state: ConfigFormState): [string, string] => {
            switch (state.agentInstructionsMode) {
                case 'inline':
                    return ['agent_instructions', state.agentInstructions.trim()]
                case 'file':
                    return ['agent_instructions_file', state.agentInstructionsFile.trim()]
                case 'builtin':
                case 'inherit':
                    return ['agent_instructions', '']
            }
        }
        const [key, value] = saved(current)
        const [baseKey, baseValue] = saved(base)
        if (key !== baseKey || value !== baseValue) payload[key] = value
    },
}

/** The agent worktree settings a scope edits: the project's own, or the effective ones. */
function worktree(ctx: PopulateContext) {
    return ctx.raw ? ctx.raw.agent_worktree : ctx.effective.agent_worktree
}

/** The Agents section of the Config page. */
export const agentConfigSection: FeatureConfigSection = {
    id: 'agents',
    label: 'Agents',
    summary: 'Agent job context, instructions, worktrees and queue limits.',
    before: 'sprints',
    component: ConfigAgentSection,
    initial: () => ({
        agentContextEnabled: 'true',
        agentContextExtension: '',
        agentLogsDir: '',
        agentInstructionsMode: 'builtin',
        agentInstructions: '',
        agentInstructionsFile: '',
        agentWorktreeEnabled: 'false',
        agentWorktreeDir: '',
        agentWorktreeBranchPrefix: '',
        agentWorktreeMaxParallelJobs: '',
        agentWorktreeCleanupOnDone: 'false',
        agentWorktreeCleanupOnFailure: 'false',
        agentWorktreeCleanupOnCancel: 'false',
        agentWorktreeCleanupDeleteBranches: 'false',
        agentWorktreeCleanupIgnoredFiles: 'true',
        agentWorktreeCleanupPaths: [],
        ...initialQueueLimits(),
    }),
    globalToggle: (field, global) => {
        switch (field) {
            case 'agentContextEnabled':
                return global.agent_context_enabled ?? null
            case 'agentWorktreeEnabled':
                return global.agent_worktree?.enabled ?? null
            case 'agentWorktreeCleanupOnDone':
                return global.agent_worktree?.cleanup_on_done ?? null
            case 'agentWorktreeCleanupOnFailure':
                return global.agent_worktree?.cleanup_on_failure ?? null
            case 'agentWorktreeCleanupOnCancel':
                return global.agent_worktree?.cleanup_on_cancel ?? null
            case 'agentWorktreeCleanupDeleteBranches':
                return global.agent_worktree?.cleanup_delete_branches ?? null
            case 'agentWorktreeCleanupIgnoredFiles':
                return global.agent_worktree?.cleanup_ignored_files ?? null
            default:
                return undefined
        }
    },
    rules: [
        toggle(
            'agentContextEnabled',
            'agent_context_enabled',
            (e) => e.agent_context_enabled !== false,
            (r) => r.agent_context_enabled,
        ),
        text(
            'agentContextExtension',
            'agent_context_extension',
            (c) =>
                c.raw
                    ? typeof c.raw.agent_context_extension === 'string'
                        ? c.raw.agent_context_extension
                        : ''
                    : (c.effective.agent_context_extension ?? ''),
            { allowEmpty: 'project' },
        ),
        text('agentLogsDir', 'agent_logs_dir', (c) =>
            c.raw
                ? typeof c.raw.agent_logs_dir === 'string'
                    ? c.raw.agent_logs_dir
                    : ''
                : (c.effective.agent_logs_dir ?? ''),
        ),
        agentInstructions,
        toggle(
            'agentWorktreeEnabled',
            'agent_worktree_enabled',
            (e) => !!e.agent_worktree?.enabled,
            (r) => r.agent_worktree?.enabled,
        ),
        text('agentWorktreeDir', 'agent_worktree_dir', (c) => worktree(c)?.dir ?? ''),
        text('agentWorktreeBranchPrefix', 'agent_worktree_branch_prefix', (c) => worktree(c)?.branch_prefix ?? '', {
            allowEmpty: 'project',
        }),
        text(
            'agentWorktreeMaxParallelJobs',
            'agent_worktree_max_parallel_jobs',
            (c) => worktree(c)?.max_parallel_jobs?.toString() ?? '',
        ),
        toggle(
            'agentWorktreeCleanupOnDone',
            'agent_worktree_cleanup_on_done',
            (e) => !!e.agent_worktree?.cleanup_on_done,
            (r) => r.agent_worktree?.cleanup_on_done,
        ),
        toggle(
            'agentWorktreeCleanupOnFailure',
            'agent_worktree_cleanup_on_failure',
            (e) => !!e.agent_worktree?.cleanup_on_failure,
            (r) => r.agent_worktree?.cleanup_on_failure,
        ),
        toggle(
            'agentWorktreeCleanupOnCancel',
            'agent_worktree_cleanup_on_cancel',
            (e) => !!e.agent_worktree?.cleanup_on_cancel,
            (r) => r.agent_worktree?.cleanup_on_cancel,
        ),
        toggle(
            'agentWorktreeCleanupDeleteBranches',
            'agent_worktree_cleanup_delete_branches',
            (e) => !!e.agent_worktree?.cleanup_delete_branches,
            (r) => r.agent_worktree?.cleanup_delete_branches,
        ),
        toggle(
            'agentWorktreeCleanupIgnoredFiles',
            'agent_worktree_cleanup_ignored_files',
            (e) => e.agent_worktree?.cleanup_ignored_files !== false,
            (r) => r.agent_worktree?.cleanup_ignored_files,
        ),
        list('agentWorktreeCleanupPaths', 'agent_worktree_cleanup_paths', (c) => worktree(c)?.cleanup_paths ?? []),
        ...queueLimitRules,
    ],
    checks: {
        agent_context_extension: { run: requiredTextError('agentContextExtension', 'Context file extension') },
        agent_instructions: {
            run: ({ form }) => {
                const mode = form.agentInstructionsMode
                if (mode === 'inline' && !form.agentInstructions.trim()) {
                    return 'Enter the instructions text, or choose another source.'
                }
                if (mode === 'file' && !form.agentInstructionsFile.trim()) {
                    return 'Enter the instructions file path, or choose another source.'
                }
                return null
            },
        },
        agent_worktree_branch_prefix: { run: requiredTextError('agentWorktreeBranchPrefix', 'Branch prefix') },
        agent_worktree_max_parallel_jobs: {
            run: ({ form }) =>
                wholeNumberError(
                    form.agentWorktreeMaxParallelJobs,
                    'Enter a whole number (0 pauses new jobs), or leave it empty for no limit.',
                ),
        },
        ...queueLimitChecks,
    },
}
