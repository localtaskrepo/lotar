import { computed, shallowRef, type Component } from 'vue'
import type { RouteRecordRaw } from 'vue-router'
import type { ConfigInspectResult, ConfigSource, TaskListFilter, TaskTimelineEntry } from '../api/types'
import type IconGlyph from '../components/IconGlyph.vue'
import type { ConfigFormState, ToggleField, ToggleValue } from '../composables/useConfigForm'
import type { AssigneeProfile } from '../utils/assigneeOptions'
import type { AutomationRecord } from '../utils/automationRules'
import type { ConfigSectionSpec } from '../utils/configSections'

/**
 * What optional features add to the core pages (DEV-1215). `boot.ts` registers
 * a feature's extension when the server reports the feature; core code reads
 * the registered parts here and never imports a feature.
 */

export type IconName = InstanceType<typeof IconGlyph>['$props']['name']

/** Places in core components a feature can fill; `FeatureSlot` renders them. */
export type FeatureSlotName = 'task-badge' | 'task-panel-cost' | 'timeline-head'

export interface FeatureNavTab {
    label: string
    path: string
    /** The tab this one follows. */
    after: string
    /** Sidebar group. */
    group: string
    icon: IconName
    /** The letter that opens the page after `g`. */
    goKey: string
}

export interface FeatureQuickFilter {
    id: string
    /** Command palette entry. */
    label: string
    keywords: string
    /** Button beside the filter bar. */
    chip: { label: string; title: string }
    /** Filter values it sets; a list of values is comma-separated. */
    filters: Record<string, string>
}

export interface FeatureInsightsLens {
    key: string
    label: string
    note: string
    component: Component
    /** The lens this one precedes. */
    before: string
}

/** What the Config page gives a feature's section; it edits `form` in place. */
export interface ConfigSectionProps {
    form: ConfigFormState
    /** The section is the one shown; the others stay mounted. */
    active: boolean
    isGlobal: boolean
    errors: Record<string, string | null>
    globalEffective: ConfigInspectResult['global_effective']
    sourceFor: (field: string) => ConfigSource | undefined
    toggleSelectOptions: (field: ToggleField) => Array<{ value: ToggleValue; label: string }>
    provenanceLabel: (source: ConfigSource | undefined) => string
    provenanceClass: (source: ConfigSource | undefined) => string
}

export interface FeatureConfigSection extends ConfigSectionSpec {
    /** The section this one precedes. */
    before: string
    /** Gets `ConfigSectionProps` and emits `validate` with an error key. */
    component: Component
    /** The section's form fields before a config is loaded. */
    initial: () => Partial<ConfigFormState>
    /** The global value a project's toggle inherits; undefined for another section's field. */
    globalToggle: (
        field: ToggleField,
        global: NonNullable<ConfigInspectResult['global_effective']>,
    ) => boolean | null | undefined
}

export interface FeatureTimelineKind {
    kind: TaskTimelineEntry['kind']
    label: string
    filterLabel: string
    /** The kind this one follows in the filter. */
    after: TaskTimelineEntry['kind']
    author: (entry: TaskTimelineEntry) => string
    /** Stays the same for an entry when the timeline loads again. */
    id: (entry: TaskTimelineEntry) => string
    /** Renders `entry`. */
    component: Component
}

/** A fact about each sprint, beside its dates. */
export interface FeatureSprintMeta {
    id: string
    label: string
    /** Reactive; empty hides it. */
    value: (sprintId: number) => string
    refresh: () => Promise<void>
}

export interface AutomationRecipe {
    id: string
    label: string
    description: string
    rule: () => AutomationRecord
}

export interface FeatureExtension {
    id: string
    routes: RouteRecordRaw[]
    navTabs: FeatureNavTab[]
    quickFilters: FeatureQuickFilter[]
    slots: Partial<Record<FeatureSlotName, Component>>
    insightsLenses: FeatureInsightsLens[]
    configSections: FeatureConfigSection[]
    timelineKinds: FeatureTimelineKind[]
    /** Called in the timeline's setup: `reload` when something the feature adds to the task's timeline changed. */
    followTimeline: (taskId: () => string, reload: () => void) => void
    /** Profiles a task can be assigned to as `@<name>`. */
    assigneeProfiles: (project?: string) => Promise<AssigneeProfile[]>
    /** Events that change which tasks some filters match. */
    taskQueries: { events: readonly string[]; affects: (filter: TaskListFilter) => boolean }
    automation: {
        /** Who else a rule can assign a task to, such as "an agent". */
        assignee: string
        /** The action menu's entry for a rule's `agent:` settings. */
        agentSettingsLabel: string
        /** Suggested values for a rule's agent effort. */
        efforts: string[]
        /** `pickStatus` finds a configured status by name parts. */
        recipes: (pickStatus: (...needles: string[]) => string) => AutomationRecipe[]
    }
    /** What to tell the user about a change the server held back (`deferred` in its answer). */
    describeDeferred: (deferred: unknown) => { title: string; message: string } | null
    sprintMeta: FeatureSprintMeta[]
}

export const features = shallowRef<readonly FeatureExtension[]>([])

export function registerFeature(feature: FeatureExtension) {
    features.value = [...features.value.filter((entry) => entry.id !== feature.id), feature]
}

/** @internal For tests: the state before any feature registered. */
export function resetFeatures() {
    features.value = []
}

/** Adds each item next to its anchor; one whose anchor is missing goes last. */
function insertAt<T, U extends T>(list: readonly T[], items: readonly U[], position: (list: T[], item: U) => number) {
    const merged = [...list]
    for (const item of items) {
        const index = position(merged, item)
        merged.splice(index < 0 ? merged.length : index, 0, item)
    }
    return merged
}

export function insertBefore<T, U extends T>(
    list: readonly T[],
    items: readonly U[],
    isAnchor: (entry: T, item: U) => boolean,
): T[] {
    return insertAt(list, items, (merged, item) => merged.findIndex((entry) => isAnchor(entry, item)))
}

export function insertAfter<T, U extends T>(
    list: readonly T[],
    items: readonly U[],
    isAnchor: (entry: T, item: U) => boolean,
): T[] {
    return insertAt(list, items, (merged, item) => {
        const index = merged.findIndex((entry) => isAnchor(entry, item))
        return index < 0 ? index : index + 1
    })
}

export const featureNavTabs = computed(() => features.value.flatMap((feature) => feature.navTabs))
export const featureQuickFilters = computed(() => features.value.flatMap((feature) => feature.quickFilters))
export const featureConfigSections = computed(() => features.value.flatMap((feature) => feature.configSections))
export const featureInsightsLenses = computed(() => features.value.flatMap((feature) => feature.insightsLenses))
export const featureSprintMeta = computed(() => features.value.flatMap((feature) => feature.sprintMeta))
export const featureTimelineKinds = computed(() => features.value.flatMap((feature) => feature.timelineKinds))

/** The profiles tasks can be assigned to; a feature that fails to load leaves its profiles out. */
export async function loadAssigneeProfiles(project?: string): Promise<AssigneeProfile[]> {
    const loaded = await Promise.allSettled(features.value.map(async (feature) => feature.assigneeProfiles(project)))
    return loaded.flatMap((result) => (result.status === 'fulfilled' ? result.value : []))
}
