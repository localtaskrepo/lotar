<template>
  <div class="agent-read-error" role="alert" data-testid="agent-read-error">
    <span>Couldn't read {{ what }}: {{ error }}</span>
    <button
      type="button"
      class="agent-link"
      data-testid="agent-retry"
      :aria-label="`Retry reading ${what}`"
      :disabled="loading"
      @click="emit('retry')"
    >
      Retry
    </button>
  </div>
</template>

<script setup lang="ts">
defineProps<{ what: string; error: string; loading: boolean }>()
const emit = defineEmits<{ retry: [] }>()
</script>

<style scoped src="./agentLink.css"></style>
<style scoped>
.agent-read-error {
  display: flex;
  flex-wrap: wrap;
  align-items: baseline;
  gap: 4px 12px;
  padding: 4px 0;
  font-size: 13px;
  color: var(--color-danger-strong);
  overflow-wrap: anywhere;
}
</style>
