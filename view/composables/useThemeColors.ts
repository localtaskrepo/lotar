import { onScopeDispose, shallowRef, triggerRef } from 'vue'
import { resolveCssVar, skinStylesheet } from '../utils/theme'

/** What utils/theme.ts changes on <html>: mode, colour theme, palette, and the accent (inline style). */
const THEME_ATTRIBUTES = ['data-mode', 'data-theme-name', 'data-theme-palette', 'style']

/**
 * The theme's colours for drawing on a canvas, where CSS variables don't work.
 * The returned function reads a variable as `resolveCssVar` does; a computed or
 * watcher that calls it runs again when the page's theme changes.
 */
export function useThemeColors(): (name: string) => string {
    const read = shallowRef(resolveCssVar)
    const changed = () => triggerRef(read)

    const observer = new MutationObserver(changed)
    observer.observe(document.documentElement, { attributes: true, attributeFilter: THEME_ATTRIBUTES })
    // A changed repository skin brings its colours when its stylesheet has loaded.
    const skin = skinStylesheet()
    skin?.addEventListener('load', changed)
    onScopeDispose(() => {
        observer.disconnect()
        skin?.removeEventListener('load', changed)
    })

    return (name) => read.value(name)
}
