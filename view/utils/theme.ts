import { ref } from 'vue'
import { storageGet, storageRemove, storageSet } from './storage'
import { contrastRatio, darken, getContrastingColor, normalizeHex, withAlpha } from './color'
import { DEFAULT_THEME, effectivePalette, formatThemeValue, parseThemeValue } from './themes'

/** Light/dark mode choice (kept under its historic name and storage key). */
export type ThemePreference = 'system' | 'light' | 'dark'

const THEME_KEY = 'lotar.theme'
const ACCENT_KEY = 'lotar.accent'
/** The user's colour theme; absent means "use the repository default". */
const THEME_NAME_KEY = 'lotar.themeName'
/**
 * Last repository default seen, so the inline script in index.html can apply
 * the right theme before the app has asked the server (no flash).
 */
const REPOSITORY_THEME_KEY = 'lotar.repositoryTheme'

export const DEFAULT_ACCENT = '#0ea5e9'

const LIGHT_CHROME_COLOR = '#f8fafc'
const DARK_CHROME_COLOR = '#111315'

let currentThemePreference: ThemePreference = 'system'
let prefersDarkQuery: MediaQueryList | null = null
let systemThemeChangeHandler: (() => void) | null = null

export function readThemePreference(): ThemePreference {
    const stored = storageGet(THEME_KEY) as ThemePreference | null
    if (stored === 'light' || stored === 'dark' || stored === 'system') {
        return stored
    }
    return 'system'
}

export function applyThemePreference(theme: ThemePreference) {
    currentThemePreference = theme
    ensureSystemThemeListener()
    applyMode()
}

/** Put the resolved light/dark mode on <html> as `data-mode`. */
function applyMode() {
    if (typeof document === 'undefined') return
    const root = document.documentElement
    root.dataset.mode = getEffectiveTheme()
    updateChromeThemeColor()
}

// Theme values are `skin` or `skin:palette` (see utils/themes.ts); stored
// values are normalised, so legacy ids keep working.
function normalise(value: unknown): string | null {
    const choice = parseThemeValue(value, true)
    return choice ? formatThemeValue(choice) : null
}

// Reactive, so views showing the configured theme (e.g. the Preferences
// select's "Configured" tag) update when the configuration changes.
const repositoryTheme = ref<string | null>(normalise(storageGet(REPOSITORY_THEME_KEY)))
// An unsaved value being edited in Config → Appearance (undefined = none);
// previewed live for everyone who follows the configured theme.
let configuredPreview: string | null | undefined = undefined

/** The user's own theme choice, or null to follow the configured default. */
export function readThemeNamePreference(): string | null {
    return normalise(storageGet(THEME_NAME_KEY))
}

export function storeThemeNamePreference(theme: string | null) {
    const value = normalise(theme)
    if (value) storageSet(THEME_NAME_KEY, value)
    else storageRemove(THEME_NAME_KEY)
}

/** The configured default (`ui.theme`), as last reported by the server. */
export function getRepositoryTheme(): string {
    return repositoryTheme.value ?? DEFAULT_THEME
}

/** Record the configured default and re-apply when the user follows it. */
export function setRepositoryTheme(theme: string | null | undefined) {
    repositoryTheme.value = normalise(theme)
    if (repositoryTheme.value) storageSet(REPOSITORY_THEME_KEY, repositoryTheme.value)
    else storageRemove(REPOSITORY_THEME_KEY)
    applyThemeName(readThemeNamePreference())
}

/**
 * Preview an unsaved configured theme (null = not set, i.e. the built-in
 * default; undefined ends the preview). Applies only to people following the
 * configuration: a personal choice other than the saved configured theme
 * stays as it is.
 */
export function previewConfiguredTheme(theme: string | null | undefined) {
    configuredPreview = theme === undefined ? undefined : (normalise(theme) ?? DEFAULT_THEME)
    applyThemeName(readThemeNamePreference())
}

/** Theme in effect: the user's choice, else the configured default. */
export function effectiveThemeName(choice: string | null = readThemeNamePreference()): string {
    // A stored choice equal to the configured theme still follows it.
    if (choice && choice !== getRepositoryTheme()) return choice
    return configuredPreview ?? getRepositoryTheme()
}

/** Apply a theme choice (null = configured default) to <html>. */
export function applyThemeName(choice: string | null) {
    if (typeof document === 'undefined') return
    const parsed = parseThemeValue(effectiveThemeName(choice), true) ?? { theme: DEFAULT_THEME, palette: null }
    const root = document.documentElement
    root.dataset.themeName = parsed.theme
    const palette = effectivePalette(parsed)
    if (palette) root.dataset.themePalette = palette
    else delete root.dataset.themePalette
    updateChromeThemeColor()
}

