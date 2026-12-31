<template>
  <div class="filter-bar" :class="{ 'filter-bar--panel-open': panelOpen }">
    <div class="row filter-bar__bar">
      <div class="filter-bar__search">
        <div class="filter-bar__search-box">
          <input
            :id="controlId('search')"
            ref="searchInput"
            :value="searchDraft"
            class="input filter-bar__search-input"
            :class="{ 'input--invalid': searchErrors.length > 0 }"
            type="text"
            role="combobox"
            aria-autocomplete="list"
            placeholder="Search or type filters, e.g. status:todo"
            aria-label="Search tasks with filter syntax"
            :aria-expanded="suggestionsOpen && suggestions.length ? 'true' : 'false'"
            :aria-controls="suggestionsOpen && suggestions.length ? controlId('suggestions') : undefined"
            :aria-activedescendant="
              suggestionsOpen && suggestions.length && activeSuggestion < suggestions.length
                ? controlId(`suggestion-${activeSuggestion}`)
                : undefined
            "
            :aria-invalid="searchErrors.length > 0 ? 'true' : 'false'"
            :aria-describedby="
              searchErrors.length
                ? `${controlId('search-hint')} ${controlId('search-error')}`
                : controlId('search-hint')
            "
            data-testid="filter-search"
            autocomplete="off"
            spellcheck="false"
            @focus="onSearchFocus"
            @blur="onSearchBlur"
            @input="onSearchInput"
            @click="updateSearchCaret"
            @select="updateSearchCaret"
            @keyup="updateSearchCaret"
            @keydown="onSearchKeydown"
          />
          <button
            v-if="searchDraft.length"
            type="button"
            class="filter-bar__search-clear"
            aria-label="Clear search"
            title="Clear search"
            data-testid="filter-search-clear"
            @click="clearSearch"
          >
            ×
          </button>
          <FilterSuggestions
            v-if="suggestionsOpen && suggestions.length"
            v-model:active-index="activeSuggestion"
            :suggestions="suggestions"
            :id-prefix="controlId('')"
            @pick="pickSuggestion"
          />
        </div>
        <p class="filter-bar__search-hint" :id="controlId('search-hint')">{{ searchSyntaxHint }}</p>
        <p v-if="searchErrors.length" class="filter-bar__search-error" :id="controlId('search-error')" role="alert">
          {{ searchErrors.join(' ') }}
        </p>
      </div>

      <UiButton
        :id="controlId('help-toggle')"
        type="button"
        class="filter-bar__help-toggle"
        variant="ghost"
        icon-only
        aria-label="Search filter help"
        title="Search filter help"
        :aria-expanded="helpOpen ? 'true' : 'false'"
        :aria-controls="controlId('help')"
        data-testid="filter-help-toggle"
        @click="toggleHelp"
        ><IconGlyph name="help"
      /></UiButton>

      <UiButton
        :id="controlId('toggle')"
        :variant="panelOpen ? 'primary' : ''"
        type="button"
        class="filter-bar__toggle"
        aria-label="Toggle filters"
        :aria-expanded="panelOpen ? 'true' : 'false'"
        :aria-controls="controlId('panel')"
        title="Filters"
        data-testid="filter-toggle"
        @click="panelOpen = !panelOpen"
      >
        <IconGlyph name="filter" />
        <span class="filter-bar__toggle-label">Filters</span>
        <span v-if="activeCount" class="filter-bar__count">{{ activeCount }}</span>
      </UiButton>

      <div class="filter-bar__actions">
        <slot name="actions" />
      </div>
    </div>

    <FilterBarHelp v-if="helpOpen" :help-id="controlId('help')" />

    <div
      v-if="activeChips.length"
      class="filter-bar__chips-row"
      data-testid="filter-chips"
      role="group"
      aria-label="Applied filters"
    >
      <span v-for="chip in activeChips" :key="`${chip.key}-${chip.value}`" class="filter-bar__chip">
        <span class="filter-bar__chip-label">{{ chip.label }}</span>
        <span v-if="chip.display" class="filter-bar__chip-value" :title="chip.display">{{ chip.display }}</span>
        <button
          type="button"
          class="filter-bar__chip-remove"
          :aria-label="`Remove filter ${chip.label} ${chip.display || chip.value}`"
          @click="removeChip(chip)"
        >
          ×
        </button>
      </span>
    </div>

    <section
      v-if="panelOpen"
      :id="controlId('panel')"
      class="filter-bar__panel"
      role="region"
      :aria-labelledby="controlId('panel-title')"
      data-testid="filter-panel"
    >
      <div class="filter-bar__panel-header">
        <h3 :id="controlId('panel-title')" class="filter-bar__panel-title">Filters</h3>
        <div class="filter-bar__panel-header-actions">
          <UiButton type="button" class="filter-bar__panel-clear" :disabled="!hasConditions" @click="onClear(true)">
            Clear conditions
          </UiButton>
        </div>
      </div>

      <div class="filter-bar__panel-content">
        <div class="filter-bar__picks-column">
          <section class="filter-bar__section" :aria-labelledby="controlId('quick-picks-title')">
            <h4 :id="controlId('quick-picks-title')" class="filter-bar__section-title">Quick picks</h4>
            <SmartListChips
              :blocked-statuses="blockedStatuses"
              :value="smartChipsValue"
              :enable-due-soon="enableDueSoon"
              :enable-recent="enableRecent"
              @update:value="onSmartChipsUpdate"
            />
          </section>

          <section v-if="$slots.panel" class="filter-bar__section" :aria-labelledby="controlId('view-options-title')">
            <h4 :id="controlId('view-options-title')" class="filter-bar__section-title">View options</h4>
            <slot name="panel" />
          </section>
        </div>

        <div class="filter-bar__fields-group" role="group" aria-label="Filter fields">
          <div class="filter-bar__fields">
            <div class="filter-bar__field filter-bar__field--project">
              <span class="filter-bar__field-label" :id="controlId('project-label')">Project</span>
              <div
                v-if="hasSingleProject"
                class="input filter-bar__project-static"
                :aria-labelledby="controlId('project-label')"
                data-testid="filter-project"
                :title="singleProjectLabel"
              >
                {{ singleProjectLabel }}
              </div>
              <UiSelect
                v-else
                :id="controlId('project')"
                v-model="project"
                :aria-labelledby="controlId('project-label')"
                data-testid="filter-project"
              >
                <option value="">Project</option>
                <option v-for="p in projects" :key="p.prefix" :value="p.prefix">{{ formatProjectLabel(p) }}</option>
              </UiSelect>
            </div>

            <div v-if="showStatusSelect" class="filter-bar__field">
              <span class="filter-bar__field-label" :id="controlId('status-label')">Status</span>
              <FilterMultiSelectMenu
                v-model="status"
                :menu-id="controlId('status')"
                label="Status"
                test-id="filter-status"
                :options="statuses"
                :open="openMenu === 'status'"
                @toggle="toggleMenu('status')"
              />
            </div>

            <div class="filter-bar__field">
              <span class="filter-bar__field-label" :id="controlId('priority-label')">Priority</span>
              <FilterMultiSelectMenu
                v-model="priority"
                :menu-id="controlId('priority')"
                label="Priority"
                test-id="filter-priority"
                :options="priorities"
                :open="openMenu === 'priority'"
                @toggle="toggleMenu('priority')"
              />
            </div>

            <div class="filter-bar__field">
              <span class="filter-bar__field-label" :id="controlId('type-label')">Type</span>
              <FilterMultiSelectMenu
                v-model="type"
                :menu-id="controlId('type')"
                label="Type"
                test-id="filter-type"
                :options="types"
                :open="openMenu === 'type'"
                @toggle="toggleMenu('type')"
              />
            </div>

            <div v-if="showSprintSelect" class="filter-bar__field">
              <span class="filter-bar__field-label" :id="controlId('sprint-label')">Sprint</span>
              <FilterMultiSelectMenu
                v-model="sprintFilter"
                :menu-id="controlId('sprint')"
                label="Sprint"
                test-id="filter-sprint"
                :options="sprintIds"
                :option-label="sprintLabel"
                :open="openMenu === 'sprint'"
                @toggle="toggleMenu('sprint')"
              />
            </div>

            <div v-if="showOrderSelect" class="filter-bar__field">
              <span class="filter-bar__field-label" :id="controlId('order-label')">Sort direction</span>
              <UiSelect :id="controlId('order')" v-model="order" :aria-labelledby="controlId('order-label')">
                <option value="desc">Descending</option>
                <option value="asc">Ascending</option>
              </UiSelect>
            </div>

            <div class="filter-bar__field">
              <span class="filter-bar__field-label" :id="controlId('deletion-label')">Task visibility</span>
              <UiSelect
                :id="controlId('deletion')"
                v-model="deletion"
                :aria-labelledby="controlId('deletion-label')"
                data-testid="task-deletion-filter"
                title="Show active tasks, deleted tasks (trash), or both"
              >
                <option value="active">Active tasks</option>
                <option value="deleted">Deleted tasks</option>
                <option value="all">All tasks</option>
              </UiSelect>
            </div>

            <div v-if="customFieldNames.length" class="filter-bar__field">
              <span class="filter-bar__field-label" :id="controlId('custom-label')">Custom field</span>
              <FilterCustomFieldMenu
                :menu-id="controlId('custom')"
                :field-names="customFieldNames"
                :applied="customFilters"
                :open="openMenu === 'custom'"
                @toggle="toggleMenu('custom')"
                @pick="pickCustomField"
              />
            </div>
          </div>
        </div>
      </div>
    </section>
  </div>
