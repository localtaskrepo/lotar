<template>
  <UiButton
    v-if="following !== null"
    variant="ghost"
    icon-only
    type="button"
    data-testid="task-follow"
    :class="{ 'follow-bell--on': following }"
    :aria-pressed="following ? 'true' : 'false'"
    aria-label="Follow this ticket"
    :title="following ? 'Following: its changes are announced. Click to stop.' : 'Follow: be told when it changes'"
    :disabled="busy"
    @click="toggle"
  >
    <IconGlyph name="bell" />
  </UiButton>
</template>

<script setup lang="ts">
import { ref, watch } from 'vue'
import { api } from '../api/client'
import { errorText } from '../utils/errors'
import IconGlyph from './IconGlyph.vue'
import { showToast } from './toast'
import UiButton from './UiButton.vue'

/** The bell of a ticket (DEV-2529): follow it to be told about its changes. */
const props = defineProps<{ taskId: string }>()

/** null until it is known: then there is no bell. */
const following = ref<boolean | null>(null)
const busy = ref(false)

watch(
  () => props.taskId,
  async (id) => {
    following.value = null
    try {
      const follow = await api.pushFollowState(id)
      if (id === props.taskId) following.value = follow.following
    } catch {
      // A server that can't tell offers no bell; the ticket works without it.
    }
  },
  { immediate: true },
)

async function toggle() {
  const id = props.taskId
  busy.value = true
  try {
    const follow = await api.pushFollow({ id, following: !following.value })
    if (id !== props.taskId) return
    following.value = follow.following
    if (follow.following && !follow.devices) {
      showToast('Following. Turn on notifications in Preferences to hear about it.')
    }
  } catch (error) {
    showToast(errorText(error))
  } finally {
    busy.value = false
  }
}
</script>

<style scoped>
.follow-bell--on {
  color: var(--color-accent);
}

.follow-bell--on :deep(svg),
.follow-bell--on :deep(path) {
  fill: currentColor;
}
</style>
