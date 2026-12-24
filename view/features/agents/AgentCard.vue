<template>
  <UiCard class="agent-card" :aria-label="title">
    <div class="agent-card__header">
      <h2 class="agent-card__title">{{ title }}</h2>
      <span v-if="note" class="agent-card__note" data-testid="agent-card-note">{{ note }}</span>
      <span v-if="$slots.action" class="agent-card__action"><slot name="action" /></span>
    </div>
    <AgentReadError v-if="error" :what="what" :error="error" :loading="loading" @retry="emit('retry')" />
    <p v-else-if="!loaded" class="agent-card__loading">Loading…</p>
    <slot v-if="loaded" />
  </UiCard>
</template>

<script setup lang="ts">
import AgentReadError from './AgentReadError.vue'
import UiCard from '../../components/UiCard.vue'

/** An always-open section of the Agents page: its title, count, and how its own read went. */
withDefaults(
  defineProps<{
    title: string
    /** The header's count; empty until it is known. */
    note?: string
    /** What is read, as the error and its Retry name it: "the running jobs". A section of several reads shows its own. */
    what?: string
    loaded?: boolean
    loading?: boolean
    error?: string
  }>(),
  { note: '', what: '', loaded: true, loading: false, error: '' },
)
const emit = defineEmits<{ retry: [] }>()
</script>

<style scoped>
.agent-card {
  display: flex;
  flex-direction: column;
  padding: 10px 14px;
  font-size: 13px;
  line-height: 1.4;
}

.agent-card__header {
  display: flex;
  flex-wrap: wrap;
  align-items: baseline;
  gap: 2px 8px;
  margin-bottom: 4px;
}

.agent-card__title {
  margin: 0;
  font-size: 15px;
  font-weight: 600;
}

.agent-card__note {
  font-size: 12px;
  color: var(--color-muted);
  font-variant-numeric: tabular-nums;
}

.agent-card__action {
  margin-left: auto;
}

.agent-card__loading {
  margin: 0;
  color: var(--color-muted);
}
</style>
