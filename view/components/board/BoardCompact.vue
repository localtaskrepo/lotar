<template>
  <div class="board-compact" data-testid="board-compact">
    <div ref="boardTabsEl" class="board-tabs" role="tablist" aria-label="Board columns" @keydown="onTabsKeydown">
      <button
        v-for="lane in boardLanes"
        :key="lane.key"
        type="button"
        role="tab"
        class="board-tab"
        :class="{ 'board-tab--active': lane.key === activeLane?.key, 'board-tab--warn': laneOverLimit(lane) }"
        :aria-selected="lane.key === activeLane?.key"
        :tabindex="lane.key === activeLane?.key ? 0 : -1"
        :data-lane="lane.key"
        @click="selectLane(lane.key)"
      >
        <span class="board-tab__label">{{ lane.title }}</span>
        <span class="board-tab__count">
          <template v-if="laneLimit(lane) > 0">{{ laneCount(lane) }} / {{ laneLimit(lane) }}</template>
          <template v-else>{{ laneCount(lane) }}</template>
        </span>
      </button>
    </div>
    <div
      v-if="activeLane"
      class="board-compact__lane"
      role="tabpanel"
      :aria-label="activeLane.title"
      :data-lane="activeLane.key"
      :data-column-kind="activeLane.stacked ? 'stack' : kindAttr(activeLane.lead)"
      @touchstart.passive="onSwipeStart"
      @touchend="onSwipeEnd"
    >
      <div class="row board-compact__head">
        <span class="row muted board-compact__position">
          {{ activeLaneIndex + 1 }} of {{ boardLanes.length }}
          <!-- The tab's count can't hold a control, so a stacked lane repeats it here with its hover card. -->
          <BoardLaneCount
            v-if="activeLane.stacked"
            :title="activeLane.title"
            :count="laneCount(activeLane)"
            :limit="laneLimit(activeLane)"
            :over-limit="laneOverLimit(activeLane)"
            :breakdown="laneBreakdown(activeLane)"
            unit
          />
        </span>
        <UiButton
          variant="ghost"
          type="button"
          class="board-compact__add"
          data-testid="board-compact-add"
          @click="activeLane.lead.synthetic ? emit('create') : emit('create', activeLane.lead.label)"
        >
          <IconGlyph name="plus" aria-hidden="true" />
          Add task
        </UiButton>
      </div>
      <template v-if="groupBy !== 'none'">
        <section v-for="group in compactGroups" :key="group" class="board-compact__group">
          <BoardSwimlaneHeader
            :group="group"
            :label="groupLabel(group)"
            :count="laneGroupCount(activeLane, group)"
            :statuses="groupStatusCounts(group, activeLane.columns)"
            :collapsed="collapsedGroups.has(group)"
            :member="groupBy === 'assignee'"
            @click="toggleGroup(group)"
          />
          <template v-if="!collapsedGroups.has(group)">
            <div v-for="col in activeLane.columns" :key="col.key" class="column-section" :data-section-key="col.key">
              <div v-if="activeLane.stacked" class="row column-section__head">
                <BoardSectionToggle
                  :label="col.label"
                  :collapsed="sectionCollapsed(activeLane, col)"
                  :swimlane="groupLabel(group)"
                  @click="toggleSection(col)"
                />
                <span class="muted column-section__count">{{ groupedColumnTasks(col, group).length }}</span>
              </div>
              <template v-if="!sectionCollapsed(activeLane, col)">
                <div class="col-cards">
                  <BoardCard
                    v-for="task in visibleGroupedTasks(col, group)"
                    :key="task.id"
                    compact
                    :task="task"
                    :selected="selectedTaskId === task.id"
                    :cover="cardCover(task)"
                    :due-info="taskDueInfo(task)"
                    :modified-info="taskModifiedInfo(task)"
                    :project-name="cardProjectName(task)"
                    :sprint="boardSprintHelpers"
                    @open="emit('open', $event)"
                    @actions="emit('actions', $event)"
                  />
                </div>
                <button
                  v-if="hiddenGroupedCount(col, group) > 0"
                  type="button"
                  class="show-more-btn"
                  data-testid="board-cell-more"
                  :data-hidden="hiddenGroupedCount(col, group)"
                  @click="showMoreInGroup(col, group)"
                >
                  Show {{ hiddenGroupedCount(col, group) }} more…
                </button>
              </template>
            </div>
          </template>
        </section>
        <p v-if="!compactGroups.length" class="muted board-compact__empty">No tasks</p>
        <template v-for="col in activeLane.columns" :key="`more-${col.key}`">
          <button
            v-if="unloadedCount(col) > 0 && !sectionCollapsed(activeLane, col)"
            type="button"
            class="show-more-btn"
            data-testid="board-load-more"
            @click="loadNextDonePage(col)"
          >
            Show {{ nextDonePageSize(col) }} more {{ col.label }}…
          </button>
        </template>
      </template>
      <template v-else>
        <div v-for="col in activeLane.columns" :key="col.key" class="column-section" :data-section-key="col.key">
          <div v-if="activeLane.stacked" class="row column-section__head">
            <BoardSectionToggle
              :label="col.label"
              :collapsed="sectionCollapsed(activeLane, col)"
              @click="toggleSection(col)"
            />
            <span class="muted column-section__count">{{ countOf(col) }}</span>
          </div>
          <template v-if="!sectionCollapsed(activeLane, col)">
            <div class="col-cards">
              <BoardCard
                v-for="task in visibleFlatTasks(col)"
                :key="task.id"
                compact
                :task="task"
                :selected="selectedTaskId === task.id"
                :cover="cardCover(task)"
                :due-info="taskDueInfo(task)"
                :modified-info="taskModifiedInfo(task)"
                :project-name="cardProjectName(task)"
                :sprint="boardSprintHelpers"
                @open="emit('open', $event)"
                @actions="emit('actions', $event)"
              />
              <p v-if="!columnTasks(col).length" class="muted board-compact__empty">No tasks</p>
            </div>
            <button v-if="hiddenFlatCount(col) > 0" type="button" class="show-more-btn" @click="showMore(col.key)">
              Show {{ hiddenFlatCount(col) }} more…
            </button>
          </template>
        </div>
      </template>
    </div>
  </div>
