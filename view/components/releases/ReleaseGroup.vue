<template>
  <ReleaseSection
    class="release-group"
    v-bind="dropZone(release.id)"
    data-testid="release-group"
    :name="release.display_name"
    :expanded="expanded"
    :row="released"
    @toggle="toggleExpanded(release.id)"
  >
    <template #header>
      <div class="release-heading">
        <component :is="released ? 'h3' : 'h2'" class="release-name">{{ release.display_name }}</component>
        <span v-if="!released" class="badge badge--info" data-testid="release-state">{{ release.state }}</span>
        <span v-if="release.overdue" class="badge badge--danger" data-testid="release-overdue">overdue</span>
        <span v-if="release.released_at" class="muted" :title="release.released_at">{{
          formatDay(release.released_at)
        }}</span>
        <span class="muted" data-testid="release-counts">
          <UiHoverButton v-if="statusRows" :label="`${release.display_name}: ${countsText}, count per status`">
            {{ countsText }}
            <template #card><UiBreakdown :rows="statusRows" /></template>
          </UiHoverButton>
          <template v-else>{{ countsText }}</template>
        </span>
        <span v-if="matches !== null" class="release-matches">{{ matches }} matching</span>
        <span v-if="released && counts?.open" class="release-still-open">{{ counts.open }} still open</span>
      </div>
      <div v-if="!released || expanded" class="release-actions">
        <UiLoader v-if="lifecycleBusy === release.id" size="sm" />
        <UiButton
          v-if="!released"
          class="small"
          type="button"
          data-testid="release-mark-released"
          :aria-label="`Mark released: ${release.display_name}`"
          :disabled="lifecycleBusy !== null"
          @click="markReleased(release)"
        >
          Mark released
        </UiButton>
        <UiButton
          v-else
          class="small"
          type="button"
          data-testid="release-reopen"
          :aria-label="`Reopen ${release.display_name}`"
          :disabled="lifecycleBusy !== null"
          @click="reopen(release)"
        >
          Reopen
        </UiButton>
        <UiButton
          icon-only
          type="button"
          :aria-label="`Edit ${release.display_name}`"
          title="Edit release"
          @click="openEdit(release)"
        >
          <IconGlyph name="edit" />
        </UiButton>
        <UiButton
          class="release-delete-button"
          icon-only
          type="button"
          :aria-label="`Delete ${release.display_name}`"
          title="Delete release"
          data-testid="release-delete"
          @click="openDelete(release)"
        >
          <IconGlyph name="trash" />
        </UiButton>
      </div>
      <div
        v-if="!released && counts"
        class="release-progress"
        role="progressbar"
        :aria-label="`${release.display_name} progress`"
        aria-valuemin="0"
        :aria-valuemax="total"
        :aria-valuenow="counts.done"
      >
        <span
          class="release-progress__bar"
          :style="{ width: `${total ? Math.round((counts.done / total) * 100) : 0}%` }"
        ></span>
      </div>
      <p v-if="!released || expanded || projects" class="muted release-meta">
        <span>ID #{{ recordId(release.id) }}</span>
        <span v-if="projects" data-testid="release-projects">{{ projects }}</span>
        <span v-if="release.planned_date" :class="{ 'release-meta__overdue': release.overdue }"
          >Planned for {{ formatDay(release.planned_date) }}</span
        >
        <span v-if="release.notes" class="release-meta__notes" :title="release.notes">{{ release.notes }}</span>
      </p>
    </template>

    <template #error>
      <div v-if="error" class="release-tasks-error" role="alert" data-testid="release-tasks-error">
        <span>
          Could not load the tickets of {{ release.display_name }}: {{ error }}
          <span v-if="hasRows" class="release-tasks-error__stale">The tickets listed may be out of date.</span>
        </span>
        <UiButton
          variant="ghost"
          type="button"
          :aria-label="`Retry loading ${release.display_name}`"
          :disabled="isLoading(release.id)"
          @click="retry(release.id)"
        >
          Retry
        </UiButton>
      </div>
    </template>

    <p v-if="shown && !shown.open && !shown.done" class="muted release-empty">
      {{ project ? `No ${projectName(project)} tickets in this release.` : 'No tickets in this release.' }}
      Drag tickets here from the backlog or another release.
    </p>
    <ReleaseTicketList v-if="!shown || shown.open" :board="board" :release="release" part="open" />
    <template v-if="!shown || shown.done">
      <button
        type="button"
        class="release-done-toggle"
        data-testid="release-done-toggle"
        :aria-expanded="isDoneOpen(release.id)"
        :aria-label="`${doneText} in ${release.display_name}`"
        @click="toggleDone(release.id)"
      >
        <IconGlyph :name="isDoneOpen(release.id) ? 'chevron-down' : 'chevron-right'" />
        {{ doneText }}
      </button>
      <ReleaseTicketList v-if="isDoneOpen(release.id)" :board="board" :release="release" part="done" />
    </template>
  </ReleaseSection>
</template>

<script setup lang="ts">
import { computed } from 'vue'
import type { ReleaseListItem } from '../../api/types'
import type { ReleaseBoard } from '../../composables/releases/useReleaseBoard'
import { TICKET_PARTS } from '../../composables/releases/useReleaseTickets'
import { useProjectNames } from '../../composables/useProjectNames'
import { useRecordProjects } from '../../composables/useRecordProjects'
import { taskStatusRows } from '../../utils/breakdown'
import { formatTaskDate } from '../../utils/date'
import { recordId } from '../../utils/recordFolders'
import IconGlyph from '../IconGlyph.vue'
import UiBreakdown from '../UiBreakdown.vue'
import UiButton from '../UiButton.vue'
import UiHoverButton from '../UiHoverButton.vue'
import UiLoader from '../UiLoader.vue'
import ReleaseSection from './ReleaseSection.vue'
import ReleaseTicketList from './ReleaseTicketList.vue'

