import { onBeforeUnmount, onMounted } from 'vue'

/** Asks the browser to confirm leaving the page while `dirty()` is true. */
export function useBeforeUnloadWarning(dirty: () => boolean) {
    function warnBeforeUnload(event: BeforeUnloadEvent) {
        if (!dirty()) return
        event.preventDefault()
    }
    onMounted(() => window.addEventListener('beforeunload', warnBeforeUnload))
    onBeforeUnmount(() => window.removeEventListener('beforeunload', warnBeforeUnload))
}
