<template>
  <a
    class="timeline__trace-link"
    :href="href"
    data-testid="timeline-agents-trace"
    :title="`Every agent job on ${taskId} and its sub-tickets`"
    @click="open"
    >All jobs on the Agents page</a
  >
</template>

<script setup lang="ts">
import { computed, inject } from 'vue'
import { routerKey } from 'vue-router'
import { useTaskPanelController } from '../../composables/useTaskPanelController'

const props = defineProps<{ taskId: string }>()

// The ticket's trace on the Agents page (DEV-1360): every job on it and its sub-tickets, with their T3 Code threads.
// Always offered: a parent's jobs can all be on its sub-tickets. The panel closes once the page shows the trace, so
// it doesn't cover it on a phone; closing after the move keeps the task page from going home as it closes.
const router = inject(routerKey, null)
const { closeTaskPanel } = useTaskPanelController()
const href = computed(() => `/agents?ticket=${encodeURIComponent(props.taskId)}`)
async function open(event: MouseEvent) {
  if (!router || event.metaKey || event.ctrlKey || event.shiftKey || event.button !== 0) return
  event.preventDefault()
  await router.push({ path: '/agents', query: { ticket: props.taskId } })
  closeTaskPanel()
}
</script>

<style scoped>
.timeline__trace-link {
  align-self: flex-start;
  font-size: var(--text-sm, 0.875rem);
  color: var(--color-accent-strong);
}
</style>
