<template>
  <p v-if="loading && !rows" class="muted release-ticket-placeholder">Loading tickets…</p>
  <template v-else-if="rows?.length">
    <ReleaseTaskTable :board="board" :tasks="rows" :source="release.id" :caption="caption" />
    <UiPagination
      :offset="page?.offset ?? 0"
      :total="page?.total ?? 0"
      :page-size="pageSize"
      :disabled="loading"
      :ariaLabel="`${caption}: pages`"
      @page="(next) => goToPage(release.id, part, next)"
    />
  </template>
</template>

<script setup lang="ts">
import { computed } from 'vue'
import type { ReleaseListItem } from '../../api/types'
import type { ReleaseBoard } from '../../composables/releases/useReleaseBoard'
import type { TicketPart } from '../../composables/releases/useReleaseTickets'
import UiPagination from '../UiPagination.vue'
import ReleaseTaskTable from './ReleaseTaskTable.vue'

/** The unfinished or the finished tickets of a release, a page at a time. */
const props = defineProps<{ board: ReleaseBoard; release: ReleaseListItem; part: TicketPart }>()

const { pageOf, pageSize, goToPage } = props.board.tickets
const page = computed(() => pageOf(props.release.id, props.part))
const rows = computed(() => page.value?.rows)
const loading = computed(() => page.value?.loading ?? false)
const caption = computed(
  () => `${props.part === 'open' ? 'Unfinished' : 'Done'} tickets in ${props.release.display_name}`,
)
</script>

<style scoped>
.release-ticket-placeholder {
  margin: 0;
}
</style>
