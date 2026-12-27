import { navTabs } from '../composables/useNavTabs'
import { storageGet, storageGetFlag, storageSet, storageSetFlag } from './storage'

export type StartupDestination = 'tasks' | 'sprints' | 'boards' | 'calendar' | 'insights' | 'config' | 'remember'
export type FixedStartupDestination = Exclude<StartupDestination, 'remember'>

const STARTUP_DESTINATION_KEY = 'lotar.preferences.startupDestination'
const LAST_VISITED_SECTION_KEY = 'lotar.preferences.lastVisitedSection'

const TASK_PANEL_SHOW_ATTACHMENTS_KEY = 'lotar.preferences.taskPanel.showAttachments'
const TASK_PANEL_SHOW_LINKS_IN_ATTACHMENTS_KEY = 'lotar.preferences.taskPanel.showLinksInAttachments'
const TASK_PANEL_AUTO_DETECT_LINKS_KEY = 'lotar.preferences.taskPanel.autoDetectLinks'
/** Which view the task panel opens in, for existing and for new tasks (DEV-239). */
export const TASK_VIEW_EXISTING_KEY = 'lotar.preferences.taskPanel.viewExisting'
export const TASK_VIEW_NEW_KEY = 'lotar.preferences.taskPanel.viewNew'

/** The side panel on the right, or the large centered view. */
export type TaskViewMode = 'panel' | 'large'
export const TASK_VIEW_OPTIONS: Array<{ value: TaskViewMode; label: string }> = [
    { value: 'panel', label: 'Side panel' },
    { value: 'large', label: 'Large view' },
]

const SHARE_FILTERS_KEY = 'lotar.preferences.filters.shareAcrossPages'
export const SINGLE_KEY_SHORTCUTS_KEY = 'lotar.preferences.shortcuts.singleKey'
/** Whether the header shows the command palette button (DEV-219). */
export const PALETTE_BUTTON_KEY = 'lotar.preferences.header.paletteButton'
/** Whether tags without a configured colour get an automatic one (DEV-229). */
export const AUTO_TAG_COLORS_KEY = 'lotar.preferences.tags.autoColors'
/** Saved search and filters used by every page when sharing is on (DEV-142). */
export const SHARED_FILTER_STORAGE_KEY = 'lotar.shared.filter'

/** How Boards and Tasks lay out on narrow screens (DEV-419). */
export const NARROW_LAYOUT_KEY = 'lotar.preferences.layout.narrow'
/** Compact: one board column at a time and task rows; Classic: the wide desktop layout, scrolled sideways. */
export type NarrowLayout = 'compact' | 'classic'
export const NARROW_LAYOUT_OPTIONS: Array<{ value: NarrowLayout; label: string }> = [
    { value: 'compact', label: 'Compact' },
    { value: 'classic', label: 'Classic (wide, scroll sideways)' },
]

/** Where the main navigation sits on wide screens (DEV-1319); phones always use the top bar. */
export const NAV_LAYOUT_KEY = 'lotar.preferences.layout.navigation'
export type NavLayout = 'sidebar' | 'topbar'
export const NAV_LAYOUT_OPTIONS: Array<{ value: NavLayout; label: string }> = [
    { value: 'sidebar', label: 'Sidebar' },
    { value: 'topbar', label: 'Top bar' },
]
/** Whether the wide-screen sidebar is folded into an icon strip (DEV-1319). */
export const SIDEBAR_COLLAPSED_KEY = 'lotar.preferences.layout.sidebarCollapsed'

const TASKS_PAGE_SIZE_KEY = 'lotar.preferences.tasks.pageSize'
export const DEFAULT_TASKS_PAGE_SIZE = 50
const TASKS_PAGE_SIZE_CHOICES = new Set([25, 50, 100, 200])

const PREFERENCES_EVENT = 'lotar:preferences-changed'

function emitPreferencesChanged(key: string) {
    if (typeof window === 'undefined') return
    try {
        window.dispatchEvent(new CustomEvent(PREFERENCES_EVENT, { detail: { key } }))
    } catch {
        // ignore event failures
    }
}

export function onPreferencesChanged(handler: (key: string) => void): () => void {
    if (typeof window === 'undefined') return () => {}
    const listener = (event: Event) => {
        const detail = (event as CustomEvent<{ key?: unknown } | null>).detail
        const key = typeof detail?.key === 'string' ? detail.key : ''
        handler(key)
    }
    window.addEventListener(PREFERENCES_EVENT, listener)
    return () => window.removeEventListener(PREFERENCES_EVENT, listener)
}

