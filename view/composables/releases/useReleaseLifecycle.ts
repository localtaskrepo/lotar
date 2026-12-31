import { ref } from 'vue'
import { api } from '../../api/client'
import type { ReleaseListItem } from '../../api/types'
import { showToast } from '../../components/toast'
import { errorMessage } from '../../utils/errors'

/** Marks a release released, or reopens it; one at a time. */
export function useReleaseLifecycle(refresh: () => Promise<void>) {
    const lifecycleBusy = ref<number | null>(null)

    async function change(release: ReleaseListItem, run: () => Promise<unknown>, done: string, failed: string) {
        if (lifecycleBusy.value !== null) return
        lifecycleBusy.value = release.id
        try {
            await run()
            showToast(`${done} ${release.display_name}`)
            await refresh()
        } catch (error: unknown) {
            showToast(errorMessage(error) || failed)
        } finally {
            lifecycleBusy.value = null
        }
    }

    const markReleased = (release: ReleaseListItem) =>
        change(
            release,
            () => api.releaseMarkReleased({ release: release.id }),
            'Released',
            'Failed to mark the release released',
        )

    const reopen = (release: ReleaseListItem) =>
        change(release, () => api.releaseReopen({ release: release.id }), 'Reopened', 'Failed to reopen the release')

    return { lifecycleBusy, markReleased, reopen }
}
