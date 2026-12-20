import type { ConfigFormState } from '../composables/useConfigForm'
import {
    agentInstructions,
    aliasEntriesError,
    aliases,
    brandingPathError,
    choiceError,
    doneStates,
    findDuplicateValue,
    list,
    requiredTextError,
    restrictedList,
    restrictedListError,
    sprintDurationError,
    tagColors,
    tagColorsError,
    text,
    toggle,
    tooLongError,
    uniqueListError,
    versionFields,
    versionFieldsError,
    wholeNumberError,
    workflowListError,
    type ConfigCheck,
    type ConfigFieldRule,
    type PopulateContext,
} from './configFieldRules'
import { itemAt } from './lookup'
import { parseThemeValue } from './themes'

/** Sections of the Config page, in menu order (DEV-19). */
export type ConfigSectionId =
    | 'general'
    | 'appearance'
    | 'defaults'
    | 'workflow'
    | 'fields'
    | 'people'
    | 'automation'
    | 'git'
    | 'storage'
    | 'agents'
    | 'sprints'

interface ConfigSectionSpec {
    id: ConfigSectionId
    label: string
    summary: string
    /** Only shown in global scope (no project overrides exist). */
    globalOnly?: boolean
    /** How the section's settings load into the form and save (DEV-1511). */
    rules: readonly ConfigFieldRule[]
    /** Validation per error key shown in this section. */
    checks: Readonly<Record<string, ConfigCheck>>
}

export interface ConfigSectionDefinition extends ConfigSectionSpec {
    /** Form fields edited in this section; drives the unsaved-changes marker. */
    fields: ReadonlyArray<keyof ConfigFormState>
    /** Validation error keys shown in this section; drives the error marker. */
    errorKeys: readonly string[]
}

const TOO_LONG_NAME = 'Keep names under 100 characters.'
const CAPACITY_ERROR = 'Enter a whole number of 0 or more, or leave it empty.'

