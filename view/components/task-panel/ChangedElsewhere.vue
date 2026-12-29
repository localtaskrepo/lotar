<template>
  <div class="changed-elsewhere" role="alert" :data-testid="testId">
    <div class="changed-elsewhere__text">
      <strong>Changed elsewhere</strong>
      <span class="muted"><slot /> Your text is not saved until you choose.</span>
    </div>
    <slot name="newer" />
    <div class="changed-elsewhere__actions">
      <UiButton type="button" :disabled="busy" :data-testid="`${testId}-reload`" @click="emit('reload')">
        Reload theirs
      </UiButton>
      <UiButton
        variant="primary"
        type="button"
        :disabled="busy || keepDisabled"
        :data-testid="`${testId}-keep`"
        @click="emit('keep')"
      >
        Keep mine
      </UiButton>
    </div>
  </div>
</template>

<script setup lang="ts">
import UiButton from '../UiButton.vue'

// The choice after an edit met a newer version from elsewhere: panel fields (DEV-263) and comments (DEV-2310).
defineProps<{ testId: string; busy?: boolean; keepDisabled?: boolean }>()
const emit = defineEmits<{ reload: []; keep: [] }>()
</script>

<style scoped>
.changed-elsewhere {
  display: flex;
  justify-content: space-between;
  align-items: center;
  gap: var(--space-3, 0.75rem);
  flex-wrap: wrap;
  padding: var(--space-3, 0.75rem);
  border: 1px solid color-mix(in oklab, var(--color-warning) 45%, transparent);
  border-left: 3px solid var(--color-warning);
  border-radius: var(--radius-md, 0.375rem);
  background: color-mix(in oklab, var(--color-warning) 10%, transparent);
}

.changed-elsewhere__text {
  display: flex;
  flex-direction: column;
  gap: 2px;
}

.changed-elsewhere__actions {
  display: flex;
  gap: var(--space-2, 0.5rem);
  flex-wrap: wrap;
}
</style>