export function storeThemePreference(theme: ThemePreference) {
    storageSet(THEME_KEY, theme)
}

export function normalizeAccent(value: string): string | null {
    return normalizeHex(value)
}

export function readAccentPreference(): string | null {
    const stored = storageGet(ACCENT_KEY)
    return normalizeHex(stored ?? undefined)
}

/**
 * The accent darkened by up to 20%, for hovered buttons and accent-coloured
 * text: less when button text in `contrast` would drop below WCAG's 4.5:1.
 */
function strongAccent(accent: string, contrast: string): string {
    for (let percent = 20; percent > 0; percent -= 1) {
        const strong = darken(accent, percent / 100)
        if (contrastRatio(strong, contrast) >= 4.5) return strong
    }
    return accent
}

export function applyAccentPreference(accent: string | null) {
    if (typeof document === 'undefined') return
    const root = document.documentElement
    if (!accent) {
        root.style.removeProperty('--color-accent')
        root.style.removeProperty('--color-accent-strong')
        root.style.removeProperty('--color-accent-contrast')
        root.style.removeProperty('--focus-ring')
        return
    }
    const normalized = normalizeHex(accent)
    if (!normalized) return
    const contrast = getContrastingColor(normalized)
    const strong = strongAccent(normalized, contrast)
    root.style.setProperty('--color-accent', normalized)
    root.style.setProperty('--color-accent-strong', strong)
    root.style.setProperty('--color-accent-contrast', contrast)
    root.style.setProperty(
        '--focus-ring',
        `0 0 0 1px ${withAlpha(normalized, 0.35)}, 0 0 0 4px ${withAlpha(normalized, 0.2)}`,
    )
}

export function storeAccentPreference(accent: string | null) {
    if (!accent) {
        storageRemove(ACCENT_KEY)
        return
    }
    const normalized = normalizeHex(accent)
    if (!normalized) return
    storageSet(ACCENT_KEY, normalized)
}

export function initializeThemeFromStorage() {
    ensureSystemThemeListener()
    // The old explicit-mode attribute; `data-mode` replaced it.
    if (typeof document !== 'undefined') delete document.documentElement.dataset.theme
    applyThemeName(readThemeNamePreference())
    const theme = readThemePreference()
    applyThemePreference(theme)
    const accent = readAccentPreference()
    applyAccentPreference(accent)
}

function ensureSystemThemeListener() {
    if (typeof window === 'undefined' || typeof window.matchMedia !== 'function') return
    if (systemThemeChangeHandler) return
    prefersDarkQuery = window.matchMedia('(prefers-color-scheme: dark)')
    const listener = () => {
        if (currentThemePreference === 'system') {
            applyMode()
        }
    }
    prefersDarkQuery.addEventListener('change', listener)
    systemThemeChangeHandler = listener
}

function getSystemTheme(): 'light' | 'dark' {
    if (typeof window === 'undefined' || typeof window.matchMedia !== 'function') return 'light'
    if (!prefersDarkQuery) {
        prefersDarkQuery = window.matchMedia('(prefers-color-scheme: dark)')
    }
    return prefersDarkQuery.matches ? 'dark' : 'light'
}

function getEffectiveTheme(): 'light' | 'dark' {
    if (currentThemePreference === 'system') {
        return getSystemTheme()
    }
    return currentThemePreference
}

function updateChromeThemeColor() {
    if (typeof document === 'undefined') return
    const metaTags = document.querySelectorAll<HTMLMetaElement>('meta[name="theme-color"]')
    if (!metaTags.length) return
    // The browser chrome matches the theme's page background.
    const themed =
        typeof getComputedStyle === 'function'
            ? getComputedStyle(document.documentElement).getPropertyValue('--color-bg').trim()
            : ''
    const color = themed || (getEffectiveTheme() === 'dark' ? DARK_CHROME_COLOR : LIGHT_CHROME_COLOR)
    metaTags.forEach((meta) => {
        meta.setAttribute('content', color)
    })
}

/** The repository's own skin (`ui.theme_file`), linked in index.html. */
export function skinStylesheet(): HTMLLinkElement | null {
    return document.querySelector<HTMLLinkElement>('link[href^="/api/branding/theme.css"]')
}

/** A CSS custom property's current value on the root element; else `fallback`, else the body text colour. */
export function resolveCssVar(name: string, fallback?: string): string {
    if (typeof window === 'undefined') return fallback ?? ''
    const value = getComputedStyle(document.documentElement).getPropertyValue(name).trim()
    if (value) return value
    if (fallback) return fallback
    return getComputedStyle(document.body).color
}
