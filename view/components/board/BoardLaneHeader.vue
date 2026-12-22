<template>
  <div
    class="col-header row"
    :class="[{ 'board-col-header': grouped }, 'lane-header', { 'lane-header--stacked': lane.stacked }]"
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
        @click="lane.lead.synthetic ? emit('create') : emit('create', lane.lead.label)"
      >
        <IconGlyph name="plus" />
      </UiButton>
      <details v-else class="lane-add-menu" @keydown.escape="($event.currentTarget as HTMLDetailsElement).open = false">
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
                emit('create', col.label)
              }
            "
          >
            Add in {{ col.label }}
          </button>
        </div>
      </details>
      <span class="muted lane-header__count" :class="{ warn: overLimit }">
        <template v-if="limit > 0">{{ count }} / {{ limit }}</template>
        <template v-else>{{ count }}</template>
      </span>
    </span>
  </div>
</template>

<script setup lang="ts">
import type { BoardLane } from '../../composables/board/useBoardColumns'
import IconGlyph from '../IconGlyph.vue'
import UiButton from '../UiButton.vue'

/** A lane's title, "add task" control and count (against its WIP limit, when it has one). */
defineProps<{
  lane: BoardLane
  count: number
  limit: number
  overLimit: boolean
  /** On a board with swimlanes the header is a grid cell of its own above them. */
  grouped?: boolean
}>()

const emit = defineEmits<{
  (event: 'create', status?: string): void
}>()

function closeMenu(event: Event) {
  const menu = (event.currentTarget as HTMLElement | null)?.closest('details')
  if (menu) menu.open = false
}
</script>

<style scoped>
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
</style>
