import { hasInjectionContext, inject, reactive, readonly, shallowRef } from 'vue'
import { routerKey } from 'vue-router'
import type { TaskDTO } from '../api/types'

type TaskPanelCallback = (task: TaskDTO) => void

type CloseCallback = () => void

interface TaskPanelCallbacks {
    onClose?: CloseCallback | null
    onCreated?: TaskPanelCallback | null
    onUpdated?: TaskPanelCallback | null
}

interface OpenTaskPanelOptions extends TaskPanelCallbacks {
    taskId: string
    initialProject?: string | null
    initialStatus?: string | null
    initialDueDate?: string | null
    /** DEV-104: concrete sprint id prefilled into a create-mode draft. */
    initialSprint?: number | null
    focusSection?: TaskPanelFocusSection | null
}

export type TaskPanelFocusSection = 'tags'

interface TaskPanelState {
    open: boolean
    taskId: string | null
    initialProject: string | null
    initialStatus: string | null
    initialDueDate: string | null
    initialSprint: number | null
    focusSection: TaskPanelFocusSection | null
    callbacks: TaskPanelCallbacks | null
}

const state = reactive<TaskPanelState>({
    open: false,
    taskId: null,
    initialProject: null,
    initialStatus: null,
    initialDueDate: null,
    initialSprint: null,
    focusSection: null,
    callbacks: null,
})

function openTaskPanel(options: OpenTaskPanelOptions) {
    state.taskId = options.taskId
    state.initialProject = options.initialProject ?? null
    state.initialStatus = options.initialStatus ?? null
    state.initialDueDate = options.initialDueDate ?? null
    state.initialSprint = options.initialSprint ?? null
    state.focusSection = options.focusSection ?? null
    state.callbacks = {
        onClose: options.onClose ?? null,
        onCreated: options.onCreated ?? null,
        onUpdated: options.onUpdated ?? null,
    }
    state.open = true
}

function closeTaskPanel() {
    if (!state.open) {
        return
    }
    state.open = false
    const { onClose } = state.callbacks ?? {}
    state.taskId = null
    state.initialProject = null
    state.initialStatus = null
    state.initialDueDate = null
    state.initialSprint = null
    state.focusSection = null
    state.callbacks = null
    if (onClose) {
        try {
            onClose()
        } catch (err) {
            console.warn('Task panel onClose callback failed', err)
        }
    }
}

/**
 * Commands the open task panel offers to the command palette (DEV-198). They
 * run through the panel's own save path, so its form, toasts and refresh
 * behave as if the change was made in the panel.
 */
export interface TaskPanelCommands {
    taskId: string
    title: string
    status: string
    priority: string
    statuses: string[]
    priorities: string[]
    /** DEV-997: false for a ticket the server serves read-only; edit commands are hidden. */
    editable: boolean
    setStatus: (status: string) => Promise<void>
    setPriority: (priority: string) => Promise<void>
    assignToMe: () => Promise<void>
    /** DEV-239: whether the panel shows the large view, and switching it. */
    isLargeView: () => boolean
    toggleView: () => void
    /** DEV-183: open the move dialog for this task. */
    moveTask: () => void
}

const panelCommands = shallowRef<TaskPanelCommands | null>(null)

/** Registered by the task panel while it shows an existing, editable task. */
export function setTaskPanelCommands(commands: TaskPanelCommands | null) {
    panelCommands.value = commands
}

function notifyCreated(task: TaskDTO) {
    try {
        state.callbacks?.onCreated?.(task)
    } catch (err) {
        console.warn('Task panel onCreated callback failed', err)
    }
}

function notifyUpdated(task: TaskDTO) {
    try {
        state.callbacks?.onUpdated?.(task)
    } catch (err) {
        console.warn('Task panel onUpdated callback failed', err)
    }
}

export function useTaskPanelController() {
    const router = hasInjectionContext() ? inject(routerKey, null) : null
    async function navigateTask(taskId: string) {
        if (!router) return
        const route = router.currentRoute.value
        if (route.path === '/dependencies') {
            await router.push({
                path: route.path,
                query: { ...route.query, root: taskId, q: taskId, taskPanel: taskId },
                hash: route.hash,
            })
            return
        }
        if (route.path.startsWith('/task/')) {
            await router.push(`/task/${encodeURIComponent(taskId)}`)
            return
        }
        if (state.open && state.taskId && state.taskId !== 'new' && !route.query.taskPanel) {
            await router.replace({
                path: route.path,
                query: { ...route.query, taskPanel: state.taskId },
                hash: route.hash,
            })
        }
        await router.push({
            path: route.path,
            query: { ...router.currentRoute.value.query, taskPanel: taskId },
            hash: route.hash,
        })
    }
    return {
        state: readonly(state),
        panelCommands,
        openTaskPanel,
        navigateTask,
        setNavigatedTask: (taskId: string) => {
            state.taskId = taskId
            state.open = true
        },
        closeTaskPanel,
        notifyCreated,
        notifyUpdated,
    }
}