</template>

<script setup lang="ts">
import { computed, nextTick, ref, watch } from 'vue'
import type { TaskDTO } from '../../api/types'
import type { BoardCardFields } from '../../composables/board/useBoardCardFields'
import { kindAttr, type BoardColumns } from '../../composables/board/useBoardColumns'
import type { BoardCompactLanes } from '../../composables/board/useBoardCompactLanes'
import type { BoardPaging } from '../../composables/board/useBoardPaging'
import type { BoardSwimlanes } from '../../composables/board/useBoardSwimlanes'
import BoardCard from '../BoardCard.vue'
import IconGlyph from '../IconGlyph.vue'
import UiButton from '../UiButton.vue'
import BoardLaneCount from './BoardLaneCount.vue'
import BoardSectionToggle from './BoardSectionToggle.vue'
import BoardSwimlaneHeader from './BoardSwimlaneHeader.vue'

/** Compact phone board (DEV-419): one lane at a time, picked by tab or a sideways swipe. */
const props = defineProps<{
  columns: BoardColumns
  swimlanes: BoardSwimlanes
  paging: BoardPaging
  cards: BoardCardFields
  lanes: BoardCompactLanes
}>()

const emit = defineEmits<{
  (event: 'open', id: string): void
  (event: 'actions', task: TaskDTO): void
  (event: 'create', status?: string): void
}>()

const {
  boardLanes,
  columnTasks,
  countOf,
  laneCount,
  laneLimit,
  laneOverLimit,
  unloadedCount,
  nextDonePageSize,
  loadNextDonePage,
} = props.columns
const {
  groupBy,
  allGroupLabels,
  collapsedGroups,
  toggleGroup,
  groupLabel,
  groupedColumnTasks,
  groupStatusCounts,
  laneGroupCount,
  laneBreakdown,
} = props.swimlanes
const { sectionCollapsed, toggleSection } = props.swimlanes
const { visibleGroupedTasks, hiddenGroupedCount, showMoreInGroup, visibleFlatTasks, hiddenFlatCount, showMore } =
  props.paging
