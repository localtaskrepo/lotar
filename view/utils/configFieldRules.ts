import type {
    AgentInstructionsValue,
    ConfigInspectResult,
    CustomFieldProperties,
    ProjectConfigRaw,
    ResolvedConfigDTO,
    TagProperties,
} from '../api/types'
import type {
    AgentInstructionsMode,
    AliasField,
    BranchAliasEntry,
    ConfigFormState,
    FormTextField,
    ListMode,
    TagColorEntry,
    ToggleField,
    ToggleValue,
} from '../composables/useConfigForm'
import { itemAt } from './lookup'
import { resolveTagColor } from './tagColors'
import { versionFieldNames } from './versions'

/**
 * How each Config page field is loaded, checked and saved (DEV-1511). The
 * sections in `configSections.ts` list their rules; `useConfigForm` loops
 * over them.
 */

/** Property maps as loaded for the edited scope; saving keeps their other properties. */
export interface LoadedProperties {
    tagProperties: Record<string, TagProperties>
    fieldProperties: Record<string, CustomFieldProperties>
}

export interface PopulateContext {
    data: ConfigInspectResult
    effective: ResolvedConfigDTO
    /** The project's own settings; null in global scope. */
    raw: ProjectConfigRaw | null
    /** The project's name from the project list, for a config without one. */
    projectName: string
    loaded: LoadedProperties
}

export interface BuildContext {
    current: ConfigFormState
    base: ConfigFormState
    isGlobal: boolean
    loaded: LoadedProperties
    payload: Record<string, string>
}

export interface CheckContext {
    form: ConfigFormState
    isGlobal: boolean
    baseline: ConfigFormState | null
    statusOptions: string[]
    priorityOptions: string[]
}

type Scope = 'global' | 'project'

/** One setting (or a few that save together): load it into the form and add its change to the payload. */
export interface ConfigFieldRule {
    fields: ReadonlyArray<keyof ConfigFormState>
    /** Saved only in this scope. */
    scope?: Scope
    populate: (form: ConfigFormState, ctx: PopulateContext) => void
    build: (ctx: BuildContext) => void
}

/** The validation behind one error key. */
export interface ConfigCheck {
    /** Save checks it only in this scope; a field edit checks it in any. */
    scope?: Scope
    run: (ctx: CheckContext) => string | null
    /** The key checked again after this one passes. */
    recheck?: string
}

// ---- Rule factories --------------------------------------------------------

export function toToggle(value: boolean): ToggleValue {
    return value ? 'true' : 'false'
}

export function toTriToggle(value: boolean | undefined | null): ToggleValue {
    if (value === undefined || value === null) return 'inherit'
    return value ? 'true' : 'false'
}

export function normalizeCsv(values: string[]): string {
    return values
        .map((v) => v.trim())
        .filter((v) => v.length > 0)
        .join(',')
}

export function arraysEqual(a: string[], b: string[]): boolean {
    if (a.length !== b.length) return false
    return normalizeCsv(a) === normalizeCsv(b)
}

/**
 * A text setting, saved trimmed when it changed. `allowEmpty: 'project'`
 * sends a blank value (clear the override) only in project scope.
 */
export function text(
    field: FormTextField,
    key: string,
    read: (ctx: PopulateContext) => string,
    { allowEmpty = true, scope }: { allowEmpty?: boolean | 'project'; scope?: Scope } = {},
): ConfigFieldRule {
    return {
        fields: [field],
        scope,
        populate: (form, ctx) => {
            ;(form as Record<FormTextField, string>)[field] = read(ctx)
        },
        build: ({ current, base, isGlobal, payload }) => {
            const value = current[field].trim()
            if (value === base[field].trim()) return
            const emptyAllowed = allowEmpty === 'project' ? !isGlobal : allowEmpty
            if (!emptyAllowed && value === '') return
            payload[key] = value
        },
    }
}

type ListField = {
    [K in keyof ConfigFormState]: ConfigFormState[K] extends string[] ? K : never
}[keyof ConfigFormState]

