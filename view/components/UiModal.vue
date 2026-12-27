<template>
  <Teleport to="body">
    <div
      v-if="open"
      class="ui-modal__overlay"
      :class="{ 'ui-modal__overlay--drawer': size === 'drawer' }"
      ref="overlay"
      @pointerdown="recordBackdropStart"
      @click.self="closeFromBackdrop"
    >
      <div
        ref="dialog"
        class="card ui-modal__card"
        :class="sizeClass"
        role="dialog"
        aria-modal="true"
        :aria-label="ariaLabel || 'Dialog'"
        :aria-labelledby="ariaLabelledby"
        :aria-describedby="ariaDescribedby"
        tabindex="-1"
        @keydown="handleModalKeydown"
      >
        <slot />
      </div>
    </div>
  </Teleport>
</template>

<script setup lang="ts">
import { computed, ref } from 'vue'
import { useModalStack } from '../composables/useModalStack'

const props = withDefaults(
  defineProps<{
    open: boolean
    ariaLabel?: string
    ariaLabelledby?: string
    ariaDescribedby?: string
    dismissible?: boolean
    initialFocus?: string
    /** `full` fills most of the viewport, with no padding, for content that scrolls itself; `drawer` slides in
     * from the right at full height, like the ticket panel. */
    size?: 'sm' | 'md' | 'lg' | 'xl' | 'full' | 'drawer'
  }>(),
  { dismissible: true },
)

const emit = defineEmits<{
  close: []
}>()

const overlay = ref<HTMLElement | null>(null)
const dialog = ref<HTMLElement | null>(null)
let backdropStarted = false

const { requestClose, handleModalKeydown } = useModalStack({
  open: () => props.open,
  overlay,
  dialog,
  onClose: () => emit('close'),
  dismissible: () => props.dismissible,
  initialFocus: () => props.initialFocus,
})

function recordBackdropStart(event: PointerEvent) {
  backdropStarted = event.target === event.currentTarget
}

function closeFromBackdrop(event: MouseEvent) {
  if (event.detail === 0 || backdropStarted) requestClose()
  backdropStarted = false
}

const sizeClass = computed(() => {
  switch (props.size) {
    case 'sm':
      return 'ui-modal__card--sm'
    case 'lg':
      return 'ui-modal__card--lg'
    case 'xl':
      return 'ui-modal__card--xl'
    case 'full':
      return 'ui-modal__card--full'
    case 'drawer':
      return 'ui-modal__card--drawer'
    default:
      return 'ui-modal__card--md'
  }
})
</script>

<style scoped>
.ui-modal__overlay {
  position: fixed;
  inset: 0;
  display: flex;
  align-items: center;
  justify-content: center;
  padding: 24px;
  background: var(--color-dialog-overlay);
  z-index: var(--z-modal);
}

.ui-modal__card {
  box-sizing: border-box;
  min-height: 0;
  max-height: calc(100vh - 48px);
  max-height: calc(100dvh - 48px);
  overflow-y: auto;
  overscroll-behavior: contain;
  box-shadow: var(--shadow-dialog);
}

.ui-modal__card--sm {
  width: min(400px, 100%);
}

.ui-modal__card--md {
  width: min(520px, 100%);
}

.ui-modal__card--lg {
  width: min(720px, 100%);
}

.ui-modal__card--xl {
  width: min(980px, 100%);
}

.ui-modal__card--lg,
.ui-modal__card--xl {
  padding: var(--space-5, 2rem);
}

.ui-modal__card--full {
  display: flex;
  flex-direction: column;
  width: min(1200px, 100%);
  height: calc(100vh - 48px);
  height: calc(100dvh - 48px);
  padding: 0;
  overflow: hidden;
}

.ui-modal__overlay--drawer {
  justify-content: flex-end;
  align-items: stretch;
  padding: 0;
}

.ui-modal__card--drawer {
  width: min(640px, 100%);
  height: 100%;
  max-height: none;
  border-radius: 0;
  border-width: 0 0 0 1px;
  padding: var(--space-4, 1rem);
}

@media (max-width: 640px) {
  .ui-modal__overlay {
    padding: 12px;
  }

  .ui-modal__card {
    max-height: calc(100vh - 24px);
    max-height: calc(100dvh - 24px);
  }

  .ui-modal__card--full {
    height: calc(100vh - 24px);
    height: calc(100dvh - 24px);
  }

  .ui-modal__card--lg,
  .ui-modal__card--xl {
    padding: var(--space-4, 1rem);
  }

  .ui-modal__overlay--drawer {
    padding: 0;
  }

  .ui-modal__card--drawer {
    max-height: none;
    border-width: 0;
  }
}
</style>
