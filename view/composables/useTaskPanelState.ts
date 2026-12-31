import { formatProjectLabel } from '../utils/projectLabels'
import { track } from '../utils/reactivity'
import { computed, hasInjectionContext, inject, onScopeDispose, reactive, ref, watch } from 'vue'
import { routerKey } from 'vue-router'
import { api } from '../api/client'
import type { TaskDTO } from '../api/types'
import { showToast } from '../components/toast'
import { useTaskPanelActivity } from './task-panel/useTaskPanelActivity'
import { useTaskPanelCustomFields } from './task-panel/useTaskPanelCustomFields'
import { useTaskPanelExternalSync } from './task-panel/useTaskPanelExternalSync'
import { useTaskPanelFormLifecycle } from './task-panel/useTaskPanelFormLifecycle'
import { useTaskPanelPersistence, type TaskPanelFormState } from './task-panel/useTaskPanelPersistence'
import { useTaskPanelSprints } from './task-panel/useTaskPanelSprints'
import { useTaskPanelTags } from './task-panel/useTaskPanelTags'
import { useTaskPanelWatchers } from './task-panel/useTaskPanelWatchers'
import { useConfig } from './useConfig'
import {
    completionStatusKey,
    embeddedDoneStatesOf,
    ensureCompletionPolicy,
    projectWaitingStatesFor,
    useCompletionPolicy,
} from './useCompletionPolicy'
import { useProjects } from './useProjects'
import { useReferencePreview } from './useReferencePreview'
import { useReleases } from './useReleases'
import { useSprints } from './useSprints'
import { useSse } from './useSse'
import { useTaskPanelOwnership } from './useTaskPanelOwnership'
import { useTaskPanelController } from './useTaskPanelController'
import { useTaskRelationships } from './useTaskRelationships'
import { useTaskComments, type RequestScope } from './useTaskComments'
import { useTaskStore } from './useTaskStore'
import { applyTaskSnapshot, projectPrefixOfTaskId } from '../utils/text'
import { recordsForTicket } from '../utils/recordFolders'
import { configuredSpelling } from '../utils/breakdown'
import { statusKind } from '../utils/statusKind'
import { relationshipMutation } from '../utils/relationships'

export interface TaskPanelProps {
    open: boolean
    taskId?: string | null
    initialProject?: string | null
    initialStatus?: string | null
    initialDueDate?: string | null
    /** DEV-104: concrete sprint id prefilled into a create-mode draft. */
    initialSprint?: number | null
}

export interface TaskPanelEmit {
    (event: 'close'): void
    (event: 'created', task: TaskDTO): void
    (event: 'updated', task: TaskDTO): void
    /** DEV-183: the requested ID belongs to a moved task, now under `id`. */
    (event: 'redirected', id: string): void
}

type ActivityTab = 'comments' | 'relationships' | 'timeline' | 'commits' | 'references'

/** How the user asked to close the panel (DEV-263). */
export type TaskPanelCloseSource = 'escape' | 'dismiss'