const SECTIONS: readonly ConfigSectionSpec[] = [
    {
        id: 'general',
        label: 'General',
        summary: 'Server settings and the project name.',
        rules: [
            text('serverPort', 'server_port', (c) => c.effective.server_port.toString(), {
                allowEmpty: false,
                scope: 'global',
            }),
            text('webUiPath', 'web_ui_path', (c) => c.data.global_raw.web_ui_path ?? '', { scope: 'global' }),
            text('projectName', 'project_name', (c) => (c.raw ? c.raw.project_name || c.projectName : ''), {
                allowEmpty: false,
                scope: 'project',
            }),
        ],
        checks: {
            server_port: {
                scope: 'global',
                run: ({ form, isGlobal }) => {
                    if (!isGlobal) return null
                    const value = form.serverPort.trim()
                    if (!value) return 'Server port is required.'
                    const port = Number(value)
                    return !Number.isInteger(port) || port < 1024 || port > 65535
                        ? 'Enter a port between 1024 and 65535.'
                        : null
                },
            },
            project_name: {
                scope: 'project',
                run: ({ form, isGlobal }) => {
                    if (isGlobal) return null
                    const value = form.projectName.trim()
                    if (!value) return 'Project name cannot be empty.'
                    return value.length > 100 ? 'Project name must be under 100 characters.' : null
                },
            },
        },
    },
    {
        id: 'appearance',
        label: 'Appearance',
        summary: 'Theme, name, logo and icon for everyone using this repository.',
        globalOnly: true,
        rules: [
            text('uiTheme', 'ui_theme', (c) => c.data.global_raw.ui_theme ?? '', { scope: 'global' }),
            text('uiThemeFile', 'ui_theme_file', (c) => c.data.global_raw.ui_theme_file ?? '', { scope: 'global' }),
            text('uiName', 'ui_name', (c) => c.data.global_raw.ui_name ?? '', { scope: 'global' }),
            text('uiLogo', 'ui_logo', (c) => c.data.global_raw.ui_logo ?? '', { scope: 'global' }),
            text('uiLogoDark', 'ui_logo_dark', (c) => c.data.global_raw.ui_logo_dark ?? '', { scope: 'global' }),
            text('uiIcon', 'ui_icon', (c) => c.data.global_raw.ui_icon ?? '', { scope: 'global' }),
        ],
        // DEV-218: same rules as the server (src/config/branding.rs).
        checks: {
            ui_theme: {
                run: ({ form }) => {
                    const value = form.uiTheme.trim()
                    return value && !parseThemeValue(value, true) ? 'Pick one of the listed themes.' : null
                },
            },
            ui_theme_file: {
                run: ({ form }) => {
                    const value = form.uiThemeFile.trim()
                    const pathError = brandingPathError(value.replace(/\.css$/i, '.svg'))
                    return value && !/\.css$/i.test(value) ? 'Use a .css file.' : pathError
                },
            },
            ui_name: {
                run: ({ form }) => (form.uiName.trim().length > 40 ? 'Keep the name to 40 characters or fewer.' : null),
            },
            ui_logo: { run: ({ form }) => brandingPathError(form.uiLogo) },
            ui_logo_dark: { run: ({ form }) => brandingPathError(form.uiLogoDark) },
            ui_icon: { run: ({ form }) => brandingPathError(form.uiIcon) },
        },
    },
    {
        id: 'defaults',
        label: 'New tasks',
        summary: 'Values applied when a task is created without them.',
        rules: [
            text('defaultProject', 'default_project', (c) => c.effective.default_project, { scope: 'global' }),
            // Project defaults show overrides only; blank means inherit.
            text('defaultStatus', 'default_status', (c) =>
                c.raw
                    ? typeof c.raw.default_status === 'string'
                        ? c.raw.default_status
                        : ''
                    : (c.effective.default_status ?? ''),
            ),
            text('defaultPriority', 'default_priority', (c) =>
                c.raw
                    ? typeof c.raw.default_priority === 'string'
                        ? c.raw.default_priority
                        : ''
                    : c.effective.default_priority,
            ),
            text('defaultReporter', 'default_reporter', (c) => c.effective.default_reporter ?? ''),
            text('defaultAssignee', 'default_assignee', (c) => c.effective.default_assignee ?? ''),
            list('defaultTags', 'default_tags', (c) => c.effective.default_tags),
        ],
        checks: {
            default_project: {
                scope: 'global',
                run: ({ form }) => {
                    const value = form.defaultProject.trim()
                    if (!value) return null
                    if (!/^[A-Za-z0-9_-]+$/.test(value)) return 'Only letters, numbers, hyphen, or underscore allowed.'
                    return value.length > 20 ? 'Keep prefixes under 20 characters.' : null
                },
            },
            default_status: {
                run: ({ form, statusOptions }) =>
                    choiceError(
                        form.defaultStatus,
                        statusOptions,
                        'Define statuses before choosing a default.',
                        'Select a status from the configured workflow.',
                    ),
            },
            default_priority: {
                run: ({ form, priorityOptions }) =>
                    choiceError(
                        form.defaultPriority,
                        priorityOptions,
                        'Define priorities before choosing a default.',
                        'Select a priority from the configured list.',
                    ),
            },
            default_reporter: {
                run: ({ form }) => (form.defaultReporter.trim().length > 100 ? TOO_LONG_NAME : null),
            },
            default_assignee: {
                run: ({ form }) => (form.defaultAssignee.trim().length > 100 ? TOO_LONG_NAME : null),
            },
            default_tags: { run: ({ form }) => tooLongError(form.defaultTags, 50) },
        },
    },
    {
        id: 'workflow',
        label: 'Workflow',
        summary: 'Statuses, types, priorities and which statuses count as done.',
        rules: [
            list('issueStates', 'issue_states', (c) => c.effective.issue_states),
            list('issueTypes', 'issue_types', (c) => c.effective.issue_types),
            list('issuePriorities', 'issue_priorities', (c) => c.effective.issue_priorities),
            doneStates,
        ],
        checks: {
            issue_states: {
                run: ({ form, isGlobal }) =>
                    workflowListError(form.issueStates, isGlobal, 'At least one status is required.'),
                recheck: 'default_status',
            },
            issue_types: {
                run: ({ form, isGlobal }) =>
                    workflowListError(form.issueTypes, isGlobal, 'Provide at least one issue type.'),
            },
            issue_priorities: {
                run: ({ form, isGlobal }) =>
                    workflowListError(form.issuePriorities, isGlobal, 'Provide at least one priority.'),
                recheck: 'default_priority',
            },
            issue_done_states: {
                run: ({ form, statusOptions }) => {
                    if (form.issueDoneStates === null) return null
                    const values = form.issueDoneStates.map((val) => val.trim()).filter((val) => val.length > 0)
                    if (!values.length) return 'Choose at least one done state, or switch back to automatic/inherit.'
                    const duplicate = findDuplicateValue(values)
                    if (duplicate) return `"${duplicate}" appears more than once.`
                    if (!statusOptions.length) return 'Define statuses before choosing done states.'
                    const known = (val: string) => statusOptions.some((opt) => opt.toLowerCase() === val.toLowerCase())
                    const invalid = values.find((val) => !known(val))
                    return invalid ? `"${invalid}" is not a configured status.` : null
                },
            },
        },
    },
    {
        id: 'fields',
        label: 'Tags & fields',
        summary: 'Which tags and custom fields tasks may use, and which fields the pickers offer.',
        rules: [
            restrictedList('tagsMode', 'tags', 'tags'),
            tagColors,
            restrictedList('customFieldsMode', 'customFields', 'custom_fields'),
            // Empty in a project inherits (DEV-485).
            text(
                'uiCustomFieldsFrom',
                'ui_custom_fields_from',
                (c) =>
                    c.raw
                        ? typeof c.raw.ui_custom_fields_from === 'string'
                            ? c.raw.ui_custom_fields_from
                            : ''
                        : (c.effective.ui_custom_fields_from ?? 'both'),
                { allowEmpty: 'project' },
            ),
            versionFields,
        ],
        checks: {
            tags: { run: ({ form }) => restrictedListError(form.tagsMode, form.tags, 'tag') },
            tag_properties: { run: ({ form }) => tagColorsError(form.tagColors) },
            custom_fields: {
                run: ({ form }) => restrictedListError(form.customFieldsMode, form.customFields, 'custom field'),
            },
            custom_field_properties: { run: ({ form }) => versionFieldsError(form.versionFields) },
        },
    },
    {
        id: 'people',
        label: 'People',
        summary: 'Members, membership rules and reviewers.',
        rules: [
            list('members', 'members', (c) =>
                c.raw ? (Array.isArray(c.raw.members) ? c.raw.members : []) : (c.effective.members ?? []),
            ),
            toggle(
                'strictMembers',
                'strict_members',
                (e) => !!e.strict_members,
                (r) => r.strict_members,
            ),
            toggle(
                'autoPopulateMembers',
                'auto_populate_members',
                (e) => e.auto_populate_members !== false,
                (r) => r.auto_populate_members,
            ),
            // Project-only named reviewers.
            list(
                'reviewReviewers',
                'review_reviewers',
                (c) => (c.raw && Array.isArray(c.raw.review_reviewers) ? c.raw.review_reviewers : []),
                { scope: 'project' },
            ),
        ],
        checks: {
            members: { run: ({ form }) => tooLongError(form.members, 100) },
            review_reviewers: { run: ({ form }) => tooLongError(form.reviewReviewers, 100) },
        },
    },
    {
        id: 'automation',
        label: 'Automation',
        summary: 'Automatic behaviors and automation rules.',
        rules: [
            toggle(
                'autoSetReporter',
                'auto_set_reporter',
                (e) => e.auto_set_reporter,
                (r) => r.auto_set_reporter,
            ),
            toggle(
                'autoReciprocalRelationships',
                'auto_reciprocal_relationships',
                (e) => e.auto_reciprocal_relationships !== false,
                (r) => r.auto_reciprocal_relationships,
            ),
            toggle(
                'autoLinkMentions',
                'auto_link_mentions',
                (e) => e.auto_link_mentions !== false,
                (r) => r.auto_link_mentions,
            ),
            toggle(
                'autoAssignOnStatus',
                'auto_assign_on_status',
                (e) => e.auto_assign_on_status,
                (r) => r.auto_assign_on_status,
            ),
            toggle(
                'autoCodeownersAssign',
                'auto_codeowners_assign',
                (e) => e.auto_codeowners_assign,
                (r) => r.auto_codeowners_assign,
            ),
            toggle(
                'autoTagsFromPath',
                'auto_tags_from_path',
                (e) => e.auto_tags_from_path,
                (r) => r.auto_tags_from_path,
            ),
            toggle(
                'autoBranchInferType',
                'auto_branch_infer_type',
                (e) => e.auto_branch_infer_type,
                (r) => r.auto_branch_infer_type,
            ),
            toggle(
                'autoBranchInferStatus',
                'auto_branch_infer_status',
                (e) => e.auto_branch_infer_status,
                (r) => r.auto_branch_infer_status,
            ),
            toggle(
                'autoBranchInferPriority',
                'auto_branch_infer_priority',
                (e) => e.auto_branch_infer_priority,
                (r) => r.auto_branch_infer_priority,
            ),
            toggle(
                'autoIdentity',
                'auto_identity',
                (e) => e.auto_identity,
                (r) => r.auto_identity,
            ),
            toggle(
                'autoIdentityGit',
                'auto_identity_git',
                (e) => e.auto_identity_git,
                (r) => r.auto_identity_git,
            ),
        ],
        checks: {},
    },
    {
        id: 'git',
        label: 'Git & scanning',
        summary: 'Source scanning and branch name aliases.',
        rules: [
            list('scanSignalWords', 'scan_signal_words', (c) =>
                c.raw && Array.isArray(c.raw.scan_signal_words)
                    ? c.raw.scan_signal_words
                    : c.effective.scan_signal_words,
            ),
            list('scanTicketPatterns', 'scan_ticket_patterns', (c) =>
                c.raw && Array.isArray(c.raw.scan_ticket_patterns)
                    ? c.raw.scan_ticket_patterns
                    : (c.effective.scan_ticket_patterns ?? []),
            ),
            toggle(
                'scanEnableTicketWords',
                'scan_enable_ticket_words',
                (e) => e.scan_enable_ticket_words,
                (r) => r.scan_enable_ticket_words,
            ),
            toggle(
                'scanEnableMentions',
                'scan_enable_mentions',
                (e) => e.scan_enable_mentions,
                (r) => r.scan_enable_mentions,
            ),
            toggle(
                'scanStripAttributes',
                'scan_strip_attributes',
                (e) => e.scan_strip_attributes,
                (r) => r.scan_strip_attributes,
            ),
            aliases('branchTypeAliases', 'branch_type_aliases', (c) => c.branch_type_aliases),
            aliases('branchStatusAliases', 'branch_status_aliases', (c) => c.branch_status_aliases),
            aliases('branchPriorityAliases', 'branch_priority_aliases', (c) => c.branch_priority_aliases),
        ],
        checks: {
            scan_signal_words: { run: ({ form }) => uniqueListError(form.scanSignalWords, 50) },
            scan_ticket_patterns: { run: ({ form }) => uniqueListError(form.scanTicketPatterns, 200) },
            branch_type_aliases: { run: ({ form }) => aliasEntriesError(form.branchTypeAliases, 'branch type') },
            branch_status_aliases: { run: ({ form }) => aliasEntriesError(form.branchStatusAliases, 'branch status') },
            branch_priority_aliases: {
                run: ({ form }) => aliasEntriesError(form.branchPriorityAliases, 'branch priority'),
            },
        },
    },
    {
        id: 'storage',
        label: 'Files & sync',
        summary: 'Attachment storage and sync reports.',
        rules: [
            text(
                'attachmentsDir',
                'attachments_dir',
                (c) =>
                    c.raw?.attachments_dir !== undefined
                        ? typeof c.raw.attachments_dir === 'string'
                            ? c.raw.attachments_dir
                            : ''
                        : c.effective.attachments_dir,
                { allowEmpty: 'project' },
            ),
            text(
                'attachmentsMaxUploadMb',
                'attachments_max_upload_mb',
                (c) =>
                    c.raw?.attachments_max_upload_mb !== undefined
                        ? String(c.raw.attachments_max_upload_mb)
                        : c.effective.attachments_max_upload_mb.toString(),
                { allowEmpty: 'project' },
            ),
            text(
                'syncReportsDir',
                'sync_reports_dir',
                (c) =>
                    c.raw
                        ? typeof c.raw.sync_reports_dir === 'string'
                            ? c.raw.sync_reports_dir
                            : ''
                        : c.effective.sync_reports_dir,
                { allowEmpty: 'project' },
            ),
            toggle(
                'syncWriteReports',
                'sync_write_reports',
                (e) => e.sync_write_reports,
                (r) => r.sync_write_reports,
            ),
        ],
        checks: {
            attachments_dir: {
                run: ({ form, isGlobal }) => {
                    const value = form.attachmentsDir.trim()
                    if (!value) return isGlobal ? 'Attachments folder is required.' : null
                    return value.length > 512 ? 'Keep the attachments folder under 512 characters.' : null
                },
            },
            attachments_max_upload_mb: {
                run: ({ form, isGlobal }) => {
                    const raw = form.attachmentsMaxUploadMb.trim()
                    if (!raw) return isGlobal ? 'Max upload size is required.' : null
                    const value = Number(raw)
                    if (!Number.isInteger(value)) return 'Enter an integer (MiB).'
                    return value < -1 ? 'Use -1 (unlimited), 0 (disabled), or a positive integer.' : null
                },
            },
            sync_reports_dir: { run: requiredTextError('syncReportsDir', 'Reports folder') },
        },
    },
    {
        id: 'agents',
        label: 'Agents',
        summary: 'Agent job context, instructions and worktrees.',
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
        },
    },
    {
        id: 'sprints',
        label: 'Sprints',
        summary: 'Defaults for new sprints.',
        globalOnly: true,
        rules: [
            text('sprintLength', 'sprints_defaults_length', (c) => c.effective.sprint_defaults?.length ?? '', {
                scope: 'global',
            }),
            text(
                'sprintOverdueAfter',
                'sprints_defaults_overdue_after',
                (c) => c.effective.sprint_defaults?.overdue_after ?? '',
                { scope: 'global' },
            ),
            text(
                'sprintCapacityPoints',
                'sprints_defaults_capacity_points',
                (c) => c.effective.sprint_defaults?.capacity_points?.toString() ?? '',
                { scope: 'global' },
            ),
            text(
                'sprintCapacityHours',
                'sprints_defaults_capacity_hours',
                (c) => c.effective.sprint_defaults?.capacity_hours?.toString() ?? '',
                { scope: 'global' },
            ),
            toggle(
                'sprintNotificationsEnabled',
                'sprints_notifications_enabled',
                (e) => e.sprint_notifications?.enabled !== false,
                undefined,
                { scope: 'global' },
            ),
        ],
        checks: {
            sprints_defaults_length: {
                scope: 'global',
                run: ({ form }) => sprintDurationError(form.sprintLength, true),
            },
            sprints_defaults_overdue_after: {
                scope: 'global',
                run: ({ form }) => sprintDurationError(form.sprintOverdueAfter, false),
            },
            sprints_defaults_capacity_points: {
                scope: 'global',
                run: ({ form }) => wholeNumberError(form.sprintCapacityPoints, CAPACITY_ERROR),
            },
            sprints_defaults_capacity_hours: {
                scope: 'global',
                run: ({ form }) => wholeNumberError(form.sprintCapacityHours, CAPACITY_ERROR),
            },
        },
    },
]

