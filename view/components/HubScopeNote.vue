<template>
  <p v-if="branding.hub" class="hub-scope-note muted" data-testid="hub-scope-note">
    Without a project, this page shows the hub's own global {{ subject }}, from
    <template v-if="branding.repository"
      >the folder <strong>{{ branding.repository }}</strong></template
    ><template v-else>the server's folder</template>. Pick a project to see and edit the {{ subject }} in its own
    repository.
  </p>
</template>

<script setup lang="ts">
import { useBranding } from '../composables/useBranding'

// On a hub, a page without a project acts on the server's own folder: say so (DEV-1580).
defineProps<{ subject: 'settings' | 'rules' }>()

const branding = useBranding()
</script>

<style scoped>
.hub-scope-note {
  margin: 0;
  max-width: 48rem;
}
</style>