/** A list setting, saved as CSV when it changed. */
export function list(
    field: ListField,
    key: string,
    read: (ctx: PopulateContext) => string[],
    { scope }: { scope?: Scope } = {},
): ConfigFieldRule {
    return {
        fields: [field],
        scope,
        populate: (form, ctx) => {
            form[field] = [...read(ctx)]
        },
        build: ({ current, base, payload }) => {
            if (arraysEqual(current[field], base[field])) return
            payload[key] = normalizeCsv(current[field])
        },
    }
}

/**
 * An on/off setting. Global scope shows the effective value; with `project`
 * a project shows its own value or inherit, else the effective one too.
 */
export function toggle(
    field: ToggleField,
    key: string,
    global: (effective: ResolvedConfigDTO) => boolean,
    project?: (raw: ProjectConfigRaw) => boolean | null | undefined,
    { scope }: { scope?: Scope } = {},
): ConfigFieldRule {
    return {
        fields: [field],
        scope,
        populate: (form, ctx) => {
            form[field] = ctx.raw && project ? toTriToggle(project(ctx.raw)) : toToggle(global(ctx.effective))
        },
        build: ({ current, base, isGlobal, payload }) => {
            const value = current[field]
            if (value === base[field]) return
            if (value === 'inherit') {
                if (!isGlobal) payload[key] = ''
                return
            }
            payload[key] = value
        },
    }
}

function mapToAliasEntries(map: Record<string, string> | null | undefined): BranchAliasEntry[] {
    if (!map) return []
    return Object.entries(map)
        .map(([key, value]) => ({ key, value }))
        .sort((a, b) => a.key.localeCompare(b.key))
}

function normalizedAlias(entries: BranchAliasEntry[]): Record<string, string> {
    const normalized: Record<string, string> = {}
    for (const entry of entries) {
        const key = entry.key.trim()
        const value = entry.value.trim()
        if (!key || !value) continue
        normalized[key.toLowerCase()] = value
    }
    return normalized
}

function aliasEntriesEqual(a: BranchAliasEntry[], b: BranchAliasEntry[]): boolean {
    const left = normalizedAlias(a)
    const right = normalizedAlias(b)
    const leftKeys = Object.keys(left).sort()
    const rightKeys = Object.keys(right).sort()
    if (leftKeys.length !== rightKeys.length) return false
    return leftKeys.every((key, i) => key === rightKeys[i] && left[key] === right[key])
}

/** Branch name aliases; a project uses its own map when it has one. Saved as JSON. */
export function aliases(
    field: AliasField,
    key: string,
    pick: (config: ResolvedConfigDTO | ProjectConfigRaw) => Record<string, string> | null | undefined,
): ConfigFieldRule {
    return {
        fields: [field],
        populate: (form, ctx) => {
            const own = ctx.raw ? pick(ctx.raw) : null
            form[field] = mapToAliasEntries(own || pick(ctx.effective))
        },
        build: ({ current, base, isGlobal, payload }) => {
            if (aliasEntriesEqual(current[field], base[field])) return
            const normalized = normalizedAlias(current[field])
            payload[key] = !Object.keys(normalized).length && !isGlobal ? '' : JSON.stringify(normalized)
        },
    }
}

/**
 * A list a config may restrict (tags, custom fields). `inherit` exists only
 * in project scope; `*` allows any value and `[]` stores an explicit "none"
 * (a blank value would clear the override in project scope instead).
 */
export function restrictedList(
    modeField: 'tagsMode' | 'customFieldsMode',
    field: 'tags' | 'customFields',
    key: 'tags' | 'custom_fields',
): ConfigFieldRule {
    const saved = (mode: ListMode, values: string[]) => {
        switch (mode) {
            case 'inherit':
                return ''
            case 'any':
                return '*'
            case 'none':
                return '[]'
            case 'list':
                return normalizeCsv(values)
        }
    }
    return {
        fields: [modeField, field],
        populate: (form, { raw, effective }) => {
            // Project scope edits overrides only; absent keys inherit.
            const values = raw ? raw[key] : effective[key]
            if (raw && !Array.isArray(values)) {
                form[modeField] = 'inherit'
                form[field] = []
                return
            }
            const all = Array.isArray(values) ? values : []
            const named = all.filter((value) => value !== '*')
            form[modeField] = all.includes('*') ? 'any' : named.length ? 'list' : 'none'
            form[field] = all.includes('*') ? [] : named
        },
        build: ({ current, base, payload }) => {
            const next = saved(current[modeField], current[field])
            if (next !== saved(base[modeField], base[field])) payload[key] = next
        },
    }
}