const DEFAULT_FIXED_DESTINATION: FixedStartupDestination = 'tasks'
export const DEFAULT_STARTUP_DESTINATION: StartupDestination = DEFAULT_FIXED_DESTINATION

const DESTINATION_PATHS: Record<FixedStartupDestination, string> = {
    tasks: '/',
    sprints: '/sprints',
    boards: '/boards',
    calendar: '/calendar',
    insights: '/insights',
    config: '/config',
}

const VALID_DESTINATIONS: StartupDestination[] = [
    'tasks',
    'sprints',
    'boards',
    'calendar',
    'insights',
    'config',
    'remember',
]

export const STARTUP_DESTINATION_OPTIONS: Array<{ value: StartupDestination; label: string }> = [
    { value: 'tasks', label: 'Tasks list' },
    { value: 'sprints', label: 'Sprints overview' },
    { value: 'boards', label: 'Boards view' },
    { value: 'calendar', label: 'Calendar' },
    { value: 'insights', label: 'Insights' },
    { value: 'config', label: 'Config dashboard' },
    { value: 'remember', label: 'Remember where I left off' },
]

export function readStartupDestination(): StartupDestination {
    const stored = storageGet(STARTUP_DESTINATION_KEY) as StartupDestination | null
    if (stored && VALID_DESTINATIONS.includes(stored)) {
        return stored
    }
    return DEFAULT_STARTUP_DESTINATION
}

export function storeStartupDestination(destination: StartupDestination) {
    storageSet(STARTUP_DESTINATION_KEY, destination)
}

export function readLastVisitedStartupRoute(): string | null {
    const stored = storageGet(LAST_VISITED_SECTION_KEY)
    if (stored && isStartupRoutePath(stored)) {
        return stored
    }
    return null
}

export function storeLastVisitedStartupRoute(path: string) {
    if (!isStartupRoutePath(path)) return
    storageSet(LAST_VISITED_SECTION_KEY, path)
}

function readBooleanPreference(key: string, defaultValue: boolean): boolean {
    return storageGetFlag(key, defaultValue)
}

function storeBooleanPreference(key: string, value: boolean) {
    storageSetFlag(key, value)
    emitPreferencesChanged(key)
}

/** Whether Tasks, Boards, Calendar, Sprints, Insights and Dependencies share one search and filter. */
export function readShareFiltersPreference(): boolean {
    return readBooleanPreference(SHARE_FILTERS_KEY, false)
}

export function storeShareFiltersPreference(value: boolean) {
    storeBooleanPreference(SHARE_FILTERS_KEY, value)
}

/** Single-key shortcuts (`c`, `?`, `g` + letter); Ctrl/Cmd+K always works (DEV-158). */
export function readSingleKeyShortcutsPreference(): boolean {
    return readBooleanPreference(SINGLE_KEY_SHORTCUTS_KEY, true)
}

export function storeSingleKeyShortcutsPreference(value: boolean) {
    storeBooleanPreference(SINGLE_KEY_SHORTCUTS_KEY, value)
}

export function readPaletteButtonPreference(): boolean {
    return readBooleanPreference(PALETTE_BUTTON_KEY, true)
}

export function storePaletteButtonPreference(value: boolean) {
    storeBooleanPreference(PALETTE_BUTTON_KEY, value)
}

export function readAutoTagColorsPreference(): boolean {
    return readBooleanPreference(AUTO_TAG_COLORS_KEY, true)
}

export function storeAutoTagColorsPreference(value: boolean) {
    storeBooleanPreference(AUTO_TAG_COLORS_KEY, value)
}

/** Where a page's FilterBar saves its search and filters: its own key, or the shared one. */
export function filterStorageKey(pageKey: string): string {
    return readShareFiltersPreference() ? SHARED_FILTER_STORAGE_KEY : pageKey
}

export function readTasksPageSizePreference(): number {
    const raw = storageGet(TASKS_PAGE_SIZE_KEY)
    if (raw === null) return DEFAULT_TASKS_PAGE_SIZE
    const parsed = Number.parseInt(raw, 10)
    if (!Number.isFinite(parsed)) return DEFAULT_TASKS_PAGE_SIZE
    if (TASKS_PAGE_SIZE_CHOICES.has(parsed)) return parsed
    return DEFAULT_TASKS_PAGE_SIZE
}

