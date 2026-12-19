<template>
  <section class="col" style="gap: 16px">
    <PageHeader
      clear-label="Clear filters"
      :can-clear="hasAnyFilters"
      reload-label="Refresh board"
      :reloading="loadingConfig || loadingTasks"
      @clear="clearFilters"
      @reload="refreshAll"
    >
      <template #title>
        Boards
        <span v-if="project" class="muted app-page-header__project" :title="projectLabel(project)"
          >— {{ projectName(project) }}</span
        >
      </template>
      <template #view>
        <UiButton
          class="board-columns-button responsive-action"
          type="button"
          data-testid="board-columns-button"
          @click="columnsDialogOpen = true"
        >
          <IconGlyph name="columns" aria-hidden="true" />
          <span class="responsive-action__label">Columns</span>
        </UiButton>
        <ColumnsMenu
          :open="fieldsMenuOpen"
          :options="boardFieldsOptions"
          :is-visible="boardFields.isVisible"
          :set-visible="boardFields.toggleColumn"
          label="Card fields"
          @update:open="fieldsMenuOpen = $event"
          @reset="boardFields.resetColumns"
        >
          <template #trigger="{ open, toggle }">
            <UiButton
              class="board-fields-button responsive-action"
              type="button"
              aria-label="Configure card fields"
              title="Choose which fields appear on cards"
              :aria-expanded="open"
              @click="toggle"
            >
              <IconGlyph name="list" aria-hidden="true" />
              <span class="responsive-action__label">Fields</span>
            </UiButton>
          </template>
        </ColumnsMenu>
      </template>
    </PageHeader>

    <div class="filter-card">
      <FilterBar
        ref="filterBarRef"
        :statuses="statuses"
        :priorities="priorities"
        :types="types"
        :sprint-options="sprintFilterOptions"
        :release-options="releaseFilterOptions"
        :tag-options="filterOptions.tags"
        :assignee-options="filterOptions.assignees"
        :custom-field-values="filterOptions.customFieldValues"
        :custom-field-options="availableCustomFields"
        :value="filterPayload"
        :show-status="false"
        :show-order="false"
        emit-project-key
        storage-key="lotar.boards.filter"
        @update:value="onFilterUpdate"
      >
        <!-- On a phone, Group by and Sort by move into the filter panel's View options (DEV-419) -->
        <template #[filterBarSlot]>
          <label class="toolbar-field">
            <span class="toolbar-field__label">Group by</span>
            <select v-model="groupBy" class="input toolbar-select" data-testid="board-groupby">
              <option value="none">None</option>
              <option v-if="!project" value="project">Project</option>
              <option value="assignee">Assignee</option>
              <option value="priority">Priority</option>
              <option value="type">Type</option>
              <option value="parent">Parent</option>
              <option v-for="name in groupByFieldNames" :key="name" :value="`field:${name}`">
                {{ groupByFieldLabels.get(name) }}
              </option>
            </select>
          </label>
          <div class="board-chips-row__sort">
            <label class="toolbar-field">
              <span class="toolbar-field__label">Sort by</span>
              <select
                :value="boardSort.effectiveKey.value"
                class="input toolbar-select"
                data-testid="board-sortby"
                @change="boardSort.setKey(($event.target as HTMLSelectElement).value as BoardSortKey)"
              >
                <option v-for="option in boardSort.options.value" :key="option.value" :value="option.value">
                  {{ option.label }}
                </option>
              </select>
            </label>
            <UiButton
              icon-only
              type="button"
              class="board-chips-row__sortdir"
              data-testid="board-sortdir"
              :disabled="!boardSort.directional.value"
              :aria-label="sortDirLabel"
              :title="sortDirLabel"
              @click="boardSort.toggleDir()"
            >
              <IconGlyph :name="boardSort.dir.value === 'asc' ? 'chevron-up' : 'chevron-down'" aria-hidden="true" />
            </UiButton>
          </div>
        </template>
      </FilterBar>
    </div>

    <div v-if="loadError && items.length" class="card refresh-error" role="alert">
      <span class="refresh-error__message">Board refresh failed: {{ loadError }}</span>
      <UiButton variant="ghost" type="button" :disabled="loadingTasks" @click="refreshBoardTasks()">Retry</UiButton>
    </div>

    <div
      v-if="!initialLoading && hiddenColumns.length"
      class="row board-hidden-note muted"
      data-testid="board-hidden-columns"
    >
      <span>
        {{ hiddenColumns.length }} {{ hiddenColumns.length === 1 ? 'column' : 'columns' }} hidden ({{
          hiddenColumns.map((col) => col.label).join(', ')
        }}) · {{ hiddenTaskCount }} {{ hiddenTaskCount === 1 ? 'task' : 'tasks' }}
      </span>
      <UiButton class="board-hidden-note__action" variant="ghost" type="button" @click="boardLayout.showAll()"
        >Show all</UiButton
      >
    </div>

    <div v-if="initialLoading" style="margin: 12px 0">
      <UiLoader>Loading board…</UiLoader>
      <p v-if="loadProgress" class="muted board-load-progress" data-testid="board-load-progress">
        <progress :value="loadProgress.loaded" :max="loadProgress.total" />
        {{ loadProgress.loaded.toLocaleString() }} of {{ loadProgress.total.toLocaleString() }} tickets
      </p>
    </div>

    <div v-else-if="loadError && !items.length" style="margin: 12px 0">
      <UiEmptyState
        title="We couldn't load board tasks"
        :description="loadError"
        primary-label="Retry"
        @primary="refreshBoardTasks()"
      />
    </div>

    <div v-else-if="!project && !loadingProjects && !projects.length">
      <UiEmptyState title="No projects yet" description="Add a task to create a project; its board shows here." />
    </div>

    <!-- DEV-419: on a phone, one board column at a time; tabs or a sideways swipe change it -->
    <div v-else-if="compactLayout" class="board-compact" data-testid="board-compact">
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
          <span class="muted">{{ activeLaneIndex + 1 }} of {{ boardLanes.length }}</span>
          <UiButton
            variant="ghost"
            type="button"
            class="board-compact__add"
            data-testid="board-compact-add"
            @click="activeLane.lead.synthetic ? openCreateInBoard() : openCreateInStatus(activeLane.lead.label)"
          >
            <IconGlyph name="plus" aria-hidden="true" />
            Add task
          </UiButton>
        </div>
        <template v-if="groupBy !== 'none'">
          <section v-for="group in compactGroups" :key="group" class="board-compact__group">
            <button
              type="button"
              class="swimlane-header"
              :class="{ collapsed: collapsedGroups.has(group) }"
              @click="toggleGroup(group)"
            >
              <span class="swimlane-chevron" :class="{ open: !collapsedGroups.has(group) }">▶</span>
              <span
                v-if="groupBy === 'assignee'"
                class="member-badge"
                :style="{ background: memberColor(group === '(none)' ? '' : group) }"
                :title="group"
                >{{ memberInitials(group === '(none)' ? '' : group) }}</span
              >
              <span class="swimlane-label">{{ groupLabel(group) }}</span>
              <span class="muted swimlane-count">{{ laneGroupCount(activeLane, group) }}</span>
            </button>
            <template v-if="!collapsedGroups.has(group)">
              <div v-for="col in activeLane.columns" :key="col.key" class="column-section" :data-section-key="col.key">
                <div v-if="activeLane.stacked" class="column-section__label muted">{{ col.label }}</div>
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
                    @open="openTask"
                    @actions="openCardActions"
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
              </div>
            </template>
          </section>
          <p v-if="!compactGroups.length" class="muted board-compact__empty">No tasks</p>
          <template v-for="col in activeLane.columns" :key="`more-${col.key}`">
            <button
              v-if="unloadedCount(col) > 0"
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
              <span class="column-section__label muted">{{ col.label }}</span>
              <span class="muted column-section__count">{{ countOf(col) }}</span>
            </div>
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
                @open="openTask"
                @actions="openCardActions"
              />
              <p v-if="!columnTasks(col).length" class="muted board-compact__empty">No tasks</p>
            </div>
            <button v-if="hiddenFlatCount(col) > 0" type="button" class="show-more-btn" @click="showMore(col.key)">
              Show {{ hiddenFlatCount(col) }} more…
            </button>
          </div>
        </template>
      </div>
    </div>

    <div v-else class="board grid" :style="gridStyle" @dragend="draggingId = ''">
      <template v-if="groupBy !== 'none'">
        <template v-for="group in allGroupLabels" :key="group">
          <!-- Swimlane header spans all columns -->
          <div class="swimlane-row" :style="{ gridColumn: `1 / -1` }">
            <button
              type="button"
              class="swimlane-header"
              :class="{ collapsed: collapsedGroups.has(group) }"
              @click="toggleGroup(group)"
            >
              <span class="swimlane-chevron" :class="{ open: !collapsedGroups.has(group) }">▶</span>
              <span
                v-if="groupBy === 'assignee'"
                class="member-badge"
                :style="{ background: memberColor(group === '(none)' ? '' : group) }"
                :title="group"
                >{{ memberInitials(group === '(none)' ? '' : group) }}</span
              >
              <span class="swimlane-label">{{ groupLabel(group) }}</span>
              <span class="muted swimlane-count">{{ groupTotalCount(group) }}</span>
            </button>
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
                <div v-if="lane.stacked" class="column-section__label muted">{{ col.label }}</div>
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
                    @open="openTask"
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
              </div>
            </div>
          </template>
        </template>
        <!-- DEV-1355: done columns hold only their newest tickets; one button per column loads the next page -->
        <template v-if="lanesWithUnloaded.length">
          <div v-for="lane in boardLanes" :key="`more-${lane.key}`" class="col column-group-cell board-load-more-cell">
            <template v-for="col in lane.columns" :key="col.key">
              <button
                v-if="unloadedCount(col) > 0"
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
        <div
          v-for="lane in boardLanes"
          :key="`hdr-${lane.key}`"
          class="col-header row board-col-header lane-header"
          :class="{ 'lane-header--stacked': lane.stacked }"
          :data-status="lane.stacked ? undefined : statusAttr(lane.lead)"
          :data-column-kind="lane.stacked ? 'stack' : kindAttr(lane.lead)"
          style="justify-content: space-between; align-items: center; gap: 8px"
        >
          <strong class="lane-header__title" :title="lane.title">{{ lane.title }}</strong>
          <span class="row" style="gap: 6px; align-items: center">
            <UiButton
              v-if="!lane.stacked"
              icon-only
              variant="ghost"
              class="board-col-add"
              type="button"
              :aria-label="lane.lead.synthetic ? 'Add task' : `Add task in ${lane.lead.label}`"
              :title="lane.lead.synthetic ? 'Add task' : `Add task in ${lane.lead.label}`"
              @click="lane.lead.synthetic ? openCreateInBoard() : openCreateInStatus(lane.lead.label)"
            >
              <IconGlyph name="plus" />
            </UiButton>
            <details
              v-else
              class="lane-add-menu"
              @keydown.escape="($event.currentTarget as HTMLDetailsElement).open = false"
            >
              <summary
                class="btn ghost icon-only board-col-add"
                :aria-label="`Add task in ${lane.title}`"
                :title="`Add task in ${lane.title}`"
              >
                <IconGlyph name="plus" />
              </summary>
              <div class="card lane-add-menu__list">
                <button
                  v-for="col in lane.columns"
                  :key="col.key"
                  type="button"
                  class="lane-add-menu__item"
                  @click="
                    ($event) => {
                      closeMenu($event)
                      openCreateInStatus(col.label)
                    }
                  "
                >
                  Add in {{ col.label }}
                </button>
              </div>
            </details>
            <span class="muted lane-header__count" :class="{ warn: laneOverLimit(lane) }">
              <template v-if="laneLimit(lane) > 0">{{ laneCount(lane) }} / {{ laneLimit(lane) }}</template>
              <template v-else>{{ laneCount(lane) }}</template>
            </span>
          </span>
        </div>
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
          <div
            class="col-header row lane-header"
            :class="{ 'lane-header--stacked': lane.stacked }"
            style="justify-content: space-between; align-items: center; gap: 8px"
          >
            <strong class="lane-header__title" :title="lane.title">{{ lane.title }}</strong>
            <span class="row" style="gap: 6px; align-items: center">
              <UiButton
                v-if="!lane.stacked"
                icon-only
                variant="ghost"
                class="board-col-add"
                type="button"
                :aria-label="lane.lead.synthetic ? 'Add task' : `Add task in ${lane.lead.label}`"
                :title="lane.lead.synthetic ? 'Add task' : `Add task in ${lane.lead.label}`"
                @click="lane.lead.synthetic ? openCreateInBoard() : openCreateInStatus(lane.lead.label)"
              >
                <IconGlyph name="plus" />
              </UiButton>
              <details
                v-else
                class="lane-add-menu"
                @keydown.escape="($event.currentTarget as HTMLDetailsElement).open = false"
              >
                <summary
                  class="btn ghost icon-only board-col-add"
                  :aria-label="`Add task in ${lane.title}`"
                  :title="`Add task in ${lane.title}`"
                >
                  <IconGlyph name="plus" />
                </summary>
                <div class="card lane-add-menu__list">
                  <button
                    v-for="col in lane.columns"
                    :key="col.key"
                    type="button"
                    class="lane-add-menu__item"
                    @click="
                      ($event) => {
                        closeMenu($event)
                        openCreateInStatus(col.label)
                      }
                    "
                  >
                    Add in {{ col.label }}
                  </button>
                </div>
              </details>
              <span class="muted lane-header__count" :class="{ warn: laneOverLimit(lane) }">
                <template v-if="laneLimit(lane) > 0">{{ laneCount(lane) }} / {{ laneLimit(lane) }}</template>
                <template v-else>{{ laneCount(lane) }}</template>
              </span>
            </span>
          </div>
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
              <span class="column-section__label muted">{{ col.label }}</span>
              <span class="row" style="gap: 4px; align-items: center">
                <UiButton
                  icon-only
                  variant="ghost"
                  class="board-col-add"
                  type="button"
                  :aria-label="`Add task in ${col.label}`"
                  :title="`Add task in ${col.label}`"
                  @click="openCreateInStatus(col.label)"
                >
                  <IconGlyph name="plus" />
                </UiButton>
                <span class="muted column-section__count">{{ countOf(col) }}</span>
              </span>
            </div>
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
                @open="openTask"
                @select="selectTask"
              />
              <div v-if="!columnTasks(col).length" key="__empty__" class="muted" style="padding: 8px">No tasks</div>
            </TransitionGroup>
            <button v-if="hiddenFlatCount(col) > 0" type="button" class="show-more-btn" @click="showMore(col.key)">
              Show {{ hiddenFlatCount(col) }} more…
            </button>
          </div>
        </div>
      </template>
    </div>
    <UiModal
      :open="cardActionsTask !== null"
      :aria-label="cardActionsTask ? `Actions for ${cardActionsTask.id}` : 'Task actions'"
      size="sm"
      @close="cardActionsTask = null"
    >
      <div v-if="cardActionsTask" class="card-actions" data-testid="board-card-actions-dialog">
        <header class="row card-actions__header">
          <div class="card-actions__title">
            <span class="muted">{{ cardActionsTask.id }}</span>
            <strong>{{ cardActionsTask.title }}</strong>
          </div>
          <UiButton
            variant="ghost"
            icon-only
            type="button"
            aria-label="Close dialog"
            title="Close dialog"
            @click="cardActionsTask = null"
          >
            <IconGlyph name="close" />
          </UiButton>
        </header>
        <p class="muted card-actions__label">Move to</p>
        <div class="card-actions__list" role="group" aria-label="Move to">
          <button
            v-for="col in moveTargets"
            :key="col.key"
            type="button"
            class="card-actions__item"
            :aria-pressed="isCurrentStatus(cardActionsTask, col)"
            :disabled="!statusAllowed(cardActionsTask.id, col)"
            :title="statusAllowed(cardActionsTask.id, col) ? undefined : refusedMessage(cardActionsTask.id, col)"
            @click="moveFromSheet(col)"
          >
            <span>{{ col.label }}</span>
            <IconGlyph v-if="isCurrentStatus(cardActionsTask, col)" name="check" aria-hidden="true" />
            <span v-else-if="!statusAllowed(cardActionsTask.id, col)" class="muted card-actions__refused"
              >not in {{ projectOf(cardActionsTask.id) }}</span
            >
            <span v-else class="muted">{{ countOf(col) }}</span>
          </button>
        </div>
        <UiButton type="button" class="card-actions__open" @click="openFromSheet">Open task</UiButton>
      </div>
    </UiModal>
    <BoardColumnsDialog
      :open="columnsDialogOpen"
      :statuses="layoutStatuses"
      :layout="boardLayout.layout.value"
      @close="columnsDialogOpen = false"
      @apply="applyColumnsLayout"
    />
  </section>
