import type {
    AgentJobCancelAllResponse,
    AgentUsageQuery,
    AgentUsageReport,
    ProviderUsageResponse,
    StatusFeed,
    AgentJobAnswerRequest,
    AgentJobCancelResponse,
    AgentJobCreateRequest,
    AgentJobCreateResponse,
    AgentJobListQuery,
    AgentJobListResponse,
    AgentJobStatusResponse,
    AgentJobInputsResponse,
    AgentJobT3ThreadResponse,
    AgentJobTranscriptResponse,
    AgentQueueMoveRequest,
    AgentQueueMoveResponse,
    AgentJobLogsResponse,
    AgentJobMessageRequest,
    AgentJobMessageResponse,
    AgentProfileCreateRequest,
    AgentProfilesResponse,
} from './agentTypes'
import type {
    CommentAnswerInput,
    AutomationRunRequest,
    AutomationRunResponse,
    TaskMoveRequest,
    TaskMoveResponse,
    ActivityFeedItem,
    InsightsQuery,
    InsightsResponse,
    WaitingForYouEvent,
    ApiEnvelope,
    AttachmentRemoveRequest,
    AttachmentRemoveResponse,
    AttachmentUploadRequest,
    AttachmentUploadResponse,
    AttachmentReorderRequest,
    AttachmentInfoRequest,
    AttachmentInfoResponse,
    FileResolveRequest,
    FileResolveResponse,
    BrandingResponse,
    BrandingUploadRequest,
    BrandingUploadResponse,
    AutomationInspectResponse,
    AutomationSetRequest,
    AutomationSetResponse,
    AutomationSimulateRequest,
    AutomationSimulateResponse,
    CodeReferenceAddRequest,
    CodeReferenceAddResponse,
    CodeReferenceRemoveRequest,
    CodeReferenceRemoveResponse,
    ConfigInspectResult,
    ConfigShowResponse,
    ConfigSetResponse,
    ConfigSetRequest,
    CrossRepoTask,
    FileReferenceAddRequest,
    FileReferenceAddResponse,
    FileReferenceRemoveRequest,
    FileReferenceRemoveResponse,
    GenericReferenceAddRequest,
    GenericReferenceAddResponse,
    GenericReferenceRemoveRequest,
    GenericReferenceRemoveResponse,
    LinkReferenceAddRequest,
    LinkReferenceAddResponse,
    LinkReferenceRemoveRequest,
    LinkReferenceRemoveResponse,
    ProjectCreateRequest,
    ProjectDTO,
    ProjectListResponse,
    ProjectStatsDTO,
    PushDevice,
    PushEndpointRequest,
    PushFollow,
    PushFollowRequest,
    PushKey,
    PushOptionsRequest,
    PushSubscribeRequest,
    ReferenceSnippet,
    RelationshipGraphRequest,
    RelationshipGraphResponse,
    RelationshipCheckResponse,
    RelationshipAddRequest,
    RelationshipAddResponse,
    RelationshipMutationRequest,
    RelationshipMutationResponse,
    RelationshipRepairRequest,
    RelationshipRepairResponse,
    ReleaseActionRequest,
    ReleaseAssignmentRequest,
    ReleaseAssignmentResponse,
    ReleaseBacklogResponse,
    ReleaseCreateRequest,
    ReleaseDeleteResponse,
    ReleaseGetResponse,
    ReleaseListResponse,
    ReleaseMutationResponse,
    ReleaseTasksQuery,
    ReleaseSelector,
    ReleaseUpdateRequest,
    ScanRequest,
    ScanResponse,
    SprintAssignmentRequest,
    SprintAssignmentResponse,
    SprintBurndownResponse,
    SprintCreateRequest,
    SprintCreateResponse,
    SprintDeleteRequest,
    SprintDeleteResponse,
    SprintListResponse,
    SprintSummaryReportResponse,
    SprintUpdateRequest,
    SprintUpdateResponse,
    SprintVelocityResponse,
    SyncReport,
    SyncReportListResponse,
    SyncRequest,
    SyncResponse,
    SyncValidateRequest,
    SyncValidateResponse,
    TaskCreate,
    TaskChangeResponse,
    TaskDTO,
    TaskOrderRequest,
    TaskOrderResponse,
    TaskTimeline,
    TaskDeleteResponse,
    TaskListFilter,
    TaskListResponse,
    TaskUpdate,
    TaskValuesDTO,
    ServerCapabilities,
    TaskCommentUpdateRequest,
    TaskSuggestion,
} from './types'
import { showToast } from '../components/toast'
import { features } from '../features/registry'
import { folderOf, folderOfTasks, recordId, recordKey, setRecordFolders } from '../utils/recordFolders'
import { forgetSharedGets, sharedGet } from './sharedGets'

