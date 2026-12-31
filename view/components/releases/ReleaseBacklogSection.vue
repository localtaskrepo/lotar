<template>
  <ReleaseSection
    id="backlog"
    class="backlog-group"
    v-bind="dropZone('backlog')"
    data-testid="release-backlog"
    name="backlog"
    :expanded="isExpanded('backlog')"
    @toggle="toggleExpanded('backlog')"
  >
    <template #header>
      <div class="backlog-title">
        <h2>Not in a release</h2>
        <span class="muted">Open tickets in no release. Drop a ticket here to take it out of a release.</span>
      </div>
      <span class="muted backlog-count" data-testid="release-backlog-count">{{ countText }}</span>
    </template>
    <p v-if="!loaded" class="muted backlog-placeholder">{{ loading ? 'Loading tickets…' : 'Tickets not loaded.' }}</p>
    <p v-else-if="!rows.length" class="muted backlog-placeholder">Every open ticket is in a release.</p>
    <ReleaseTaskTable v-else :board="board" :tasks="rows" :source="null" caption="Open tickets in no release" />
    <UiPagination
      :offset="offset"
      :total="total"
      :page-size="pageSize"
      :disabled="loading"
      ariaLabel="Backlog pagination"
      @page="(page) => load((page - 1) * pageSize)"
    />
  </ReleaseSection>
</template>

<script setup lang="ts">
import type { ReleaseBoard } from '../../composables/releases/useReleaseBoard'
import UiPagination from '../UiPagination.vue'
import ReleaseSection from './ReleaseSection.vue'
import ReleaseTaskTable from './ReleaseTaskTable.vue'

/** The open tickets in no release. */
const props = defineProps<{ board: ReleaseBoard }>()

const { rows, total, offset, loaded, loading, countText, pageSize, load } = props.board.backlog
const { isExpanded, toggleExpanded } = props.board.tickets
const { dropZone } = props.board.assignment
</script>

<style scoped>
.backlog-title {
  flex: 1 1 160px;
  min-width: 0;
  font-size: var(--text-sm, 0.875rem);
}

.backlog-title h2 {
  margin: 0;
  font-size: var(--text-lg, 1.125rem);
}

.backlog-count {
  font-size: var(--text-sm, 0.875rem);
  white-space: nowrap;
}

.backlog-placeholder {
  margin: 0;
}
</style>
