<template>
  <header class="row tasks-modal__header">
    <div class="col" style="gap: 4px">
      <h2>{{ title }}</h2>
      <slot />
    </div>
    <UiButton
      variant="ghost"
      icon-only
      type="button"
      aria-label="Close dialog"
      title="Close dialog"
      :disabled="disabled"
      @click="emit('close')"
    >
      <IconGlyph name="close" />
    </UiButton>
  </header>
</template>

<script setup lang="ts">
import IconGlyph from '../IconGlyph.vue'
import UiButton from '../UiButton.vue'

defineProps<{ title: string; disabled: boolean }>()
const emit = defineEmits<{ close: [] }>()
</script>

<style scoped src="./tasks-dialog.css"></style>