const BASE = '' // same origin; server serves /api

function qs(params: object = {}): string {
    const usp = new URLSearchParams()

    const append = (key: string, value: unknown) => {
        if (value === undefined || value === null) return
        if (Array.isArray(value)) {
            if (value.length) usp.set(key, value.join(','))
            return
        }
        if (typeof value !== 'string' && typeof value !== 'number' && typeof value !== 'boolean') {
            throw new TypeError(`Query parameter ${key} must be a string, number, boolean or list`)
        }
        usp.set(key, String(value))
    }

    Object.entries(params as Record<string, unknown>).forEach(([k, v]) => {
        if (k === 'custom_fields' && v && typeof v === 'object' && !Array.isArray(v)) {
            Object.entries(v as Record<string, unknown>).forEach(([name, value]) => {
                if (value === undefined || value === null) return
                const key = name.startsWith('field:') ? name : `field:${name}`
                append(key, value)
            })
            return
        }
        append(k, v)
    })

    const s = usp.toString()
    return s ? `?${s}` : ''
}

async function parseEnvelope<T>(
    method: 'GET' | 'POST',
    path: string,
    res: Pick<Response, 'ok' | 'status' | 'text'>,
    onBody?: (body: Record<string, unknown>) => void,
): Promise<T> {
    const raw = await res.text()
    // Server JSON: an envelope ({ data } or { error }), or a bare value from older endpoints.
    let payload: unknown = null
    if (raw) {
        try {
            payload = JSON.parse(raw)
        } catch {
            payload = null
        }
    }
    const body =
        payload && typeof payload === 'object' ? (payload as { error?: { message?: string }; message?: string }) : null

    if (!res.ok) {
        const message = body?.error?.message || body?.message || raw.trim() || `${res.status}`
        // Carry the HTTP status so callers can distinguish not-found from
        // transient failures without parsing messages.
        const error = new Error(`${method} ${path} failed: ${message}`) as Error & { status?: number }
        error.status = res.status
        throw error
    }

    if (!payload) {
        throw new Error(`${method} ${path} failed: Empty response`)
    }

    if (body?.error) {
        throw new Error(body.error.message || `${method} ${path} failed`)
    }

    if (!body || !('data' in body)) {
        return payload as T
    }
    onBody?.(body)

    return (body as ApiEnvelope<T>).data
}

async function get<T>(path: string, params?: object): Promise<T> {
    const url = `${BASE}${path}${qs(params)}`
    const { ok, status, raw } = await sharedGet(url, () =>
        fetch(url, { headers: { Accept: 'application/json' } }).then(async (res) => ({
            ok: res.ok,
            status: res.status,
            raw: await res.text(),
        })),
    )
    return parseEnvelope('GET', path, { ok, status, text: () => Promise.resolve(raw) })
}

async function post<T>(path: string, body: unknown): Promise<T> {
    const res = await fetch(`${BASE}${path}`, {
        method: 'POST',
        headers: { 'Content-Type': 'application/json', Accept: 'application/json' },
        body: JSON.stringify(body),
    })
    forgetSharedGets()
    return parseEnvelope('POST', path, res)
}

/** A record from the server, with its key as `id`. */
const keyed = <T extends { id: number; folder?: string }>(record: T): T => ({
    ...record,
    id: recordKey(record.id, record.folder),
})

/** Query parameters that name a sprint or release by key: its ID, plus its folder on a hub. */
function recordParams(params: { sprint: number } | ({ release: ReleaseSelector } & ReleaseTasksQuery)): object {
    const name = 'sprint' in params ? 'sprint' : 'release'
    const record = 'sprint' in params ? params.sprint : params.release
    if (typeof record !== 'number') return params
    return { ...params, [name]: recordId(record), folder: folderOf(record) }
}