</template>

<script setup lang="ts">
import { errorMessage } from '../utils/errors'
import { useProjectNames } from '../composables/useProjectNames'
import PageHeader from '../components/PageHeader.vue'
import { computed, nextTick, onMounted, onUnmounted, ref, shallowRef, watch } from 'vue'
import { useRoute } from 'vue-router'
import { api } from '../api/client'
import type { TaskDTO, TaskListFilter } from '../api/types'
import FilterBar from '../components/FilterBar.vue'
import { firstPreviewImage } from '../utils/taskAttachments'
import { track } from '../utils/reactivity'
import BoardCard from '../components/BoardCard.vue'
import ColumnsMenu from '../components/ColumnsMenu.vue'
import IconGlyph from '../components/IconGlyph.vue'
import { showToast } from '../components/toast'
import UiButton from '../components/UiButton.vue'
import UiEmptyState from '../components/UiEmptyState.vue'
import UiLoader from '../components/UiLoader.vue'
import UiModal from '../components/UiModal.vue'
import { BUILTIN_COLUMNS, useColumns, provideColumnStore } from '../composables/useColumns'
import { useCompactLayout } from '../composables/useCompactLayout'
import { useBoardSort, type BoardSortKey } from '../composables/useBoardSort'
import {
  computeBoardLanes,
  unionStatuses,
  useBoardLayout,
  type BoardLane,
  type BoardLayout,
} from '../composables/useBoardLayout'
import BoardColumnsDialog from '../components/BoardColumnsDialog.vue'
import {
  completionStatusKey,
  ensureCompletionPolicy,
  forgetFailedCompletionPolicies,
  normalizeStatusKey,
  projectStatusesFor,
  useCompletionPolicy,
} from '../composables/useCompletionPolicy'
import { useConfig } from '../composables/useConfig'
import { useFilterOptions } from '../composables/useFilterOptions'
import { buildServerFilter, useProjectFilterSync } from '../composables/useFilterBuilder'
import { serializeFilterToken } from '../composables/useFilterGrammar'
import { MS_PER_DAY } from '../utils/date'
import {
  sessionGetJson,
  sessionSetJson,
  storageGet,
  storageGetJson,
  storageSet,
  storageSetJson,
} from '../utils/storage'
import { useProjects } from '../composables/useProjects'
import { useSprintFormatting } from '../composables/useSprintFormatting'
import { useSprintFilterOptions, useSprints } from '../composables/useSprints'
import { useReleaseFilterOptions, useReleases } from '../composables/useReleases'
import { useTaskPanelController } from '../composables/useTaskPanelController'
import { useTaskStore, type TaskQueryHandle } from '../composables/useTaskStore'
import { parseTaskDate, startOfLocalDay } from '../utils/date'
import { memberColor, memberInitials } from '../utils/member'
import { statusEnteredAt } from '../utils/taskHistory'
import { filtersFromQuery } from '../utils/overlayQuery'
import { customFieldValues } from '../utils/customFields'
import { compareVersionText } from '../utils/versions'
import { fieldLabels, projectOf } from '../utils/text'
import { useListKeyNavigation } from '../composables/useListKeyNavigation'