</template>
<script setup lang="ts">
import { computed, nextTick, onMounted, onUnmounted, ref, useId, watch } from 'vue'
import type { TaskSuggestion } from '../api/types'
import { useFilterChips } from '../composables/filter-bar/useFilterChips'
import { useFilterFields } from '../composables/filter-bar/useFilterFields'
import { useFilterPersistence } from '../composables/filter-bar/useFilterPersistence'
import { useFilterSearch } from '../composables/filter-bar/useFilterSearch'
import { registerFilterBar } from '../composables/useFilterCommands'
import { isComposingKey } from '../utils/inputComposition'
import { formatProjectLabel } from '../utils/projectLabels'
import { readSingleKeyShortcutsPreference } from '../utils/preferences'
import FilterBarHelp from './filter-bar/FilterBarHelp.vue'
import FilterCustomFieldMenu from './filter-bar/FilterCustomFieldMenu.vue'
import FilterMultiSelectMenu from './filter-bar/FilterMultiSelectMenu.vue'
import FilterSuggestions from './filter-bar/FilterSuggestions.vue'
import SmartListChips from './SmartListChips.vue'
import UiButton from './UiButton.vue'
import IconGlyph from './IconGlyph.vue'
import UiSelect from './UiSelect.vue'

const props = withDefaults(
  defineProps<{
    statuses?: string[]
    /** The project's `issue.blocked_states`, behind the Blocked quick pick. */
    blockedStatuses?: string[]
    priorities?: string[]
    types?: string[]
    sprintOptions?: Array<{ id: number; label: string }>
    /** Releases offered behind `release:` (DEV-393). */
    releaseOptions?: Array<{ version: string; label: string }>
    tagOptions?: string[]
    assigneeOptions?: string[]
    customFieldValues?: Record<string, string[]>
    customFieldOptions?: string[]
    value?: Record<string, string>
    storageKey?: string
    showStatus?: boolean
    emitProjectKey?: boolean
    showOrder?: boolean
    enableDueSoon?: boolean
    enableRecent?: boolean
    taskSuggestions?: (query: string, project?: string) => Promise<TaskSuggestion[]>
  }>(),
  {
    showStatus: true,
  },
)
const emit = defineEmits<{
  /** `automatic`: the bar set the project itself (the only one there is, or the saved one), not the user. */
  (e: 'update:value', v: Record<string, string>, automatic: boolean): void
  (e: 'task-selected', id: string): void
  /** Once: saved filters are restored and the project list has settled the project (a lone one, an unknown one). */
  (e: 'ready'): void
}>()

