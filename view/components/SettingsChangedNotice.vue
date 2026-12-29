<template>
  <ChangedSinceLoadNotice
    title="The settings changed since this page loaded"
    reload-label="Reload settings"
    @reload="emit('reload')"
  >
    Your edits were not saved, so nothing was overwritten. They are still on this page: note what you want to keep, then
    reload the settings.
    <template v-if="rulesUnsaved">Your automation rule edits were not saved either.</template>
  </ChangedSinceLoadNotice>
</template>

<script setup lang="ts">
import ChangedSinceLoadNotice from './ChangedSinceLoadNotice.vue'

defineProps<{ rulesUnsaved?: boolean }>()
const emit = defineEmits<{ reload: [] }>()
</script>