const { projectName, projectLabel } = useProjectNames()
const route = useRoute()
// DEV-198: j / k move through the cards; Enter opens the focused one.
useListKeyNavigation('[data-board-card]')
const { projects, refresh: refreshProjects, loading: loadingProjects } = useProjects()
const {
  statuses,
  priorities,
  types,
  offeredCustomFields: availableCustomFields,
  refresh: refreshConfig,
  loading: loadingConfig,
  scope: configScope,
  tags: configuredTags,
  members,
  versionFields,
} = useConfig()
const { sprints, refresh: refreshSprints } = useSprints()
const store = useTaskStore()
// DEV-65: read the board's keyed query so other consumers (panel, routes in
// flight) cannot overwrite this board's results, and so SSE-triggered
// authoritative refreshes keep this membership current while mounted.
const boardQuery = shallowRef<TaskQueryHandle | null>(null)
let activeQueryHandle: TaskQueryHandle | null = null
/** Switch to `handle` unless a query with its key is already active; returns the active query. */
function adoptQuery(handle: TaskQueryHandle): TaskQueryHandle {
  if (activeQueryHandle?.key === handle.key) return activeQueryHandle
  activeQueryHandle?.release()
  activeQueryHandle = handle
  handle.retain()
  boardQuery.value = handle
  return handle
}
// DEV-1355: tickets in done statuses load per status, capped to the most
// recently modified DONE_PAGE_SIZE (more on "Show more"); the server's total
// counts the rest. One query per status, across the board's projects, keyed
// by the status's normalized key (a column's `norm`).
const DONE_PAGE_SIZE = 100
const doneQueries = shallowRef<Map<string, TaskQueryHandle>>(new Map())
// Projects whose done statuses are unknown load in full, one query each.
const fullQueries = shallowRef<Map<string, TaskQueryHandle>>(new Map())
const allQueries = computed(() =>
  [boardQuery.value, ...doneQueries.value.values(), ...fullQueries.value.values()].filter((query) => query !== null),
)
const loadingTasks = computed(() => allQueries.value.some((query) => query.status.value === 'loading'))
const loadError = computed(() => allQueries.value.map((query) => query.error.value).find(Boolean) ?? null)
/** DEV-1400: the tickets the running loads have received, of those they will load; null when nothing pages. */
const loadProgress = computed(() => {
  let loaded = 0
  let total = 0
  for (const query of allQueries.value) {
    const progress = query.progress.value
    if (!progress) continue
    loaded += progress.loaded
    total += progress.total
  }
  return total > loaded ? { loaded, total } : null
})
/** Each done status's loaded tickets and the server's total. */
const doneColumns = computed(() => {
  const out = new Map<string, { rows: TaskDTO[]; total: number }>()
  for (const [key, handle] of doneQueries.value) out.set(key, { rows: handle.tasks.value, total: handle.total.value })
  return out
})
const items = computed(() => {
  const open = boardQuery.value?.tasks.value ?? []
  if (!doneQueries.value.size && !fullQueries.value.size) return open
  // A ticket that just changed status can sit in two queries until both refresh.
  const seen = new Set<string>()
  const out: TaskDTO[] = []
  const add = (tasks: readonly TaskDTO[]) => {
    for (const task of tasks) {
      if (seen.has(task.id)) continue
      seen.add(task.id)
      out.push(task)
    }
  }
  add(open)
  for (const { rows } of doneColumns.value.values()) add(rows)
  for (const query of fullQueries.value.values()) add(query.tasks.value)
  return out
})
// DEV-21: shared per-project completion policy (terminal statuses, due
// buckets) resolved from server config; never re-inferred client-side.
const completion = useCompletionPolicy({ tasks: () => items.value })
const { openTaskPanel } = useTaskPanelController()

const project = ref<string>(route.query.project ? String(route.query.project) : '')
const filterOptions = useFilterOptions(
  () => items.value,
  () => project.value,
  {
    scope: () => configScope.value,
    tags: () => configuredTags.value,
    members: () => members.value,
    versionFields: () => versionFields.value,
  },
)
const draggingId = ref<string>('')
// The URL's filters apply, as on the Tasks list (DEV-1448).
const filter = ref<Record<string, string>>(filtersFromQuery(route.query, ['project']))
const filterBarRef = ref<{ clear?: () => void } | null>(null)
const columnsDialogOpen = ref(false)
const fieldsMenuOpen = ref(false)
const filterPayload = computed(() => ({
  ...filter.value,
  ...(project.value || Object.prototype.hasOwnProperty.call(route.query, 'project') ? { project: project.value } : {}),
}))
const {
  hasFilters,
  onFilterUpdate,
  clearFilters: clearFiltersAction,
} = useProjectFilterSync(project, filter, {
  routePath: '/boards',
})

const { sprintLabel, sprintStateClass, sprintTooltip } = useSprintFormatting(sprints)

const sprintFilterOptions = useSprintFilterOptions(sprints)
const { releases: releaseList } = useReleases()
const releaseFilterOptions = useReleaseFilterOptions(releaseList)

// -- Swimlane group-by (persisted per project) ----------------------------
// `field:<name>` groups by a custom field (DEV-394).
// `parent` groups by the parent task (DEV-1061).
// `project` groups the all-projects board by project (DEV-1291).
type GroupByMode = 'none' | 'assignee' | 'priority' | 'type' | 'parent' | 'project' | `field:${string}`
function groupByKey() {
  return project.value ? `lotar.boardGroupBy::${project.value}` : 'lotar.boardGroupBy'
}
function loadGroupBy(): GroupByMode {
  const v = storageGet(groupByKey())
  if (v === 'assignee' || v === 'priority' || v === 'type' || v === 'parent') return v
  if (v === 'project' && !project.value) return v
  if (v?.startsWith('field:') && v.length > 'field:'.length) return v as GroupByMode
  return 'none'
}
const groupBy = ref<GroupByMode>(loadGroupBy())
const groupByField = computed(() => (groupBy.value.startsWith('field:') ? groupBy.value.slice('field:'.length) : ''))
// A saved field stays selectable while the config loads or after it is undeclared.
const groupByFieldNames = computed(() => {
  const names = availableCustomFields.value.filter((name) => name !== '*')
  const current = groupByField.value
  return current && !names.some((name) => name.toLowerCase() === current.toLowerCase()) ? [...names, current] : names
})
// Built-in Group by choices count as taken labels, so a field `type` reads `Type (type)`.
const GROUP_BY_BUILTIN_LABELS = ['None', 'Project', 'Assignee', 'Priority', 'Type', 'Parent']
const groupByFieldLabels = computed(() => fieldLabels(groupByFieldNames.value, GROUP_BY_BUILTIN_LABELS))
const groupByVersionField = computed(() =>
  versionFields.value.some((name) => name.toLowerCase() === groupByField.value.toLowerCase()),
)
function saveGroupBy() {
  storageSet(groupByKey(), groupBy.value)
}

// -- Card order (DEV-180, persisted per project) --------------------------
const boardSort = useBoardSort(project, filter)
const sortDirLabel = computed(() => {
  if (!boardSort.directional.value) return 'Sprint order follows the Sprints page'
  return boardSort.dir.value === 'asc'
    ? 'Ascending order (click for descending)'
    : 'Descending order (click for ascending)'
})