const filterId = useId()
const controlId = (name: string) => `${filterId}-filter-${name}`
const searchSyntaxHint = 'Enter applies filters: status:Todo field:iteration=beta.'
const showStatusSelect = computed(() => props.showStatus)
const showOrderSelect = computed(() => props.showOrder !== false)
const showSprintSelect = computed(() => (props.sprintOptions ?? []).length > 0)

const panelOpen = ref(false)
const helpOpen = ref(false)

const fields = useFilterFields()
const {
  query,
  project,
  status,
  priority,
  type,
  sprintFilter,
  order,
  deletion,
  sortBy,
  tags,
  assignee,
  dueDate,
  recent,
  needs,
  has,
  customFilters,
  searchDraft,
  searchErrors,
  applyGrammarFilters,
  smartChipsValue,
  onSmartChipsUpdate,
} = fields

const { projects, singleProject, hasSingleProject, projectsLoaded, emitFilter, onFieldsChanged, onClear } =
  useFilterPersistence({ props, emit, fields })
const singleProjectLabel = computed(() => {
  const p = singleProject.value
  return p ? formatProjectLabel(p) : ''
})

const suggestionSource = computed(() => ({
  statuses: props.statuses ?? [],
  priorities: props.priorities ?? [],
  types: props.types ?? [],
  sprints: props.sprintOptions ?? [],
  releases: props.releaseOptions ?? [],
  projects: projects.value ?? [],
  tags: props.tagOptions ?? [],
  assignees: props.assigneeOptions ?? [],
  customFieldValues: props.customFieldValues ?? {},
  customFields: [
    ...new Set([
      ...(props.customFieldOptions ?? []).filter((name) => name && name !== '*'),
      ...Object.keys(props.customFieldValues ?? {}),
    ]),
  ],
}))