export function useTaskPanelState(props: Readonly<TaskPanelProps>, emit: TaskPanelEmit) {
    const mode = computed(() => (props.taskId && props.taskId !== 'new' ? 'edit' : 'create'))
    const panelController = useTaskPanelController()
    const hasRouter = hasInjectionContext() && inject(routerKey, null) !== null
    /** Open a task from a toast: through the URL when there is a router. */
    async function openCreatedTask(id: string) {
        if (hasRouter) await panelController.navigateTask(id)
        else panelController.openTaskPanel({ taskId: id })
    }
    // DEV-244: set by the panel to upload files staged while creating.
    let afterCreateHook: ((created: TaskDTO) => Promise<TaskDTO>) | null = null
    function setAfterCreate(hook: ((created: TaskDTO) => Promise<TaskDTO>) | null) {
        afterCreateHook = hook
    }
    // DEV-263: set by the panel to flush the focused field before a user
    // close; returning false keeps the panel open (e.g. to confirm a draft).
    let beforeCloseHook: ((source: TaskPanelCloseSource) => boolean) | null = null
    function setBeforeClose(hook: ((source: TaskPanelCloseSource) => boolean) | null) {
        beforeCloseHook = hook
    }
    const taskStore = useTaskStore()

    const { projects, refresh: refreshProjects } = useProjects()
    const {
        sprints: allSprints,
        loading: sprintsLoading,
        missingSprints: allMissingSprints,
        active: allActiveSprints,
        refresh: refreshSprints,
    } = useSprints()
    const { releases: allReleases, loading: releasesLoading } = useReleases()
    const {
        statuses,
        priorities,
        types,
        tags: configTags,
        customFields: configCustomFields,
        versionFields: configVersionFields,
        defaults,
        attachmentsDir,
        members,
        refresh: refreshConfigResource,
        reload: reloadConfigResource,
    } = useConfig({ throwOnError: true })

    const panelGeneration = ref(0)
    const loadedConfigScope = ref<string | null>(null)
    let configGeneration = 0
    let configChanges = 0
    async function refreshConfig(project: string) {
        const request = ++configGeneration
        loadedConfigScope.value = null
        const changes = configChanges
        await refreshConfigResource(project)
        if (request !== configGeneration) return
        loadedConfigScope.value = project
        if (changes !== configChanges) reloadConfig()
    }
    /** DEV-1745: the config changed on the server; a failed reload keeps the loaded one. */
    function reloadConfig() {
        configChanges += 1
        // While the first load runs, refreshConfig sees the count and reloads after it.
        if (loadedConfigScope.value !== null) reloadConfigResource().catch(() => {})
    }
    if (typeof EventSource !== 'undefined') {
        const configEvents = useSse('/api/events', { kinds: 'config_updated' }, { onReconnect: reloadConfig })
        configEvents.on('config_updated', reloadConfig)
        onScopeDispose(() => configEvents.close())
    }

    const statusOptions = computed(() => statuses.value)
    const priorityOptions = computed(() => priorities.value)
    const typeOptions = computed(() => types.value)

    const allowNewCustomFields = computed(() =>
        Array.isArray(configCustomFields.value)
            ? configCustomFields.value.some((value) => (value || '').trim() === '*')
            : false,
    )

    const loading = ref(false)
    const missing = ref(false)
    const loadFailed = ref(false)
    const submitting = ref(false)
    const ready = ref(false)
    const suppressWatch = ref(false)
    const task = reactive<TaskDTO>({} as TaskDTO)
    /**
     * DEV-995: captured when a comment or reference request starts. The panel
     * stays mounted across tickets, so a late response applies only while the
     * panel still shows that ticket in the same generation; otherwise
     * `store` takes it into the store alone (unless the store got something
     * newer meanwhile), to keep lists right without putting the old ticket back.
     * When the panel shows that ticket again (A → B → A), the store write
     * reaches the form through external sync like any outside change: unsaved
     * edits stay, and the form doesn't hide what the request changed.
     */
    function requestScope(id: string): RequestScope {
        const scope = panelGeneration.value
        const clock = taskStore.requestClock()
        const current = () => props.open && scope === panelGeneration.value && id === props.taskId && id === task.id
        return Object.assign(current, {
            store: (updated: TaskDTO) => taskStore.applyResponse(updated, clock),
        })
    }

    const form = reactive<TaskPanelFormState>({
        id: '',
        title: '',
        project: '',
        status: '',
        priority: '',
        task_type: '',
        reporter: '',
        assignee: '',
        due_date: '',
        effort: '',
        description: '',
        tags: [] as string[],
        sprints: [] as number[],
        releases: [] as number[],
    })
    const canCreate = computed(
        () =>
            props.open &&
            mode.value === 'create' &&
            ready.value &&
            !loading.value &&
            !submitting.value &&
            !!form.project.trim() &&
            loadedConfigScope.value === form.project,
    )

    const {
        hoveredReferenceCode,
        hoveredReferenceStyle,
        hoveredReferenceLoading,
        hoveredReferenceError,
        hoveredReferenceSnippet,
        hoveredReferenceCanExpand,
        hoveredReferenceCanExpandBefore,
        hoveredReferenceCanExpandAfter,
        onReferenceEnter,
        onReferenceLeave,
        onReferencePreviewEnter,
        onReferencePreviewLeave,
        expandReferenceSnippet,
        isReferenceLineHighlighted,
        setReferencePreviewElement,
        resetReferencePreviews,
    } = useReferencePreview(() => projectPrefixOfTaskId(task.id || props.taskId))

    const errors = reactive<Record<string, string>>({})

    const {
        newComment,
        editingCommentIndex,
        editingCommentText,
        editingCommentSubmitting,
        editingCommentConflict,
        setEditingCommentTextarea,
        updateNewComment,
        updateEditingCommentText,
        addComment,
        startEditComment,
        cancelEditComment,
        saveCommentEdit,
        keepMyCommentEdit,
        deleteComment,
        restoreComment,
        answeringQuestion,
        answerQuestion,
        resetComments,
        releaseRequests: releaseCommentRequests,
    } = useTaskComments({
        mode,
        task,
        submitting,
        mergeTask: (updated) => {
            mergeServerTask(updated)
            // Relationship edits are sent at once, so there is no unsaved one to keep.
            applyRelationshipsFromTask(updated)
        },
        emitUpdated: (updated: TaskDTO) => emit('updated', updated),
        requestScope,
    })

    let applyPatchImpl: (patch: Record<string, unknown>) => Promise<void> = async () => {
        // Placeholder replaced once persistence initializes
    }
    const applyPatch = async (patch: Record<string, unknown>) => {
        await applyPatchImpl(patch)
    }

    let updateFieldImpl: (field: string) => Promise<void> = async () => {
        // Placeholder replaced once persistence initializes
    }
    const updateField = async (field: string) => {
        await updateFieldImpl(field)
    }

    let onFieldBlurImpl: (field: string) => Promise<void> = async () => {
        // Placeholder replaced once persistence initializes
    }
    const onFieldBlur = async (field: string) => {
        await onFieldBlurImpl(field)
    }

    let updateStatusImpl: (status: string) => Promise<void> = async () => {
        // Placeholder replaced once persistence initializes
    }
    const updateStatus = async (status: string) => {
        await updateStatusImpl(status)
    }

    // Placeholder replaced once persistence initializes
    let reloadTaskImpl: () => Promise<TaskDTO | undefined> = () => Promise.resolve(undefined)
    const reloadTask = async () => reloadTaskImpl()

    // Placeholder replaced once persistence initializes
    let loadTaskImpl: (id: string) => Promise<TaskDTO | undefined> = () => Promise.resolve(undefined)
    const loadTask = async (id: string) => loadTaskImpl(id)

    let handleSubmitImpl: () => Promise<void> = async () => {
        // Placeholder replaced once persistence initializes
    }
    const handleSubmit = async () => {
        await handleSubmitImpl()
    }
    const {
        knownTags,
        allowCustomTags,
        configTagOptions,
        mergeKnownTags,
        setTags,
        startWatchers: startTagWatchers,
    } = useTaskPanelTags({
        form,
        mode,
        ready,
        suppressWatch,
        configTags,
        applyPatch,
    })

    const {
        customFields,
        customFieldKeys,
        newField,
        buildCustomFields,
        commitCustomFields,
        customFieldsDirty,
        addField,
        removeField,
        resetCustomFields,
        ensureConfiguredCustomFields,
        applyDefaultsFromConfig,
        applyTaskCustomFields,
        updateCustomFieldKey,
        updateCustomFieldValue,
        updateNewFieldKey,
        updateNewFieldValue,
    } = useTaskPanelCustomFields({
        mode,
        ready,
        suppressWatch,
        configCustomFields,
        applyPatch,
    })

    // A ticket can join only the sprints and releases of its own folder, which its plain IDs name.
    const sprintList = computed(() => recordsForTicket(allSprints.value, form.project))
    const activeSprints = computed(() => recordsForTicket(allActiveSprints.value, form.project))
    const releaseList = computed(() => recordsForTicket(allReleases.value, form.project))
    const missingSprints = computed(() =>
        recordsForTicket(
            allMissingSprints.value.map((id) => ({ id })),
            form.project,
        ).map(({ id }) => id),
    )

    const {
        sprintLookup,
        assignedSprints,
        hasAssignedSprints,
        assignedSprintNotice,
        sprintOptions,
        hasSprints,
        resetSprintsState,
        applyTaskSprints,
    } = useTaskPanelSprints({
        form,
        sprintList,
        missingSprints,
        activeSprints,
    })

    const {
        commitHistory,
        commitsLoading,
        commitsError,
        resetActivity,
        loadCommitHistory: loadCommitHistoryFromActivity,
        refreshCommits: refreshCommitsFromActivity,
        formatDate,
        formatCommit,
        formatFieldName,
        formatChangeValue,
    } = useTaskPanelActivity()

    const loadCommitHistory = (id: string, limit?: number) => loadCommitHistoryFromActivity(id, limit)

    const refreshCommits = async () => {
        if (!task.id) return
        await refreshCommitsFromActivity(task.id)
    }

    const activityTabs: Array<{ id: ActivityTab; label: string }> = [
        { id: 'comments', label: 'Comments' },
        { id: 'relationships', label: 'Relationships' },
        { id: 'timeline', label: 'Timeline' },
        { id: 'commits', label: 'Commits' },
        { id: 'references', label: 'References' },
    ]
    const activityTab = ref<ActivityTab>('comments')

    // DEV-21: terminal statuses resolved per project; custom terminal names
    // (e.g. "Shipped") render with the success badge instead of a name guess.
    // Policy fetches follow the panel's confirmed config scope (never a
    // stale initial project while a task fetch is still pending).
    const completion = useCompletionPolicy()
    watch(
        loadedConfigScope,
        (scope) => {
            const prefix = (scope || '').trim()
            if (prefix && prefix === form.project) void ensureCompletionPolicy(prefix)
        },
        { immediate: true },
    )

    const statusBadgeClass = computed(() => {
        // DEV-21 precedence: the loaded task's EMBEDDED actual-root done
        // states decide terminality first (homonymous prefixes across roots
        // can differ; no green "Done" substring guess once embedded states
        // are provided); then the scoped cached policy. Missing policy keeps
        // the badge neutral rather than guessing completion from its name.
        const embedded = embeddedDoneStatesOf(task)
        const done = embedded
            ? embedded.has(completionStatusKey(form.status))
            : completion.isDoneStatus(form.project, form.status)
        if (done) return 'badge--success'
        // DEV-1522: the same kind as the badge's mark, so red means a status
        // the project configures as waiting or blocked, never a name guess.
        const kind = statusKind(
            configuredSpelling(form.status, task.task_state?.configured_status),
            false,
            projectWaitingStatesFor(form.project),
        )
        if (kind === 'blocked') return 'badge--danger'
        if (kind === 'active') return 'badge--info'
        return 'badge--muted'
    })

    let relationshipRead = 0
    const { relationships, resetRelationships, buildRelationships, applyRelationshipsFromTask, mutateRelationship } =
        useTaskRelationships({
            mode,
            ready,
            suppressWatch,
            scope: () =>
                `${props.open}:${props.taskId}:${task.deleted_at || ''}:${task.archived ? 'a' : ''}:${panelGeneration.value}`,
            taskId: () => task.id || '',
            editable: () => props.open && !task.deleted_at && !task.archived,
            execute: async (intent) => {
                await api.relationshipMutate(relationshipMutation(task.id, intent))
            },
            reconcile: async () => {
                const id = task.id,
                    request = panelGeneration.value,
                    read = ++relationshipRead
                const updated = await api.getTask(id, undefined, { includeDeleted: true })
                if (
                    !props.open ||
                    props.taskId !== id ||
                    panelGeneration.value !== request ||
                    read !== relationshipRead
                )
                    return
                task.relationships = updated.relationships
                task.history = updated.history
                // DEV-263: `modified` stays at the form's snapshot. This read
                // runs on every outside task_updated; the store write below
                // lets the external sync bring the other fields up to date.
                if (updated.deleted_at) task.deleted_at = updated.deleted_at
                emit('updated', updated)
                return updated
            },
        })

    const { whoami, assigneeProfiles, orderedKnownUsers, setOwner, preloadPeople, knownFieldValues } =
        useTaskPanelOwnership({
            form,
            mode,
            ready,
            suppressWatch,
            defaults,
            members,
            mergeKnownTags,
            updateField: (field) => updateField(field),
        })

    const {
        resetErrors,
        resetForm,
        cleanup: lifecycleCleanup,
        validate,
        applyDefaults,
        applyTask,
        ensureProjectsLoaded,
        onProjectChange: onProjectChangeFromLifecycle,
    } = useTaskPanelFormLifecycle({
        mode,
        ready,
        loading,
        submitting,
        suppressWatch,
        form,
        task,
        errors,
        defaults,
        statuses,
        priorities,
        types,
        projects,
        activityTab,
        getInitialProject: () => props.initialProject ?? null,
        resetSprintsState,
        mergeKnownTags,
        resetCustomFields,
        ensureConfiguredCustomFields,
        applyDefaultsFromConfig,
        preloadPeople,
        resetReferencePreviews,
        resetRelationships,
        applyRelationshipsFromTask,
        applyTaskCustomFields,
        applyTaskSprints,
        resetActivity,
        resetComments,
        cancelEditComment,
        refreshProjects,
        refreshConfig,
    })

    let resetExternalSync = () => {
        // Placeholder replaced once external sync initializes
    }
    const cleanup = () => {
        resetExternalSync()
        panelGeneration.value += 1
        configGeneration += 1
        loadedConfigScope.value = null
        ready.value = false
        submitting.value = false
        lifecycleCleanup()
    }
    onScopeDispose(cleanup)

    function onProjectChange() {
        if (mode.value !== 'create') return
        panelGeneration.value += 1
        submitting.value = false
        onProjectChangeFromLifecycle()
    }

    async function initialize() {
        const request = ++panelGeneration.value
        const taskId = props.taskId
        const current = () => props.open && request === panelGeneration.value
        ready.value = false
        submitting.value = false
        missing.value = false
        loading.value = mode.value === 'edit'
        resetExternalSync()
        resetErrors()
        resetForm()
        try {
            await ensureProjectsLoaded()
            if (!current()) return
            if (mode.value === 'create') {
                const scopeProject = props.initialProject || defaults.value.project || projects.value[0]?.prefix || ''
                form.project = scopeProject
                await refreshConfig(scopeProject)
                if (!current() || form.project !== scopeProject || loadedConfigScope.value !== scopeProject) return
                applyDefaults(scopeProject)
                if (props.initialStatus && statuses.value.includes(props.initialStatus)) {
                    form.status = props.initialStatus
                }
                if (props.initialDueDate) {
                    form.due_date = props.initialDueDate
                }
                // DEV-104: prefill the draft's sprint destination after
                // applyDefaults (which resets sprint state). The id is kept
                // verbatim — no sprint-metadata cross-check — so a failed or
                // stale metadata load can never silently downgrade the
                // destination to the backlog; the atomic create payload is
                // validated server-side.
                const initialSprintId = props.initialSprint
                if (
                    typeof initialSprintId === 'number' &&
                    Number.isInteger(initialSprintId) &&
                    initialSprintId > 0 &&
                    !form.sprints.includes(initialSprintId)
                ) {
                    form.sprints = [...form.sprints, initialSprintId]
                }
                ready.value = true
                loading.value = false
            } else if (taskId) {
                await loadTask(taskId)
            } else {
                ready.value = true
                loading.value = false
            }
        } catch (error: unknown) {
            if (!current()) return
            errors.config = error instanceof Error ? error.message : 'Failed to initialize task'
            loading.value = false
        }
    }

    function handleFieldBlur(field: string) {
        void onFieldBlur(field)
    }

    function projectLabel(project: { prefix: string; name?: string | null }) {
        return formatProjectLabel(project)
    }

    function closePanel() {
        cleanup()
        emit('close')
    }

    /** A user close (Escape, close button, backdrop); the panel may intervene. */
    function requestClose(source: TaskPanelCloseSource = 'dismiss') {
        if (beforeCloseHook && !beforeCloseHook(source)) return
        closePanel()
    }

    let isFieldHeldImpl: (field: string) => boolean = () => false
    // Bound once external sync exists (DEV-301).
    let preserveUnsavedImpl: (saving: string[]) => () => void = () => () => {}
    let mergeServerTaskImpl: ((server: TaskDTO) => void) | null = null
    const mergeServerTask = (server: TaskDTO) => {
        if (mergeServerTaskImpl) mergeServerTaskImpl(server)
        else applyTaskSnapshot(task, server)
    }

    const {
        handleSubmit: handleSubmitFromPersistence,
        onFieldBlur: onFieldBlurFromPersistence,
        updateField: updateFieldFromPersistence,
        applyPatch: applyPatchFromPersistence,
        updateStatus: updateStatusFromPersistence,
        reloadTask: reloadTaskFromPersistence,
        loadTask: loadTaskFromPersistence,
        activeSaves,
    } = useTaskPanelPersistence({
        panelGeneration,
        getTaskId: () => props.taskId,
        canCreate,
        mode,
        task,
        form,
        ready,
        suppressWatch,
        submitting,
        loading,
        missing,
        loadFailed,
        apiClient: {
            addTask: (payload) => api.addTask(payload),
            updateTask: (id, patch) => api.updateTask(id, patch),
            // DEV-92: the panel can open trash rows — always request the
            // deleted task too; `include_deleted` is a strict widening flag
            // for active tasks, so this is safe for every load.
            getTask: (id: string) => api.getTask(id, undefined, { includeDeleted: true }),
        },
        showToast,
        onRedirect: (id: string) => emit('redirected', id),
        buildRelationships,
        buildCustomFields,
        applyTask,
        applyTaskCustomFields,
        applyRelationshipsFromTask,
        validate,
        closePanel,
        resetActivity,
        cancelEditComment,
        refreshConfig,
        loadCommitHistory,
        emit,
        afterCreate: (created) => (afterCreateHook ? afterCreateHook(created) : Promise.resolve(created)),
        isFieldHeld: (field) => isFieldHeldImpl(field),
        preserveUnsaved: (saving) => preserveUnsavedImpl(saving),
        mergeServerTask: (server) => mergeServerTask(server),
        announceCreated: (created) =>
            showToast(created.title || 'Untitled task', `Created ${created.id}`, 6000, {
                label: 'Open',
                run: () => void openCreatedTask(created.id),
            }),
    })

    handleSubmitImpl = handleSubmitFromPersistence
    onFieldBlurImpl = onFieldBlurFromPersistence
    updateFieldImpl = updateFieldFromPersistence
    applyPatchImpl = applyPatchFromPersistence
    updateStatusImpl = updateStatusFromPersistence
    reloadTaskImpl = reloadTaskFromPersistence
    loadTaskImpl = loadTaskFromPersistence

    const externalSync = useTaskPanelExternalSync({
        active: () =>
            props.open &&
            mode.value === 'edit' &&
            ready.value &&
            !loading.value &&
            !submitting.value &&
            activeSaves.value === 0 &&
            !!task.id &&
            task.id === props.taskId &&
            form.id === task.id,
        entity: () => {
            track(taskStore.version.value)
            return task.id ? taskStore._map.value.get(task.id) : undefined
        },
        fetchFull: (id) => taskStore.fetchOne(id),
        task,
        form,
        suppressWatch,
        customFieldsDirty,
        applyCustomFields: applyTaskCustomFields,
        applySprints: applyTaskSprints,
        afterApply: (source) => {
            mergeKnownTags(source.tags)
        },
        save: async (field) => {
            if (field === 'status') return updateStatus(form.status)
            if (field === 'tags') return applyPatch({ tags: [...form.tags] })
            if (field === 'custom_fields') return commitCustomFields()
            return updateField(field)
        },
    })
    isFieldHeldImpl = externalSync.isFieldHeld
    preserveUnsavedImpl = externalSync.preserveUnsaved
    mergeServerTaskImpl = externalSync.mergeServerTask
    resetExternalSync = externalSync.resetExternalSync

    startTagWatchers()

    useTaskPanelWatchers({
        open: () => props.open,
        taskId: () => props.taskId ?? null,
        mode,
        ready,
        suppressWatch,
        form,
        preloadPeople,
        ensureProjectsLoaded,
        initialize: async () => {
            if (!props.open) {
                cleanup()
                return
            }
            await initialize()
        },
        onClose: cleanup,
    })

    return {
        mode,
        requestScope,
        setAfterCreate,
        applyPatch,
        projects,
        refreshProjects,
        statuses,
        priorities,
        types,
        configTags,
        defaults,
        attachmentsDir,
        refreshConfig,
        statusOptions,
        priorityOptions,
        typeOptions,
        loading,
        missing,
        loadFailed,
        submitting,
        ready,
        canCreate,
        suppressWatch,
        task,
        form,
        hoveredReferenceCode,
        hoveredReferenceStyle,
        hoveredReferenceLoading,
        hoveredReferenceError,
        hoveredReferenceSnippet,
        hoveredReferenceCanExpand,
        hoveredReferenceCanExpandBefore,
        hoveredReferenceCanExpandAfter,
        onReferenceEnter,
        onReferenceLeave,
        onReferencePreviewEnter,
        onReferencePreviewLeave,
        expandReferenceSnippet,
        isReferenceLineHighlighted,
        setReferencePreviewElement,
        resetReferencePreviews,
        errors,
        knownTags,
        allowCustomTags,
        configTagOptions,
        customFields,
        customFieldKeys,
        newField,
        allowNewCustomFields,
        configVersionFields,
        knownFieldValues,
        activityTabs,
        activityTab,
        commitHistory,
        commitsLoading,
        commitsError,
        sprintsLoading,
        assignedSprints,
        hasAssignedSprints,
        assignedSprintNotice,
        sprintOptions,
        hasSprints,
        statusBadgeClass,
        relationships,
        mutateRelationship,
        mergeKnownTags,
        projectLabel,
        buildCustomFields,
        commitCustomFields,
        addField,
        removeField,
        resetCustomFields,
        sprintLookup,
        refreshSprints,
        releaseList,
        releasesLoading,
        setTags,
        updateCustomFieldKey,
        updateCustomFieldValue,
        updateNewFieldKey,
        updateNewFieldValue,
        handleFieldBlur,
        onFieldBlur,
        closePanel,
        requestClose,
        setBeforeClose,
        externalConflicts: externalSync.externalConflicts,
        mergeServerTask,
        reloadConflicts: externalSync.reloadConflicts,
        keepMineConflicts: externalSync.keepMineConflicts,
        handleSubmit,
        updateStatus,
        reloadTask,
        /** DEV-995: drops this generation's requests and releases the controls they hold. */
        invalidateTaskRequests: () => {
            panelGeneration.value += 1
            submitting.value = false
            releaseCommentRequests()
        },
        formatDate,
        formatCommit,
        formatFieldName,
        formatChangeValue,
        onProjectChange,
        ensureProjectsLoaded,
        initialize,
        applyDefaults,
        applyTask,
        loadTask,
        loadCommitHistory,
        refreshCommits,
        newComment,
        editingCommentIndex,
        editingCommentText,
        editingCommentSubmitting,
        editingCommentConflict,
        setEditingCommentTextarea,
        updateNewComment,
        updateEditingCommentText,
        addComment,
        startEditComment,
        cancelEditComment,
        saveCommentEdit,
        keepMyCommentEdit,
        deleteComment,
        restoreComment,
        answeringQuestion,
        answerQuestion,
        orderedKnownUsers,
        assigneeProfiles,
        setOwner,
        preloadPeople,
        whoami,
    }
}
