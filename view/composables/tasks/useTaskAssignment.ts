import { computed, nextTick, ref, type Ref } from 'vue'
import { api } from '../../api/client'
import type AssigneePicker from '../../components/AssigneePicker.vue'
import { showToast } from '../../components/toast'
import { loadAssigneeProfiles } from '../../features/registry'
import type { AssigneeProfile } from '../../utils/assigneeOptions'
import { storageGet, storageSet } from '../../utils/storage'
import type { useTaskStore } from '../useTaskStore'

/** Assigning tasks to a person or agent (with its dialog), and clearing the assignee. */
export function useTaskAssignment(options: {
    store: ReturnType<typeof useTaskStore>
    members: Ref<string[]>
    configScope: Ref<string>
    /** Call before a request: tells afterwards whether the list still shows the same filter. */
    captureScope: () => () => boolean
}) {
    const { store, members, configScope, captureScope } = options

    const ASSIGNEE_STORAGE_KEY = 'lotar.tasks.assign.last'
    const lastAssignee = ref('')
    {
        const stored = storageGet(ASSIGNEE_STORAGE_KEY)
        if (stored) lastAssignee.value = stored
    }

    const assignDialogOpen = ref(false)
    const assignDialogSubmitting = ref(false)
    const assignDialogIds = ref<string[]>([])
    const assignDialogMode = ref<'single' | 'bulk'>('bulk')
    const assignInputValue = ref('')
    const assignPickerRef = ref<InstanceType<typeof AssigneePicker> | null>(null)
    const assignProfiles = ref<AssigneeProfile[]>([])
    const assignWhoami = ref('')
    const assignTaskPeople = ref<string[]>([])
    const assignPeople = computed(() =>
        [...new Set([...members.value, ...assignTaskPeople.value])].filter((name) => name && name !== '*'),
    )

    // The picker's people and agents; one that fails to load leaves its group empty.
    async function loadAssignDirectory() {
        const scope = configScope.value || undefined
        const [profiles, identity, values] = await Promise.allSettled([
            loadAssigneeProfiles(scope),
            (async () => api.whoami())(),
            (async () => api.taskValues(scope))(),
        ])
        assignProfiles.value = profiles.status === 'fulfilled' ? profiles.value : []
        assignWhoami.value =
            identity.status === 'fulfilled' && typeof identity.value === 'string' ? identity.value.trim() : ''
        assignTaskPeople.value = values.status === 'fulfilled' ? values.value.people : []
        if (!assignInputValue.value && assignWhoami.value) assignInputValue.value = assignWhoami.value
    }

    const assignDialogCount = computed(() => assignDialogIds.value.length)
    const assignDialogTitle = computed(() =>
        assignDialogMode.value === 'single'
            ? 'Assign task'
            : `Assign ${assignDialogCount.value} task${assignDialogCount.value === 1 ? '' : 's'}`,
    )

    function openAssignDialog(ids: string[], mode: 'single' | 'bulk') {
        if (assignDialogSubmitting.value) return
        const unique = Array.from(new Set(ids))
        if (!unique.length) {
            showToast('Select at least one task first')
            return
        }
        assignDialogIds.value = unique
        assignDialogMode.value = mode
        assignInputValue.value = lastAssignee.value
        assignDialogOpen.value = true
        void loadAssignDirectory()
        void nextTick(() => {
            assignPickerRef.value?.focus()
        })
    }

    function closeAssignDialog(force?: boolean | Event) {
        const forced = force === true
        if (assignDialogSubmitting.value && !forced) return
        assignDialogOpen.value = false
        assignDialogIds.value = []
    }

    async function applyAssignment(ids: string[], assignee: string) {
        const isCurrent = captureScope()
        const unique = Array.from(new Set(ids))
        const failures: Array<{ id: string; error: unknown }> = []
        let success = 0
        for (const id of unique) {
            // DEV-102: assigning the exact current assignee is a client-side no-op
            // — no request, no upsert. Exact trimmed-string equality only:
            // "@me"/agent aliases are never resolved or strip-@ compared here, so
            // an unresolved identity (e.g. "@me" vs the stored user) defers to the
            // server's durable no-op handling instead of being silenced.
            const current = store._map.value.get(id)
            if (current && (current.assignee ?? '').trim() === assignee.trim()) {
                continue
            }
            try {
                const updated = await api.updateTask(id, { assignee })
                if (isCurrent()) store.upsert(updated)
                success += 1
            } catch (error) {
                failures.push({ id, error })
            }
        }
        return { success, failures }
    }

    async function submitAssignDialog() {
        if (assignDialogSubmitting.value || !assignDialogOpen.value || !assignDialogIds.value.length) return
        const input = (assignInputValue.value || '').trim()
        if (!input) {
            showToast('Choose an assignee')
            return
        }
        assignDialogSubmitting.value = true
        try {
            const { success, failures } = await applyAssignment(assignDialogIds.value, input)
            if (success) {
                const message =
                    assignDialogMode.value === 'single'
                        ? `Task assigned to ${input}`
                        : `Assigned ${success} task${success === 1 ? '' : 's'} to ${input}`
                showToast(message)
            }
            if (failures.length) {
                showToast(`Failed to assign ${failures.length} task${failures.length === 1 ? '' : 's'}`)
                console.error('Assignment errors', failures)
            }
            lastAssignee.value = input
            {
                storageSet(ASSIGNEE_STORAGE_KEY, input)
            }
            closeAssignDialog(true)
        } finally {
            assignDialogSubmitting.value = false
        }
    }

    async function unassignTasks(ids: string[]) {
        const isCurrent = captureScope()
        const unique = Array.from(new Set(ids))
        const failures: Array<{ id: string; error: unknown }> = []
        let success = 0
        for (const id of unique) {
            // DEV-102: unassigning a task with no current assignee is a no-op.
            const current = store._map.value.get(id)
            if (current && !(current.assignee ?? '').trim()) {
                continue
            }
            try {
                const updated = await api.updateTask(id, { assignee: '' })
                if (isCurrent()) store.upsert(updated)
                success += 1
            } catch (error) {
                failures.push({ id, error })
            }
        }
        if (success) {
            showToast(`Unassigned ${success} task${success === 1 ? '' : 's'}`)
        }
        if (failures.length) {
            showToast(`Failed to unassign ${failures.length} task${failures.length === 1 ? '' : 's'}`)
            console.error('Unassign errors', failures)
        }
    }

    return {
        assignDialogOpen,
        assignDialogSubmitting,
        assignInputValue,
        assignPickerRef,
        assignProfiles,
        assignWhoami,
        assignPeople,
        assignDialogTitle,
        openAssignDialog,
        closeAssignDialog,
        submitAssignDialog,
        unassignTasks,
    }
}