function normalizeDoneStatesRaw(value: unknown): string[] | null {
    if (!Array.isArray(value)) return null
    return value.map((entry) => String(entry)).filter((entry) => entry.trim().length > 0)
}

/**
 * Done states are tri-state: null (automatic in global scope, inherit in a
 * project) or an explicit list. Clearing an explicit list sends an empty CSV
 * so the server resets it; a project list equal to the global one stays an
 * explicit override.
 */
export const doneStates: ConfigFieldRule = {
    fields: ['issueDoneStates'],
    populate: (form, { raw, data }) => {
        form.issueDoneStates = normalizeDoneStatesRaw(raw ? raw.issue_done_states : data.global_raw.issue_done_states)
    },
    build: ({ current, base, payload }) => {
        const currentDone = current.issueDoneStates ?? null
        const baseDone = base.issueDoneStates ?? null
        const samePresence = (currentDone === null) === (baseDone === null)
        if (!samePresence || !arraysEqual(currentDone ?? [], baseDone ?? [])) {
            payload.issue_done_states = currentDone === null ? '' : normalizeCsv(currentDone)
        }
    },
}

/** Where agent instructions come from: one source at a time, inline text and file path share a setting. */
export const agentInstructions: ConfigFieldRule = {
    fields: ['agentInstructionsMode', 'agentInstructions', 'agentInstructionsFile'],
    populate: (form, { raw, effective }) => {
        const value: AgentInstructionsValue = raw ? raw.agent_instructions : effective.agent_instructions
        const unsetMode: AgentInstructionsMode = raw ? 'inherit' : 'builtin'
        form.agentInstructions = ''
        form.agentInstructionsFile = ''
        if (typeof value === 'string') {
            form.agentInstructionsMode = 'inline'
            form.agentInstructions = value
        } else if (value && typeof value === 'object' && typeof value.file === 'string') {
            form.agentInstructionsMode = 'file'
            form.agentInstructionsFile = value.file
        } else {
            form.agentInstructionsMode = unsetMode
        }
    },
    build: ({ current, base, payload }) => {
        const saved = (state: ConfigFormState): [string, string] => {
            switch (state.agentInstructionsMode) {
                case 'inline':
                    return ['agent_instructions', state.agentInstructions.trim()]
                case 'file':
                    return ['agent_instructions_file', state.agentInstructionsFile.trim()]
                case 'builtin':
                case 'inherit':
                    return ['agent_instructions', '']
            }
        }
        const [key, value] = saved(current)
        const [baseKey, baseValue] = saved(base)
        if (key !== baseKey || value !== baseValue) payload[key] = value
    },
}

function sortedByKey<T>(map: Record<string, T>): Record<string, T> {
    return Object.fromEntries(Object.entries(map).sort(([a], [b]) => a.localeCompare(b)))
}

/** The full `tag_properties` map for the colour rows; other properties of a tag stay (DEV-20). */
function tagPropertiesFromEntries(
    entries: TagColorEntry[],
    loaded: Record<string, TagProperties>,
): Record<string, TagProperties> {
    const next: Record<string, TagProperties> = {}
    for (const [tag, props] of Object.entries(loaded)) {
        const { color: _color, ...rest } = props
        if (Object.keys(rest).length) next[tag] = { ...rest }
    }
    for (const entry of entries) {
        const tag = entry.tag.trim()
        const color = entry.color.trim()
        if (!tag || !color) continue
        next[tag] = { ...next[tag], color }
    }
    return sortedByKey(next)
}

