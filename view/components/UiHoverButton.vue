<template>
  <UiHoverCard>
    <template #default="{ describedBy }">
      <button type="button" class="hover-button" :aria-label="label" :aria-describedby="describedBy">
        <slot />
      </button>
    </template>
    <template #card><slot name="card" /></template>
  </UiHoverCard>
</template>

<script setup lang="ts">
import UiHoverCard from './UiHoverCard.vue'

/**
 * A number or short label in running text with a hover card (`card`). It takes the font and colour around it;
 * `label` names it, with the text it shows.
 */
defineProps<{ label: string }>()
</script>

<style scoped>
.hover-button {
  padding: 2px 4px;
  margin: -2px -4px;
  border: none;
  border-radius: var(--radius-sm, 6px);
  background: none;
  color: inherit;
  font: inherit;
  letter-spacing: inherit;
  white-space: inherit;
  text-decoration: underline dotted;
  text-underline-offset: 3px;
  cursor: help;
}
.hover-button:focus-visible {
  outline: 2px solid var(--color-accent);
}
</style>
