<template>
  <Teleport v-if="external" to="body">
    <div ref="cardRef" :class="cardClasses" role="tooltip" :style="cardStyle">
      <TaskHoverCardBody :task="task" :fields="fields" />
    </div>
  </Teleport>
  <div
    v-else
    ref="triggerRef"
    :class="rootClasses"
    @mouseenter="onEnterTrigger"
    @mouseleave="leaveTrigger"
    @focusin="onEnterTrigger"
    @focusout="leaveTrigger"
  >
    <slot />

    <Teleport v-if="teleportToBody" to="body">
      <div
        ref="cardRef"
        :class="cardClasses"
        role="tooltip"
        :style="cardStyle"
        :aria-hidden="open ? 'false' : 'true'"
        @mouseenter="enterCard"
        @mouseleave="leaveCard"
        @focusin="enterCard"
        @focusout="leaveCard"
        @click="triggerRef?.click()"
      >
        <TaskHoverCardBody :task="task" :fields="fields" />
      </div>
    </Teleport>

    <div v-else :class="cardClasses" role="tooltip">
      <TaskHoverCardBody :task="task" :fields="fields" />
    </div>
  </div>
</template>

<script setup lang="ts">
import { computed, ref, watch } from 'vue'
import type { TaskDTO } from '../api/types'
import { useHoverCard } from '../composables/useHoverCard'
import { useTaskPanelController } from '../composables/useTaskPanelController'
import TaskHoverCardBody from './TaskHoverCardBody.vue'

const props = withDefaults(
  defineProps<{
    task: Pick<
      TaskDTO,
      | 'id'
      | 'title'
      | 'status'
      | 'priority'
      | 'task_type'
      | 'reporter'
      | 'assignee'
      | 'effort'
      | 'tags'
      | 'sprints'
      | 'due_date'
      | 'created'
      | 'modified'
      | 'custom_fields'
      | 'task_state'
    >
    placement?: 'left' | 'right'
    block?: boolean
    teleportToBody?: boolean
    /**
     * Show the card beside this element instead of wrapping a trigger, for
     * triggers the component cannot wrap (links inside rendered markdown).
     * The card is open while the element is set.
     */
    anchor?: HTMLElement | null
    fields?: Partial<
      Record<
        | 'id'
        | 'title'
        | 'status'
        | 'priority'
        | 'task_type'
        | 'reporter'
        | 'assignee'
        | 'effort'
        | 'tags'
        | 'sprints'
        | 'due_date'
        | 'modified'
        | `custom:${string}`,
        boolean
      >
    >
  }>(),
  {
    placement: 'left',
    block: false,
    teleportToBody: false,
  },
)

const triggerRef = ref<HTMLElement | null>(null)
const external = computed(() => props.anchor !== undefined)
const teleportToBody = computed(() => external.value || Boolean(props.teleportToBody))

const { cardRef, open, clipped, cardStyle, show, close, enterTrigger, leaveTrigger, enterCard, leaveCard } =
  useHoverCard({
    trigger: () => (external.value ? props.anchor : triggerRef.value),
    placement: () => props.placement,
    enabled: () => teleportToBody.value,
  })

watch(
  () => [props.anchor, props.task] as const,
  ([anchor]) => {
    if (!external.value) return
    if (anchor) void show()
    else close()
  },
  { immediate: true },
)

// The card lies above the task panel, so it goes when the panel opens over its trigger.
// A card for a link inside the panel stays its owner's to open and close.
const { state: taskPanel } = useTaskPanelController()

watch(
  () => taskPanel.open,
  (panelOpen) => {
    if (panelOpen && !external.value) close()
  },
)

function onEnterTrigger() {
  if (!taskPanel.open) enterTrigger()
}

const rootClasses = computed(() => ({
  'task-hover': true,
  'task-hover--block': props.block,
}))

const cardClasses = computed(() => [
  'task-hover-card',
  teleportToBody.value
    ? 'task-hover-card--teleport'
    : props.placement === 'right'
      ? 'task-hover-card--right'
      : 'task-hover-card--left',
  teleportToBody.value && open.value ? 'is-open' : null,
  !external.value && clipped.value ? 'is-scrollable' : null,
])
</script>

<style scoped>
.task-hover {
  position: relative;
  display: inline-flex;
  align-items: center;
  gap: 6px;
  width: 100%;
  min-width: 0;
  min-height: 22px;
}

.task-hover--block {
  display: block;
}

.task-hover-card {
  position: absolute;
  top: calc(100% + 8px);
  z-index: var(--z-tooltip);
  width: max-content;
  min-width: 260px;
  max-width: clamp(260px, 40vw, 360px);
  padding: 12px;
  border-radius: var(--radius-popover);
  border: 1px solid color-mix(in oklab, var(--color-border) 80%, transparent);
  background: var(--color-bg);
  box-shadow: var(--shadow-popover);
  opacity: 0;
  visibility: hidden;
  pointer-events: none;
  transform: translateY(4px);
  transition:
    opacity var(--duration-fast) var(--ease-standard),
    visibility var(--duration-fast) var(--ease-standard),
    transform var(--duration-fast) var(--ease-standard);
  color: var(--color-fg);
}

.task-hover-card--left {
  left: 0;
}

.task-hover-card--right {
  right: 0;
}

.task-hover:hover .task-hover-card,
.task-hover:focus-within .task-hover-card {
  opacity: 1;
  visibility: visible;
  pointer-events: auto;
  transform: translateY(0);
}

.task-hover-card.is-open {
  opacity: 1;
  visibility: visible;
  pointer-events: auto;
  transform: translateY(0);
}

.task-hover-card--teleport {
  position: fixed;
  left: 0;
  right: auto;
  z-index: var(--z-modal-high);
  /* The window less the 8px margin updateTeleportPosition keeps, the card's
     padding and its border, on both sides. */
  max-height: calc(100vh - 2 * (8px + 12px + 1px));
  overflow: hidden;
  pointer-events: none;
}

.task-hover-card--teleport.is-open {
  pointer-events: none;
}

/* Only a card that is cut off takes the pointer, to scroll it: others let it through to what they cover. */
.task-hover-card--teleport.is-open.is-scrollable {
  overflow: hidden auto;
  overscroll-behavior: contain;
  pointer-events: auto;
}
</style>