/** Tag colours of this scope: global, or the project's own (the rest are inherited). */
export const tagColors: ConfigFieldRule = {
    fields: ['tagColors'],
    populate: (form, { raw, effective, loaded }) => {
        loaded.tagProperties = { ...(raw ? raw.tag_properties : effective.tag_properties) }
        form.tagColors = Object.entries(loaded.tagProperties)
            .filter(([, props]) => typeof props.color === 'string' && props.color.trim())
            .map(([tag, props]) => ({ tag, color: String(props.color).trim() }))
            .sort((a, b) => a.tag.localeCompare(b.tag))
    },
    build: ({ current, base, loaded, payload }) => {
        const next = JSON.stringify(tagPropertiesFromEntries(current.tagColors, loaded.tagProperties))
        if (next !== JSON.stringify(tagPropertiesFromEntries(base.tagColors, loaded.tagProperties))) {
            payload.tag_properties = next === '{}' ? '' : next
        }
    },
}

/** The full `custom_field_properties` map for the version list; other properties of a field stay (DEV-373). */
function fieldPropertiesFromVersions(
    names: string[],
    loaded: Record<string, CustomFieldProperties>,
): Record<string, CustomFieldProperties> {
    const next: Record<string, CustomFieldProperties> = {}
    for (const [name, props] of Object.entries(loaded)) {
        const { type, ...rest } = props
        const kept = type && type !== 'version' ? { ...rest, type } : rest
        if (Object.keys(kept).length) next[name] = kept
    }
    for (const raw of names) {
        const name = raw.trim()
        if (name) next[name] = { ...next[name], type: 'version' }
    }
    return sortedByKey(next)
}

/** Custom fields of this scope that hold versions (DEV-373). */
export const versionFields: ConfigFieldRule = {
    fields: ['versionFields'],
    populate: (form, { raw, effective, loaded }) => {
        loaded.fieldProperties = { ...(raw ? raw.custom_field_properties : effective.custom_field_properties) }
        form.versionFields = versionFieldNames(loaded.fieldProperties).sort((a, b) => a.localeCompare(b))
    },
    build: ({ current, base, loaded, payload }) => {
        const next = JSON.stringify(fieldPropertiesFromVersions(current.versionFields, loaded.fieldProperties))
        if (next !== JSON.stringify(fieldPropertiesFromVersions(base.versionFields, loaded.fieldProperties))) {
            payload.custom_field_properties = next === '{}' ? '' : next
        }
    },
}

// ---- Validation helpers ----------------------------------------------------

export function findDuplicateValue(values: string[]): string | null {
    const seen = new Set<string>()
    for (const raw of values) {
        if (typeof raw !== 'string') continue
        const trimmed = raw.trim()
        if (!trimmed) continue
        const key = trimmed.toLowerCase()
        if (seen.has(key)) return trimmed
        seen.add(key)
    }
    return null
}

/** The first value longer than `max`, as an error. */
export function tooLongError(values: string[], max: number): string | null {
    const invalid = values.find((value) => value.trim().length > max)
    return invalid ? `"${invalid}" is too long (max ${max} characters).` : null
}

/** Unique values of at most `max` characters. */
export function uniqueListError(raw: string[], max: number): string | null {
    const values = raw.map((value) => value.trim()).filter(Boolean)
    const tooLong = tooLongError(values, max)
    if (tooLong) return tooLong
    const duplicate = findDuplicateValue(values)
    return duplicate ? `"${duplicate}" appears more than once.` : null
}

/** Statuses, types and priorities: required in global scope, empty inherits in a project. */
export function workflowListError(raw: string[], isGlobal: boolean, emptyMessage: string): string | null {
    const values = raw.map((val) => val.trim()).filter((val) => val.length > 0)
    if (!values.length) return isGlobal ? emptyMessage : null
    const duplicate = findDuplicateValue(values)
    if (duplicate) return `"${duplicate}" appears more than once.`
    return tooLongError(values, 50)
}

/** A default that must be one of the configured values (case-insensitive). */
export function choiceError(raw: string, options: string[], missing: string, unknown: string): string | null {
    const value = raw.trim()
    if (!value) return null
    if (!options.length) return missing
    return options.some((opt) => opt.toLowerCase() === value.toLowerCase()) ? null : unknown
}