const {
  searchInput,
  suggestionsOpen,
  activeSuggestion,
  suggestions,
  appendCustomFilter,
  updateSearchCaret,
  onSearchFocus,
  onSearchInput,
  onSearchBlur,
  onSearchKeydown,
  pickSuggestion,
  clearSearch,
} = useFilterSearch({
  props,
  fields,
  suggestionSource,
  emitNow: () => emitFilter(true),
  onTaskSelected: (id) => emit('task-selected', id),
})

const { activeChips, activeCount, hasConditions, removeChip } = useFilterChips({
  fields,
  suggestionSource,
  projectSelectable: () => projectsLoaded.value && !hasSingleProject.value,
})

// Emit whenever any field changes; parent debounces/refetches.
// Created after the search's own watchers: a project change asks for matching
// tasks before the page refetches.
watch(
  [
    query,
    project,
    status,
    priority,
    type,
    sprintFilter,
    order,
    sortBy,
    tags,
    customFilters,
    assignee,
    dueDate,
    recent,
    needs,
    has,
    deletion,
  ],
  onFieldsChanged,
  { deep: false },
)

function toggleHelp() {
  helpOpen.value = !helpOpen.value
  suggestionsOpen.value = false
}

function closePanel() {
  closeMenu()
  panelOpen.value = false
  nextTick(() => document.getElementById(controlId('toggle'))?.focus())
}

