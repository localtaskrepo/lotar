<template>
  <div ref="notice" class="rules-changed" role="alert">
    <p class="rules-changed__title">The automation rules changed since this page loaded</p>
    <p>
      Your rule edits were not saved, so nothing was overwritten. They are still in the editor: copy what you want to
      keep, then reload the rules.
      <template v-if="settingsSaved">Your other settings were saved.</template>
    </p>
    <UiButton type="button" @click="emit('reload')">Reload rules</UiButton>
  </div>
</template>

<script setup lang="ts">
import { onMounted, useTemplateRef } from 'vue'
import UiButton from '../UiButton.vue'

// A save of the rules answered 409: the file is no longer the one the page loaded (DEV-2266).
defineProps<{ settingsSaved?: boolean }>()
const emit = defineEmits<{ reload: [] }>()

// The save button may be far below it.
const notice = useTemplateRef('notice')
onMounted(() => notice.value?.scrollIntoView?.({ block: 'center' }))
</script>

<style scoped>
.rules-changed {
  display: flex;
  flex-direction: column;
  align-items: flex-start;
  gap: 8px;
  padding: 12px 16px;
  border-radius: var(--radius-base);
  background: color-mix(in oklab, var(--color-warning) 14%, transparent);
  border: 1px solid color-mix(in oklab, var(--color-warning) 45%, transparent);
}

.rules-changed p {
  margin: 0;
}

.rules-changed .rules-changed__title {
  font-weight: 600;
}
</style>