/** One release with its tickets: a card while planned, a row once released. */
const props = defineProps<{ board: ReleaseBoard; release: ReleaseListItem }>()

const { projectName } = useProjectNames()
const { projectsLabel } = useRecordProjects()
const { project } = props.board.filters
const { dropZone } = props.board.assignment
const { lifecycleBusy, markReleased, reopen } = props.board.lifecycle
const { openEdit, openDelete } = props.board.dialogs
const {
  projectCountsError,
  countsOf,
  shownCounts,
  matchCount,
  isExpanded,
  toggleExpanded,
  isDoneOpen,
  toggleDone,
  pageOf,
  errorOf,
  isLoading,
  retry,
  allTickets,
} = props.board.tickets

const released = computed(() => props.release.state === 'released')
const expanded = computed(() => isExpanded(props.release.id))
const projects = computed(() => projectsLabel(props.release.id))
const counts = computed(() => countsOf(props.release))
const total = computed(() => (counts.value ? counts.value.open + counts.value.done : 0))
/** What the lists hold: the release's tickets, or those the search finds. */
const shown = computed(() => shownCounts(props.release))
const matches = computed(() => matchCount(props.release))
const error = computed(() => errorOf(props.release.id))
const hasRows = computed(() => TICKET_PARTS.some((part) => pageOf(props.release.id, part)?.rows?.length))

const countsText = computed(() => {
  if (!counts.value) return projectCountsError.value ? 'Count unknown' : 'Loading…'
  const { open, done } = counts.value
  if (!released.value) return `${open} open · ${done} done`
  return open ? `${done} of ${total.value} done` : `${done} done`
})
const doneText = computed(() => {
  const done = shown.value?.done
  return done === undefined ? 'Done tickets' : `${done} done ticket${done === 1 ? '' : 's'}`
})
/** The counts per status need every ticket; without them there is no hover card. */
const statusRows = computed(() => {
  const tickets = allTickets(props.release)
  return tickets?.length ? taskStatusRows(tickets) : null
})

function formatDay(value: string): string {
  return formatTaskDate(value, { year: 'numeric', month: 'short', day: 'numeric' })
}
</script>

<style scoped>
.release-heading {
  display: flex;
  flex: 1 1 200px;
  align-items: baseline;
  gap: 4px 12px;
  flex-wrap: wrap;
  min-width: 0;
  font-size: var(--text-sm, 0.875rem);
}

.release-name {
  margin: 0;
  font-size: var(--text-lg, 1.125rem);
  overflow-wrap: anywhere;
}

h3.release-name {
  min-width: 5rem;
  font-size: var(--text-md, 1rem);
}

.release-matches {
  font-weight: 600;
}

.release-still-open {
  margin-left: auto;
  font-weight: 600;
  color: var(--color-warning-text);
}

.release-actions {
  display: flex;
  gap: 8px;
  flex-wrap: wrap;
  align-items: center;
  justify-content: flex-end;
}

.release-progress {
  flex: 1 0 100%;
  height: 4px;
  border-radius: var(--radius-pill);
  background: color-mix(in oklab, var(--color-muted) 22%, transparent);
  overflow: hidden;
}

.release-progress__bar {
  display: block;
  height: 100%;
  background: var(--color-success);
  border-radius: inherit;
}

.release-meta {
  display: flex;
  flex: 1 0 100%;
  flex-wrap: wrap;
  gap: 2px 16px;
  min-width: 0;
  margin: 0;
  font-size: var(--text-sm, 0.875rem);
}

.release-meta__overdue {
  color: var(--color-danger-strong);
}

.release-meta__notes {
  max-width: min(100%, 60ch);
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}

.release-tasks-error {
  display: flex;
  flex-wrap: wrap;
  align-items: center;
  justify-content: space-between;
  gap: var(--space-2, 0.5rem);
  margin-top: 12px;
  padding: var(--space-2, 0.5rem) var(--space-3, 0.75rem);
  border-left: 4px solid var(--color-danger);
}

.release-tasks-error > span {
  flex: 1 1 200px;
  min-width: 0;
  overflow-wrap: anywhere;
}

.release-tasks-error__stale {
  display: block;
}

.release-empty {
  margin: 0;
}

.release-done-toggle {
  display: inline-flex;
  align-items: center;
  gap: 8px;
  align-self: flex-start;
  min-height: var(--control-height);
  padding: 0 var(--space-3, 0.75rem);
  border: 0;
  background: transparent;
  color: inherit;
  font: inherit;
  cursor: pointer;
}

.release-done-toggle:hover {
  text-decoration: underline;
}

.badge {
  display: inline-flex;
  align-items: center;
  padding: 0.15rem 0.45rem;
  border-radius: var(--radius-pill);
  font-size: var(--text-xs, 0.75rem);
  text-transform: uppercase;
  letter-spacing: 0.04em;
}

.badge--info {
  background: color-mix(in oklab, var(--color-accent) 18%, transparent);
  color: var(--color-accent-strong);
}

.badge--danger {
  background: color-mix(in oklab, var(--color-danger) 18%, transparent);
  color: var(--color-danger-strong);
}

.release-delete-button:hover {
  background: color-mix(in oklab, var(--color-danger) 18%, transparent);
  color: var(--color-danger);
  border-color: color-mix(in oklab, var(--color-danger) 45%, transparent);
}

@media (max-width: 560px) {
  .release-actions {
    width: 100%;
    justify-content: flex-start;
  }
}
</style>
