<template>
  <section class="agent-fold" :aria-label="title">
    <h2 class="agent-fold__heading">
      <button
        type="button"
        class="agent-fold__toggle"
        data-testid="agent-fold-toggle"
        :aria-expanded="open"
        :aria-controls="open ? bodyId : undefined"
        @click="emit('toggle')"
      >
        <IconGlyph name="chevron-down" class="agent-fold__marker" :class="{ 'agent-fold__marker--closed': !open }" />
        <span class="agent-fold__title">{{ title }}</span>
        {{ ' ' }}
        <span v-if="note" class="agent-fold__note" data-testid="agent-fold-note">{{ note }}</span>
      </button>
    </h2>
    <div v-if="open" :id="bodyId" class="agent-fold__body"><slot /></div>
  </section>
</template>

<script setup lang="ts">
import { useId } from 'vue'
import IconGlyph from '../../components/IconGlyph.vue'

/** A section of the Agents page behind its title and count; what it holds is only built while it is open. */
defineProps<{
  title: string
  /** The header's count; empty until it is known. */
  note?: string
  open: boolean
}>()
const emit = defineEmits<{ toggle: [] }>()
const bodyId = useId()
</script>

<style scoped>
.agent-fold {
  min-width: 0;
  border: 1px solid var(--card-border);
  border-radius: 10px;
  background: var(--card-background);
}

.agent-fold__heading {
  margin: 0;
  font: inherit;
}

.agent-fold__toggle {
  display: flex;
  flex-wrap: wrap;
  align-items: baseline;
  gap: 2px 8px;
  width: 100%;
  padding: 8px 14px;
  border: 0;
  border-radius: inherit;
  background: none;
  color: var(--color-fg);
  font: inherit;
  font-size: 13px;
  text-align: left;
  cursor: pointer;
}

.agent-fold__toggle:hover {
  background: var(--color-surface);
}

.agent-fold__toggle:focus-visible {
  outline: none;
  box-shadow: var(--focus-ring);
}

.agent-fold__marker {
  align-self: center;
  width: 14px;
  height: 14px;
}

.agent-fold__marker--closed {
  transform: rotate(-90deg);
}

.agent-fold__title {
  font-size: 15px;
  font-weight: 600;
}

.agent-fold__note {
  min-width: 0;
  font-size: 12px;
  color: var(--color-muted);
  font-variant-numeric: tabular-nums;
}

.agent-fold__body {
  display: flex;
  flex-direction: column;
  gap: 10px;
  padding: 4px 14px 12px;
}
</style>
