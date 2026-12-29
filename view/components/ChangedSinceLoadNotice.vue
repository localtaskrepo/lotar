<template>
  <div ref="notice" class="changed-notice" role="alert">
    <p class="changed-notice__title">{{ title }}</p>
    <p><slot /></p>
    <UiButton type="button" @click="emit('reload')">{{ reloadLabel }}</UiButton>
  </div>
</template>

<script setup lang="ts">
import { onMounted, useTemplateRef } from 'vue'
import UiButton from './UiButton.vue'

// A save answered 409: the file is no longer the one the page loaded (DEV-2266, DEV-2271).
defineProps<{ title: string; reloadLabel: string }>()
const emit = defineEmits<{ reload: [] }>()

// The save button may be far below it.
const notice = useTemplateRef('notice')
onMounted(() => notice.value?.scrollIntoView?.({ block: 'center' }))
</script>

<style scoped>
.changed-notice {
  display: flex;
  flex-direction: column;
  align-items: flex-start;
  gap: 8px;
  padding: 12px 16px;
  border-radius: var(--radius-base);
  background: color-mix(in oklab, var(--color-warning) 14%, transparent);
  border: 1px solid color-mix(in oklab, var(--color-warning) 45%, transparent);
}

.changed-notice p {
  margin: 0;
}

.changed-notice .changed-notice__title {
  font-weight: 600;
}
</style>