// -- Initial loading --------------------------------------------------------
// Per-current-handle first load: the loader covers the loading, queued-idle,
// and config phases of a key without a snapshot. A background refresh of an
// established key (hasSnapshot) keeps the grid mounted.
const initialLoading = computed(() => {
  const query = boardQuery.value
  if (!query || query.hasSnapshot.value || query.error.value) return false
  return loadingConfig.value || query.status.value === 'loading' || query.status.value === 'idle'
})

// -- Ticket highlight on single click -------------------------------------
const selectedTaskId = ref('')
function selectTask(id: string) {
  selectedTaskId.value = selectedTaskId.value === id ? '' : id
}

// -- Collapsible groups (persisted per project and grouping) ---------------
function collapsedKey() {
  return `lotar.boardCollapsed::${project.value}::${groupBy.value}`
}
function loadCollapsed(): Set<string> {
  const saved = storageGetJson(collapsedKey())
  return new Set(Array.isArray(saved) ? saved.filter((label): label is string => typeof label === 'string') : [])
}
const collapsedGroups = ref<Set<string>>(loadCollapsed())
function setCollapsed(next: Set<string>) {
  collapsedGroups.value = next
  storageSetJson(collapsedKey(), [...next])
}
function toggleGroup(label: string) {
  const next = new Set(collapsedGroups.value)
  if (next.has(label)) next.delete(label)
  else next.add(label)
  setCollapsed(next)
}

// -- Progressive disclosure (virtual scrolling) ---------------------------
// "Show more" is kept for this tab while the filter is unchanged, so leaving
// and returning to the board keeps the expanded columns.
const COLUMN_PAGE_SIZE = 30
function expansionKey() {
  return `lotar.boardExpansion::${project.value}`
}
function filterSignature() {
  return JSON.stringify(Object.entries(filter.value).sort(([a], [b]) => (a < b ? -1 : a > b ? 1 : 0)))
}
function loadExpansion(): Record<string, number> {
  // Written by this page; a stale or hand-edited entry for another filter is ignored.
  const saved = sessionGetJson(expansionKey()) as { filter?: unknown; columns?: Record<string, number> } | null
  return saved?.filter === filterSignature() && saved.columns ? saved.columns : {}
}
const columnExpansion = ref<Record<string, number>>(loadExpansion())
function visibleLimit(st: string): number {
  return columnExpansion.value[st] || COLUMN_PAGE_SIZE
}
function showMore(st: string) {
  columnExpansion.value = { ...columnExpansion.value, [st]: visibleLimit(st) + COLUMN_PAGE_SIZE }
  sessionSetJson(expansionKey(), { filter: filterSignature(), columns: columnExpansion.value })
  // Past the loaded tickets: load the column's next page.
  const col = boardColumns.value.find((column) => column.key === st)
  if (col && visibleLimit(st) > columnTasks(col).length) loadNextDonePage(col)
}
// DEV-1400: a swimlane cell starts smaller than a column, as lanes multiply the cards.
const SWIMLANE_PAGE_SIZE = 10
function cellExpansionKey(col: BoardColumnDescriptor, group: string): string {
  return `${col.key}::${group}`
}
function visibleCellLimit(col: BoardColumnDescriptor, group: string): number {
  return columnExpansion.value[cellExpansionKey(col, group)] || SWIMLANE_PAGE_SIZE
}
function showMoreInGroup(col: BoardColumnDescriptor, group: string) {
  const key = cellExpansionKey(col, group)
  columnExpansion.value = { ...columnExpansion.value, [key]: visibleCellLimit(col, group) + COLUMN_PAGE_SIZE }
  sessionSetJson(expansionKey(), { filter: filterSignature(), columns: columnExpansion.value })
}
/** Re-read for the current project and filter (empty unless saved for it). */
function resetExpansion() {
  columnExpansion.value = loadExpansion()
}

function startOfDay(date: Date) {
  return startOfLocalDay(date)
}

function parseDateLike(value?: string | null) {
  return parseTaskDate(value)
}

function taskDueInfo(task: TaskDTO): { label: string; overdue: boolean } {
  const raw = (task.due_date || '').trim()
  if (!raw) return { label: '', overdue: false }
  const parsed = parseDateLike(raw)
  if (!parsed) return { label: raw, overdue: false }

  const today = startOfDay(new Date())
  const due = startOfDay(parsed)
  const diffDays = Math.round((due.getTime() - today.getTime()) / MS_PER_DAY)
  const sameYear = parsed.getFullYear() === today.getFullYear()
  const dateLabel = parsed.toLocaleDateString(undefined, {
    month: 'short',
    day: 'numeric',
    year: sameYear ? undefined : 'numeric',
  })
  if (diffDays < 0) {
    // Shared server-basis predicate (terminal tasks are never overdue;
    // stale authoritative buckets follow the server day, not this local
    // diffDays) — keeps the card label consistent with hover/table/sprints.
    const overdue = completion.isTaskOverdue(task)
    return { label: overdue ? `Overdue ${dateLabel}` : `Due ${dateLabel}`, overdue }
  }
  return { label: `Due ${dateLabel}`, overdue: false }
}

function taskModifiedInfo(task: TaskDTO): string {
  const raw = (task.modified || '').trim()
  if (!raw) return ''
  let parsed: Date | null
  try {
    const d = new Date(raw)
    parsed = Number.isFinite(d.getTime()) ? d : null
  } catch {
    parsed = null
  }
  if (!parsed) return `Updated ${raw}`
  const now = new Date()
  const sameYear = parsed.getFullYear() === now.getFullYear()
  const dateLabel = parsed.toLocaleDateString(undefined, {
    month: 'short',
    day: 'numeric',
    year: sameYear ? undefined : 'numeric',
  })
  return `Updated ${dateLabel}`
}

const hasAnyFilters = computed(() => hasFilters.value || groupBy.value !== 'none')

function clearFilters() {
  clearFiltersAction(filterBarRef)
  groupBy.value = 'none'
  saveGroupBy()
  collapsedGroups.value = new Set()
}

/**
 * How the board loads done statuses (DEV-1355): each done status of its
 * projects (all projects: their union, each asked once across projects), and
 * the projects that load in full so nothing is hidden: those whose done
 * statuses are unknown (config failed, or none configured), and those that
 * use another project's done status as an open one.
 */
async function boardDonePlan(scope: string | undefined): Promise<{ statuses: string[]; fullProjects: string[] }> {
  const prefixes = scope ? [scope] : projects.value.map((item) => item.prefix)
  await Promise.all(prefixes.map((prefix) => ensureCompletionPolicy(prefix)))
  const labels = new Map<string, string>()
  for (const prefix of prefixes) {
    for (const label of completion.doneLabelsFor(prefix)) {
      if (!labels.has(normalizeStatusKey(label))) labels.set(normalizeStatusKey(label), label)
    }
  }
  const fullProjects = prefixes.filter((prefix) => {
    const done = new Set(completion.doneLabelsFor(prefix).map((label) => normalizeStatusKey(label)))
    if (!done.size) return true
    return (projectStatusesFor(prefix) ?? []).some((status) => {
      const key = normalizeStatusKey(status)
      return labels.has(key) && !done.has(key)
    })
  })
  return { statuses: [...labels.values()], fullProjects }
}

/** Retain the queries new in `next`, release those it dropped. */
function swapQueries(current: Map<string, TaskQueryHandle>, next: Map<string, TaskQueryHandle>) {
  for (const [key, handle] of current) {
    if (next.get(key)?.key !== handle.key) handle.release()
  }
  for (const [key, handle] of next) {
    if (current.get(key)?.key !== handle.key) handle.retain()
  }
}
function setDoneQueries(next: Map<string, TaskQueryHandle>, full: Map<string, TaskQueryHandle> = new Map()) {
  swapQueries(doneQueries.value, next)
  swapQueries(fullQueries.value, full)
  doneQueries.value = next
  fullQueries.value = full
}

let boardTasksSeq = 0
// The server filter of the latest load, so a filter change that doesn't change it asks nothing (DEV-1396).
let boardTasksKey = ''

