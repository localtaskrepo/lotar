<template>
  <TaskPanel
    v-if="panelLoaded"
    :open="panelState.open"
    :task-id="panelState.taskId ?? undefined"
    :initial-project="panelState.initialProject ?? undefined"
    :initial-status="panelState.initialStatus ?? undefined"
    :initial-due-date="panelState.initialDueDate ?? undefined"
    :initial-sprint="panelState.initialSprint ?? undefined"
    :focus-section="panelState.focusSection ?? undefined"
    :lifecycle-reload="lifecycleTick"
    @close="handleClose"
    @created="handleCreated"
    @updated="handleUpdated"
    @restored="handleRestored"
    @redirected="handleRedirected"
  />
  <UiModal
    :open="Boolean(retryPanelLoad && panelState.open)"
    aria-labelledby="task-panel-load-error-title"
    size="sm"
    initial-focus=".task-panel-load-error__retry"
    @close="handleClose"
  >
    <div class="task-panel-load-error">
      <strong id="task-panel-load-error-title">The task panel didn't load</strong>
      <p>Check the connection to the server, then try again. After an update, reload the page.</p>
      <div class="task-panel-load-error__actions">
        <UiButton class="task-panel-load-error__retry" variant="primary" @click="retryLoad">Retry</UiButton>
        <UiButton @click="reloadPage">Reload page</UiButton>
        <UiButton @click="handleClose">Close</UiButton>
      </div>
    </div>
  </UiModal>
</template>

<script setup lang="ts">
import type { TaskDTO } from '../api/types'
import { computed, defineAsyncComponent, inject, ref, shallowRef, watch } from 'vue'
import { routerKey } from 'vue-router'
import { panelEntries, useTaskPanelController } from '../composables/useTaskPanelController'
import { useTaskStore } from '../composables/useTaskStore'
import { loadWithInPlaceRecovery } from '../utils/chunkLoad'
import { forgetRecentTask } from '../utils/recentTasks'
import { track } from '../utils/reactivity'
import { isDeletedTask } from '../utils/text'
import { showToast } from './toast'
import UiButton from './UiButton.vue'
import UiModal from './UiModal.vue'

const { state: panelState, closeTaskPanel, notifyCreated, notifyUpdated, setNavigatedTask } = useTaskPanelController()

// DEV-992: the panel (editor, markdown, tabs) loads on first open, not with the
// entry chunk; once mounted it stays, so later opens and closes animate. A
// failed download shows Retry instead of leaving the click dead or reloading
// the page (which would drop the clicked task); the next open retries too.
const retryPanelLoad = shallowRef<(() => void) | null>(null)
const TaskPanel = defineAsyncComponent({
  loader: () => loadWithInPlaceRecovery(() => import('./TaskPanel.vue')),
  onError: (_error, retry) => {
    retryPanelLoad.value = retry
  },
})

function retryLoad() {
  const retry = retryPanelLoad.value
  retryPanelLoad.value = null
  retry?.()
}

// A tab open across an upgrade names a panel chunk the server no longer has:
// reload with the task in the URL, so the new build opens it.
function reloadPage() {
  const url = new URL(window.location.href)
  const id = panelState.taskId
  if (id && id !== 'new') url.searchParams.set('taskPanel', id)
  window.location.replace(url.toString())
}

const panelLoaded = ref(panelState.open)
watch(
  () => panelState.open,
  (open) => {
    if (!open) return
    panelLoaded.value = true
    retryLoad()
  },
)
const router = inject(routerKey, null)
watch(
  () => router?.currentRoute.value.query.taskPanel,
  (id, previous) => {
    if (typeof id === 'string') setNavigatedTask(id)
    else if (previous) closeTaskPanel()
  },
  { immediate: true },
)
const store = useTaskStore()

function handleClose() {
  closeTaskPanel()
}

// However the panel closes, the URL stops naming it: back over the entries it added (DEV-1468), so Back
// afterwards doesn't reopen it, or drop the key from a URL it was opened with.
watch(
  () => panelState.open,
  (open) => {
    const route = router?.currentRoute.value
    if (open || !router || !route?.query.taskPanel) return
    const entries = panelEntries(router)
    if (entries) {
      router.go(-entries)
      return
    }
    const { taskPanel: _, ...query } = route.query
    void router.replace({ path: route.path, query, hash: route.hash })
  },
)

// DEV-183: an old ID of a moved task opened; show it under its current ID
// without adding a history entry, so Back still leaves the panel.
function handleRedirected(id: string) {
  if (panelState.taskId && panelState.taskId !== id) forgetRecentTask(panelState.taskId)
  const route = router?.currentRoute.value
  if (router && route?.path.startsWith('/task/')) {
    void router.replace(`/task/${encodeURIComponent(id)}`)
    return
  }
  if (router && route && typeof route.query.taskPanel === 'string') {
    void router.replace({ path: route.path, query: { ...route.query, taskPanel: id }, hash: route.hash })
    return
  }
  setNavigatedTask(id)
}

function handleCreated(task: TaskDTO) {
  store.upsert(task)
  notifyCreated(task)
}

function handleUpdated(task: TaskDTO) {
  store.upsert(task)
  notifyUpdated(task)
}

function handleRestored(task: TaskDTO) {
  // DEV-92: restores clear the tombstone authoritatively; plain mutation
  // snapshots must not be able to.
  store.upsert(task, { restore: true })
  notifyUpdated(task)
}

// -- DEV-92: external lifecycle reactivity for the OPEN panel ----------------
//
// The shared store already owns the SSE connection and lifecycle guards; this
// watcher rides its reactivity (no duplicate event stream). Only transitions
// of the CURRENTLY open task's lifecycle are observed — never unrelated
// entity writes — and the initial observation of a panel session never acts
// (opening a trash row deliberately must not auto-close/reload the panel).

type PanelLifecycle = 'inactive' | 'unknown' | 'active' | 'deleted' | 'gone'

const lifecycleState = computed<PanelLifecycle>(() => {
  const id = panelState.taskId
  if (!panelState.open || !id || id === 'new') return 'inactive'
  track(store.version.value)
  const entity = store._map.value.get(id)
  if (entity) return isDeletedTask(entity) ? 'deleted' : 'active'
  return store.isHardDeleted(id) ? 'gone' : 'unknown'
})

/** Bumped when the open panel must reload its task (external delete/restore). */
const lifecycleTick = ref(0)

watch([lifecycleState, () => panelState.taskId], ([state, id], [previous, previousId]) => {
  if (id !== previousId) return
  if (previous === undefined || previous === state) return
  if (previous === 'inactive') return // first observation of this panel session
  if (state === 'inactive' || state === 'unknown') return
  if (state === 'gone') {
    // Hard disappearance while the panel is open: no details exist anymore.
    showToast(`Task ${panelState.taskId} was permanently deleted`)
    closeTaskPanel()
    return
  }
  if (state === 'deleted' || previous === 'deleted') {
    // External soft delete (authoritative stamp + read-only) or an external
    // restore of the open trash row — reconcile by reloading the task.
    lifecycleTick.value += 1
  }
})
</script>

<style scoped>
.task-panel-load-error {
  display: flex;
  flex-direction: column;
  gap: 8px;
}
.task-panel-load-error p {
  margin: 0;
}
.task-panel-load-error__actions {
  display: flex;
  flex-wrap: wrap;
  gap: 8px;
  justify-content: flex-end;
}
</style>
