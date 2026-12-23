<template>
  <div class="board grid" :style="gridStyle" @dragend="draggingId = ''">
    <template v-if="groupBy !== 'none'">
      <template v-for="group in allGroupLabels" :key="group">
        <!-- Swimlane header spans all columns -->
        <div class="swimlane-row" :style="{ gridColumn: `1 / -1` }">
          <BoardSwimlaneHeader
            :group="group"
            :label="groupLabel(group)"
            :count="groupTotalCount(group)"
            :statuses="groupStatusCounts(group)"
            :collapsed="collapsedGroups.has(group)"
            :member="groupBy === 'assignee'"
            @click="toggleGroup(group)"
          />
        </div>
        <!-- Per-lane tasks for this group; stacked lanes keep one labelled section per status -->
        <template v-if="!collapsedGroups.has(group)">
          <div
            v-for="lane in boardLanes"
            :key="`${group}::${lane.key}`"
            class="col column-group-cell"
            :data-status="lane.stacked ? undefined : statusAttr(lane.lead)"
            :data-column-kind="lane.stacked ? 'stack' : kindAttr(lane.lead)"
            :class="{
              'over-limit': laneOverLimit(lane),
              'column-group-cell--stacked': lane.stacked,
              'drop-refused': !lane.stacked && dropRefused(lane.lead),
            }"
            @dragover.prevent="onDragOver"
            @drop.prevent="onLaneDrop(lane, $event)"
          >
            <div
              v-for="col in lane.columns"
              :key="col.key"
              class="column-section"
              :class="{ 'column-section--stacked': lane.stacked, 'drop-refused': lane.stacked && dropRefused(col) }"
              :data-section-key="col.key"
              :data-status="lane.stacked ? statusAttr(col) : undefined"
              :data-column-kind="lane.stacked ? kindAttr(col) : undefined"
            >
              <div v-if="lane.stacked" class="row column-section__head">
                <BoardSectionToggle
                  :label="col.label"
                  :collapsed="sectionCollapsed(lane, col)"
                  :swimlane="groupLabel(group)"
                  @click="toggleSection(col)"
                />
                <span class="muted column-section__count">{{ groupedColumnTasks(col, group).length }}</span>
              </div>
              <template v-if="!sectionCollapsed(lane, col)">
                <TransitionGroup name="task-list" tag="div" class="col-cards">
                  <BoardCard
                    v-for="task in visibleGroupedTasks(col, group)"
                    :key="task.id"
                    :task="task"
                    :selected="selectedTaskId === task.id"
                    :cover="cardCover(task)"
                    :due-info="taskDueInfo(task)"
                    :modified-info="taskModifiedInfo(task)"
                    :project-name="cardProjectName(task)"
                    :sprint="boardSprintHelpers"
                    @drag-start="onDragStart"
                    @open="emit('open', $event)"
                    @select="selectTask"
                  />
                  <div
                    v-if="!groupedColumnTasks(col, group).length"
                    key="__group-empty__"
                    class="muted"
                    style="padding: 4px 0; font-size: var(--text-xs, 0.75rem)"
                  >
                    —
                  </div>
                </TransitionGroup>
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
          </div>
        </template>
      </template>
      <!-- DEV-1355: done columns hold only their newest tickets; one button per column loads the next page -->
      <template v-if="lanesWithUnloaded.length">
        <div v-for="lane in boardLanes" :key="`more-${lane.key}`" class="col column-group-cell board-load-more-cell">
          <template v-for="col in lane.columns" :key="col.key">
            <button
              v-if="unloadedCount(col) > 0 && !sectionCollapsed(lane, col)"
              type="button"
              class="show-more-btn"
              data-testid="board-load-more"
              :data-status="statusAttr(col)"
              @click="loadNextDonePage(col)"
            >
              Show {{ nextDonePageSize(col) }} more {{ col.label }}…
            </button>
          </template>
        </div>
      </template>
      <!-- Lane headers at the very top (rendered first via CSS order) -->
      <BoardLaneHeader
        v-for="lane in boardLanes"
        :key="`hdr-${lane.key}`"
        grouped
        :lane="lane"
        :count="laneCount(lane)"
        :limit="laneLimit(lane)"
        :over-limit="laneOverLimit(lane)"
        :breakdown="laneBreakdown(lane)"
        :data-status="lane.stacked ? undefined : statusAttr(lane.lead)"
        :data-column-kind="lane.stacked ? 'stack' : kindAttr(lane.lead)"
        @create="emit('create', $event)"
      />
    </template>
    <template v-else>
      <div
        v-for="lane in boardLanes"
        :key="lane.key"
        class="col column"
        :data-status="lane.stacked ? undefined : statusAttr(lane.lead)"
        :data-column-kind="lane.stacked ? 'stack' : kindAttr(lane.lead)"
        :class="{
          'over-limit': laneOverLimit(lane),
          'column--stacked': lane.stacked,
          'drop-refused': !lane.stacked && dropRefused(lane.lead),
        }"
        :tabindex="lane.stacked ? undefined : 0"
        @dragover.prevent="onDragOver"
        @drop.prevent="onLaneDrop(lane, $event)"
        @keydown.enter.self.prevent="!lane.stacked && onDrop(lane.lead)"
      >
        <BoardLaneHeader
          :lane="lane"
          :count="laneCount(lane)"
          :limit="laneLimit(lane)"
          :over-limit="laneOverLimit(lane)"
          :breakdown="laneBreakdown(lane)"
          @create="emit('create', $event)"
        />
        <!-- One section per status; a single-status lane renders its cards directly -->
        <div
          v-for="col in lane.columns"
          :key="col.key"
          class="column-section"
          :class="{ 'column-section--stacked': lane.stacked, 'drop-refused': lane.stacked && dropRefused(col) }"
          :data-section-key="col.key"
          :data-status="lane.stacked ? statusAttr(col) : undefined"
          :data-column-kind="lane.stacked ? kindAttr(col) : undefined"
          :tabindex="lane.stacked ? 0 : undefined"
          @keydown.enter.self.prevent="lane.stacked && onDrop(col)"
        >
          <div v-if="lane.stacked" class="row column-section__head">
            <BoardSectionToggle
              :label="col.label"
              :collapsed="sectionCollapsed(lane, col)"
              @click="toggleSection(col)"
            />
            <span class="row" style="gap: 4px; align-items: center">
              <UiButton
                icon-only
                variant="ghost"
                class="board-col-add"
                type="button"
                :aria-label="`Add task in ${col.label}`"
                :title="`Add task in ${col.label}`"
                @click="emit('create', col.label)"
              >
                <IconGlyph name="plus" />
              </UiButton>
              <span class="muted column-section__count">{{ countOf(col) }}</span>
            </span>
          </div>
          <template v-if="!sectionCollapsed(lane, col)">
            <TransitionGroup name="task-list" tag="div" class="col-cards">
              <BoardCard
                v-for="task in visibleFlatTasks(col)"
                :key="task.id"
                :task="task"
                :selected="selectedTaskId === task.id"
                :cover="cardCover(task)"
                :due-info="taskDueInfo(task)"
                :modified-info="taskModifiedInfo(task)"
                :project-name="cardProjectName(task)"
                :sprint="boardSprintHelpers"
                @drag-start="onDragStart"
                @open="emit('open', $event)"
                @select="selectTask"
              />
              <div v-if="!columnTasks(col).length" key="__empty__" class="muted" style="padding: 8px">No tasks</div>
            </TransitionGroup>
            <button v-if="hiddenFlatCount(col) > 0" type="button" class="show-more-btn" @click="showMore(col.key)">
              Show {{ hiddenFlatCount(col) }} more…
            </button>
          </template>
        </div>
      </div>
    </template>
  </div>