// One menu is open at a time.
const openMenu = ref<'' | 'status' | 'priority' | 'type' | 'sprint' | 'custom'>('')

function closeMenu() {
  openMenu.value = ''
}

function toggleMenu(name: typeof openMenu.value) {
  openMenu.value = openMenu.value === name ? '' : name
}

const sprintIds = computed(() => (props.sprintOptions ?? []).map((o) => String(o.id)))
const sprintLabel = (id: string) => props.sprintOptions?.find((o) => String(o.id) === id)?.label ?? `#${id}`

const customFieldNames = computed(() => {
  const seen = new Set<string>()
  return suggestionSource.value.customFields.filter((name) => {
    const key = name.toLowerCase()
    if (!name.trim() || seen.has(key)) return false
    seen.add(key)
    return true
  })
})

function pickCustomField(name: string) {
  closeMenu()
  appendCustomFilter(`field:${name}=`)
}

const DOCUMENT_CLICK_OPTS: AddEventListenerOptions = { capture: true }

function onDocumentClick(event: MouseEvent) {
  const target = event.target as Node | null
  if (!target) return
  if (
    helpOpen.value &&
    !['help', 'help-toggle', 'toggle', 'panel'].some((part) =>
      document.getElementById(controlId(part))?.contains(target),
    )
  )
    helpOpen.value = false

  if (openMenu.value) {
    const dropdown = document.getElementById(controlId(openMenu.value))?.parentElement
    if (dropdown && !dropdown.contains(target)) closeMenu()
  }
}

function onDocumentKeydown(event: KeyboardEvent) {
  if (isComposingKey(event)) return
  if (!searchInput.value?.isConnected || searchInput.value.closest('[inert], [hidden]')) return
  if (event.defaultPrevented) return
  if (event.key === 'Escape') {
    if (openMenu.value) {
      const trigger = controlId(openMenu.value)
      closeMenu()
      document.getElementById(trigger)?.focus()
      event.preventDefault()
      event.stopImmediatePropagation()
    } else if (
      helpOpen.value &&
      (document.getElementById(controlId('help'))?.contains(event.target as Node) ||
        document.getElementById(controlId('help-toggle'))?.contains(event.target as Node) ||
        (event.target === searchInput.value && !panelOpen.value))
    ) {
      helpOpen.value = false
      document.getElementById(controlId('help-toggle'))?.focus()
      event.preventDefault()
      event.stopImmediatePropagation()
    } else if (panelOpen.value) {
      const target = event.target as Node | null
      if (target && (document.getElementById(controlId('panel'))?.contains(target) || target === searchInput.value)) {
        closePanel()
        event.preventDefault()
        event.stopImmediatePropagation()
      }
    }
  }
  // `/` focuses the filter search from anywhere outside a text field.
  const target = event.target as HTMLElement | null
  const editing = !!target && (target.tagName === 'INPUT' || target.tagName === 'TEXTAREA' || target.isContentEditable)
  if (event.key === '/' && !editing && readSingleKeyShortcutsPreference()) {
    event.preventDefault()
    searchInput.value?.focus()
  }
}

onMounted(() => {
  document.addEventListener('click', onDocumentClick, DOCUMENT_CLICK_OPTS)
  document.addEventListener('keydown', onDocumentKeydown)
})

onUnmounted(() => {
  document.removeEventListener('click', onDocumentClick, DOCUMENT_CLICK_OPTS)
  document.removeEventListener('keydown', onDocumentKeydown)
})

// DEV-198: let the command palette apply quick filters on this page.
let unregisterFilterBar: (() => void) | null = null
onMounted(() => {
  unregisterFilterBar = registerFilterBar({
    apply: (filters) => {
      applyGrammarFilters(filters, Object.keys(filters))
      if (filters.q !== undefined) {
        query.value = filters.q
        searchDraft.value = filters.q
      }
    },
    clear: () => onClear(true),
    setProject: (prefix) => {
      project.value = prefix
    },
    projects: () => projects.value,
    currentProject: () => project.value,
  })
})
onUnmounted(() => unregisterFilterBar?.())