async function refreshBoardTasks(snapshot?: Record<string, string>) {
  const seq = ++boardTasksSeq
  // Without a project the query spans every project (DEV-1291).
  const raw = snapshot ?? filter.value
  const { serverFilter } = buildServerFilter(raw, project.value)
  boardTasksKey = JSON.stringify(serverFilter)
  const plan = await boardDonePlan(serverFilter.project || undefined)
  if (seq !== boardTasksSeq) return
  if (!plan.statuses.length) {
    setDoneQueries(new Map())
    // Refresh failures surface through the query's error state (loadError);
    // previously they were swallowed by the shared status with stale rows left behind.
    await adoptQuery(store.getQuery(serverFilter)).refresh()
    return
  }
  // Open statuses load in full; each done status the filter allows, capped
  // to its first page on every load (later pages on request). Projects that
  // load in full are left out of both, so their tickets load once.
  const fallback = plan.fullProjects.map((prefix) => `-${serializeFilterToken('project', prefix)}`)
  const scoped = (filter: TaskListFilter, tokens: string[]): TaskListFilter => {
    const query = [filter.query, ...tokens].filter(Boolean).join(' ')
    return query ? { ...filter, query } : filter
  }
  const exclusions = plan.statuses.map((label) => `-${serializeFilterToken('status', label)}`)
  const openFilter = scoped(serverFilter, [...exclusions, ...fallback])
  const wanted = serverFilter.status?.map((status) => normalizeStatusKey(status))
  const next = new Map<string, TaskQueryHandle>()
  for (const label of plan.statuses) {
    const key = normalizeStatusKey(label)
    if (wanted && !wanted.includes(key)) continue
    // Newest first; without a project the server matches the status in every project.
    const doneFilter: TaskListFilter = {
      ...scoped(serverFilter, fallback),
      status: [label],
      sort_by: 'modified',
      order: 'desc',
    }
    next.set(key, store.getQuery(doneFilter, { rowLimit: DONE_PAGE_SIZE }))
  }
  const full = new Map<string, TaskQueryHandle>()
  for (const prefix of plan.fullProjects) full.set(prefix, store.getQuery({ ...serverFilter, project: prefix }))
  setDoneQueries(next, full)
  const open = adoptQuery(store.getQuery(openFilter))
  await Promise.all([open, ...next.values(), ...full.values()].map((query) => query.refresh()))
}

/**
 * Done tickets of a column the server counted but the board doesn't show yet.
 * A column with card rules (DEV-130) counts only those its rules would show:
 * up to its `maxVisible`, none once its oldest shown ticket is past `maxAgeDays`.
 */
function unloadedCount(col: BoardColumnDescriptor): number {
  const done = col.synthetic ? undefined : doneColumns.value.get(col.norm)
  if (!done) return 0
  let unloaded = Math.max(0, done.total - done.rows.length)
  const rules = cardRules.value.get(col.label)
  if (rules?.maxVisible) unloaded = Math.min(unloaded, Math.max(0, rules.maxVisible - done.rows.length))
  const oldest = done.rows[done.rows.length - 1]?.modified
  if (rules?.maxAgeDays && oldest && Date.now() - Date.parse(oldest) > rules.maxAgeDays * MS_PER_DAY) unloaded = 0
  return unloaded
}
function nextDonePageSize(col: BoardColumnDescriptor): number {
  return Math.min(DONE_PAGE_SIZE, unloadedCount(col))
}

/** "Show more" past a done column's loaded tickets: its next page. */
function loadNextDonePage(col: BoardColumnDescriptor) {
  const handle = doneQueries.value.get(col.norm)
  const missing = handle ? Math.min(handle.total.value - handle.ids.value.length, DONE_PAGE_SIZE) : 0
  if (handle && missing > 0) void handle.loadMore(missing)
}
const lanesWithUnloaded = computed(() =>
  boardLanes.value.filter((lane) => lane.columns.some((col) => unloadedCount(col) > 0)),
)

// -- All-projects board (DEV-1291) -------------------------------------------
// Each project's configured statuses, by prefix; a project whose config
// failed to load is missing, so its drops are left to the server.
const projectStatuses = ref<Map<string, string[]>>(new Map())
let projectStatusesSeq = 0
async function loadProjectStatuses() {
  const seq = ++projectStatusesSeq
  if (project.value) {
    projectStatuses.value = new Map()
    return
  }
  // The completion policy fetches each project's config once; its statuses come with it (DEV-1355).
  const prefixes = projects.value.map((item) => item.prefix)
  await Promise.all(prefixes.map((prefix) => ensureCompletionPolicy(prefix)))
  if (seq !== projectStatusesSeq) return
  const next = new Map<string, string[]>()
  for (const prefix of prefixes) {
    const own = projectStatusesFor(prefix)
    if (own) next.set(prefix, own)
  }
  projectStatuses.value = next
}

/** Whether a card may move to a status: its project has it, or its statuses are unknown. */
function statusAllowed(taskId: string, col: BoardColumnDescriptor): boolean {
  if (col.synthetic) return false
  if (project.value) return true
  const own = projectStatuses.value.get(projectOf(taskId))
  return !own || own.some((label) => normalizeStatusKey(label) === col.norm)
}

function refusedMessage(taskId: string, col: BoardColumnDescriptor): string {
  return `${projectOf(taskId)} has no status ${col.label}`
}

/** Marks columns the card being dragged can't go to. */
function dropRefused(col: BoardColumnDescriptor): boolean {
  return Boolean(draggingId.value) && !col.synthetic && !statusAllowed(draggingId.value, col)
}

const statusSource = computed(() => {
  if (!project.value && projectStatuses.value.size) {
    return unionStatuses(projects.value.map((item) => projectStatuses.value.get(item.prefix) ?? []))
  }
  if (statuses.value && statuses.value.length) {
    return [...statuses.value]
  }
  const derived = new Set<string>()
  for (const task of items.value || []) {
    if (task.status) {
      const label = String(task.status).trim()
      if (label) derived.add(label)
    }
  }
  return Array.from(derived)
})

const columnsData = computed(() => {
  const source = statusSource.value as Array<string | null | undefined>
  const seen = new Set<string>()
  const ordered: Array<{ label: string; norm: string }> = []
  for (const raw of source) {
    const label = String(raw ?? '').trim()
    if (!label) continue
    const norm = normalizeStatusKey(label)
    if (!norm || seen.has(norm)) continue
    seen.add(norm)
    ordered.push({ label, norm })
  }
  return ordered
})

// DEV-130: per-project board layout (column order, stacked and hidden
// statuses, per-column WIP limits and card rules).
const layoutStatuses = computed(() => columnsData.value.map(({ label, norm }) => ({ key: norm, label })))
const boardLayout = useBoardLayout(project, layoutStatuses)
boardLayout.load()

const columnLookup = computed(() => {
  const map = new Map<string, string>()
  columnsData.value.forEach(({ label, norm }) => {
    map.set(norm, label)
  })
  return map
})

// DEV-68 shared ordered base: ONE deterministic pass (project-prefix guard +
// server-basis display sort) partitions tasks into configured columns plus a
// synthetic fallback bucket for unknown custom statuses. Flat and grouped
// renders derive from the same buckets, so ordering, counts, and membership
// cannot diverge. Filter semantics stay server-authoritative — this pass only
// orders and buckets the query's own rows.
const partitionedBoardTasks = computed<{ configured: Record<string, TaskDTO[]>; other: TaskDTO[] }>(() => {
  const lookup = columnLookup.value
  const activeProject = project.value
  // Smart filters (due/recent/needs/assignee) are applied server-side by the
  // hydrate; only the deterministic display order is applied here.
  const sorted = boardSort.apply(items.value || [], priorities.value)
  const configured: Record<string, TaskDTO[]> = {}
  for (const { label } of columnsData.value) configured[label] = []
  const other: TaskDTO[] = []
  for (const t of sorted) {
    if (activeProject && !t.id.startsWith(`${activeProject}-`)) continue
    const key = lookup.get(normalizeStatusKey(t.status))
    if (key) (configured[key] ??= []).push(t)
    else other.push(t)
  }
  return { configured, other }
})

const grouped = computed<Record<string, TaskDTO[]>>(() => applyCardRules(partitionedBoardTasks.value.configured))

/**
 * Per-column card rules from the board layout (DEV-130): hide cards that
 * entered their status more than N days ago (see statusEnteredAt) and/or keep only the N
 * most recently modified cards. Rules apply to each status section of the
 * column; hidden cards still exist and stay searchable.
 */
const cardRules = computed(() => {
  const configByLabel = new Map<string, { maxAgeDays?: number; maxVisible?: number }>()
  for (const column of boardLayout.layout.value.columns) {
    if (!column.maxAgeDays && !column.maxVisible) continue
    for (const key of column.statuses) {
      const label = columnLookup.value.get(key)
      if (label) configByLabel.set(label, column)
    }
  }
  return configByLabel
})

function applyCardRules(groups: Record<string, TaskDTO[]>) {
  const configByLabel = cardRules.value
  if (!configByLabel.size) return groups
  const now = Date.now()
  const result: Record<string, TaskDTO[]> = {}
  Object.entries(groups).forEach(([label, tasks]) => {
    const rules = configByLabel.get(label)
    if (!rules) {
      result[label] = tasks
      return
    }
    let filtered = Array.isArray(tasks) ? [...tasks] : []
    if (rules.maxAgeDays) {
      const ageMs = rules.maxAgeDays * MS_PER_DAY
      filtered = filtered.filter((task) => {
        const ts = statusEnteredAt(task, label)
        return ts === null || now - ts <= ageMs
      })
    }
    if (rules.maxVisible) {
      // Keep the most recently modified cards, shown in the board's sort order.
      const keep = new Set(
        [...filtered]
          .sort((a, b) => b.modified.localeCompare(a.modified))
          .slice(0, rules.maxVisible)
          .map((task) => task.id),
      )
      filtered = filtered.filter((task) => keep.has(task.id))
    }
    result[label] = filtered
  })
  return result
}

