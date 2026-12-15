import { computed, inject, provide, ref, watch, type InjectionKey, type Ref } from 'vue'
import { findCustomValue } from '../utils/customFields'
import { storageGetJson, storageSetJson } from '../utils/storage'
import { displayText, fieldLabel, fieldLabels } from '../utils/text'
import { ALL_PROJECTS_LAYOUT } from './useBoardLayout'

export type BuiltinColKey =
    | 'id'
    | 'project'
    | 'title'
    | 'status'
    | 'priority'
    | 'task_type'
    | 'reporter'
    | 'assignee'
    | 'effort'
    | 'tags'
    | 'sprints'
    | 'releases'
    | 'due_date'
    | 'created'
    | 'modified'
    | 'attachments'
    | 'relationships'

export type ColKey = BuiltinColKey | `custom:${string}`

export type FieldOption = { key: ColKey | (string & {}); label: string }

export const BUILTIN_COLUMNS: BuiltinColKey[] = [
    'id',
    'title',
    'status',
    'priority',
    'task_type',
    'reporter',
    'assignee',
    'effort',
    'tags',
    'sprints',
    'due_date',
    'modified',
    'attachments',
]

const DEFAULT_VISIBLE: BuiltinColKey[] = [
    'id',
    'title',
    'status',
    'priority',
    'reporter',
    'assignee',
    'tags',
    'sprints',
    'due_date',
    'modified',
    'attachments',
]

const BUILTIN_LABELS: Record<BuiltinColKey, string> = {
    id: 'ID',
    project: 'Project',
    title: 'Title',
    status: 'Status',
    priority: 'Priority',
    task_type: 'Type',
    reporter: 'Reporter',
    assignee: 'Assignee',
    effort: 'Effort',
    tags: 'Tags',
    sprints: 'Sprints',
    releases: 'Releases',
    due_date: 'Due',
    created: 'Created',
    modified: 'Updated',
    attachments: 'Attachments',
    relationships: 'Relationships',
}

export interface UseColumnsOptions {
    storagePrefix?: string
    defaultVisible?: (ColKey | (string & {}))[]
    /** Builtin (non-custom) columns offered by this store; defaults to all builtins. */
    builtinColumns?: BuiltinColKey[]
    /** Whether shared custom fields appear as columns; defaults to true. */
    includeCustomFields?: boolean
    /**
     * Builtin columns offered only on a view of all projects (project key ''
     * or `@all`), shown there by default and placed after the ID (DEV-1404).
     */
    allProjectsColumns?: BuiltinColKey[]
}

function isCustomKey(key: string): key is `custom:${string}` {
    return key.startsWith('custom:')
}

function isCustomFieldName(name: string): boolean {
    return !!name && name !== '*'
}

/** The built-in labels for lookups by any column key (custom keys have none). */
const BUILTIN_LABEL_LOOKUP: Partial<Record<string, string>> = BUILTIN_LABELS

const BUILTIN_LABEL_VALUES = Object.values(BUILTIN_LABELS)

/** `labels` maps custom field names to labels that stay distinct (see `fieldLabels`). */
function headerLabelFor(key: string, labels: Map<string, string>): string {
    if (isCustomKey(key)) {
        const name = key.slice('custom:'.length)
        return labels.get(name) ?? fieldLabel(name)
    }
    return BUILTIN_LABEL_LOOKUP[key] ?? key
}

/**
 * Extract enabled custom field values from a task for display.
 * `enabledKeys` may contain bare custom field names or `custom:`-prefixed keys
 * (both storage generations); empty values are skipped.
 */
export function customFieldEntriesFromTask(
    task: { custom_fields?: Record<string, unknown> | null },
    enabledKeys: Iterable<string>,
): { key: string; label: string; value: string }[] {
    const custom = task.custom_fields ?? {}
    const out: { key: string; label: string; value: string }[] = []
    const names = [...enabledKeys]
        .map((enabled) => (isCustomKey(enabled) ? enabled.slice('custom:'.length) : enabled))
        .filter((name) => name && name !== '*')
    const labels = fieldLabels(names)
    for (const name of names) {
        const raw = findCustomValue(custom, name)
        if (raw === undefined || raw === null || raw === '') continue
        out.push({ key: name, label: labels.get(name) ?? fieldLabel(name), value: displayText(raw) })
    }
    return out
}

// The declared custom-field list comes from the (global) project config, so it is
// shared by every column store in the app: whichever page loads the config first
// publishes it for all of them. The version counter lets every live instance
// re-read its stored selections once the field list becomes known.
const sharedCustomFieldKeys = ref<string[]>([])
const customFieldKeysVersion = ref(0)

