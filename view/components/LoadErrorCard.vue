<template>
  <div class="card load-error" role="alert">
    <span class="load-error__message">Couldn't load {{ what }}: {{ message }}</span>
    <UiButton
      variant="ghost"
      type="button"
      :aria-label="`Retry loading ${what}`"
      :disabled="loading"
      @click="emit('retry')"
      >Retry</UiButton
    >
  </div>
</template>

<script setup lang="ts">
import UiButton from './UiButton.vue'

/** A failed load, shown where its data belongs. `what` completes "Couldn't load …". */
defineProps<{ what: string; message: string; loading: boolean }>()
const emit = defineEmits<{ retry: [] }>()
</script>

<style scoped>
.load-error {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 12px;
  flex-wrap: wrap;
  border-left: 3px solid var(--color-danger);
}

.load-error__message {
  min-width: 0;
  color: var(--color-danger-strong);
  overflow-wrap: anywhere;
}
</style>
