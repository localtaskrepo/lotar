<template>
  <MarkdownContent
    v-if="MarkdownContent"
    v-bind="$attrs"
    :source="source"
    :attachment-task-id="attachmentTaskId"
    :file-base="fileBase"
  />
  <div v-else-if="failed" v-bind="$attrs">
    <p role="alert">
      The formatting didn't load.
      <button type="button" class="btn small" @click="load">Try again</button>
    </p>
    <div class="lazy-markdown__source">{{ source }}</div>
  </div>
  <UiLoader v-else />
</template>

<script lang="ts">
import { shallowRef } from 'vue'
import { loadWithInPlaceRecovery } from '../utils/chunkLoad'
import type MarkdownContentComponent from './MarkdownContent.vue'

// Shared: once loaded, later uses render at once.
const MarkdownContent = shallowRef<typeof MarkdownContentComponent | null>(null)
</script>

<script setup lang="ts">
import UiLoader from './UiLoader.vue'

/**
 * DEV-2495: MarkdownContent for what the entry chunk holds (the app shell and
 * the Tasks page), so the Markdown parser and sanitizer stay out of that chunk. A failed download shows the text unformatted, with a retry.
 */
defineOptions({ inheritAttrs: false })
defineProps<{ source: string; attachmentTaskId?: string; fileBase?: string }>()

const failed = shallowRef(false)

async function load() {
  failed.value = false
  try {
    MarkdownContent.value = (await loadWithInPlaceRecovery(() => import('./MarkdownContent.vue'))).default
  } catch {
    failed.value = true
  }
}

if (!MarkdownContent.value) void load()
</script>

<style scoped>
.lazy-markdown__source {
  overflow-wrap: anywhere;
  white-space: pre-wrap;
}
</style>
