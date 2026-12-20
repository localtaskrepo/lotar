import { computed, reactive, ref, watch, type ComputedRef, type Ref } from 'vue'
import type { ConfigInspectResult, ConfigSource, ProjectDTO } from '../api/types'
import type { BuildContext, CheckContext, LoadedProperties, PopulateContext } from '../utils/configFieldRules'
import { CONFIG_CHECKS, CONFIG_SECTIONS } from '../utils/configSections'
import { provenanceClass as getProvenanceClass, provenanceLabel as getProvenanceLabel } from '../utils/provenance'

export type ToggleValue = 'inherit' | 'true' | 'false'

/**
 * How a value list (tags, custom fields) is restricted. `inherit` exists only
 * in project scope; `any` stores the wildcard `*`; `none` stores an explicit
 * empty list, which a blank value cannot express in project scope (blank
 * clears the override).
 */
export type ListMode = 'inherit' | 'any' | 'list' | 'none'

/** Where agent instructions come from; `inherit` is project scope only. */
export type AgentInstructionsMode = 'inherit' | 'builtin' | 'inline' | 'file'

export interface BranchAliasEntry {
    key: string
    value: string
}

/** The form fields that hold text (plain strings and toggle values). */
export type FormTextField = {
    [K in keyof ConfigFormState]: ConfigFormState[K] extends string ? K : never
}[keyof ConfigFormState]

/** One tag colour row on the Config page (DEV-20). */
export interface TagColorEntry {
    tag: string
    color: string
}

export interface ConfigFormState {
    serverPort: string
    defaultProject: string
    attachmentsDir: string
    attachmentsMaxUploadMb: string
    projectName: string
    defaultReporter: string
    defaultAssignee: string
    defaultTags: string[]
    defaultPriority: string
    defaultStatus: string
    issueStates: string[]
    issueTypes: string[]
    issuePriorities: string[]
    /**
     * Explicit done states for the edited scope. null = unset: automatic
     * legacy inference (global) / inherit the global setting (project). An
     * explicit empty array is invalid (one-or-more rule).
     */
    issueDoneStates: string[] | null
    tagsMode: ListMode
    tags: string[]
    customFieldsMode: ListMode
    customFields: string[]
    /** `ui.custom_fields_from`; empty in a project inherits (DEV-485). */
    uiCustomFieldsFrom: string
    members: string[]
    strictMembers: ToggleValue
    autoPopulateMembers: ToggleValue
    /** Project-only named reviewers. */
    reviewReviewers: string[]
    autoSetReporter: ToggleValue
    autoReciprocalRelationships: ToggleValue
    autoLinkMentions: ToggleValue
    autoAssignOnStatus: ToggleValue
    autoCodeownersAssign: ToggleValue
    autoTagsFromPath: ToggleValue
    autoBranchInferType: ToggleValue
    autoBranchInferStatus: ToggleValue
    autoBranchInferPriority: ToggleValue
    autoIdentity: ToggleValue
    autoIdentityGit: ToggleValue
    scanSignalWords: string[]
    scanTicketPatterns: string[]
    scanEnableTicketWords: ToggleValue
    scanEnableMentions: ToggleValue
    scanStripAttributes: ToggleValue
    branchTypeAliases: BranchAliasEntry[]
    branchStatusAliases: BranchAliasEntry[]
    branchPriorityAliases: BranchAliasEntry[]
    /** Tag colours of this scope (global, or the project's own overrides). */
    tagColors: TagColorEntry[]
    /** Custom fields of this scope that hold versions (DEV-373). */
    versionFields: string[]
    syncReportsDir: string
    syncWriteReports: ToggleValue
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
    /** Global-only sprint defaults. */
    sprintLength: string
    sprintOverdueAfter: string
    sprintCapacityPoints: string
    sprintCapacityHours: string
    sprintNotificationsEnabled: ToggleValue
    /** Global-only external web bundle path. */
    webUiPath: string
    /** DEV-218: repository branding (global only). */
    uiTheme: string
    uiName: string
    uiLogo: string
    uiLogoDark: string
    uiIcon: string
    uiThemeFile: string
}