defineExpose({ appendCustomFilter, clear: onClear })
</script>
<style scoped>
.filter-bar {
  container-type: inline-size;
  container-name: filter-controls;
  min-width: 0;
  display: flex;
  flex-direction: column;
  gap: 8px;
}

.filter-bar__bar {
  display: flex;
  gap: 8px;
  align-items: flex-start;
  flex-wrap: wrap;
}

.filter-bar__search {
  display: flex;
  flex-direction: column;
  gap: 2px;
  flex: 1 1 180px;
  min-width: min(100%, 140px);
  /* Cap the stretch so ultrawide layouts keep the bar compact; page-level
     actions right-align against the container's max-width instead. */
  max-width: 440px;
}

.filter-bar__search-box {
  position: relative;
}

.filter-bar__search-hint {
  position: absolute;
  width: 1px;
  height: 1px;
  padding: 0;
  margin: -1px;
  overflow: hidden;
  clip: rect(0, 0, 0, 0);
  clip-path: inset(50%);
  white-space: nowrap;
  border: 0;
}

.filter-bar__search-error {
  margin: 0;
  font-size: var(--text-xs, 0.75rem);
  color: var(--color-danger-strong);
}

.filter-bar__actions {
  display: flex;
  align-items: center;
  justify-content: flex-end;
  flex-wrap: wrap;
  gap: 8px;
  margin-left: auto;
  min-width: 0;
  max-width: 100%;
}

.filter-bar__search-input {
  width: 100%;
  height: var(--control-height);
  min-height: var(--control-height);
  /* Form controls refuse to shrink below their intrinsic size without this,
     which made the search box overrun the Filters button on narrow screens. */
  min-width: 0;
  box-sizing: border-box;
  padding-right: 36px;
}

.filter-bar__search-clear {
  position: absolute;
  right: 6px;
  top: 50%;
  transform: translateY(-50%);
  display: inline-flex;
  align-items: center;
  justify-content: center;
  width: 24px;
  height: 24px;
  padding: 0;
  border: 0;
  border-radius: var(--radius-sm);
  background: transparent;
  color: var(--color-muted);
  font-size: 18px;
  cursor: pointer;
}

.filter-bar__search-clear:hover,
.filter-bar__search-clear:focus-visible {
  background: var(--color-surface);
  color: var(--color-fg);
}

.filter-bar__toggle {
  flex-shrink: 0;
}

.filter-bar__help-toggle.btn {
  flex-shrink: 0;
  width: 32px;
  height: 32px;
  min-width: 32px;
  min-height: 32px;
  padding: 0;
  margin-left: -4px;
  border: 0;
}

.filter-bar__help-toggle.btn[aria-expanded='true'] {
  background: color-mix(in oklab, var(--color-accent) 14%, transparent);
  color: var(--color-accent-strong);
}

.filter-bar__chips-row {
  display: flex;
  align-items: center;
  gap: 6px;
  flex-wrap: wrap;
}

.filter-bar__chip {
  display: inline-flex;
  align-items: center;
  gap: 6px;
  padding: 2px 4px 2px 10px;
  border: 1px solid color-mix(in oklab, var(--color-accent) 35%, var(--color-border));
  border-radius: var(--radius-pill, 999px);
  background: color-mix(in oklab, var(--color-accent) 10%, transparent);
  font-size: var(--text-xs, 0.75rem);
  white-space: nowrap;
}

.filter-bar__chip-label {
  color: var(--color-muted);
}

.filter-bar__chip-value {
  font-weight: 600;
  /* Long values such as project names end in an ellipsis (DEV-184). */
  min-width: 0;
  max-width: 24ch;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}