</template>

<script setup lang="ts">
import { computed } from 'vue'
import type { BoardCardFields } from '../../composables/board/useBoardCardFields'
import { kindAttr, statusAttr, type BoardColumns } from '../../composables/board/useBoardColumns'
import type { BoardMoves } from '../../composables/board/useBoardMoves'
import type { BoardPaging } from '../../composables/board/useBoardPaging'
import type { BoardSwimlanes } from '../../composables/board/useBoardSwimlanes'
import BoardCard from '../BoardCard.vue'
import IconGlyph from '../IconGlyph.vue'
import UiButton from '../UiButton.vue'
import BoardLaneHeader from './BoardLaneHeader.vue'
import BoardSectionToggle from './BoardSectionToggle.vue'
import BoardSwimlaneHeader from './BoardSwimlaneHeader.vue'

/** The board's lanes side by side, with cards to drag; in swimlanes when grouped. */
const props = defineProps<{
  columns: BoardColumns
  swimlanes: BoardSwimlanes
  paging: BoardPaging
  cards: BoardCardFields
  moves: BoardMoves
}>()

const emit = defineEmits<{
  (event: 'open', id: string): void
  (event: 'create', status?: string): void
}>()

const {
  boardLanes,
  lanesWithUnloaded,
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
  groupStatusCounts,
  groupTotalCount,
  groupedColumnTasks,
  laneBreakdown,
} = props.swimlanes
const { sectionCollapsed, toggleSection } = props.swimlanes
const { visibleGroupedTasks, hiddenGroupedCount, showMoreInGroup, visibleFlatTasks, hiddenFlatCount, showMore } =
  props.paging
