<template>
  <span
    ref="triggerRef"
    class="ui-hover"
    @mouseenter="enterTrigger"
    @mouseleave="leaveTrigger"
    @focusin="enterTrigger"
    @focusout="leaveTrigger"
    @click="enterTrigger"
  >
    <slot :described-by="open && !disabled ? cardId : undefined" />
    <Teleport v-if="open && !disabled" to="body">
      <div
        :id="cardId"
        ref="cardRef"
        class="ui-hover-card"
        role="tooltip"
        :style="cardStyle"
        @mouseenter="enterCard"
        @mouseleave="leaveCard"
      >
        <slot name="card" />
      </div>
    </Teleport>
  </span>
</template>

<script setup lang="ts">
import { onUnmounted, ref, useId, watch } from 'vue'
import { useHoverCard, type HoverCardPlacement } from '../composables/useHoverCard'
import { isComposingKey } from '../utils/inputComposition'

/**
 * Details shown on hover, focus or tap: the trigger in the default slot, any
 * content without controls in `card`. The trigger must be focusable, and takes
 * `describedBy` as its `aria-describedby`. `disabled` leaves the trigger alone, for one with nothing to show.
 */
const props = withDefaults(defineProps<{ placement?: HoverCardPlacement; disabled?: boolean }>(), {
  placement: 'below',
  disabled: false,
})

const cardId = useId()
const triggerRef = ref<HTMLElement | null>(null)
const { cardRef, open, cardStyle, close, enterTrigger, leaveTrigger, enterCard, leaveCard } = useHoverCard({
  trigger: () => triggerRef.value,
  placement: () => props.placement,
  enabled: () => !props.disabled,
})

function onKeydown(event: KeyboardEvent) {
  if (isComposingKey(event)) return
  if (event.key === 'Escape') close()
}
/** A tap elsewhere: a touch screen sends no mouseleave for it. */
function onPointerdown(event: PointerEvent) {
  const target = event.target as Node | null
  if (!triggerRef.value?.contains(target) && !cardRef.value?.contains(target)) close()
}
function stopListening() {
  document.removeEventListener('keydown', onKeydown, true)
  document.removeEventListener('pointerdown', onPointerdown, true)
}
watch(open, (isOpen) => {
  stopListening()
  if (!isOpen) return
  document.addEventListener('keydown', onKeydown, true)
  document.addEventListener('pointerdown', onPointerdown, true)
})
onUnmounted(stopListening)
</script>

<style scoped>
.ui-hover {
  display: inline-flex;
}

.ui-hover-card {
  position: fixed;
  z-index: var(--z-modal-high);
  box-sizing: border-box;
  width: max-content;
  max-width: min(320px, calc(100vw - 16px));
  max-height: calc(100vh - 16px);
  overflow: hidden auto;
  padding: 12px;
  border: 1px solid color-mix(in oklab, var(--color-border) 80%, transparent);
  border-radius: var(--radius-popover);
  background: var(--color-bg);
  box-shadow: var(--shadow-popover);
  color: var(--color-fg);
}
</style>