/**
 * Path and body of a write that names a sprint or release by key. Without a key (`next`, a version, the backlog)
 * the tickets it moves decide the folder.
 */
function recordPost<T extends { sprint?: number | string | null; release?: number | string }>(
    path: string,
    payload: T,
    field: 'sprint' | 'release',
    tasks: string[] = [],
): [string, T] {
    const record = payload[field]
    if (typeof record !== 'number') return [`${path}${qs({ folder: folderOfTasks(tasks) })}`, payload]
    return [`${path}${qs({ folder: folderOf(record) })}`, { ...payload, [field]: recordId(record) }]
}

/**
 * A task update; a change the server held back (`deferred`, DEV-320) is
 * announced in a toast, since the returned task is unchanged.
 */
async function postTaskChange(path: string, body: unknown): Promise<TaskDTO> {
    const res = await fetch(`${BASE}${path}`, {
        method: 'POST',
        headers: { 'Content-Type': 'application/json', Accept: 'application/json' },
        body: JSON.stringify(body),
    })
    forgetSharedGets()
    return parseEnvelope('POST', path, res, (envelope) => {
        const { deferred } = envelope as Partial<TaskChangeResponse>
        if (!deferred) return
        for (const feature of features.value) {
            const held = feature.describeDeferred(deferred)
            if (held) showToast(held.message, held.title, 6000)
        }
    })
}