export type ToggleField =
    | 'autoSetReporter'
    | 'autoReciprocalRelationships'
    | 'autoLinkMentions'
    | 'autoAssignOnStatus'
    | 'autoCodeownersAssign'
    | 'autoTagsFromPath'
    | 'autoBranchInferType'
    | 'autoBranchInferStatus'
    | 'autoBranchInferPriority'
    | 'autoIdentity'
    | 'autoIdentityGit'
    | 'scanEnableTicketWords'
    | 'scanEnableMentions'
    | 'scanStripAttributes'
    | 'strictMembers'
    | 'autoPopulateMembers'
    | 'syncWriteReports'
    | 'agentContextEnabled'
    | 'agentWorktreeEnabled'
    | 'agentWorktreeCleanupOnDone'
    | 'agentWorktreeCleanupOnFailure'
    | 'agentWorktreeCleanupOnCancel'
    | 'agentWorktreeCleanupDeleteBranches'
    | 'agentWorktreeCleanupIgnoredFiles'
    | 'sprintNotificationsEnabled'

export type AliasField = 'branchTypeAliases' | 'branchStatusAliases' | 'branchPriorityAliases'

type AliasFieldKeyMap = Record<AliasField, 'branch_type_aliases' | 'branch_status_aliases' | 'branch_priority_aliases'>

type UseConfigFormOptions = {
    project: Ref<string>
    projects: Ref<ProjectDTO[]>
    inspectData: Ref<ConfigInspectResult | null>
    saving?: Ref<boolean>
}

type ToggleOption = {
    value: ToggleValue
    label: string
}

type UseConfigFormReturn = {
    form: ConfigFormState
    baseline: Ref<ConfigFormState | null>
    errors: Record<string, string | null>
    isGlobal: ComputedRef<boolean>
    currentProject: ComputedRef<ProjectDTO | null>
    tagWildcard: ComputedRef<boolean>
    customFieldWildcard: ComputedRef<boolean>
    projectExists: ComputedRef<boolean>
    tagSuggestions: ComputedRef<string[]>
    statusOptions: ComputedRef<string[]>
    priorityOptions: ComputedRef<string[]>
    typeOptions: ComputedRef<string[]>
    statusSuggestions: ComputedRef<string[]>
    prioritySuggestions: ComputedRef<string[]>
    typeSuggestions: ComputedRef<string[]>
    effectiveDoneLabels: ComputedRef<string[]>
    doneStatesMode: ComputedRef<'explicit' | 'inferred' | null>
    doneStatesAutomaticLabel: ComputedRef<string>
    doneStatesEffectiveSummary: ComputedRef<string>
    peopleDescription: ComputedRef<string>
    workflowDescription: ComputedRef<string>
    taxonomyDescription: ComputedRef<string>
    projectOverviewDescription: ComputedRef<string>
    automationDescription: ComputedRef<string>
    scanningDescription: ComputedRef<string>
    branchAliasDescription: ComputedRef<string>
    isDirty: ComputedRef<boolean>
    hasErrors: ComputedRef<boolean>
    saveDisabled: ComputedRef<boolean>
    toggleSelectOptions: (field: ToggleField) => ToggleOption[]
    globalToggleSummary: (field: ToggleField) => string
    provenanceLabel: (source: ConfigSource | undefined) => string
    provenanceClass: (source: ConfigSource | undefined) => string
    sourceFor: (field: string) => ConfigSource | undefined
    addAliasEntry: (field: AliasField) => void
    removeAliasEntry: (field: AliasField, index: number) => void
    addTagColor: (tag?: string, color?: string) => void
    removeTagColor: (index: number) => void
    clearAliasField: (field: AliasField) => void
    validateField: (field: string) => void
    validateAll: () => boolean
    snapshotForm: () => ConfigFormState
    applySnapshot: (snapshot: ConfigFormState) => void
    clearErrors: () => void
    populateForm: (data: ConfigInspectResult) => void
    resetForm: () => void
    buildPayload: () => Record<string, string>
}