export function storeTasksPageSizePreference(value: number) {
    const normalized = TASKS_PAGE_SIZE_CHOICES.has(value) ? value : DEFAULT_TASKS_PAGE_SIZE
    storageSet(TASKS_PAGE_SIZE_KEY, String(normalized))
    emitPreferencesChanged(TASKS_PAGE_SIZE_KEY)
}

export function readTaskPanelShowAttachmentsPreference(): boolean {
    return readBooleanPreference(TASK_PANEL_SHOW_ATTACHMENTS_KEY, true)
}

export function storeTaskPanelShowAttachmentsPreference(value: boolean) {
    storeBooleanPreference(TASK_PANEL_SHOW_ATTACHMENTS_KEY, value)
}

export function readTaskPanelShowLinksInAttachmentsPreference(): boolean {
    return readBooleanPreference(TASK_PANEL_SHOW_LINKS_IN_ATTACHMENTS_KEY, true)
}

export function storeTaskPanelShowLinksInAttachmentsPreference(value: boolean) {
    storeBooleanPreference(TASK_PANEL_SHOW_LINKS_IN_ATTACHMENTS_KEY, value)
}

export function readTaskPanelAutoDetectLinksPreference(): boolean {
    return readBooleanPreference(TASK_PANEL_AUTO_DETECT_LINKS_KEY, true)
}

export function storeTaskPanelAutoDetectLinksPreference(value: boolean) {
    storeBooleanPreference(TASK_PANEL_AUTO_DETECT_LINKS_KEY, value)
}

export function readNarrowLayoutPreference(): NarrowLayout {
    return storageGet(NARROW_LAYOUT_KEY) === 'classic' ? 'classic' : 'compact'
}

export function storeNarrowLayoutPreference(value: NarrowLayout) {
    storageSet(NARROW_LAYOUT_KEY, value === 'classic' ? 'classic' : 'compact')
    emitPreferencesChanged(NARROW_LAYOUT_KEY)
}

export function readNavLayoutPreference(): NavLayout {
    return storageGet(NAV_LAYOUT_KEY) === 'topbar' ? 'topbar' : 'sidebar'
}

export function storeNavLayoutPreference(value: NavLayout) {
    storageSet(NAV_LAYOUT_KEY, value === 'topbar' ? 'topbar' : 'sidebar')
    emitPreferencesChanged(NAV_LAYOUT_KEY)
}

export function readSidebarCollapsedPreference(): boolean {
    return readBooleanPreference(SIDEBAR_COLLAPSED_KEY, false)
}

export function storeSidebarCollapsedPreference(value: boolean) {
    storeBooleanPreference(SIDEBAR_COLLAPSED_KEY, value)
}

/** The view a task opens in: `existing` for saved tasks, `new` for the create form. */
export function readTaskViewPreference(kind: 'existing' | 'new'): TaskViewMode {
    const raw = storageGet(kind === 'new' ? TASK_VIEW_NEW_KEY : TASK_VIEW_EXISTING_KEY)
    return raw === 'large' ? 'large' : 'panel'
}

export function storeTaskViewPreference(kind: 'existing' | 'new', value: TaskViewMode) {
    const key = kind === 'new' ? TASK_VIEW_NEW_KEY : TASK_VIEW_EXISTING_KEY
    storageSet(key, value === 'large' ? 'large' : 'panel')
    emitPreferencesChanged(key)
}

export function resolveStartupPath(destination: StartupDestination, lastVisited: string | null): string {
    if (destination === 'remember') {
        if (lastVisited && isStartupRoutePath(lastVisited)) {
            return lastVisited
        }
        return DESTINATION_PATHS[DEFAULT_FIXED_DESTINATION]
    }
    return DESTINATION_PATHS[destination]
}

export function getStartupRedirectPath(currentPath: string): string | null {
    if (typeof window === 'undefined') return null
    const preference = readStartupDestination()
    const lastVisited = readLastVisitedStartupRoute()
    const target = resolveStartupPath(preference, lastVisited)
    if (target === currentPath) return null
    return target
}

/** A main navigation page that exists now, also one a feature adds: what Remember stores and reopens. */
export function isStartupRoutePath(path: string | null | undefined): path is string {
    return navTabs.value.some((tab) => tab.path === path)
}