// Column descriptors drive every render branch (flat + grouped). `key` is the
// normalized status for configured columns and a reserved sentinel for the
// synthetic fallback; normalizeStatusKey strips underscores, so no configured
// status can ever collide with the sentinel key — a user workflow status
// literally named "Other" or "__other__" stays a real configured column.
// The synthetic bucket is presentation-only: it is never a completion
// status, never a done-filter target, and never a status-write target.
const OTHER_COLUMN_KEY = '__other__'
type BoardColumnDescriptor = {
  key: string
  label: string
  norm: string
  synthetic: boolean
}

const boardColumns = computed<BoardColumnDescriptor[]>(() => {
  const cols: BoardColumnDescriptor[] = columnsData.value.map(({ label, norm }) => ({
    key: norm,
    label,
    norm,
    synthetic: false,
  }))
  if (partitionedBoardTasks.value.other.length) {
    cols.push({ key: OTHER_COLUMN_KEY, label: 'Other', norm: OTHER_COLUMN_KEY, synthetic: true })
  }
  return cols
})

// DEV-130: per-project column layout (hidden and stacked statuses). Lanes are
// the visual columns; each lane holds one or more status columns, and every
// status keeps its own section, counts, WIP limit and drop target.
const boardLanes = computed<BoardLane<BoardColumnDescriptor>[]>(() =>
  computeBoardLanes(boardColumns.value, boardLayout.layout.value),
)
const hiddenColumns = computed(() =>
  boardColumns.value.filter((col) => !col.synthetic && boardLayout.isHidden(col.key)),
)
const hiddenTaskCount = computed(() =>
  hiddenColumns.value.reduce(
    (sum, col) => sum + (partitionedBoardTasks.value.configured[col.label]?.length ?? 0) + unloadedCount(col),
    0,
  ),
)

function closeMenu(event: Event) {
  const menu = (event.currentTarget as HTMLElement | null)?.closest('details')
  if (menu) menu.open = false
}

function applyColumnsLayout(next: BoardLayout) {
  boardLayout.save(next)
  columnsDialogOpen.value = false
}

function statusAttr(col: BoardColumnDescriptor): string {
  return col.synthetic ? OTHER_COLUMN_KEY : col.label
}

function kindAttr(col: BoardColumnDescriptor): string {
  return col.synthetic ? 'other' : 'status'
}

/** Drops on a stacked lane land in the status section under the pointer. */
function onLaneDrop(lane: BoardLane<BoardColumnDescriptor>, event: DragEvent) {
  if (!lane.stacked) {
    void onDrop(lane.lead)
    return
  }
  const target = event.target instanceof Element ? event.target.closest('[data-section-key]') : null
  const key = target?.getAttribute('data-section-key')
  const col = lane.columns.find((entry) => entry.key === key)
  if (col) void onDrop(col)
  else draggingId.value = ''
}

function columnTasks(col: BoardColumnDescriptor): TaskDTO[] {
  return col.synthetic ? partitionedBoardTasks.value.other : grouped.value[col.label] || []
}

// -- Aligned swimlane group-by ---------------------------------------------
/**
 * Loaded tasks that list a task in their `children`, by child ID (DEV-1068):
 * without reciprocal relationships, only the parent may name the child.
 */
const listedParents = computed(() => {
  const parents = new Map<string, string[]>()
  track(store.version.value)
  for (const task of store._map.value.values()) {
    if (task.deleted_at) continue
    for (const child of task.relationships?.children ?? []) {
      const id = child.trim()
      if (!id) continue
      const list = parents.get(id) ?? []
      if (!list.includes(task.id)) list.push(task.id)
      parents.set(id, list)
    }
  }
  return parents
})

/** A card's own `parent` wins; else each loaded task whose `children` names it. */
function parentKeysFor(task: TaskDTO): string[] {
  const own = (task.relationships?.parent || '').trim()
  if (own) return [own]
  const listed = listedParents.value.get(task.id)
  return listed?.length ? listed : ['(none)']
}

// A task whose custom field holds a list shows in the lane of each value.
function groupKeysFor(task: TaskDTO): string[] {
  if (groupBy.value === 'assignee') return [(task.assignee || '').trim() || '(none)']
  if (groupBy.value === 'priority') return [(task.priority || '').trim() || '(none)']
  if (groupBy.value === 'type') return [(task.task_type || '').trim() || '(none)']
  if (groupBy.value === 'parent') return parentKeysFor(task)
  if (groupBy.value === 'project') return [projectOf(task.id) || '(none)']
  if (groupByField.value) {
    const values = customFieldValues(task.custom_fields, groupByField.value)
    return values.length ? [...new Set(values)] : ['(none)']
  }
  return ['']
}

/** Each swimlane's tasks by column key, in column order, sorted in one pass (DEV-1400). */
const groupedCells = computed(() => {
  const cells = new Map<string, Map<string, TaskDTO[]>>()
  if (groupBy.value === 'none') return cells
  for (const col of boardColumns.value) {
    for (const task of columnTasks(col)) {
      for (const group of groupKeysFor(task)) {
        let row = cells.get(group)
        if (!row) {
          row = new Map()
          cells.set(group, row)
        }
        const list = row.get(col.key)
        if (list) list.push(task)
        else row.set(col.key, [task])
      }
    }
  }
  return cells
})

const allGroupLabels = computed<string[]>(() => {
  if (groupBy.value === 'none') return []
  const labels = groupedCells.value.keys()
  const source = groupBy.value === 'priority' ? priorities.value : groupBy.value === 'type' ? types.value : []
  // Match the server's enum keys without folding distinct non-ASCII labels.
  const keyFor = (label: string) =>
    label
      .trim()
      .replace(/[A-Z]/g, (char) => char.toLowerCase())
      .replace(/[ _-]/g, '')
  const ranks = new Map<string, number>()
  source.forEach((label, index) => {
    const key = keyFor(label)
    if (key && !ranks.has(key)) ranks.set(key, groupBy.value === 'priority' ? -index : index)
  })
  const arr = Array.from(labels).sort((a, b) => {
    if (a === b) return 0
    if (a === '(none)') return 1
    if (b === '(none)') return -1
    const aRank = ranks.get(keyFor(a)) ?? Infinity
    const bRank = ranks.get(keyFor(b)) ?? Infinity
    if (aRank !== bRank) return aRank - bRank
    if (groupByVersionField.value) return compareVersionText(a, b)
    // Parent IDs in number order: SHOP-2 before SHOP-10.
    return a.localeCompare(b, undefined, { numeric: groupBy.value === 'parent' })
  })
  return arr
})

/** A lane's heading: a parent lane names the parent's title (fetched when the filter hides it). */
function groupLabel(group: string): string {
  if (groupBy.value === 'project') return group === '(none)' ? group : projectLabel(group)
  if (groupBy.value !== 'parent' || group === '(none)') return group
  const title = store._map.value.get(group)?.title
  return title ? `${group} ${title}` : group
}

// Parents the board has asked for once; a failed fetch leaves the bare ID (DEV-1068).
const fetchedParents = new Set<string>()
watch(allGroupLabels, (labels) => {
  if (groupBy.value !== 'parent') return
  for (const id of labels) {
    if (id === '(none)' || fetchedParents.has(id) || store._map.value.has(id)) continue
    fetchedParents.add(id)
    store.fetchOne(id).catch(() => null)
  }
})

const NO_TASKS: TaskDTO[] = []
function groupedColumnTasks(col: BoardColumnDescriptor, group: string): TaskDTO[] {
  return groupedCells.value.get(group)?.get(col.key) ?? NO_TASKS
}

function visibleGroupedTasks(col: BoardColumnDescriptor, group: string): TaskDTO[] {
  const all = groupedColumnTasks(col, group)
  const limit = visibleCellLimit(col, group)
  return all.length <= limit ? all : all.slice(0, limit)
}

function hiddenGroupedCount(col: BoardColumnDescriptor, group: string): number {
  return Math.max(0, groupedColumnTasks(col, group).length - visibleCellLimit(col, group))
}

function groupTotalCount(group: string): number {
  let count = 0
  for (const tasks of groupedCells.value.get(group)?.values() ?? []) count += tasks.length
  return count
}

// -- Flat (ungrouped) column helpers --------------------------------------
function visibleFlatTasks(col: BoardColumnDescriptor): TaskDTO[] {
  const all = columnTasks(col)
  const limit = visibleLimit(col.key)
  return all.length <= limit ? all : all.slice(0, limit)
}

function hiddenFlatCount(col: BoardColumnDescriptor): number {
  const all = columnTasks(col)
  const limit = visibleLimit(col.key)
  return Math.max(0, all.length - limit) + unloadedCount(col)
}

// DEV-1059: 220px keeps five lanes beside the sidebar at 1440 px wide.
const gridStyle = computed(() => ({
  display: 'grid',
  gridTemplateColumns: `repeat(${Math.max(boardLanes.value.length, 1)}, minmax(220px, 1fr))`,
  gap: '12px',
}))

