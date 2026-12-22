import { onMounted, onUnmounted, ref } from 'vue'

export const automaticOrderHint = 'Automatic sorting is on. Switch to Manual order to reorder tasks.'

/** The tooltip that says why a row of an automatically sorted list can't be reordered. */
export function useReorderHint() {
    const reorderHint = ref<{ x: number; y: number; width: number; sprint: number | null } | null>(null)
    function hideReorderHint() {
        reorderHint.value = null
    }
    function showReorderHint(event: DragEvent, sprint: number | null) {
        const bounds = event.currentTarget instanceof Element ? event.currentTarget.getBoundingClientRect() : null
        const x = Number.isFinite(event.clientX) ? event.clientX : (bounds?.left ?? 0)
        const y = Number.isFinite(event.clientY) ? event.clientY : (bounds?.bottom ?? 0)
        const bottom =
            event.currentTarget instanceof Element && event.currentTarget.tagName === 'TR' ? (bounds?.bottom ?? y) : y
        const viewportWidth = document.documentElement.clientWidth || window.innerWidth
        const viewportHeight = document.documentElement.clientHeight || window.innerHeight
        const width = Math.min(300, viewportWidth - 16)
        reorderHint.value = {
            sprint,
            width,
            x: Math.max(8, Math.min(x + 12, viewportWidth - width - 8)),
            y: Math.max(8, Math.min(Math.max(y + 24, bottom + 8), viewportHeight - 100)),
        }
    }
    function onOrderHintKeydown(event: KeyboardEvent) {
        if (event.key === 'Escape') hideReorderHint()
    }

    onMounted(() => {
        window.addEventListener('keydown', onOrderHintKeydown)
    })
    onUnmounted(() => {
        window.removeEventListener('keydown', onOrderHintKeydown)
        hideReorderHint()
    })

    return { reorderHint, showReorderHint, hideReorderHint }
}
