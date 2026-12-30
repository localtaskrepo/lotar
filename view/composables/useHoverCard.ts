import { computed, nextTick, onMounted, onUnmounted, ref } from 'vue'

/** Kept free between a card, its trigger and the window's edges. */
const MARGIN = 8
/** Long enough to move the pointer from the trigger onto the card. */
const CLOSE_DELAY_MS = 80

/**
 * Where a card goes beside or below its trigger:
 * - `left`: to its right, the usual choice for a trigger in the left half of the window
 * - `right`: to its left
 * - `below`: under it, right edges aligned
 * A side without room gives way to the opposite one.
 */
export type HoverCardPlacement = 'left' | 'right' | 'below'

/** Opens a card on hover or focus and keeps it inside the window; the card is `position: fixed`. */
export function useHoverCard(options: {
    trigger: () => HTMLElement | null | undefined
    placement: () => HoverCardPlacement
    /** Off for a card its own CSS shows and places. */
    enabled?: () => boolean
}) {
    const enabled = options.enabled ?? (() => true)
    const cardRef = ref<HTMLElement | null>(null)
    const open = ref(false)
    const position = ref({ top: 0, left: 0 })
    /** The card holds more than the window can show. */
    const clipped = ref(false)
    const cardStyle = computed(() =>
        enabled() ? { top: `${position.value.top}px`, left: `${position.value.left}px` } : undefined,
    )
    let overTrigger = false
    let overCard = false
    let closeTimer: number | null = null

    function clearCloseTimer() {
        if (closeTimer === null) return
        window.clearTimeout(closeTimer)
        closeTimer = null
    }

    function scheduleClose() {
        clearCloseTimer()
        closeTimer = window.setTimeout(() => {
            if (!overTrigger && !overCard) open.value = false
        }, CLOSE_DELAY_MS)
    }

    function updatePosition() {
        const trigger = options.trigger()
        const card = cardRef.value
        if (!enabled() || !trigger || !card) return
        clipped.value = card.scrollHeight > card.clientHeight
        const from = trigger.getBoundingClientRect()
        const { width, height } = card.getBoundingClientRect()
        const maxLeft = window.innerWidth - MARGIN - width
        const maxTop = window.innerHeight - MARGIN - height
        let { top } = from
        let left: number
        if (options.placement() === 'below') {
            left = from.right - width
            top = from.bottom + MARGIN
            const above = from.top - MARGIN - height
            if (top > maxTop && above >= MARGIN) top = above
        } else {
            const rightOf = from.right + MARGIN
            const leftOf = from.left - MARGIN - width
            left =
                options.placement() === 'left'
                    ? rightOf > maxLeft
                        ? leftOf
                        : rightOf
                    : leftOf < MARGIN
                      ? rightOf
                      : leftOf
        }
        // The top and left margins win, so a card too big for the window shows its start.
        position.value = {
            top: Math.max(MARGIN, Math.min(top, maxTop)),
            left: Math.max(MARGIN, Math.min(left, maxLeft)),
        }
    }

    async function show() {
        clearCloseTimer()
        open.value = true
        await nextTick()
        updatePosition()
    }

    function close() {
        clearCloseTimer()
        overTrigger = false
        overCard = false
        open.value = false
    }

    function enterTrigger() {
        if (!enabled()) return
        overTrigger = true
        void show()
    }
    function leaveTrigger() {
        if (!enabled()) return
        overTrigger = false
        scheduleClose()
    }
    function enterCard() {
        overCard = true
        clearCloseTimer()
    }
    function leaveCard() {
        overCard = false
        scheduleClose()
    }

    function onWindowChange() {
        if (open.value) updatePosition()
    }
    onMounted(() => {
        window.addEventListener('resize', onWindowChange)
        window.addEventListener('scroll', onWindowChange, true)
    })
    onUnmounted(() => {
        window.removeEventListener('resize', onWindowChange)
        window.removeEventListener('scroll', onWindowChange, true)
        clearCloseTimer()
    })

    return { cardRef, open, clipped, cardStyle, show, close, enterTrigger, leaveTrigger, enterCard, leaveCard }
}
