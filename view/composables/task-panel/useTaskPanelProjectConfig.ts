import { computed, watch, type Ref } from 'vue'
import { api } from '../../api/client'
import type { ConfigInspectResult } from '../../api/types'
import { projectPrefixOfTaskId } from '../../utils/text'
import { createResource } from '../useResource'

/**
 * The settings of the shown ticket's project, or null while they load, after a
 * failed load and without a ticket: never another project's (DEV-2107). Tickets
 * of one project share a successful load until the panel closes; after a failed
 * one the next ticket asks again.
 */
export function useTaskPanelProjectConfig(options: { isOpen: () => boolean; panelTaskId: Ref<string> }) {
    const { isOpen, panelTaskId } = options
    const resource = createResource<ConfigInspectResult, [string]>((prefix) => api.inspectConfig(prefix))
    const project = computed(() => projectPrefixOfTaskId(panelTaskId.value))

    watch(
        [isOpen, panelTaskId],
        ([open]) => {
            if (!open) {
                resource.reset()
                return
            }
            // The id is empty while the next ticket loads; that ticket may be of the same project.
            const prefix = project.value
            if (!prefix) return
            if (resource.lastArgs.value?.[0] === prefix && !resource.error.value) return
            resource.reset()
            void resource.refresh(prefix)
        },
        { immediate: true },
    )

    return computed<ConfigInspectResult | null>(() =>
        project.value && resource.lastArgs.value?.[0] === project.value ? (resource.data.value ?? null) : null,
    )
}