/** A branding image must be an image path inside the repository. */
export function brandingPathError(raw: string): string | null {
    const value = raw.trim()
    if (!value) return null
    if (value.startsWith('/') || value.startsWith('~') || /^[a-z]:[\\/]/i.test(value)) {
        return 'Use a path relative to the repository, e.g. assets/logo.svg.'
    }
    if (value.split(/[\\/]/).includes('..')) return 'The image must be inside the repository.'
    if (!/\.(svg|png|jpe?g|webp|gif|ico|avif)$/i.test(value)) {
        return 'Use an image file (SVG, PNG, JPEG, WebP, GIF, ICO or AVIF).'
    }
    return null
}

export function restrictedListError(mode: ListMode, values: string[], label: string): string | null {
    if (mode !== 'list') return null
    const trimmed = values.map((value) => value.trim()).filter(Boolean)
    if (!trimmed.length) return `Add at least one ${label}, or choose another option.`
    return tooLongError(trimmed, 50)
}

/** A folder or name a global config needs once set; only a value the user cleared is flagged. */
export function requiredTextError(field: FormTextField, label: string): (ctx: CheckContext) => string | null {
    return ({ form, isGlobal, baseline }) => {
        const value = form[field].trim()
        if (!value) return isGlobal && (baseline?.[field] ?? '').trim() ? `${label} is required.` : null
        return value.length > 512 ? `Keep the ${label.toLowerCase()} under 512 characters.` : null
    }
}

export function wholeNumberError(raw: string, message: string): string | null {
    const value = raw.trim()
    return value && !/^\d+$/.test(value) ? message : null
}

// Mirrors the server grammar (DEV-111): lengths take days/weeks and must be
// positive; overdue grace also takes hours and may be zero. Max ten years.
export function sprintDurationError(raw: string, isLength: boolean): string | null {
    const value = raw.trim().toLowerCase()
    if (!value) return null
    const units = isLength ? '(d|day|days|w|week|weeks)' : '(h|hour|hours|d|day|days|w|week|weeks)'
    const match = value.match(new RegExp(`^(\\d+)\\s*${units}$`))
    if (!match) {
        return isLength
            ? 'Use a whole number of days or weeks, e.g. 14d or 2w.'
            : 'Use a whole number of hours, days or weeks, e.g. 12h, 1d or 2w.'
    }
    const count = Number(match[1])
    const unit = itemAt(match, 2, 'duration unit')[0]
    const hours = count * (unit === 'h' ? 1 : unit === 'd' ? 24 : 168)
    if (isLength && hours === 0) return 'The length must be longer than zero.'
    if (hours > 3650 * 24) return 'Keep it to ten years (3650 days) or less.'
    return null
}

export function aliasEntriesError(entries: BranchAliasEntry[], label: string): string | null {
    const seen = new Set<string>()
    for (const entry of entries) {
        const key = entry.key.trim()
        const value = entry.value.trim()
        if (!key && !value) continue
        if (!key) return `Add an alias token for the ${label}.`
        if (!value) return `Provide a target value for alias "${key}".`
        if (key.length > 50) return `Alias token "${key}" is too long (max 50 characters).`
        if (value.length > 100) return `Alias value "${value}" is too long (max 100 characters).`
        const lowered = key.toLowerCase()
        if (seen.has(lowered)) return `Alias token "${key}" is duplicated.`
        seen.add(lowered)
    }
    return null
}

export function tagColorsError(entries: TagColorEntry[]): string | null {
    const seen = new Set<string>()
    for (const entry of entries) {
        const tag = entry.tag.trim()
        const color = entry.color.trim()
        if (!tag && !color) continue
        if (!tag) return 'Name the tag for each colour.'
        if (tag === '*') return 'Pick a tag name, not *.'
        if (!resolveTagColor(color)) return `"${color}" is not a colour: use #rrggbb or a colour name.`
        const key = tag.toLowerCase()
        if (seen.has(key)) return `"${tag}" has more than one colour.`
        seen.add(key)
    }
    return null
}

export function versionFieldsError(names: string[]): string | null {
    const seen = new Set<string>()
    for (const raw of names) {
        const name = raw.trim()
        if (name === '*') return 'Name a field, not *.'
        const key = name.toLowerCase()
        if (seen.has(key)) return `"${name}" is listed twice.`
        seen.add(key)
    }
    return null
}
