import { reactive, readonly } from 'vue'
import { api } from '../api/client'
import type { BrandingResponse } from '../api/types'
import { setRepositoryTheme } from '../utils/theme'
import { useSse } from './useSse'

/** Repository branding (DEV-218), shared by the header, tab and settings. */
export interface BrandingState {
    loaded: boolean
    theme: string | null
    themeSource: 'home' | 'repository' | null
    repositoryTheme: string | null
    /** Path of a usable repository skin (`ui.theme_file`). */
    themeFile: string | null
    name: string | null
    /** The repository's folder name, for the tab title without a name. */
    repository: string | null
    /** The server serves other folders next to `repository` (DEV-1580). */
    hub: boolean
    logo: string | null
    logoDark: string | null
    icon: string | null
    /** The repository's own icon file `icon` shows when ui.icon is unset. */
    detectedIcon: string | null
    problems: string[]
    /** A commit's web page without the hash, from the git remote. */
    commitUrl: string | null
}

export const DEFAULT_APP_NAME = 'LoTaR'

const state = reactive<BrandingState>({
    loaded: false,
    theme: null,
    themeSource: null,
    repositoryTheme: null,
    themeFile: null,
    name: null,
    repository: null,
    hub: false,
    logo: null,
    logoDark: null,
    icon: null,
    detectedIcon: null,
    problems: [],
    commitUrl: null,
})

let watching = false
let inflight: Promise<void> | null = null

/** Apply a server response: theme default, tab title and icon. */
export function applyBranding(response: BrandingResponse) {
    // index.html loaded the skin already; only a later change needs a reload.
    const skinChanged = state.loaded && state.themeFile !== (response.theme_file ?? null)
    state.loaded = true
    state.theme = response.theme ?? null
    state.themeSource = response.theme_source ?? null
    state.repositoryTheme = response.repository_theme ?? null
    state.themeFile = response.theme_file ?? null
    if (skinChanged) reloadSkinStylesheet()
    state.name = response.name?.trim() || null
    state.logo = response.logo ?? null
    state.logoDark = response.logo_dark ?? null
    state.repository = response.repository?.trim() || null
    state.hub = response.hub ?? false
    state.icon = response.icon ?? null
    state.detectedIcon = response.detected_icon ?? null
    state.problems = response.problems ?? []
    state.commitUrl = response.commit_url ?? null
    setRepositoryTheme(state.theme)
    if (typeof document === 'undefined') return
    document.title = tabTitle(state)
    applyIcon(state.icon)
}

/** The tab title: the configured name, else the repository it serves. */
export function tabTitle(branding: Pick<BrandingState, 'name' | 'repository'>): string {
    if (branding.name) return branding.name
    return branding.repository ? `${branding.repository} · ${DEFAULT_APP_NAME}` : DEFAULT_APP_NAME
}

// The built-in icons from index.html, kept to restore them when the
// repository icon is removed.
let builtinIcons: Array<{ link: HTMLLinkElement; href: string; type: string }> | null = null

function applyIcon(url: string | null) {
    const links = Array.from(document.querySelectorAll<HTMLLinkElement>('link[rel~="icon"]'))
    if (!builtinIcons) builtinIcons = links.map((link) => ({ link, href: link.href, type: link.type }))
    for (const { link, href, type } of builtinIcons) {
        link.href = url ?? href
        // The repository icon can be any image type; let the browser sniff it.
        if (url) link.removeAttribute('type')
        else if (type) link.type = type
    }
}

// index.html links the repository skin once; fetch it again when it changes.
function reloadSkinStylesheet() {
    if (typeof document === 'undefined') return
    const link = document.querySelector<HTMLLinkElement>('link[href^="/api/branding/theme.css"]')
    if (link) link.href = `/api/branding/theme.css?v=${Date.now()}`
}

export async function refreshBranding(): Promise<void> {
    if (inflight) return inflight
    inflight = (async () => {
        try {
            applyBranding(await api.branding())
        } catch {
            // Keep the built-in look when branding cannot be loaded.
            state.loaded = true
        } finally {
            inflight = null
        }
    })()
    return inflight
}

/** Load branding once and follow config changes from then on. */
export function useBranding() {
    if (!state.loaded && !inflight) void refreshBranding()
    if (!watching && typeof EventSource !== 'undefined') {
        watching = true
        const sse = useSse(
            '/api/events',
            { kinds: 'config_updated', ready: true },
            { onReconnect: () => void refreshBranding() },
        )
        sse.on('config_updated', () => void refreshBranding())
    }
    return readonly(state)
}