// --- WIP limits: one limit per board column, counting all of its statuses ---
function laneCount(lane: BoardLane<BoardColumnDescriptor>): number {
  return lane.columns.reduce((sum, col) => sum + countOf(col), 0)
}
function laneLimit(lane: BoardLane<BoardColumnDescriptor>): number {
  return lane.config.wipLimit ?? 0
}
function laneOverLimit(lane: BoardLane<BoardColumnDescriptor>): boolean {
  const limit = laneLimit(lane)
  return limit > 0 && laneCount(lane) > limit
}
function countOf(col: BoardColumnDescriptor): number {
  return columnTasks(col).length + unloadedCount(col)
}

// -- Compact phone board (DEV-419): one lane at a time -----------------------
const compactLayout = useCompactLayout()
const filterBarSlot = computed(() => (compactLayout.value ? 'panel' : 'actions'))
function compactLaneKey() {
  return `lotar.boards.compactLane::${project.value || 'default'}`
}
// A URL whose status filter names one status opens on that status's lane (DEV-1449);
// it is not remembered, so the board without that filter opens on the stored lane.
const filteredLaneKey = computed(() => {
  const statuses = buildServerFilter(filter.value, project.value).serverFilter.status
  const only = statuses?.length === 1 ? normalizeStatusKey(statuses[0]) : ''
  if (!only) return ''
  return boardLanes.value.find((lane) => lane.columns.some((col) => col.norm === only))?.key ?? ''
})
const activeLaneKey = ref(filteredLaneKey.value || (storageGet(compactLaneKey()) ?? ''))
watch(project, () => {
  activeLaneKey.value = filteredLaneKey.value || (storageGet(compactLaneKey()) ?? '')
})
watch(filteredLaneKey, (key) => {
  if (!key) return
  activeLaneKey.value = key
  revealTab(key)
})
// The tabs render once the board loads; the active one may sit past the screen's edge.
const boardTabsEl = ref<HTMLElement | null>(null)
watch(boardTabsEl, (el) => {
  if (el && activeLane.value) revealTab(activeLane.value.key)
})
const activeLaneIndex = computed(() =>
  Math.max(
    0,
    boardLanes.value.findIndex((lane) => lane.key === activeLaneKey.value),
  ),
)
const activeLane = computed(() => boardLanes.value[activeLaneIndex.value] ?? null)

function selectLane(key: string) {
  activeLaneKey.value = key
  storageSet(compactLaneKey(), key)
  revealTab(key)
}

function revealTab(key: string) {
  void nextTick(() => {
    const tab = document.querySelector<HTMLElement>(`.board-tab[data-lane="${CSS.escape(key)}"]`)
    tab?.scrollIntoView({ block: 'nearest', inline: 'nearest' })
  })
}

function stepLane(delta: number) {
  const next = boardLanes.value[activeLaneIndex.value + delta]
  if (next) selectLane(next.key)
}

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

function laneGroupCount(lane: BoardLane<BoardColumnDescriptor>, group: string): number {
  return lane.columns.reduce((sum, col) => sum + groupedColumnTasks(col, group).length, 0)
}
/** Groups with at least one task in the shown lane. */
const compactGroups = computed(() => {
  const lane = activeLane.value
  return lane ? allGroupLabels.value.filter((group) => laneGroupCount(lane, group) > 0) : []
})

// The card's ⋯ sheet: move without dragging, or open the task.
const cardActionsTask = ref<TaskDTO | null>(null)
const moveTargets = computed(() => boardColumns.value.filter((col) => !col.synthetic))
function openCardActions(task: TaskDTO) {
  cardActionsTask.value = task
}
function isCurrentStatus(task: TaskDTO, col: BoardColumnDescriptor): boolean {
  return completionStatusKey(task.status) === completionStatusKey(col.label)
}
function moveFromSheet(col: BoardColumnDescriptor) {
  const task = cardActionsTask.value
  cardActionsTask.value = null
  if (task) void moveTask(task.id, col)
}
function openFromSheet() {
  const task = cardActionsTask.value
  cardActionsTask.value = null
  if (task) openTask(task.id)
}

watch(groupBy, () => {
  saveGroupBy()
  collapsedGroups.value = loadCollapsed()
})

const DEFAULT_BOARD_FIELDS: Record<string, boolean> = {
  id: true,
  title: true,
  status: false,
  priority: true,
  task_type: false,
  reporter: false,
  assignee: true,
  effort: false,
  tags: true,
  sprints: true,
  due_date: true,
  modified: false,
  attachments: true,
  relationships: false,
}

/** The card's project name, when the Project field is shown (the all-projects board, DEV-1404). */
function cardProjectName(task: TaskDTO): string {
  return boardFields.isVisible('project') ? projectName(projectOf(task.id)) : ''
}

/** First image attachment that loads, when the Attachments field is shown. */
function cardCover(task: TaskDTO) {
  if (!boardFields.isVisible('attachments')) return null
  return firstPreviewImage(task)
}

const boardFields = useColumns({
  storagePrefix: 'lotar.boardFields',
  builtinColumns: [...BUILTIN_COLUMNS, 'relationships'],
  allProjectsColumns: ['project'],
  defaultVisible: Object.entries(DEFAULT_BOARD_FIELDS)
    .filter(([, on]) => on)
    .map(([key]) => key),
})
provideColumnStore(boardFields)

const boardFieldsOptions = computed(() => boardFields.fieldOptions.value)

const boardSprintHelpers = {
  label: sprintLabel,
  stateClass: sprintStateClass,
  tooltip: sprintTooltip,
}

watch(availableCustomFields, (keys) => boardFields.setCustomFieldKeys(keys), { immediate: true })

watch(project, (next) => boardFields.setProjectKey(next), { immediate: true })

function onDragStart(t: TaskDTO) {
  draggingId.value = t.id
}
function onDragOver(ev: DragEvent) {
  ev.preventDefault()
}
async function onDrop(target: BoardColumnDescriptor) {
  const id = draggingId.value
  if (!id) return
  draggingId.value = ''
  await moveTask(id, target)
}

async function moveTask(id: string, target: BoardColumnDescriptor) {
  // The synthetic fallback column is presentation-only: a drop there must
  // never write a status. Configured columns carry real workflow statuses —
  // including a legitimate configured literal "__other__", which must keep
  // writing its real status value.
  if (target.synthetic) return
  if (!statusAllowed(id, target)) {
    showToast(`Not moved: ${refusedMessage(id, target)}`)
    return
  }
  const targetStatus = target.label
  const existing = items.value.find((t) => t.id === id)
  // DEV-102: dropping a card on the column its effective status already
  // occupies is a pure no-op — no optimistic upsert, no status POST, no
  // toast, no refresh. The comparison mirrors the server's ASCII
  // case-folded configured-label matching (a task's "todo" already satisfies
  // the configured "Todo" column) but deliberately does NOT strip
  // separators, so distinct raw statuses that merely share a bucket — e.g.
  // a task's "Other" inside a configured "__other__" column — still produce
  // a real status write judged by the server. The board has no
  // within-column order payload today; if column-local reordering ever
  // gains persistence, this guard must be revisited first.
  if (existing && completionStatusKey(existing.status) === completionStatusKey(targetStatus)) {
    return
  }
  try {
    // Optimistic move via store (resolved against this board's query)
    if (existing) {
      store.upsert({ ...existing, status: targetStatus })
    }
    await api.setStatus(id, targetStatus)
    showToast(`Moved ${id} → ${targetStatus}`)
    await refreshBoardTasks()
  } catch (e: unknown) {
    showToast(errorMessage(e) || 'Failed to move task')
    // revert by refetching
    await refreshBoardTasks()
  }
}

function openTask(id: string) {
  openTaskPanel({ taskId: id })
}

function openCreateInStatus(status: string) {
  openTaskPanel({
    taskId: 'new',
    initialProject: project.value || null,
    initialStatus: status,
    onCreated: () => {
      refreshAll()
    },
  })
}

function openCreateInBoard() {
  openTaskPanel({
    taskId: 'new',
    initialProject: project.value || null,
    onCreated: () => {
      refreshAll()
    },
  })
}

async function refreshAll() {
  // A reload retries project configs that failed earlier (DEV-1355).
  forgetFailedCompletionPolicies()
  await refreshProjects()
  await loadProjectStatuses()
  await refreshConfig(project.value)
  await refreshSprints(true)
  await refreshBoardTasks()
}

let filterDebounce: ReturnType<typeof setTimeout> | null = null

watch(
  filter,
  (value) => {
    if (filterDebounce) clearTimeout(filterDebounce)
    resetExpansion()
    const snapshot = { ...value }
    filterDebounce = setTimeout(() => {
      // The filter bar's first value arrives as the board loads with it already.
      if (JSON.stringify(buildServerFilter(snapshot, project.value).serverFilter) === boardTasksKey) return
      refreshBoardTasks(snapshot).catch((err) => {
        console.warn('Failed to refresh board after filter change', err)
      })
    }, 150)
  },
  { deep: true },
)

onMounted(async () => {
  // Shared with the app shell, which asks for both as the page opens (DEV-1359).
  await Promise.all([refreshProjects(), refreshSprints('recent')])
  await loadProjectStatuses()
  await refreshConfig(project.value)
  await refreshBoardTasks()
})

