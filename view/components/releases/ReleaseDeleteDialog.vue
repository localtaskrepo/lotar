<template>
  <UiModal :open="deleteDialog.open" :aria-label="`Delete ${deleteDialog.name}`" @close="closeDelete">
    <div class="col release-delete">
      <header class="row release-delete__header">
        <h2>Delete {{ deleteDialog.name }}</h2>
      </header>
      <p>
        The release record is removed.
        <template v-if="deleteDialog.count">
          {{ deleteDialog.count }} ticket{{ deleteDialog.count === 1 ? '' : 's' }} will leave it; their other releases
          stay.
        </template>
      </p>
      <footer class="row release-delete__footer">
        <UiButton
          variant="danger"
          type="button"
          :disabled="deleteDialog.submitting"
          data-testid="release-delete-confirm"
          @click="confirmDelete"
        >
          {{ deleteDialog.submitting ? 'Deleting…' : 'Delete release' }}
        </UiButton>
        <UiButton variant="ghost" type="button" :disabled="deleteDialog.submitting" @click="closeDelete"
          >Cancel</UiButton
        >
      </footer>
    </div>
  </UiModal>
</template>

<script setup lang="ts">
import type { useReleaseDialogs } from '../../composables/releases/useReleaseDialogs'
import UiButton from '../UiButton.vue'
import UiModal from '../UiModal.vue'

const props = defineProps<{ state: ReturnType<typeof useReleaseDialogs> }>()

const { deleteDialog, closeDelete, confirmDelete } = props.state
</script>

<style scoped>
.release-delete {
  gap: var(--space-4, 1rem);
}

.release-delete__header {
  justify-content: space-between;
  align-items: flex-start;
  gap: var(--space-3, 0.75rem);
}

.release-delete__header h2 {
  margin: 0;
}

.release-delete__footer {
  gap: 8px;
  flex-wrap: wrap;
}
</style>
