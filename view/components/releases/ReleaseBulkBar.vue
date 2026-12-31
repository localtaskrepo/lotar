<template>
  <div v-if="count" class="card releases-bulk" role="region" aria-label="Selected tickets">
    <span class="releases-bulk__count">{{ count }} selected</span>
    <select
      v-model="bulkTarget"
      class="input releases-bulk__target"
      aria-label="Target release"
      data-testid="release-bulk-target"
    >
      <option v-if="!targets.length" value="" disabled>Select tickets of one project</option>
      <option v-for="release in targets" :key="release.id" :value="String(release.id)">
        {{ release.display_name }}
      </option>
    </select>
    <div class="releases-bulk__actions">
      <UiButton type="button" :disabled="assigning || !bulkTarget" data-testid="release-bulk-add" @click="bulkAdd">
        Add to
      </UiButton>
      <UiButton type="button" :disabled="assigning || !bulkTarget" data-testid="release-bulk-move" @click="bulkMove">
        Move to
      </UiButton>
      <UiButton
        type="button"
        :disabled="assigning || !inReleases"
        :title="inReleases ? 'Remove from the release each ticket was selected in' : 'Select tickets in a release'"
        data-testid="release-bulk-remove"
        @click="bulkRemove"
      >
        Remove from release
      </UiButton>
      <UiButton variant="ghost" type="button" :disabled="assigning" @click="clear">Clear</UiButton>
    </div>
  </div>
</template>

<script setup lang="ts">
import type { ReleaseBoard } from '../../composables/releases/useReleaseBoard'
import UiButton from '../UiButton.vue'

/** Adds, moves or removes the selected tickets. */
const props = defineProps<{ board: ReleaseBoard }>()

const { count, bulkTarget, targets, inReleases, clear } = props.board.selection
const { assigning, bulkAdd, bulkMove, bulkRemove } = props.board.assignment
</script>

<style scoped>
.releases-bulk {
  position: sticky;
  top: var(--space-2, 0.5rem);
  z-index: var(--z-popover, 20);
  display: flex;
  flex-wrap: wrap;
  align-items: center;
  gap: var(--space-2, 0.5rem) var(--space-3, 0.75rem);
  padding: var(--space-2, 0.5rem) var(--space-3, 0.75rem);
}

.releases-bulk__count {
  font-weight: 600;
}

.releases-bulk__target {
  min-width: 160px;
  max-width: 100%;
}

.releases-bulk__actions {
  display: flex;
  flex-wrap: wrap;
  gap: var(--space-2, 0.5rem);
}
</style>