export const api = {
    /** What this server's optional features can do. */
    capabilities(): Promise<ServerCapabilities> {
        return get('/api/capabilities')
    },
    relationshipGraph(params: RelationshipGraphRequest = {}): Promise<RelationshipGraphResponse> {
        const { relationship_kinds, ...query } = params
        return get('/api/relationships/graph', {
            ...query,
            kinds: relationship_kinds?.join(','),
            filters: params.filters === undefined ? undefined : JSON.stringify(params.filters),
        })
    },
    relationshipCheck(project?: string): Promise<RelationshipCheckResponse> {
        return get('/api/relationships/check', { project })
    },
    relationshipCrossRepo(refs: string[]): Promise<Record<string, CrossRepoTask>> {
        return get('/api/relationships/cross-repo', { refs: refs.join(',') })
    },
    relationshipMutate(payload: RelationshipMutationRequest): Promise<RelationshipMutationResponse> {
        return post('/api/relationships/mutate', payload)
    },
    relationshipAdd(payload: RelationshipAddRequest): Promise<RelationshipAddResponse> {
        return post('/api/relationships/add', payload)
    },
    relationshipRepair(payload: RelationshipRepairRequest): Promise<RelationshipRepairResponse> {
        return post('/api/relationships/repair', payload)
    },
    // Tasks
    listTasks(filter: TaskListFilter = {}): Promise<TaskListResponse> {
        return get('/api/tasks/list', filter)
    },
    getTask(id: string, project?: string, opts?: { includeDeleted?: boolean }): Promise<TaskDTO> {
        return get('/api/tasks/get', {
            id,
            project,
            include_deleted: opts?.includeDeleted === true ? 'true' : undefined,
        })
    },
    addTask(payload: TaskCreate): Promise<TaskDTO> {
        return post('/api/tasks/add', payload)
    },
    updateTask(id: string, patch: TaskUpdate): Promise<TaskDTO> {
        return postTaskChange('/api/tasks/update', { id, ...patch })
    },
    addComment(id: string, text: string): Promise<TaskDTO> {
        return post('/api/tasks/comment', { id, text })
    },
    /** DEV-488: answer a question comment; the chosen options' `set` fields apply. */
    answerQuestion(id: string, answer: CommentAnswerInput): Promise<TaskDTO> {
        return post('/api/tasks/comment', { id, answer })
    },
    /** DEV-2310: `expectedText` is the text the edit started from; 409, with nothing written, when the comment has another one. */
    updateComment(id: string, index: number, text: string, expectedText: string): Promise<TaskDTO> {
        const request: TaskCommentUpdateRequest = { id, index, text, expected_text: expectedText }
        return post('/api/tasks/comment/update', request)
    },
    /** DEV-809: soft-delete the comment at `index` (0-based, counting deleted ones). */
    deleteComment(id: string, index: number): Promise<TaskDTO> {
        return post('/api/tasks/comment/delete', { id, index })
    },
    restoreComment(id: string, index: number): Promise<TaskDTO> {
        return post('/api/tasks/comment/restore', { id, index })
    },
    setStatus(id: string, status: string): Promise<TaskDTO> {
        return postTaskChange('/api/tasks/status', { id, status })
    },
    /**
     * DEV-92: deletion is soft by default (recoverable trash tombstone);
     * `hard: true` physically removes the task. The response reports what the
     * server retained (attachment blobs, incoming relationships) as warnings.
     */
    deleteTask(id: string, opts?: { project?: string; hard?: boolean }): Promise<TaskDeleteResponse> {
        return post('/api/tasks/delete' + qs({ project: opts?.project }), { id, ...(opts?.hard ? { hard: true } : {}) })
    },
    /** DEV-92: restore a soft-deleted task; returns the active TaskDTO. */
    restoreTask(id: string, project?: string): Promise<TaskDTO> {
        return post('/api/tasks/restore' + qs({ project }), { id })
    },
    /** DEV-4: move a task into its project's @archive folder (read-only there). */
    archiveTask(id: string, project?: string): Promise<TaskDTO> {
        return post('/api/tasks/archive' + qs({ project }), { id })
    },
    /** DEV-4: bring an archived task back. */
    unarchiveTask(id: string, project?: string): Promise<TaskDTO> {
        return post('/api/tasks/unarchive' + qs({ project }), { id })
    },
    /** DEV-183: move a task to another project (`dry_run` previews). */
    moveTask(request: TaskMoveRequest): Promise<TaskMoveResponse> {
        return post('/api/tasks/move', request)
    },
    /**
     * Upload an attachment. With `onProgress`, the request goes through
     * XMLHttpRequest so the panel can show per-file progress (fetch has no
     * upload progress events).
     */
    uploadTaskAttachment(
        payload: AttachmentUploadRequest,
        onProgress?: (fraction: number) => void,
    ): Promise<AttachmentUploadResponse> {
        const path = '/api/tasks/attachments/upload'
        if (!onProgress || typeof XMLHttpRequest === 'undefined') return post(path, payload)
        return new Promise((resolve, reject) => {
            const xhr = new XMLHttpRequest()
            xhr.open('POST', `${BASE}${path}`)
            xhr.setRequestHeader('Content-Type', 'application/json')
            xhr.setRequestHeader('Accept', 'application/json')
            xhr.upload.onprogress = (event) => {
                if (event.lengthComputable && event.total > 0) onProgress(event.loaded / event.total)
            }
            xhr.onload = () => {
                onProgress(1)
                parseEnvelope<AttachmentUploadResponse>(
                    'POST',
                    path,
                    new Response(xhr.responseText, { status: xhr.status }),
                ).then(resolve, reject)
            }
            xhr.onerror = () => reject(new Error(`POST ${path} failed: network error`))
            xhr.send(JSON.stringify(payload))
        })
    },
    branding(): Promise<BrandingResponse> {
        return get('/api/branding')
    },
    uploadBranding(payload: BrandingUploadRequest): Promise<BrandingUploadResponse> {
        return post('/api/branding/upload', payload)
    },
    reorderTaskAttachments(payload: AttachmentReorderRequest): Promise<TaskDTO> {
        return post('/api/tasks/attachments/reorder', payload)
    },
    attachmentInfo(payload: AttachmentInfoRequest): Promise<AttachmentInfoResponse> {
        return post('/api/attachments/info', payload)
    },
    resolveFiles(payload: FileResolveRequest): Promise<FileResolveResponse> {
        return post('/api/files/resolve', payload)
    },
    /** Raw bytes of a repository file; `fetch` it or use it as an image source. */
    fileContentUrl(path: string, options: { download?: boolean; project?: string } = {}): string {
        return `${BASE}/api/files/content${qs({ path, project: options.project, download: options.download ? '1' : undefined })}`
    },
    removeTaskAttachment(payload: AttachmentRemoveRequest): Promise<AttachmentRemoveResponse> {
        return post('/api/tasks/attachments/remove', payload)
    },
    addTaskLinkReference(payload: LinkReferenceAddRequest): Promise<LinkReferenceAddResponse> {
        return post('/api/tasks/references/link/add', payload)
    },
    removeTaskLinkReference(payload: LinkReferenceRemoveRequest): Promise<LinkReferenceRemoveResponse> {
        return post('/api/tasks/references/link/remove', payload)
    },
    addTaskCodeReference(payload: CodeReferenceAddRequest): Promise<CodeReferenceAddResponse> {
        return post('/api/tasks/references/code/add', payload)
    },
    removeTaskCodeReference(payload: CodeReferenceRemoveRequest): Promise<CodeReferenceRemoveResponse> {
        return post('/api/tasks/references/code/remove', payload)
    },
    addTaskFileReference(payload: FileReferenceAddRequest): Promise<FileReferenceAddResponse> {
        return post('/api/tasks/references/file/add', payload)
    },
    removeTaskFileReference(payload: FileReferenceRemoveRequest): Promise<FileReferenceRemoveResponse> {
        return post('/api/tasks/references/file/remove', payload)
    },
    addTaskReference(payload: GenericReferenceAddRequest): Promise<GenericReferenceAddResponse> {
        return post('/api/tasks/references/add', payload)
    },
    removeTaskReference(payload: GenericReferenceRemoveRequest): Promise<GenericReferenceRemoveResponse> {
        return post('/api/tasks/references/remove', payload)
    },
    taskTimeline(id: string, threads = false): Promise<TaskTimeline> {
        return get('/api/tasks/timeline', threads ? { id, threads: 'true' } : { id })
    },
    taskHistory(
        id: string,
        limit?: number,
    ): Promise<Array<{ commit: string; author: string; email: string; date: string; message: string }>> {
        return get('/api/tasks/history', { id, limit })
    },
    suggestTasks(q: string, project?: string, limit = 20): Promise<TaskSuggestion[]> {
        return get('/api/tasks/suggest', { q, project, limit })
    },
    taskValues(project?: string): Promise<TaskValuesDTO> {
        return get('/api/tasks/values', { project })
    },
    suggestReferenceFiles(q: string, limit = 20, project?: string): Promise<string[]> {
        return get('/api/references/files', { q, limit, project })
    },
    referenceSnippet(
        code: string,
        context?: number | { before?: number; after?: number },
        project?: string,
    ): Promise<ReferenceSnippet> {
        const params: Record<string, unknown> = { code, project }
        if (typeof context === 'number') {
            params.context = context
        } else if (context) {
            if (typeof context.before === 'number') params.before = context.before
            if (typeof context.after === 'number') params.after = context.after
        }
        return get('/api/references/snippet', params)
    },

    // Projects
    listProjects(params: { limit?: number; offset?: number } = {}): Promise<ProjectListResponse> {
        return get('/api/projects/list', params)
    },
    createProject(payload: ProjectCreateRequest): Promise<ProjectDTO> {
        return post('/api/projects/create', payload)
    },
    projectStats(project: string): Promise<ProjectStatsDTO> {
        return get('/api/projects/stats', { project })
    },

    // Config
    showConfig(project?: string): Promise<ConfigShowResponse> {
        return get('/api/config/show', { project })
    },
    inspectConfig(project?: string): Promise<ConfigInspectResult> {
        return get('/api/config/inspect', { project })
    },
    setConfig(payload: ConfigSetRequest): Promise<ConfigSetResponse> {
        const body: Record<string, unknown> = { values: payload.values }
        if (payload.project) body.project = payload.project
        if (payload.global) body.global = true
        if (payload.expected_version) body.expected_version = payload.expected_version
        return post('/api/config/set', body)
    },

    // Sync
    syncPull(payload: SyncRequest): Promise<SyncResponse> {
        return post('/api/sync/pull', payload)
    },
    syncPush(payload: SyncRequest): Promise<SyncResponse> {
        return post('/api/sync/push', payload)
    },
    syncValidate(payload: SyncValidateRequest): Promise<SyncValidateResponse> {
        return post('/api/sync/validate', payload)
    },
    syncReportsList(
        params: { project?: string; limit?: number; offset?: number } = {},
    ): Promise<SyncReportListResponse> {
        return get('/api/sync/reports/list', params)
    },
    /** `folder`: on a hub, the served folder that holds the report. */
    syncReportGet(path: string, project?: string, folder?: string): Promise<SyncReport> {
        return get('/api/sync/reports/get', { path, project, folder })
    },

    // Scan
    scanRun(payload: ScanRequest): Promise<ScanResponse> {
        return post('/api/scan/run', payload)
    },

    // Agent jobs
    listAgentJobs(params: AgentJobListQuery = {}): Promise<AgentJobListResponse> {
        return get('/api/jobs', params)
    },
    getAgentJob(id: string): Promise<AgentJobStatusResponse> {
        return get('/api/jobs/get', { id })
    },
    agentUsage(params: AgentUsageQuery = {}): Promise<AgentUsageReport> {
        return get('/api/agent-usage', params)
    },
    /** This instance's jobs, queue, 24-hour activity and runaway work (DEV-881, DEV-1478); the Agents page's Performance, Issues and Hosts. */
    status(): Promise<StatusFeed> {
        return get('/api/status')
    },
    /** The `waiting_for_you` SSE event's count and statuses, without the stream (DEV-1487). */
    waitingForYou(): Promise<WaitingForYouEvent> {
        return get('/api/waiting-for-you')
    },
    /** Notifications of this browser (DEV-2515): the key it subscribes with, and whether the server notifies it. */
    pushKey(): Promise<PushKey> {
        return post('/api/push/key', {})
    },
    pushDevice(endpoint: string): Promise<PushDevice> {
        return get('/api/push/device', { endpoint })
    },
    pushSubscribe(payload: PushSubscribeRequest): Promise<PushDevice> {
        return post('/api/push/subscribe', payload)
    },
    pushUnsubscribe(payload: PushEndpointRequest): Promise<PushDevice> {
        return post('/api/push/unsubscribe', payload)
    },
    pushOptions(payload: PushOptionsRequest): Promise<PushDevice> {
        return post('/api/push/options', payload)
    },
    pushFollowState(id: string): Promise<PushFollow> {
        return get('/api/push/follow', { id })
    },
    pushFollow(payload: PushFollowRequest): Promise<PushFollow> {
        return post('/api/push/follow', payload)
    },
    pushTest(payload: PushEndpointRequest): Promise<PushDevice> {
        return post('/api/push/test', payload)
    },
    /** Each provider window's newest usage reading, as `lotar usage` lists it (DEV-1475). */
    providerUsage(): Promise<ProviderUsageResponse> {
        return get('/api/usage')
    },
    /** The Insights page's numbers for the filters and period (DEV-1364). */
    insights(params: InsightsQuery): Promise<InsightsResponse> {
        return get('/api/insights', params)
    },
    runAgentJob(payload: AgentJobCreateRequest): Promise<AgentJobCreateResponse> {
        return post('/api/jobs', payload)
    },
    cancelAgentJob(id: string): Promise<AgentJobCancelResponse> {
        return post('/api/jobs/cancel', { id })
    },
    cancelAllAgentJobs(): Promise<AgentJobCancelAllResponse> {
        return post('/api/jobs/cancel-all', {})
    },
    moveAgentQueueEntry(payload: AgentQueueMoveRequest): Promise<AgentQueueMoveResponse> {
        return post('/api/agent-queue/move', payload)
    },

    // Automations
    inspectAutomation(project?: string): Promise<AutomationInspectResponse> {
        return get('/api/automation/show', project ? { project } : undefined)
    },
    setAutomation(payload: AutomationSetRequest): Promise<AutomationSetResponse> {
        return post('/api/automation/set', payload)
    },
    simulateAutomation(payload: AutomationSimulateRequest): Promise<AutomationSimulateResponse> {
        return post('/api/automation/simulate', payload)
    },
    /** DEV-241: run manual (cron-style) rules now, or preview them with `dry_run`. */
    runAutomation(payload: AutomationRunRequest): Promise<AutomationRunResponse> {
        return post('/api/automation/run', payload)
    },
    getAgentJobLogs(id: string): Promise<AgentJobLogsResponse> {
        return get('/api/jobs/logs', { id })
    },
    /** DEV-767: the prompt and settings the job's run started with. */
    getAgentJobInputs(id: string): Promise<AgentJobInputsResponse> {
        return get('/api/jobs/inputs', { id })
    },
    /** DEV-849: a t3 job's T3 Code thread and its state now. */
    getAgentJobT3Thread(id: string): Promise<AgentJobT3ThreadResponse> {
        return get('/api/jobs/t3-thread', { id })
    },
    /** A job's conversation from its harnessmux event log, the entries after harnessmux `seq` `after` (DEV-909). */
    getAgentJobTranscript(id: string, after?: number, limit?: number): Promise<AgentJobTranscriptResponse> {
        return get('/api/jobs/transcript', { id, after, limit })
    },
    sendAgentJobMessage(payload: AgentJobMessageRequest): Promise<AgentJobMessageResponse> {
        return post('/api/jobs/message', payload)
    },
    answerAgentJob(payload: AgentJobAnswerRequest): Promise<AgentJobMessageResponse> {
        return post('/api/jobs/answer', payload)
    },

    // Agent profiles
    listAgentProfiles(project?: string): Promise<AgentProfilesResponse> {
        return get('/api/agents/profiles', project ? { project } : undefined)
    },
    addAgentProfile(payload: AgentProfileCreateRequest): Promise<ConfigSetResponse> {
        return post('/api/agents/profiles', payload)
    },

    // Activity
    activityFeed(
        params: { since?: string; until?: string; project?: string; limit?: number } = {},
    ): Promise<ActivityFeedItem[]> {
        return get('/api/activity/feed', params)
    },
    whoami(): Promise<string> {
        return get('/api/whoami')
    },
    /**
     * CSV export of the CURRENT filtered set in the CURRENT global order.
     * Forwards every supported list filter verbatim (status, priority, type,
     * project, tags, q, assignee incl. `__none__`, sprints, custom fields,
     * unknown extra keys, due/recent/needs smart filters, order, sort_by) so the
     * export matches what the list view displays.
     */
    exportTasks(filter: TaskListFilter = {}): Promise<Response> {
        const source: Record<string, unknown> = { ...filter }
        const params: Record<string, unknown> = { ...source }
        if (params.type === undefined && source.task_type !== undefined) params.type = source.task_type
        if (params.q === undefined && source.text_query !== undefined) params.q = source.text_query
        delete params.task_type
        delete params.text_query
        // DTO-only flag; the REST grammar spells it assignee=__none__.
        delete params.assignee_none
        return fetch(`/api/tasks/export${qs(params)}`, { headers: { Accept: 'text/csv' } })
    },

    // Sprints: `sprint` and the returned IDs are record keys (utils/recordFolders.ts).
    async sprintList(): Promise<SprintListResponse> {
        const response = await get<SprintListResponse>('/api/sprints/list')
        setRecordFolders(response.folders)
        const named = response.folders?.flatMap(({ folder, missing_sprints }) =>
            (missing_sprints ?? []).map((id) => recordKey(id, folder)),
        )
        return {
            ...response,
            sprints: Array.isArray(response.sprints) ? response.sprints.map(keyed) : response.sprints,
            missing_sprints: named ?? response.missing_sprints,
        }
    },
    /** `folder`: on a hub, the served folder that gets the sprint. */
    async sprintCreate(payload: SprintCreateRequest, folder?: string): Promise<SprintCreateResponse> {
        const response = await post<SprintCreateResponse>(`/api/sprints/create${qs({ folder })}`, payload)
        return { ...response, sprint: keyed(response.sprint) }
    },
    async sprintUpdate(payload: SprintUpdateRequest): Promise<SprintUpdateResponse> {
        const response = await post<SprintUpdateResponse>(...recordPost('/api/sprints/update', payload, 'sprint'))
        return { ...response, sprint: keyed(response.sprint) }
    },
    sprintDelete(payload: SprintDeleteRequest): Promise<SprintDeleteResponse> {
        return post(...recordPost('/api/sprints/delete', payload, 'sprint'))
    },
    sprintAdd(payload: SprintAssignmentRequest): Promise<SprintAssignmentResponse> {
        return post(...recordPost('/api/sprints/add', payload, 'sprint', payload.tasks))
    },
    sprintRemove(payload: SprintAssignmentRequest): Promise<SprintAssignmentResponse> {
        return post(...recordPost('/api/sprints/remove', payload, 'sprint', payload.tasks))
    },
    getBacklogOrder(): Promise<TaskOrderResponse> {
        return get('/api/sprints/backlog/order')
    },
    reorderTasks(payload: TaskOrderRequest): Promise<TaskOrderResponse> {
        return post(...recordPost('/api/sprints/order', payload, 'sprint', [payload.task]))
    },
    async sprintSummary(sprint: number): Promise<SprintSummaryReportResponse> {
        const response = await get<SprintSummaryReportResponse>('/api/sprints/summary', recordParams({ sprint }))
        return { ...response, sprint: { ...response.sprint, id: sprint } }
    },
    async sprintBurndown(sprint: number): Promise<SprintBurndownResponse> {
        const response = await get<SprintBurndownResponse>('/api/sprints/burndown', recordParams({ sprint }))
        return { ...response, sprint: { ...response.sprint, id: sprint } }
    },
    /** One folder's velocity: `folder`, or the server's own. */
    async sprintVelocity(
        params: {
            limit?: number
            include_active?: boolean
            metric?: 'tasks' | 'points' | 'hours'
            folder?: string
        } = {},
    ): Promise<SprintVelocityResponse> {
        const response = await get<SprintVelocityResponse>('/api/sprints/velocity', params)
        if (!params.folder || !Array.isArray(response.entries)) return response
        const entries = response.entries.map((entry) => ({
            ...entry,
            summary: { ...entry.summary, id: recordKey(entry.summary.id, params.folder) },
        }))
        return { ...response, entries }
    },

    // Releases (DEV-393): `release` and the returned IDs are record keys (utils/recordFolders.ts).
    /** With `query`, the counts cover only the tickets it selects. */
    async releaseList(params: { query?: string } = {}): Promise<ReleaseListResponse> {
        const response = await get<ReleaseListResponse>('/api/releases/list', params)
        setRecordFolders(response.folders)
        return {
            ...response,
            releases: Array.isArray(response.releases) ? response.releases.map(keyed) : response.releases,
        }
    },
    async releaseGet(release: ReleaseSelector, tasks: ReleaseTasksQuery = {}): Promise<ReleaseGetResponse> {
        const response = await get<ReleaseGetResponse>('/api/releases/get', recordParams({ release, ...tasks }))
        return { ...response, release: keyed(response.release) }
    },
    releaseBacklog(
        params: { project?: string; limit?: number; offset?: number; ids?: string } = {},
    ): Promise<ReleaseBacklogResponse> {
        return get('/api/releases/backlog', params)
    },
    /** `folder`: on a hub, the served folder that gets the release. */
    async releaseCreate(payload: ReleaseCreateRequest, folder?: string): Promise<ReleaseMutationResponse> {
        const response = await post<ReleaseMutationResponse>(`/api/releases/create${qs({ folder })}`, payload)
        return { ...response, release: keyed(response.release) }
    },
    async releaseUpdate(payload: ReleaseUpdateRequest): Promise<ReleaseMutationResponse> {
        const response = await post<ReleaseMutationResponse>(...recordPost('/api/releases/update', payload, 'release'))
        return { ...response, release: keyed(response.release) }
    },
    async releaseMarkReleased(payload: ReleaseActionRequest): Promise<ReleaseMutationResponse> {
        const response = await post<ReleaseMutationResponse>(...recordPost('/api/releases/release', payload, 'release'))
        return { ...response, release: keyed(response.release) }
    },
    async releaseReopen(payload: { release: ReleaseSelector }): Promise<ReleaseMutationResponse> {
        const response = await post<ReleaseMutationResponse>(...recordPost('/api/releases/reopen', payload, 'release'))
        return { ...response, release: keyed(response.release) }
    },
    releaseDelete(payload: { release: ReleaseSelector }): Promise<ReleaseDeleteResponse> {
        return post(...recordPost('/api/releases/delete', payload, 'release'))
    },
    releaseAdd(payload: ReleaseAssignmentRequest): Promise<ReleaseAssignmentResponse> {
        return post(...recordPost('/api/releases/add', payload, 'release', payload.tasks))
    },
    releaseMove(payload: ReleaseAssignmentRequest): Promise<ReleaseAssignmentResponse> {
        const from = typeof payload.from === 'number' ? recordId(payload.from) : payload.from
        return post(...recordPost('/api/releases/move', { ...payload, from }, 'release', payload.tasks))
    },
    releaseRemove(payload: ReleaseAssignmentRequest): Promise<ReleaseAssignmentResponse> {
        return post(...recordPost('/api/releases/remove', payload, 'release', payload.tasks))
    },
}

export type ApiClient = typeof api
