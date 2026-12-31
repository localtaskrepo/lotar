<template>
  <div ref="root" class="bulk-menu-wrapper">
    <UiButton
      icon-only
      type="button"
      aria-label="Bulk actions"
      title="Bulk actions"
      :disabled="disableBulkActions"
      @click.stop="toggleBulkMenu"
    >
      <IconGlyph name="dots-horizontal" />
    </UiButton>
    <div v-if="showBulkMenu" class="menu-popover card bulk-actions-menu" role="menu" @click.stop>
      <button class="menu-item" type="button" :disabled="disableBulkActions" @click="handleBulkAction('assign')">
        <span class="menu-item__icon" aria-hidden="true"><IconGlyph name="user-add" /></span>
        <span class="menu-item__label">Assign…</span>
      </button>
      <button class="menu-item" type="button" :disabled="disableBulkActions" @click="handleBulkAction('unassign')">
        <span class="menu-item__icon" aria-hidden="true"><IconGlyph name="user-remove" /></span>
        <span class="menu-item__label">Clear assignee</span>
      </button>
      <button
        class="menu-item"
        type="button"
        data-testid="bulk-set-field"
        :disabled="disableBulkActions || !bulkFieldNames.length"
        @click="handleBulkAction('set-field')"
      >
        <span class="menu-item__icon" aria-hidden="true"><IconGlyph name="edit" /></span>
        <span class="menu-item__label">Set field…</span>
      </button>
      <button class="menu-item" type="button" :disabled="disableSprintActions" @click="handleBulkAction('sprint-add')">
        <span class="menu-item__icon" aria-hidden="true"><IconGlyph name="flag" /></span>
        <span class="menu-item__label">Add to sprint…</span>
      </button>
      <button
        class="menu-item"
        type="button"
        :disabled="disableSprintActions"
        @click="handleBulkAction('sprint-remove')"
      >
        <span class="menu-item__icon" aria-hidden="true"><IconGlyph name="flag-remove" /></span>
        <span class="menu-item__label">Remove from sprint…</span>
      </button>
      <button
        class="menu-item"
        type="button"
        :disabled="disableReleaseActions"
        @click="handleBulkAction('release-add')"
      >
        <span class="menu-item__icon" aria-hidden="true"><IconGlyph name="flag" /></span>
        <span class="menu-item__label">Add to release…</span>
      </button>
      <button
        class="menu-item"
        type="button"
        :disabled="disableReleaseActions"
        @click="handleBulkAction('release-remove')"
      >
        <span class="menu-item__icon" aria-hidden="true"><IconGlyph name="flag-remove" /></span>
        <span class="menu-item__label">Remove from release…</span>
      </button>
      <button class="menu-item danger" type="button" :disabled="disableBulkActions" @click="handleBulkAction('delete')">
        <span class="menu-item__icon" aria-hidden="true"><IconGlyph name="trash" /></span>
        <span class="menu-item__label">Delete tasks…</span>
      </button>
    </div>
  </div>
</template>

<script setup lang="ts">
import { onMounted, onUnmounted, ref } from 'vue'
import type { useBulkTaskActions } from '../../composables/tasks/useBulkTaskActions'
import IconGlyph from '../IconGlyph.vue'
import UiButton from '../UiButton.vue'
import { isComposingKey } from '../../utils/inputComposition'

const props = defineProps<{ state: ReturnType<typeof useBulkTaskActions> }>()

const {
  showBulkMenu,
  disableBulkActions,
  disableSprintActions,
  disableReleaseActions,
  bulkFieldNames,
  toggleBulkMenu,
  closeBulkMenu,
  handleBulkAction,
} = props.state

const root = ref<HTMLElement | null>(null)

function onDocumentClick(event: MouseEvent) {
  const target = event.target as Node | null
  if (target && !root.value?.contains(target)) closeBulkMenu()
}

function onDocumentKeydown(event: KeyboardEvent) {
  if (isComposingKey(event)) return
  if (event.key === 'Escape') closeBulkMenu()
}

onMounted(() => {
  document.addEventListener('click', onDocumentClick)
  document.addEventListener('keydown', onDocumentKeydown)
})

onUnmounted(() => {
  document.removeEventListener('click', onDocumentClick)
  document.removeEventListener('keydown', onDocumentKeydown)
})
</script>

<style scoped>
.bulk-menu-wrapper {
  position: relative;
  display: inline-flex;
  align-items: center;
  min-height: var(--control-height);
}

.menu-popover {
  position: absolute;
  top: calc(100% + var(--space-1, 0.25rem));
  margin-top: 0;
  right: 0;
  z-index: var(--z-menu, 20);
}

.bulk-actions-menu {
  min-width: 220px;
  padding: 6px;
}

.menu-item {
  width: 100%;
  text-align: left;
  display: grid;
  grid-template-columns: 20px 1fr;
  gap: 10px;
  align-items: center;
  padding: 8px 10px;
  border-radius: var(--radius-sm, 0.25rem);
  background: transparent;
  border: 0;
  color: inherit;
  cursor: pointer;
  transition: background var(--duration-fast, 120ms) var(--ease-standard, ease);
}

.menu-item:hover:not(:disabled) {
  background: color-mix(in oklab, var(--color-surface, var(--bg)) 75%, transparent);
}

.menu-item:disabled {
  opacity: 0.5;
  cursor: not-allowed;
}

.menu-item.danger {
  color: var(--color-danger-strong);
}
</style>