const COLUMN_STORE_KEY: InjectionKey<ColumnStore> = Symbol('lotar.columnStore')

/** Share a page-level column store with descendant components (e.g. TaskTable). */
export function provideColumnStore(store: ColumnStore) {
    provide(COLUMN_STORE_KEY, store)
}

/** Returns the nearest provided column store, or null when the caller is standalone. */
export function injectColumnStore(): ColumnStore | null {
    return inject(COLUMN_STORE_KEY, null)
}

export interface ColumnStore {
    showColumnMenu: Ref<boolean>
    columns: Ref<ColKey[]>
    columnOrder: Ref<ColKey[]>
    fieldOptions: import('vue').ComputedRef<FieldOption[]>
    visibleColumns: import('vue').ComputedRef<ColKey[]>
    toggleColumn: (col: ColKey | (string & {}), event: Event) => void
    isVisible: (key: ColKey | (string & {})) => boolean
    resetColumns: () => void
    headerLabel: (key: ColKey | (string & {})) => string
    customFieldKey: (col: ColKey | (string & {})) => string | null
    setProjectKey: (key: string) => void
    setCustomFieldKeys: (keys: string[]) => void
}

export function useColumns(options: UseColumnsOptions = {}): ColumnStore {
    const storagePrefix = options.storagePrefix ?? 'lotar.taskTable'
    const defaultVisible: (ColKey | (string & {}))[] = options.defaultVisible ?? DEFAULT_VISIBLE
    const baseBuiltinColumns: BuiltinColKey[] = options.builtinColumns ?? BUILTIN_COLUMNS
    const allProjectsColumns: BuiltinColKey[] = options.allProjectsColumns ?? []
    const includeCustomFields = options.includeCustomFields ?? true
    const customFieldKeys = includeCustomFields ? sharedCustomFieldKeys : ref<string[]>([])

    const showColumnMenu = ref(false)
    const projectKey = ref('')
    const columns = ref<ColKey[]>([])
    const columnOrder = ref<ColKey[]>([])
    let loading = false

    const isAllProjects = computed(() => !projectKey.value || projectKey.value === ALL_PROJECTS_LAYOUT)
    const builtinColumns = computed<BuiltinColKey[]>(() => {
        if (!isAllProjects.value || !allProjectsColumns.length) return baseBuiltinColumns
        const at = baseBuiltinColumns.indexOf('id') + 1
        return [...baseBuiltinColumns.slice(0, at), ...allProjectsColumns, ...baseBuiltinColumns.slice(at)]
    })
    function defaultsFor(): ColKey[] {
        const base = defaultVisible as ColKey[]
        return isAllProjects.value ? [...base, ...allProjectsColumns] : [...base]
    }

    function storageKeyFor(pk: string) {
        return pk ? `${storagePrefix}.columns::${pk}` : `${storagePrefix}.columns`
    }
    function storageKeyForOrder(pk: string) {
        return pk ? `${storagePrefix}.columnOrder::${pk}` : `${storagePrefix}.columnOrder`
    }
    function storageKeyForLegacy(pk: string) {
        return pk ? `${storagePrefix}::${pk}` : storagePrefix
    }

    function allColumnsFor(): ColKey[] {
        const customs = customFieldKeys.value.filter(isCustomFieldName).map((k) => `custom:${k}` as ColKey)
        return [...builtinColumns.value, ...customs]
    }

    function isAllowedKey(key: string): boolean {
        if (!builtinColumns.value.includes(key as BuiltinColKey)) {
            if (!isCustomKey(key)) return false
            return customFieldKeys.value.includes(key.slice('custom:'.length))
        }
        return true
    }

    function normalizeVisible(value: unknown): ColKey[] {
        if (value === null || value === undefined) return defaultsFor()
        let entries: unknown[] = []
        if (Array.isArray(value)) {
            entries = value
        } else if (typeof value === 'object') {
            // Legacy boolean-map format written by useFieldVisibility stored custom
            // fields under their bare names; map them onto the custom: prefix so
            // those selections survive the migration.
            entries = Object.entries(value as Record<string, unknown>)
                .filter(([, v]) => v === true)
                .map(([k]) => {
                    if (isAllowedKey(k)) return k
                    return isCustomFieldName(k) && customFieldKeys.value.includes(k) ? `custom:${k}` : k
                })
        }
        const seen = new Set<ColKey>()
        const out: ColKey[] = []
        for (const item of entries) {
            if (typeof item !== 'string') continue
            if (!isAllowedKey(item)) continue
            if (seen.has(item as ColKey)) continue
            seen.add(item as ColKey)
            out.push(item as ColKey)
        }
        // A deliberately empty selection (everything hidden) is valid and preserved.
        return out
    }

    function normalizeColumnOrder(value: unknown): ColKey[] {
        const allowed = allColumnsFor()
        const out: ColKey[] = []
        if (Array.isArray(value)) {
            for (const item of value) {
                if (typeof item !== 'string') continue
                if (!isAllowedKey(item)) continue
                if (!out.includes(item as ColKey)) out.push(item as ColKey)
            }
        }
        for (const col of allowed) {
            if (!out.includes(col)) out.push(col)
        }
        return out.length ? out : allowed
    }

    function loadForProject(pk: string) {
        loading = true
        try {
            let stored = storageGetJson(storageKeyFor(pk))
            if (stored === null) {
                // Migrate the legacy boolean-map format written by earlier versions.
                stored = storageGetJson(storageKeyForLegacy(pk))
            }
            const storedOrder = storageGetJson(storageKeyForOrder(pk))
            const visible = normalizeVisible(stored)
            // A column added after the selection was saved is not in its saved
            // order yet: it starts with its default visibility (DEV-1404).
            if (stored !== null && Array.isArray(storedOrder)) {
                for (const key of defaultsFor()) {
                    if (isAllowedKey(key) && !storedOrder.includes(key) && !visible.includes(key)) visible.push(key)
                }
            }
            columns.value = visible
            columnOrder.value = normalizeColumnOrder(storedOrder)
        } finally {
            loading = false
        }
    }

    function writeForProject() {
        if (loading) return
        storageSetJson(storageKeyFor(projectKey.value), columns.value)
        storageSetJson(storageKeyForOrder(projectKey.value), columnOrder.value)
    }

    watch(projectKey, (pk) => loadForProject(pk), { flush: 'sync' })
    // Sync flush matters: the loading guard must still be active when the watcher
    // reacts to assignments made inside loadForProject, otherwise a deferred
    // callback would persist the normalized-before-config state and erase saved
    // custom-field selections.
    watch([columns, columnOrder], writeForProject, { deep: true, flush: 'sync' })
    watch(customFieldKeysVersion, () => loadForProject(projectKey.value), { flush: 'sync' })

    loadForProject(projectKey.value)

    const columnsSet = computed(() => new Set(columns.value))
    const visibleColumns = computed(() => columnOrder.value.filter((c) => columnsSet.value.has(c)))
    const customLabels = computed(() => fieldLabels(customFieldKeys.value, BUILTIN_LABEL_VALUES))
    const fieldOptions = computed<FieldOption[]>(() =>
        allColumnsFor().map((col) => ({ key: col, label: headerLabelFor(col, customLabels.value) })),
    )

    function toggleColumn(col: ColKey | (string & {}), event: Event) {
        const checked = Boolean((event.target as HTMLInputElement | null)?.checked)
        const next = new Set(columns.value)
        if (checked) next.add(col as ColKey)
        else next.delete(col as ColKey)
        columns.value = Array.from(next)
    }

    function isVisible(key: ColKey | (string & {})): boolean {
        return columnsSet.value.has(key as ColKey)
    }

    function resetColumns() {
        columns.value = defaultsFor()
        columnOrder.value = [...allColumnsFor()]
    }

    function headerLabel(key: ColKey | (string & {})): string {
        return headerLabelFor(key, customLabels.value)
    }

    function customFieldKey(col: ColKey | (string & {})): string | null {
        return isCustomKey(col) ? col.slice('custom:'.length) : null
    }

    function setProjectKey(key: string) {
        if (projectKey.value !== key) {
            projectKey.value = key
        }
    }

    function setCustomFieldKeys(keys: string[]) {
        const next = [...new Set(keys.map((k) => k.trim()).filter(isCustomFieldName))]
        const same =
            next.length === customFieldKeys.value.length && next.every((k, i) => k === customFieldKeys.value[i])
        if (same) return
        customFieldKeys.value = next
        // Stored selections may have been normalized while the custom field list
        // was still unknown; every live store re-reads its raw state now.
        customFieldKeysVersion.value += 1
    }

    return {
        showColumnMenu,
        columns,
        columnOrder,
        fieldOptions,
        visibleColumns,
        toggleColumn,
        isVisible,
        resetColumns,
        headerLabel,
        customFieldKey,
        setProjectKey,
        setCustomFieldKeys,
    }
}
