<template>
  <ul class="hover-list" data-testid="hover-list">
    <li v-for="item in items.slice(0, limit)" :key="item.key">
      <span v-if="item.id" class="hover-list__id">{{ item.id }}</span>
      <span v-if="item.text" class="hover-list__text">{{ item.text }}</span>
      <span v-if="item.note" class="muted hover-list__note">{{ item.note }}</span>
    </li>
    <li v-if="items.length > limit" class="muted" data-part="more">+{{ items.length - limit }} more</li>
  </ul>
</template>

<script setup lang="ts">
import type { HoverListItem } from '../utils/breakdown'

/** Tickets or files in a hover card; past `limit` it says how many more there are. */
withDefaults(defineProps<{ items: readonly HoverListItem[]; limit?: number }>(), { limit: 8 })
</script>

<style scoped>
.hover-list {
  display: grid;
  gap: 4px;
  margin: 0;
  padding: 0;
  list-style: none;
}
.hover-list li {
  display: flex;
  align-items: baseline;
  gap: 8px;
  min-width: 0;
}
.hover-list__id,
.hover-list__note {
  flex: none;
  font-size: var(--text-xs, 0.75rem);
  font-variant-numeric: tabular-nums;
}
.hover-list__id {
  font-weight: 600;
}
.hover-list__text {
  flex: 1;
  min-width: 0;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}
</style>