const { selectedTaskId, cardCover, taskDueInfo, taskModifiedInfo, cardProjectName, boardSprintHelpers } = props.cards
const { activeLane, activeLaneIndex, selectLane, stepLane, revealTab } = props.lanes

// The tabs render once the board loads; the active one may sit past the screen's edge.
const boardTabsEl = ref<HTMLElement | null>(null)
watch(boardTabsEl, (el) => {
  if (el && activeLane.value) revealTab(activeLane.value.key)
})

function onTabsKeydown(event: KeyboardEvent) {
  const delta = event.key === 'ArrowRight' ? 1 : event.key === 'ArrowLeft' ? -1 : 0
  if (!delta) return
  event.preventDefault()
  stepLane(delta)
  void nextTick(() => document.querySelector<HTMLElement>('.board-tab--active')?.focus())
}

// A sideways swipe over the cards changes the lane; mostly vertical moves stay scrolls.
let swipeStart: { x: number; y: number } | null = null
function onSwipeStart(event: TouchEvent) {
  const touch = event.touches[0]
  swipeStart = event.touches.length === 1 && touch ? { x: touch.clientX, y: touch.clientY } : null
}
function onSwipeEnd(event: TouchEvent) {
  const touch = event.changedTouches[0]
  const start = swipeStart
  swipeStart = null
  if (!start || !touch) return
  const dx = touch.clientX - start.x
  const dy = touch.clientY - start.y
  if (Math.abs(dx) < 60 || Math.abs(dx) < 2 * Math.abs(dy)) return
  stepLane(dx < 0 ? 1 : -1)
}

/** Groups with at least one task in the shown lane. */
const compactGroups = computed(() => {
  const lane = activeLane.value
  return lane ? allGroupLabels.value.filter((group) => laneGroupCount(lane, group) > 0) : []
})
</script>

<style scoped src="./boardSections.css"></style>
<style scoped>
.board-tabs {
  display: flex;
  gap: 6px;
  overflow-x: auto;
  scrollbar-width: none;
  padding: 2px 2px 8px;
  margin: 0 -2px;
}

.board-tabs::-webkit-scrollbar {
  display: none;
}

.board-tab {
  flex: 0 0 auto;
  display: inline-flex;
  align-items: center;
  gap: 6px;
  min-height: var(--control-height);
  padding: 0 12px;
  border: 1px solid var(--border);
  border-radius: var(--radius-pill);
  background: var(--color-surface, var(--bg));
  color: var(--fg);
  font: inherit;
  font-size: var(--text-sm, 0.875rem);
  white-space: nowrap;
  cursor: pointer;
}

.board-tab__count {
  color: var(--muted);
  font-variant-numeric: tabular-nums;
}

.board-tab--active {
  background: var(--color-accent);
  border-color: var(--color-accent);
  color: var(--color-accent-contrast, #fff);
  font-weight: 600;
}

.board-tab--active .board-tab__count {
  color: inherit;
  opacity: 0.85;
}

.board-tab--warn:not(.board-tab--active) {
  border-color: var(--color-warning);
}

.board-tab--warn .board-tab__count {
  color: var(--color-danger-strong);
  font-weight: 600;
}

.board-tab--active.board-tab--warn .board-tab__count {
  color: inherit;
}

.board-compact__lane {
  display: flex;
  flex-direction: column;
  gap: 4px;
  min-height: 50vh;
}

.board-compact__head {
  justify-content: space-between;
  align-items: center;
  font-size: var(--text-sm, 0.875rem);
}

.board-compact__position {
  gap: 8px;
}

.board-compact .col-cards {
  padding: 8px 0;
}

.board-compact .column-section__head {
  padding: 6px 0 0;
}

.board-compact__empty {
  margin: 0;
  padding: 8px 0;
}
</style>