export function useConfigForm({ project, projects, inspectData, saving }: UseConfigFormOptions): UseConfigFormReturn {
    const savingRef = saving ?? ref(false)

    const form = reactive<ConfigFormState>({
        serverPort: '',
        defaultProject: '',
        attachmentsDir: '',
        attachmentsMaxUploadMb: '',
        projectName: '',
        defaultReporter: '',
        defaultAssignee: '',
        defaultTags: [],
        defaultPriority: '',
        defaultStatus: '',
        issueStates: [],
        issueTypes: [],
        issuePriorities: [],
        issueDoneStates: null,
        tagsMode: 'any',
        tags: [],
        customFieldsMode: 'any',
        customFields: [],
        uiCustomFieldsFrom: 'both',
        members: [],
        strictMembers: 'false',
        autoPopulateMembers: 'true',
        reviewReviewers: [],
        autoSetReporter: 'inherit',
        autoReciprocalRelationships: 'inherit',
        autoLinkMentions: 'inherit',
        autoAssignOnStatus: 'inherit',
        autoCodeownersAssign: 'true',
        autoTagsFromPath: 'true',
        autoBranchInferType: 'true',
        autoBranchInferStatus: 'true',
        autoBranchInferPriority: 'true',
        autoIdentity: 'true',
        autoIdentityGit: 'true',
        scanSignalWords: [],
        scanTicketPatterns: [],
        scanEnableTicketWords: 'inherit',
        scanEnableMentions: 'inherit',
        scanStripAttributes: 'inherit',
        branchTypeAliases: [],
        branchStatusAliases: [],
        branchPriorityAliases: [],
        tagColors: [],
        versionFields: [],
        syncReportsDir: '',
        syncWriteReports: 'true',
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
        sprintLength: '',
        sprintOverdueAfter: '',
        sprintCapacityPoints: '',
        sprintCapacityHours: '',
        sprintNotificationsEnabled: 'true',
        webUiPath: '',
        uiTheme: '',
        uiName: '',
        uiLogo: '',
        uiLogoDark: '',
        uiIcon: '',
        uiThemeFile: '',
    })

    const baseline = ref<ConfigFormState | null>(null)
    const errors = reactive<Record<string, string | null>>({})

    const isGlobal = computed(() => project.value === '')
    const currentProject = computed(() => projects.value.find((p) => p.prefix === project.value) || null)

    const tagWildcard = computed(() => inspectData.value?.effective.tags.includes('*') ?? false)
    const customFieldWildcard = computed(() => inspectData.value?.effective.custom_fields.includes('*') ?? false)
    const projectExists = computed(() => inspectData.value?.project_exists ?? false)

    const tagSuggestions = computed(() =>
        Array.from(
            new Set([
                ...(inspectData.value?.effective.tags ?? []),
                ...(inspectData.value?.effective.default_tags ?? []),
            ]),
        ).filter((value) => value && value !== '*'),
    )

    function dedupeCaseInsensitive(values: string[]): string[] {
        const seen = new Set<string>()
        const result: string[] = []
        for (const raw of values) {
            if (typeof raw !== 'string') continue
            const trimmed = raw.trim()
            if (!trimmed || trimmed === '*') continue
            const key = trimmed.toLowerCase()
            if (seen.has(key)) continue
            seen.add(key)
            result.push(trimmed)
        }
        return result
    }

    function addTagColor(tag = '', color = '#0ea5e9') {
        form.tagColors.push({ tag, color })
        if (tag) validateField('tag_properties')
    }

    function removeTagColor(index: number) {
        form.tagColors.splice(index, 1)
        validateField('tag_properties')
    }

    const globalWorkflow = computed(() => inspectData.value?.global_effective)

    const statusOptions = computed(() => {
        const own = form.issueStates
        if (isGlobal.value || own.length > 0) {
            return dedupeCaseInsensitive(own)
        }
        return dedupeCaseInsensitive(globalWorkflow.value?.issue_states ?? [])
    })

    const priorityOptions = computed(() => {
        const own = form.issuePriorities
        if (isGlobal.value || own.length > 0) {
            return dedupeCaseInsensitive(own)
        }
        return dedupeCaseInsensitive(globalWorkflow.value?.issue_priorities ?? [])
    })

    const typeOptions = computed(() => {
        const own = form.issueTypes
        if (isGlobal.value || own.length > 0) {
            return dedupeCaseInsensitive(own)
        }
        return dedupeCaseInsensitive(globalWorkflow.value?.issue_types ?? [])
    })

    const statusSuggestions = computed(() => statusOptions.value)
    const prioritySuggestions = computed(() => priorityOptions.value)
    const typeSuggestions = computed(() => typeOptions.value)

    // ---- Done states (DEV-21) ----------------------------------------------
    // Effective values come from the server-resolved config; the form edits
    // the raw override only.
    const effectiveDoneLabels = computed(() => {
        const labels = inspectData.value?.effective.effective_done_states
        return Array.isArray(labels) ? labels.filter((value) => value.trim().length > 0) : []
    })

    const doneStatesMode = computed(() => {
        const mode = inspectData.value?.effective.done_states_mode
        return mode === 'explicit' || mode === 'inferred' ? mode : null
    })

    const doneStatesAutomaticLabel = computed(() => {
        const effective = effectiveDoneLabels.value
        const summary = effective.length ? effective.join(', ') : 'inferred automatically'
        if (isGlobal.value) {
            return `Automatic (currently ${summary})`
        }
        return `Inherit global (Currently ${summary})`
    })

    const doneStatesEffectiveSummary = computed(() => {
        const effective = effectiveDoneLabels.value
        if (!effective.length) return ''
        const mode = doneStatesMode.value
        const modeLabel = mode === 'explicit' ? 'explicit' : mode === 'inferred' ? 'inferred' : ''
        return `Effective now: ${effective.join(', ')}${modeLabel ? ` (${modeLabel})` : ''}`
    })

    watch(
        [isGlobal, statusOptions],
        ([global, options]) => {
            if (!global) return
            if (!options.length) return
            // Blank is valid (creation uses the first status); only replace a
            // value that is no longer a configured status.
            if (form.defaultStatus && !options.includes(form.defaultStatus)) {
                form.defaultStatus = options[0] ?? ''
            }
        },
        { immediate: true },
    )

    const peopleDescription = computed(() =>
        isGlobal.value
            ? 'Used when tasks omit reporter/assignee information. @me resolves to the current identity.'
            : 'Overrides apply only to this project. Leave blank to inherit global fallbacks.',
    )

    const workflowDescription = computed(() =>
        isGlobal.value
            ? 'Statuses map to board columns, while types and priorities power creation menus and validation.'
            : 'Override only the pieces you need. Empty lists fall back to the global workflow.',
    )

    const taxonomyDescription = computed(() =>
        isGlobal.value
            ? 'Choose which tags and custom fields tasks may use: any, only a list, or none.'
            : 'Inherit the global tags and custom fields, or allow any, only a list, or none for this project.',
    )

    const projectOverviewDescription = computed(() =>
        projectExists.value
            ? 'The display name shown for this project.'
            : 'No project config file yet. Enter values to create one; otherwise the project inherits everything.',
    )

    const automationDescription = computed(() =>
        isGlobal.value
            ? 'Toggle automatic behaviors for all projects. Changes take effect immediately for new commands.'
            : 'Override automation only when this project needs different defaults. Choose inherit to reuse the global setting.',
    )

    const scanningDescription = computed(() =>
        isGlobal.value
            ? 'Tune repository scanning: control signal words, ticket detection, and attribute scrubbing.'
            : 'Project overrides apply when scanning this project’s files. Leave values empty or set to inherit to use global behavior.',
    )

    const branchAliasDescription = computed(() =>
        isGlobal.value
            ? 'Map branch name tokens to workflow metadata so new tasks pick sensible defaults.'
            : 'Project-specific aliases replace global mappings. Clear the list to fall back to global behavior.',
    )

    function sourceFor(field: string): ConfigSource | undefined {
        return inspectData.value?.sources[field]
    }

    function cloneState(state: ConfigFormState): ConfigFormState {
        const copy = { ...state } as Record<string, unknown>
        for (const [key, value] of Object.entries(copy)) {
            if (Array.isArray(value)) {
                copy[key] = (value as unknown[]).map((entry) =>
                    entry && typeof entry === 'object' ? { ...entry } : entry,
                )
            }
        }
        return copy as unknown as ConfigFormState
    }

    function snapshotForm(): ConfigFormState {
        return cloneState(form)
    }

    function applySnapshot(snapshot: ConfigFormState) {
        Object.assign(form, cloneState(snapshot))
    }

    function deepEqual(a: ConfigFormState, b: ConfigFormState): boolean {
        return JSON.stringify(a) === JSON.stringify(b)
    }

    const isDirty = computed(() => {
        if (!baseline.value) return false
        return !deepEqual(snapshotForm(), baseline.value)
    })

    const hasErrors = computed(() => Object.values(errors).some(Boolean))
    const saveDisabled = computed(() => savingRef.value || !isDirty.value || hasErrors.value)

    function clearErrors() {
        for (const key of Object.keys(errors)) {
            errors[key] = null
        }
    }

    const aliasFieldKey: AliasFieldKeyMap = {
        branchTypeAliases: 'branch_type_aliases',
        branchStatusAliases: 'branch_status_aliases',
        branchPriorityAliases: 'branch_priority_aliases',
    }

    function addAliasEntry(field: AliasField) {
        form[field].push({ key: '', value: '' })
    }

    function removeAliasEntry(field: AliasField, index: number) {
        form[field].splice(index, 1)
        validateField(aliasFieldKey[field])
    }

    function clearAliasField(field: AliasField) {
        form[field] = []
        validateField(aliasFieldKey[field])
    }

    function globalToggleValue(field: ToggleField): boolean | null {
        const global = inspectData.value?.global_effective
        if (!global) return null
        switch (field) {
            case 'autoSetReporter':
                return global.auto_set_reporter
            case 'autoReciprocalRelationships':
                return global.auto_reciprocal_relationships ?? null
            case 'autoLinkMentions':
                return global.auto_link_mentions ?? null
            case 'autoAssignOnStatus':
                return global.auto_assign_on_status
            case 'autoCodeownersAssign':
                return global.auto_codeowners_assign
            case 'autoTagsFromPath':
                return global.auto_tags_from_path
            case 'autoBranchInferType':
                return global.auto_branch_infer_type
            case 'autoBranchInferStatus':
                return global.auto_branch_infer_status
            case 'autoBranchInferPriority':
                return global.auto_branch_infer_priority
            case 'autoIdentity':
                return global.auto_identity
            case 'autoIdentityGit':
                return global.auto_identity_git
            case 'scanEnableTicketWords':
                return global.scan_enable_ticket_words
            case 'scanEnableMentions':
                return global.scan_enable_mentions
            case 'scanStripAttributes':
                return global.scan_strip_attributes
            case 'strictMembers':
                return global.strict_members ?? null
            case 'autoPopulateMembers':
                return global.auto_populate_members ?? null
            case 'syncWriteReports':
                return global.sync_write_reports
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
            case 'sprintNotificationsEnabled':
                return global.sprint_notifications?.enabled ?? null
            default:
                return null
        }
    }

    function inheritToggleLabel(field: ToggleField, base: string): string {
        const value = globalToggleValue(field)
        if (value === null) return base
        return `${base} (Currently ${value ? 'On' : 'Off'})`
    }

    function toggleSelectOptions(field: ToggleField): ToggleOption[] {
        return [
            { value: 'inherit', label: inheritToggleLabel(field, 'Inherit global') },
            { value: 'true', label: 'Enabled' },
            { value: 'false', label: 'Disabled' },
        ]
    }

    function globalToggleSummary(field: ToggleField): string {
        const value = globalToggleValue(field)
        if (value === null) return ''
        return value ? 'On' : 'Off'
    }

    /** Property maps as loaded for this scope; saving keeps their other properties. */
    const loaded: LoadedProperties = { tagProperties: {}, fieldProperties: {} }
    const rules = CONFIG_SECTIONS.flatMap((section) => section.rules)

    function checkContext(): CheckContext {
        return {
            form,
            isGlobal: isGlobal.value,
            baseline: baseline.value,
            statusOptions: statusOptions.value,
            priorityOptions: priorityOptions.value,
        }
    }

    function validateField(field: string) {
        const check = CONFIG_CHECKS[field]
        if (!check) return
        const message = check.run(checkContext())
        errors[field] = message
        if (!message && check.recheck) validateField(check.recheck)
    }

    function validateAll(): boolean {
        const scope = isGlobal.value ? 'global' : 'project'
        for (const [field, check] of Object.entries(CONFIG_CHECKS)) {
            if (!check.scope || check.scope === scope) validateField(field)
        }
        return !hasErrors.value
    }

    function populateForm(data: ConfigInspectResult) {
        const ctx: PopulateContext = {
            data,
            effective: data.effective,
            raw: isGlobal.value ? null : (data.project_raw ?? {}),
            projectName: currentProject.value?.name ?? '',
            loaded,
        }
        for (const rule of rules) rule.populate(form, ctx)
    }

    function resetForm() {
        if (!baseline.value) return
        applySnapshot(baseline.value)
        clearErrors()
    }

    function buildPayload(): Record<string, string> {
        const base = baseline.value
        if (!base) return {}
        const ctx: BuildContext = { current: snapshotForm(), base, isGlobal: isGlobal.value, loaded, payload: {} }
        const scope = isGlobal.value ? 'global' : 'project'
        for (const rule of rules) {
            if (!rule.scope || rule.scope === scope) rule.build(ctx)
        }
        return ctx.payload
    }

    return {
        form,
        baseline,
        errors,
        isGlobal,
        currentProject,
        tagWildcard,
        customFieldWildcard,
        projectExists,
        tagSuggestions,
        statusOptions,
        priorityOptions,
        typeOptions,
        statusSuggestions,
        prioritySuggestions,
        typeSuggestions,
        effectiveDoneLabels,
        doneStatesMode,
        doneStatesAutomaticLabel,
        doneStatesEffectiveSummary,
        peopleDescription,
        workflowDescription,
        taxonomyDescription,
        projectOverviewDescription,
        automationDescription,
        scanningDescription,
        branchAliasDescription,
        isDirty,
        hasErrors,
        saveDisabled,
        toggleSelectOptions,
        globalToggleSummary,
        provenanceLabel: getProvenanceLabel,
        provenanceClass: getProvenanceClass,
        sourceFor,
        addAliasEntry,
        removeAliasEntry,
        addTagColor,
        removeTagColor,
        clearAliasField,
        validateField,
        validateAll,
        snapshotForm,
        applySnapshot,
        clearErrors,
        populateForm,
        resetForm,
        buildPayload,
    }
}
