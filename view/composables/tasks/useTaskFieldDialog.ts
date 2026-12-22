import { computed, nextTick, ref, type Ref } from 'vue'
import { api } from '../../api/client'
import type { TaskDTO } from '../../api/types'
import { showToast } from '../../components/toast'
import { withCustomField } from '../../utils/customFields'
import { errorMessage } from '../../utils/errors'
import { fieldLabels } from '../../utils/text'
import { versionValueError } from '../../utils/versions'
import type { useTaskStore } from '../useTaskStore'

/** The dialog that sets or clears one custom field on several tasks. */
export function useTaskFieldDialog(options: {
    store: ReturnType<typeof useTaskStore>
    declaredCustomFields: Ref<string[]>
    availableCustomFields: Ref<string[]>
    versionFields: Ref<string[]>
    captureScope: () => () => boolean
}) {
    const { store, declaredCustomFields, availableCustomFields, versionFields, captureScope } = options

    // -- Bulk set a custom field (DEV-394) --------------------------------------
    // Only names the server accepts: any name under the wildcard, else the declared ones.
    const bulkFieldNames = computed(() =>
        declaredCustomFields.value.includes('*')
            ? availableCustomFields.value
            : declaredCustomFields.value.filter((name) => name !== '*'),
    )
    const bulkFieldLabels = computed(() => fieldLabels(bulkFieldNames.value))
    const fieldDialogOpen = ref(false)
    const fieldDialogSubmitting = ref(false)
    const fieldDialogIds = ref<string[]>([])
    const fieldDialogName = ref('')
    const fieldDialogValue = ref('')
    const fieldValueInputRef = ref<HTMLInputElement | null>(null)
    const fieldDialogTitle = computed(() => {
        const count = fieldDialogIds.value.length
        return `Set a field on ${count} task${count === 1 ? '' : 's'}`
    })
    const fieldDialogIsVersion = computed(() =>
        versionFields.value.some((name) => name.toLowerCase() === fieldDialogName.value.toLowerCase()),
    )
    const fieldDialogError = computed(() =>
        fieldDialogIsVersion.value ? versionValueError(fieldDialogValue.value) : null,
    )

    function openFieldDialog(ids: string[]) {
        if (fieldDialogSubmitting.value) return
        if (!ids.length) {
            showToast('Select at least one task first')
            return
        }
        fieldDialogIds.value = [...new Set(ids)]
        if (!bulkFieldNames.value.includes(fieldDialogName.value)) fieldDialogName.value = bulkFieldNames.value[0] ?? ''
        fieldDialogValue.value = ''
        fieldDialogOpen.value = true
        void nextTick(() => fieldValueInputRef.value?.focus())
    }

    function closeFieldDialog(force?: boolean | Event) {
        if (fieldDialogSubmitting.value && force !== true) return
        fieldDialogOpen.value = false
        fieldDialogIds.value = []
    }

    // An update's custom_fields replaces the whole map, so each task gets its own
    // map with the one field changed, guarded by its `modified` (DEV-301): a task
    // changed meanwhile is read again once instead of losing that change.
    async function setFieldOn(id: string, name: string, value: string): Promise<TaskDTO | null> {
        for (let attempt = 0; ; attempt += 1) {
            const fresh = await api.getTask(id)
            const next = withCustomField(fresh.custom_fields, name, value)
            if (!next) return null
            try {
                return await api.updateTask(id, { custom_fields: next, expected_modified: fresh.modified })
            } catch (error) {
                if (attempt > 0 || (error as { status?: number } | null)?.status !== 409) throw error
            }
        }
    }

    async function submitFieldDialog() {
        if (fieldDialogSubmitting.value || !fieldDialogOpen.value || !fieldDialogName.value || fieldDialogError.value)
            return
        const isCurrent = captureScope()
        const name = fieldDialogName.value
        const value = fieldDialogValue.value.trim()
        const failures: Array<{ id: string; error: unknown }> = []
        let success = 0
        fieldDialogSubmitting.value = true
        try {
            for (const id of fieldDialogIds.value) {
                try {
                    const updated = await setFieldOn(id, name, value)
                    if (!updated) continue
                    if (isCurrent()) store.upsert(updated)
                    success += 1
                } catch (error) {
                    failures.push({ id, error })
                }
            }
            if (success) {
                const verb = value ? `Set ${name} to ${value} on` : `Cleared ${name} on`
                showToast(`${verb} ${success} task${success === 1 ? '' : 's'}`)
            } else if (!failures.length) {
                showToast('No task needed a change')
            }
            if (failures.length) {
                const first = errorMessage(failures[0]?.error)
                showToast(
                    `Failed to update ${failures.length} task${failures.length === 1 ? '' : 's'}${first ? `: ${first}` : ''}`,
                )
                console.error('Set field errors', failures)
            }
            closeFieldDialog(true)
        } finally {
            fieldDialogSubmitting.value = false
        }
    }

    return {
        bulkFieldNames,
        bulkFieldLabels,
        fieldDialogOpen,
        fieldDialogSubmitting,
        fieldDialogName,
        fieldDialogValue,
        fieldValueInputRef,
        fieldDialogTitle,
        fieldDialogIsVersion,
        fieldDialogError,
        openFieldDialog,
        closeFieldDialog,
        submitFieldDialog,
    }
}