watch(
  () => route.query.project,
  async (value) => {
    project.value = value ? String(value) : ''
    await loadProjectStatuses()
    await refreshConfig(project.value)
    await refreshBoardTasks()
    boardLayout.load()
    groupBy.value = loadGroupBy()
    boardSort.reload()
    collapsedGroups.value = loadCollapsed()
    resetExpansion()
  },
)

onUnmounted(() => {
  boardTasksSeq += 1
  if (filterDebounce) {
    clearTimeout(filterDebounce)
    filterDebounce = null
  }
  activeQueryHandle?.release()
  activeQueryHandle = null
  boardQuery.value = null
  setDoneQueries(new Map())
})
</script>

<style scoped>
.board {
  align-items: flex-start;
  /* Kanban columns keep a 260px minimum width; on narrow viewports the board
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

.col-header:hover .board-col-add,
.board-col-add:focus-visible {
  opacity: 1;
}

@media (hover: none) {
  .board-col-add {
    opacity: 1;
  }
}

.col-header {
  position: sticky;
  top: 0;
  background: color-mix(in oklab, var(--color-surface) 70%, var(--color-bg));
  padding: 8px;
  border-bottom: 1px solid var(--border);
  border-top-left-radius: var(--radius-base);
  border-top-right-radius: var(--radius-base);
  z-index: var(--z-sticky);
}
.col-header .warn {
  color: var(--color-danger-strong);
  font-weight: 600;
}
.col-cards {
  padding: 8px;
  display: flex;
  flex-direction: column;
  gap: 8px;
  position: relative;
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
.filter-card {
  display: flex;
  flex-direction: column;
  gap: 12px;
}

.board-chips-row {
  display: flex;
  flex-wrap: wrap;
  gap: 8px;
  align-items: center;
}

/* Sort field and direction read as one control. */
.board-chips-row__sort {
  display: inline-flex;
  align-items: center;
  gap: var(--space-1, 0.25rem);
}

.board-chips-row__sortdir {
  height: var(--control-height);
  min-height: var(--control-height);
}

/* -- Swimlane headers --------------------------------------------------- */
.swimlane-row {
  display: flex;
  align-items: center;
}

.swimlane-header {
  display: flex;
  align-items: center;
  gap: 6px;
  padding: 6px 4px;
  border: none;
  border-bottom: 1px solid var(--border);
  background: none;
  font-size: var(--text-sm, 0.875rem);
  font-weight: 600;
  user-select: none;
  cursor: pointer;
  width: 100%;
  text-align: left;
  color: inherit;
}

.swimlane-header:hover {
  background: color-mix(in oklab, var(--fg) 4%, transparent);
}

.swimlane-chevron {
  display: inline-block;
  transition: transform 0.15s ease;
  font-size: 10px;
  flex-shrink: 0;
}

.swimlane-chevron.open {
  transform: rotate(90deg);
}

.swimlane-label {
  flex: 1 1 auto;
  min-width: 0;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}
.swimlane-count {
  font-weight: 400;
  font-size: var(--text-xs, 0.75rem);
}

/* -- Column group cells (grouped mode) ---------------------------------- */
.column-group-cell {
  min-height: 0;
  display: flex;
  flex-direction: column;
}

.board-col-header {
  position: sticky;
  top: 0;
  background: var(--bg);
  padding: 8px;
  border-bottom: 1px solid var(--border);
  z-index: var(--z-sticky);
  font-weight: 600;
  order: -1;
}

.board-col-header .warn {
  color: var(--color-danger-strong);
  font-weight: 600;
}

/* -- Column layout: lanes, stacked statuses, hidden notice (DEV-130) ----- */
/* A single-status lane renders its cards inline, exactly like a plain column. */
.column-section {
  display: contents;
}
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
.column-section__head {
  justify-content: space-between;
  align-items: center;
  gap: 6px;
  padding: 6px 8px 0;
}
.column-section__head:hover .board-col-add {
  opacity: 1;
}
.column-section__label {
  font-size: var(--text-xs, 0.75rem);
  font-weight: 600;
  text-transform: uppercase;
  letter-spacing: 0.04em;
}
.column-section__count {
  font-size: var(--text-xs, 0.75rem);
}
.column-group-cell .column-section__label {
  display: block;
  padding: 6px 8px 0;
}
.column-group-cell .column-section--stacked + .column-section--stacked {
  border-top: 1px dashed var(--border);
}
.lane-header__title {
  min-width: 0;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}
.lane-header__count.warn {
  color: var(--color-danger-strong);
  font-weight: 600;
}
.column.over-limit > .lane-header,
.board-col-header.lane-header:has(.warn) {
  box-shadow: inset 0 -2px 0 color-mix(in oklab, var(--color-danger) 45%, transparent);
}
.lane-add-menu {
  position: relative;
  display: inline-flex;
}
.lane-add-menu > summary {
  list-style: none;
  display: inline-flex;
  box-sizing: border-box;
  align-items: center;
  justify-content: center;
  cursor: pointer;
}
.lane-add-menu > summary::-webkit-details-marker {
  display: none;
}
.lane-add-menu[open] > summary {
  opacity: 1;
}
.lane-add-menu__list {
  position: absolute;
  right: 0;
  top: calc(100% + 4px);
  z-index: var(--z-popover, 50);
  display: flex;
  flex-direction: column;
  min-width: 160px;
  padding: 4px;
  gap: 2px;
}
.lane-add-menu__item {
  text-align: left;
  border: none;
  background: transparent;
  color: inherit;
  padding: 6px 8px;
  border-radius: var(--radius-sm, 6px);
  cursor: pointer;
  font: inherit;
}
.lane-add-menu__item:hover,
.lane-add-menu__item:focus-visible {
  background: color-mix(in oklab, var(--fg) 8%, transparent);
}
.board-columns-button {
  gap: var(--space-2, 0.5rem);
}
.board-hidden-note {
  flex-wrap: wrap;
  align-items: center;
  gap: 8px;
  margin-top: -8px;
  font-size: var(--text-sm, 0.875rem);
}
.board-hidden-note__action {
  white-space: nowrap;
}

/* DEV-1400: how much of a long first load has arrived. */
.board-load-progress {
  display: flex;
  align-items: center;
  gap: 8px;
  margin: 8px 0 0;
  font-size: var(--text-sm, 0.875rem);
}
.board-load-progress progress {
  width: 160px;
  accent-color: var(--color-accent, currentColor);
}

/* -- Refresh error banner ------------------------------------------------ */
.refresh-error {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 12px;
  flex-wrap: wrap;
  border-left: 3px solid var(--color-danger);
}

.refresh-error__message {
  color: var(--color-danger-strong);
}

/* -- Member badges (assignee colour dots) ------------------------------- */
.member-badge {
  display: inline-flex;
  align-items: center;
  justify-content: center;
  width: 22px;
  height: 22px;
  border-radius: 50%;
  font-size: 10px;
  font-weight: 700;
  /* Member hues are fixed mid-tones (utils/member.ts), so white text stays legible in every theme. */
  color: #fff;
  flex-shrink: 0;
  line-height: 1;
}

/* -- Show more / progressive disclosure --------------------------------- */
.show-more-btn {
  display: block;
  width: 100%;
  padding: 6px 12px;
  border: none;
  border-top: 1px dashed var(--border);
  background: none;
  color: var(--color-accent, var(--fg));
  font-size: var(--text-sm, 0.875rem);
  cursor: pointer;
  text-align: center;
}

.show-more-btn:hover {
  background: color-mix(in oklab, var(--color-accent) 8%, transparent);
}

/* -- Compact phone board (DEV-419) -------------------------------------- */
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

.card-actions {
  display: flex;
  flex-direction: column;
  gap: 8px;
}

.card-actions__header {
  justify-content: space-between;
  align-items: flex-start;
  gap: 8px;
}

.card-actions__title {
  display: flex;
  flex-direction: column;
  gap: 2px;
  min-width: 0;
  overflow-wrap: anywhere;
}

.card-actions__label {
  margin: 4px 0 0;
  font-size: var(--text-xs, 0.75rem);
  font-weight: 600;
  text-transform: uppercase;
  letter-spacing: 0.04em;
}

.card-actions__list {
  display: flex;
  flex-direction: column;
}

.card-actions__item {
  display: flex;
  justify-content: space-between;
  align-items: center;
  gap: 8px;
  min-height: 44px;
  padding: 0 4px;
  border: none;
  border-bottom: 1px solid var(--border);
  background: none;
  color: var(--fg);
  font: inherit;
  text-align: left;
  cursor: pointer;
}

/* DEV-1291: a status the card's project lacks stays listed, dimmed, with a note. */
.card-actions__item:disabled {
  color: var(--color-muted, var(--fg));
  opacity: 0.55;
  cursor: not-allowed;
}
.card-actions__refused {
  font-size: var(--text-xs, 0.75rem);
}
.card-actions__item[aria-pressed='true'] {
  color: var(--color-accent-strong, var(--color-accent));
  font-weight: 600;
}
</style>
