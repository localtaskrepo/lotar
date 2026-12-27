<template>
  <div class="task-panel__tab-panel">
    <div class="task-panel__tab-actions">
      <ReloadButton
        class="task-panel__tab-action"
        variant="ghost"
        :disabled="mode !== 'edit' || loading"
        :loading="loading"
        label="Reload timeline"
        title="Reload timeline"
        @click="load"
      />
    </div>
    <template v-if="mode === 'edit'">
      <TaskPanelActivityFilter
        v-if="filterGroups.length"
        label="Filter timeline"
        :groups="filterGroups"
        :hidden-text="hiddenText"
        @toggle="onToggle"
        @show-all="filter.showAll"
      />
      <FeatureSlot v-if="taskId" name="timeline-head" :task-id="taskId" />
      <div class="task-panel__history-scroll" role="region" aria-label="Task timeline">
        <UiLoader v-if="loading && !entries.length" size="sm">Loading timeline…</UiLoader>
        <p v-else-if="error" class="error" role="alert">{{ error }}</p>
        <ul v-else class="task-panel__history-list timeline">
          <li
            v-for="item in visibleEntries"
            :key="item.key"
            class="task-panel__history-item timeline__item"
            :class="{ 'timeline__item--feature': item.feature }"
            :data-kind="item.entry.kind"
          >
            <div class="task-panel__history-meta">
              <span class="timeline__kind">{{ item.feature?.label ?? CORE_LABELS[item.entry.kind] }}</span>
              <time :datetime="item.entry.at">{{ formatDate(item.entry.at) }}</time>
              <span v-if="item.author" class="task-panel__history-actor">{{ item.author }}</span>
            </div>

            <ul v-if="item.entry.kind === 'change'" class="task-panel__history-changes">
              <li v-for="(change, idx) in item.changes" :key="idx" class="task-panel__history-change">
                <strong>{{ formatFieldName(change.field) }}</strong>
                <span v-if="linkChangeText(change)" class="task-panel__history-change-values">
                  <span class="task-panel__history-new">{{ linkChangeText(change) }}</span>
                </span>
                <span v-else class="task-panel__history-change-values">
                  <span v-if="formatChangeValue(change.old)" class="task-panel__history-old">{{
                    formatChangeValue(change.old)
                  }}</span>
                  <span v-if="formatChangeValue(change.old) && formatChangeValue(change.new)" aria-hidden="true"
                    >→</span
                  >
                  <span v-if="formatChangeValue(change.new)" class="task-panel__history-new">{{
                    formatChangeValue(change.new)
                  }}</span>
                  <span v-else-if="!formatChangeValue(change.old)" class="task-panel__history-new">Set</span>
                </span>
              </li>
            </ul>

            <MarkdownContent
              v-else-if="item.entry.kind === 'comment'"
              class="timeline__text"
              :class="{ 'timeline__text--muted': isAutomation(item.entry.comment.author) }"
              :source="item.entry.comment.text"
              :attachment-task-id="taskId"
              task-references
            />

            <MarkdownContent
              v-else-if="item.entry.kind === 'event'"
              class="timeline__text timeline__text--muted"
              :source="item.entry.text"
              task-references
            />

            <div v-else-if="item.entry.kind === 'commit'" class="timeline__commit">
              <span class="task-panel__history-commit">{{ formatCommit(item.entry.commit) }}</span>
              <span class="task-panel__history-message">{{ item.entry.message }}</span>
            </div>

            <component :is="item.feature.component" v-else-if="item.feature" :entry="item.entry" />
          </li>
          <li v-if="!loading && !entries.length" class="muted">Nothing happened yet</li>
          <li v-else-if="entries.length && !visibleEntries.length" class="muted">Everything is hidden by the filter</li>
        </ul>
      </div>
    </template>
    <p v-else class="task-panel__empty-hint">The timeline appears after the task is created.</p>
  </div>
</template>

