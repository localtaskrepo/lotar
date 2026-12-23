<template>
  <UiHoverCard
    class="relation-chip"
    :class="`relation-chip--${kind}`"
    :disabled="!expandable"
    :title="expandable ? undefined : title"
    :aria-label="title"
    @click="keepFromCard"
    @dblclick="keepFromCard"
  >
    <template #default="{ describedBy }">
      <span class="relation-chip__label">{{ label }}</span>
      <span v-for="id in ids.slice(0, IDS_SHOWN)" :key="id" class="relation-chip__id">{{ id }}</span>
      <button
        v-if="expandable"
        type="button"
        class="relation-chip__more"
        :aria-label="`${taskId} ${label}: +${more} more`"
        :aria-describedby="describedBy"
      >
        +{{ more }}
      </button>
      <span v-else-if="more > 0" class="relation-chip__more">+{{ more }}</span>
    </template>
    <template #card><UiHoverList :items="items" :limit="IDS_LISTED" /></template>
  </UiHoverCard>
</template>

<script setup lang="ts">
import { computed } from 'vue'
import { useTaskStore } from '../composables/useTaskStore'
import type { HoverListItem } from '../utils/breakdown'
import { track } from '../utils/reactivity'
import UiHoverCard from './UiHoverCard.vue'
import UiHoverList from './UiHoverList.vue'

/** A task's relations of one kind: the first IDs, and all of them on hover when there are more. */
const props = defineProps<{
  kind: string
  label: string
  ids: string[]
  taskId: string
  /** Inside a link, which holds no control: only the browser's own hover text. */
  plain?: boolean
}>()

const IDS_SHOWN = 3
const IDS_LISTED = 20
const store = useTaskStore()

const more = computed(() => props.ids.length - IDS_SHOWN)
const expandable = computed(() => more.value > 0 && !props.plain)
const title = computed(() => `${props.label} ${props.ids.join(', ')}`)
/** Title and status of the tasks already loaded; the others stay bare IDs. */
const items = computed<HoverListItem[]>(() => {
  track(store.version.value)
  return props.ids.map((id) => {
    const task = store._map.value.get(id)
    return { key: id, id, text: task?.title, note: task?.status }
  })
})
/** On a clickable board card: a tap on a chip with a hover card shows that card only. */
function keepFromCard(event: Event) {
  if (expandable.value) event.stopPropagation()
}
</script>

<style scoped>
.relation-chip {
  display: inline-flex;
  flex-wrap: wrap;
  align-items: baseline;
  gap: 4px;
  max-width: 100%;
  padding: 1px 6px;
  border: 1px solid var(--color-border);
  border-radius: var(--radius-md);
  font-size: var(--text-xs, 0.75rem);
  color: var(--muted);
}

.relation-chip__label {
  font-weight: 500;
}

.relation-chip__id {
  color: var(--color-fg);
  font-variant-numeric: tabular-nums;
}

.relation-chip--blocks {
  border-color: color-mix(in oklab, var(--color-warning) 70%, var(--color-border));
  background: color-mix(in oklab, var(--color-warning) 14%, transparent);
  color: var(--color-fg);
}

.relation-chip--blocks .relation-chip__label {
  font-weight: 600;
}

button.relation-chip__more {
  padding: 0;
  border: none;
  border-radius: var(--radius-sm, 6px);
  background: none;
  color: inherit;
  font: inherit;
  text-decoration: underline dotted;
  text-underline-offset: 3px;
  cursor: help;
}

button.relation-chip__more:focus-visible {
  outline: 2px solid var(--color-accent);
}
</style>