/** The agent worktree settings a scope edits: the project's own, or the effective ones. */
function worktree(ctx: PopulateContext) {
    return ctx.raw ? ctx.raw.agent_worktree : ctx.effective.agent_worktree
}

export const CONFIG_SECTIONS: readonly ConfigSectionDefinition[] = SECTIONS.map((section) => ({
    ...section,
    fields: section.rules.flatMap((rule) => rule.fields),
    errorKeys: Object.keys(section.checks),
}))

/** Every error key's check, from all sections. */
export const CONFIG_CHECKS: Readonly<Record<string, ConfigCheck>> = Object.fromEntries(
    SECTIONS.flatMap((section) => Object.entries(section.checks)),
)

export function sectionsForScope(isGlobal: boolean): ConfigSectionDefinition[] {
    return CONFIG_SECTIONS.filter((section) => isGlobal || !section.globalOnly)
}

/** The requested section when it exists in this scope, else the first one. */
export function resolveSection(requested: unknown, isGlobal: boolean): ConfigSectionId {
    const available = sectionsForScope(isGlobal)
    const match = available.find((section) => section.id === requested)
    return (match ?? itemAt(available, 0, 'config section')).id
}

/** Sections whose fields differ from the loaded baseline. */
export function dirtySections(current: ConfigFormState, baseline: ConfigFormState | null): Set<ConfigSectionId> {
    const dirty = new Set<ConfigSectionId>()
    if (!baseline) return dirty
    for (const section of CONFIG_SECTIONS) {
        if (section.fields.some((field) => JSON.stringify(current[field]) !== JSON.stringify(baseline[field]))) {
            dirty.add(section.id)
        }
    }
    return dirty
}

/** Sections that currently show a validation error. */
export function errorSections(errors: Record<string, string | null | undefined>): Set<ConfigSectionId> {
    const failing = new Set<ConfigSectionId>()
    for (const section of CONFIG_SECTIONS) {
        if (section.errorKeys.some((key) => errors[key])) {
            failing.add(section.id)
        }
    }
    return failing
}