<script setup lang="ts">
import { errorText } from '../../utils/errors'
import { computed, ref, watch } from 'vue'
import { api } from '../../api/client'
import type { TaskHistoryChange, TaskTimelineEntry } from '../../api/types'
import { TIMELINE_FILTER_KEY, useActivityFilter } from '../../composables/task-panel/useActivityFilter'
import { linkChangeText } from '../../utils/relationships'
import FeatureSlot from '../../features/FeatureSlot'
import { features, featureTimelineKinds, insertAfter } from '../../features/registry'
import MarkdownContent from '../MarkdownContent.vue'
import ReloadButton from '../ReloadButton.vue'
import UiLoader from '../UiLoader.vue'
import TaskPanelActivityFilter, { type ActivityFilterGroup } from './TaskPanelActivityFilter.vue'

const props = defineProps<{
  mode: 'create' | 'edit'
  taskId: string
  /** Changes with the task's history and comments: the timeline reloads then. */
  revision?: string
  formatDate: (input: string) => string
  formatFieldName: (field: string) => string
  formatChangeValue: (value?: string | null) => string
  formatCommit: (value: string) => string
}>()

type Kind = TaskTimelineEntry['kind']

const CORE_LABELS: Partial<Record<Kind, string>> = {
  change: 'Change',
  comment: 'Comment',
  commit: 'Commit',
  event: 'Event',
}

const CORE_KINDS: Array<{ kind: Kind; filterLabel: string }> = [
  { kind: 'change', filterLabel: 'Changes' },
  { kind: 'comment', filterLabel: 'Comments' },
  { kind: 'commit', filterLabel: 'Commits' },
  { kind: 'event', filterLabel: 'Events' },
]
const kindsShown = computed(() =>
  insertAfter(CORE_KINDS, featureTimelineKinds.value, (entry, added) => entry.kind === added.after),
)
const featureOf = (kind: Kind) => featureTimelineKinds.value.find((added) => added.kind === kind)

/** Field groups changes filter by; every other field counts as "other". */
const FIELD_GROUPS = [
  { value: 'status', label: 'Status' },
  { value: 'assignee', label: 'Assignee' },
  { value: 'tags', label: 'Tags' },
  { value: 'other', label: 'Other' },
]

const fieldGroup = (change: TaskHistoryChange) =>
  FIELD_GROUPS.some((group) => group.value === change.field) ? change.field : 'other'

// Kinds share the stored "fields" set under a prefix, so one preference holds the whole filter.
const kindKey = (kind: Kind) => `kind:${kind}`

const filter = useActivityFilter(TIMELINE_FILTER_KEY)

const loaded = ref<TaskTimelineEntry[]>([])
/** Entries of a kind nothing here shows (its feature is off) are left out. */
const entries = computed(() => {
  const kinds = new Set(kindsShown.value.map((entry) => entry.kind))
  return loaded.value.filter((entry) => kinds.has(entry.kind))
})
const loading = ref(false)
const error = ref('')
let generation = 0

async function load() {
  if (props.mode !== 'edit' || !props.taskId) return
  const request = ++generation
  loading.value = true
  try {
    const timeline = await api.taskTimeline(props.taskId)
    if (request !== generation) return
    loaded.value = timeline.entries
    error.value = ''
  } catch (err) {
    if (request !== generation) return
    error.value = errorText(err)
  } finally {
    if (request === generation) loading.value = false
  }
}

watch(
  () => [props.taskId, props.revision, props.mode],
  () => void load(),
  { immediate: true },
)
for (const feature of features.value) {
  feature.followTimeline(
    () => props.taskId,
    () => void load(),
  )
}

function authorOf(entry: TaskTimelineEntry): string {
  switch (entry.kind) {
    case 'change':
      return entry.actor || ''
    case 'comment':
      return entry.comment.author || ''
    case 'commit':
      return entry.author
    case 'event':
      return entry.actor || ''
    default:
      return featureOf(entry.kind)?.author(entry) ?? ''
  }
}

const isAutomation = (author?: string | null) => author === 'automation'