.filter-bar__chip-remove {
  border: none;
  background: transparent;
  color: var(--color-muted);
  cursor: pointer;
  padding: 0 6px;
  border-radius: var(--radius-pill, 999px);
  line-height: 1.4;
}

.filter-bar__chip-remove:hover {
  background: color-mix(in oklab, var(--color-danger) 15%, transparent);
  color: var(--color-danger-strong);
}

.filter-bar__count {
  display: inline-flex;
  align-items: center;
  justify-content: center;
  min-width: 18px;
  height: 18px;
  padding: 0 5px;
  border-radius: var(--radius-pill, 999px);
  background: color-mix(in oklab, var(--color-accent) 25%, transparent);
  font-size: var(--text-xs, 0.75rem);
}

.filter-bar__panel {
  display: flex;
  flex-direction: column;
  gap: 10px;
  padding: 10px;
  border: 1px solid var(--color-border);
  border-radius: var(--radius-md);
  background: color-mix(in oklab, var(--color-surface, var(--bg)) 55%, transparent);
}

.filter-bar__panel-header {
  display: flex;
  align-items: center;
  justify-content: space-between;
  flex-wrap: wrap;
  gap: var(--space-2, 0.5rem);
}

.filter-bar__panel-title {
  margin: 0;
  font-size: var(--text-sm, 0.875rem);
  font-weight: 600;
}

.filter-bar__panel-header-actions {
  display: flex;
  align-items: center;
  gap: var(--space-2, 0.5rem);
  flex-wrap: wrap;
  min-width: 0;
}

.filter-bar__section {
  display: flex;
  flex-direction: column;
  gap: var(--space-2, 0.5rem);
  min-width: 0;
}

.filter-bar__section-title,
.filter-bar__field-label {
  margin: 0;
  font-size: var(--text-xs, 0.75rem);
  font-weight: 600;
  color: var(--color-muted);
  line-height: 1.4;
}

.filter-bar__panel-content,
.filter-bar__picks-column {
  display: flex;
  flex-direction: column;
  gap: var(--space-3, 0.75rem);
  min-width: 0;
}

.filter-bar__fields-group {
  min-width: 0;
}

.filter-bar__fields {
  display: grid;
  gap: var(--space-2, 0.5rem);
  /* Full-width rows share equal tracks; add columns only when a readable
     control fits, independent of the viewport or the number of quick picks. */
  grid-template-columns: repeat(auto-fit, minmax(min(100%, 12rem), 1fr));
}

.filter-bar__field {
  display: flex;
  flex-direction: column;
  gap: var(--space-2, 0.5rem);
  min-width: 0;
}

.filter-bar__field-label {
  white-space: nowrap;
  overflow: hidden;
  text-overflow: ellipsis;
}

/* Selects, inputs, and dropdown triggers fill their grid cell so the panel
   never grows horizontal overflow; labels ellipsize instead. */
.filter-bar__field .input {
  width: 100%;
  min-width: 0;
  box-sizing: border-box;
}

.filter-bar__project-static {
  min-height: 32px;
  display: inline-flex;
  align-items: center;
  padding: calc(var(--space-2, 0.5rem) - 4px) var(--space-3, 0.75rem);
  border-color: transparent;
  background: transparent;
  color: var(--color-muted);
  box-shadow: none;
  cursor: default;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}

@container filter-controls (max-width: 40rem) {
  .filter-bar__toggle {
    position: relative;
    width: 36px;
    height: 36px;
    padding: 0;
    gap: 0;
  }

  .filter-bar__toggle-label {
    display: none;
  }

  .filter-bar__toggle .filter-bar__count {
    position: absolute;
    top: -5px;
    right: -5px;
    min-width: 14px;
    height: 14px;
    font-size: 10px;
  }
}

.filter-bar__search-input.input--invalid {
  border-color: var(--color-danger);
}

.filter-bar__search-input.input--invalid:focus-visible {
  box-shadow: var(--focus-ring-danger);
}
</style>