const { selectedTaskId, selectTask, cardCover, taskDueInfo, taskModifiedInfo, cardProjectName, boardSprintHelpers } =
  props.cards
const { draggingId, dropRefused, onDragStart, onDragOver, onDrop, onLaneDrop } = props.moves

// DEV-1059: 220px keeps five lanes beside the sidebar at 1440 px wide.
const gridStyle = computed(() => ({
  display: 'grid',
  gridTemplateColumns: `repeat(${Math.max(boardLanes.value.length, 1)}, minmax(220px, 1fr))`,
  gap: '12px',
}))
</script>

<style scoped src="./boardSections.css"></style>
<style scoped>
.board {
  align-items: flex-start;
  /* Kanban columns keep a 220px minimum width; on narrow viewports the board
     itself becomes the horizontal scroll container instead of the page. */
  overflow-x: auto;
  max-width: 100%;
  padding-bottom: 4px;
}
/* DEV-1059: a lane is a tinted strip, not a box, so the cards are the only
   boxes on the board. An over-limit lane still gets a visible border. */
.column {
  border: 1px solid transparent;
  border-radius: var(--radius-base);
  background: color-mix(in oklab, var(--color-surface) 70%, var(--color-bg));
  min-height: 200px;
  display: flex;
  flex-direction: column;
}
.column.over-limit {
  border-color: color-mix(in oklab, var(--color-danger) 40%, var(--border));
}
.board-col-add {
  min-width: var(--control-height);
  min-height: var(--control-height);
  opacity: 0;
  transition: opacity var(--duration-fast) var(--ease-standard);
}

.board-col-add:focus-visible {
  opacity: 1;
}

@media (hover: none) {
  .board-col-add {
    opacity: 1;
  }
}

/* DEV-1291: a status the dragged card's project lacks is not a drop target. */
.drop-refused {
  opacity: 0.45;
  outline: 2px dashed color-mix(in oklab, var(--color-danger) 50%, var(--border));
  outline-offset: -2px;
}
.column:focus {
  outline: 2px solid color-mix(in oklab, var(--fg) 30%, transparent);
  outline-offset: 2px;
}

/* -- Swimlane headers --------------------------------------------------- */
.swimlane-row {
  display: flex;
  align-items: center;
}

/* -- Column group cells (grouped mode) ---------------------------------- */
.column-group-cell {
  min-height: 0;
  display: flex;
  flex-direction: column;
}

/* -- Column layout: lanes and stacked statuses (DEV-130) ----------------- */
.column-section--stacked {
  display: flex;
  flex-direction: column;
}
.column-section--stacked + .column-section--stacked {
  border-top: 1px solid var(--border);
}
.column-section--stacked:focus-visible {
  outline: 2px solid color-mix(in oklab, var(--fg) 30%, transparent);
  outline-offset: -2px;
}
.column-section__head:hover .board-col-add {
  opacity: 1;
}
.column-group-cell .column-section--stacked + .column-section--stacked {
  border-top: 1px dashed var(--border);
}
</style>