/** Newest first, each change entry with only its shown fields; entries left empty drop out. */
const visibleEntries = computed(() =>
  entries.value
    .map((entry, index) => ({
      key: `${entry.kind}-${featureOf(entry.kind)?.id(entry) ?? `${entry.at}-${index}`}`,
      entry,
      feature: featureOf(entry.kind),
      author: authorOf(entry),
      changes:
        entry.kind === 'change'
          ? entry.changes.filter((change) => !filter.hiddenFields.value.has(fieldGroup(change)))
          : [],
    }))
    .filter((item) => !filter.hiddenFields.value.has(kindKey(item.entry.kind)))
    .filter((item) => !filter.hiddenAuthors.value.has(item.author))
    .filter((item) => item.entry.kind !== 'change' || item.changes.length)
    .reverse(),
)

const filterGroups = computed<ActivityFilterGroup[]>(() => {
  const groups: ActivityFilterGroup[] = []
  const kinds = new Set(entries.value.map((entry) => entry.kind))
  const kindItems = kindsShown.value
    .filter(({ kind }) => kinds.has(kind))
    .map(({ kind, filterLabel }) => ({
      value: kindKey(kind),
      label: filterLabel,
      hidden: filter.hiddenFields.value.has(kindKey(kind)),
    }))
  if (kindItems.length) groups.push({ id: 'kind', name: 'Show', items: kindItems })
  const fields = new Set(
    entries.value.flatMap((entry) => (entry.kind === 'change' ? entry.changes.map(fieldGroup) : [])),
  )
  const fieldItems = FIELD_GROUPS.filter((group) => fields.has(group.value)).map((group) => ({
    ...group,
    hidden: filter.hiddenFields.value.has(group.value),
  }))
  if (fieldItems.length) groups.push({ id: 'field', name: 'Field', items: fieldItems })
  const authors = [...new Set(entries.value.map(authorOf))]
  const authorItems = authors.map((author) => ({
    value: author,
    label: author || 'Unknown',
    hidden: filter.hiddenAuthors.value.has(author),
  }))
  if (authorItems.length) groups.push({ id: 'author', name: 'Author', items: authorItems })
  return groups
})

const hiddenText = computed(() => {
  const hidden = entries.value.length - visibleEntries.value.length
  if (!hidden) return ''
  const total = entries.value.length
  return `${hidden} of ${total} ${total === 1 ? 'entry' : 'entries'} hidden.`
})

function onToggle(group: string, value: string) {
  if (group === 'kind' || group === 'field') filter.toggleField(value)
  else filter.toggleAuthor(value)
}
</script>

<style scoped>
.task-panel__history-list {
  list-style: none;
  padding: 0;
  margin: 0;
  display: flex;
  flex-direction: column;
  gap: var(--space-2, 0.5rem);
}

.task-panel__history-actor {
  font-weight: 600;
}

.task-panel__history-changes {
  list-style: none;
  padding: 0;
  margin: 0;
  display: flex;
  flex-direction: column;
  gap: var(--space-1, 0.25rem);
}

.task-panel__history-change {
  display: flex;
  flex-direction: column;
  gap: var(--space-1, 0.25rem);
}

.task-panel__history-change strong {
  font-size: var(--text-xs, 0.75rem);
  text-transform: uppercase;
  letter-spacing: 0.04em;
  color: var(--color-muted, var(--muted));
}

.task-panel__history-change-values {
  display: inline-flex;
  align-items: center;
  gap: 0.35rem;
  font-size: var(--text-sm, 0.875rem);
}

.task-panel__history-old {
  color: var(--color-muted, var(--muted));
  text-decoration: line-through;
}

.task-panel__history-new {
  min-width: 0;
  overflow-wrap: anywhere;
  font-weight: 600;
}

.timeline__kind {
  font-size: var(--text-xs, 0.75rem);
  font-weight: 600;
  text-transform: uppercase;
  letter-spacing: 0.03em;
  color: var(--color-muted);
}

.timeline__item--feature .timeline__kind {
  color: var(--color-accent-strong);
}

.timeline__text {
  font-size: var(--text-sm, 0.875rem);
  overflow-wrap: anywhere;
}

.timeline__text--muted {
  color: var(--color-muted);
}

.timeline__commit {
  display: flex;
  flex-wrap: wrap;
  gap: var(--space-2, 0.5rem);
  align-items: baseline;
}

.timeline__item {
  min-width: 0;
}
</style>
