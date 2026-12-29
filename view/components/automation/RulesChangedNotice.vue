<template>
  <ChangedSinceLoadNotice
    title="The automation rules changed since this page loaded"
    reload-label="Reload rules"
    @reload="emit('reload')"
  >
    Your rule edits were not saved, so nothing was overwritten. They are still in the editor: copy what you want to
    keep, then reload the rules.
    <template v-if="settingsSaved">Your other settings were saved.</template>
  </ChangedSinceLoadNotice>
</template>

<script setup lang="ts">
import ChangedSinceLoadNotice from '../ChangedSinceLoadNotice.vue'

defineProps<{ settingsSaved?: boolean }>()
const emit = defineEmits<{ reload: [] }>()
</script>
