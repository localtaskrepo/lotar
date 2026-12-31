import { onBeforeUnmount, onMounted, watch, type Ref } from 'vue'
import { isComposingKey } from '../utils/inputComposition'

interface ModalEntry {
    overlay: HTMLElement
    dialog: HTMLElement
    before: HTMLElement | null
    lastFocus: HTMLElement | null
    focusObserver: MutationObserver | null
    focusDialog: boolean
    close: () => void
}

interface ModalStackOptions {
    open: () => boolean
    overlay: Readonly<Ref<HTMLElement | null>>
    dialog: Readonly<Ref<HTMLElement | null>>
    onClose: () => void
    /** False keeps the dialog open on Escape and the backdrop, such as while it submits. */
    dismissible?: () => boolean
    /** Selector of the control to focus first; default is the first one. */
    initialFocus?: () => string | undefined
    /** Focus the dialog itself (it needs a `tabindex`), for one that starts with controls no stray Enter should press. */
    focusDialog?: boolean
}

/** Elements on `body` that stay usable over an open dialog, such as toasts. */
const ABOVE_MODALS = '[data-above-modals], [role="tooltip"]'
/** The ones whose buttons the keyboard reaches too, with Tab from the dialog's edge. */
const TAB_ABOVE_MODALS = '[data-above-modals]'

// Shared ownership prevents a nested dialog from unlocking or dismissing its parent.
const modalStack: ModalEntry[] = []
const inertBefore = new Map<HTMLElement, boolean>()
let bodyOverflow: { value: string; priority: string } | null = null
let bodyObserver: MutationObserver | null = null
let aboveObserver: MutationObserver | null = null

function topModal() {
    return modalStack[modalStack.length - 1]
}

function eligible(element: HTMLElement): boolean {
    if (
        !element.isConnected ||
        element.matches(':disabled') ||
        element.closest('[hidden], [inert], [aria-hidden="true"]')
    )
        return false
    for (let parent: HTMLElement | null = element; parent; parent = parent.parentElement) {
        const style = getComputedStyle(parent)
        if (style.display === 'none' || style.visibility === 'hidden') return false
    }
    return true
}

function focusable(dialog: HTMLElement): HTMLElement[] {
    return Array.from(
        dialog.querySelectorAll<HTMLElement>(
            'button, input:not([type="hidden"]), select, textarea, a[href], summary, [contenteditable="true"], [tabindex]',
        ),
    ).filter((element) => element.tabIndex >= 0 && eligible(element))
}

function focusEntry(entry: ModalEntry) {
    const first = entry.focusDialog ? null : focusable(entry.dialog)[0]
    const target = entry.lastFocus && eligible(entry.lastFocus) ? entry.lastFocus : first || entry.dialog
    target.focus({ preventScroll: true })
}

/** The toast host or the like that holds `element`. */
function hostAbove(element: Element | null): Element | null {
    return element?.closest(TAB_ABOVE_MODALS) ?? null
}

/** Gives focus back to the dialog once the focused control above it is gone, such as an expired toast's. */
function watchAbove(host: Element) {
    aboveObserver = new MutationObserver(() => {
        const entry = topModal()
        if (entry && (!document.activeElement || document.activeElement === document.body)) focusEntry(entry)
    })
    aboveObserver.observe(host, { childList: true, subtree: true })
}

function stopWatchingAbove() {
    aboveObserver?.disconnect()
    aboveObserver = null
}

function handleModalFocus(event: FocusEvent) {
    const entry = topModal()
    if (!entry) return
    stopWatchingAbove()
    const host = event.target instanceof Element ? hostAbove(event.target) : null
    if (host) {
        watchAbove(host)
    } else if (event.target instanceof HTMLElement && entry.dialog.contains(event.target)) {
        entry.lastFocus = event.target
    } else {
        focusEntry(entry)
    }
}

/** Whether the browser's own Tab from `active` would leave the dialog. */
function tabLeaves(dialog: HTMLElement, controls: HTMLElement[], active: Element | null, back: boolean): boolean {
    if (!active || active === dialog || !dialog.contains(active)) return true
    // The browser also stops at elements not listed as controls, such as a code block that scrolls.
    const ahead = back ? Node.DOCUMENT_POSITION_PRECEDING : Node.DOCUMENT_POSITION_FOLLOWING
    return !controls.some((control) => control !== active && active.compareDocumentPosition(control) & ahead)
}

function handleModalKeydown(event: KeyboardEvent) {
    const entry = topModal()
    if (!entry || event.defaultPrevented || isComposingKey(event)) return
    if (event.key === 'Escape') {
        event.preventDefault()
        event.stopImmediatePropagation()
        entry.close()
    } else if (event.key === 'Tab') {
        const active = document.activeElement
        const controls = focusable(entry.dialog)
        if (!tabLeaves(entry.dialog, controls, active, event.shiftKey)) return
        event.preventDefault()
        // Controls above the dialog come between its last and its first one.
        const above = Array.from(document.querySelectorAll<HTMLElement>(TAB_ABOVE_MODALS)).flatMap(focusable)
        const ring = event.shiftKey ? [...above.reverse(), ...controls.reverse()] : [...above, ...controls]
        const position = ring.findIndex((control) => control === active && hostAbove(control))
        ;(ring[position + 1] || entry.dialog).focus()
    }
}

function refreshModalEnvironment() {
    for (const [element, wasInert] of inertBefore) {
        if (wasInert) element.setAttribute('inert', '')
        else element.removeAttribute('inert')
    }
    inertBefore.clear()
    const top = topModal()
    if (!top) return
    for (const element of Array.from(document.body.children)) {
        if (!(element instanceof HTMLElement) || element.contains(top.overlay) || element.matches(ABOVE_MODALS))
            continue
        inertBefore.set(element, element.hasAttribute('inert'))
        element.setAttribute('inert', '')
    }
    modalStack.forEach((entry, index) => {
        entry.overlay.style.zIndex = `calc(var(--z-modal) + ${index})`
    })
}

/** What had focus when a dialog opens; a dialog closing in the same update may already be gone from the page. */
function focusBefore(): HTMLElement | null {
    const active = document.activeElement
    if (active instanceof HTMLElement && active !== document.body) return active
    return topModal()?.lastFocus ?? null
}

/**
 * Makes a dialog modal: focus moves in, stays in and goes back to its opener on close, the page behind is inert and
 * Escape closes only the topmost one.
 */
export function useModalStack(options: ModalStackOptions) {
    let entry: ModalEntry | null = null

    function requestClose() {
        if (entry && entry !== topModal()) return
        if (options.dismissible?.() !== false) options.onClose()
        else if (entry) focusEntry(entry)
    }

    function activate() {
        const overlay = options.overlay.value
        const dialog = options.dialog.value
        // Detached test/render roots must not acquire global document ownership.
        if (entry || !dialog?.isConnected || !overlay) return
        const active: ModalEntry = {
            overlay,
            dialog,
            before: focusBefore(),
            lastFocus: null,
            focusObserver: null,
            focusDialog: options.focusDialog ?? false,
            close: requestClose,
        }
        entry = active
        if (!modalStack.length) {
            bodyOverflow = {
                value: document.body.style.getPropertyValue('overflow'),
                priority: document.body.style.getPropertyPriority('overflow'),
            }
            document.body.style.setProperty('overflow', 'hidden')
            document.addEventListener('focusin', handleModalFocus, true)
            document.addEventListener('keydown', handleModalKeydown)
            bodyObserver = new MutationObserver(refreshModalEnvironment)
            bodyObserver.observe(document.body, { childList: true })
        }
        modalStack.push(active)
        refreshModalEnvironment()
        active.focusObserver = new MutationObserver(() => {
            if (topModal() !== active || !active.dialog.isConnected) return
            const focused = document.activeElement
            if (hostAbove(focused)) return
            if (!(focused instanceof HTMLElement) || !active.dialog.contains(focused) || !eligible(focused))
                focusEntry(active)
        })
        active.focusObserver.observe(dialog, {
            childList: true,
            subtree: true,
            attributes: true,
            attributeFilter: ['disabled', 'hidden', 'inert', 'style', 'class', 'tabindex', 'aria-hidden'],
        })
        const preferred = dialog.querySelector<HTMLElement>(options.initialFocus?.() || '[autofocus], [data-autofocus]')
        if (preferred && eligible(preferred)) preferred.focus({ preventScroll: true })
        else focusEntry(active)
    }

    function deactivate() {
        if (!entry) return
        const closing = entry
        closing.focusObserver?.disconnect()
        const wasTop = closing === topModal()
        modalStack.splice(modalStack.indexOf(closing), 1)
        entry = null
        // A dialog opened from this one gives focus back to where this one was opened.
        for (const other of modalStack) {
            if (other.before && closing.dialog.contains(other.before)) other.before = closing.before
        }
        refreshModalEnvironment()
        if (!modalStack.length) {
            bodyObserver?.disconnect()
            bodyObserver = null
            stopWatchingAbove()
            document.removeEventListener('focusin', handleModalFocus, true)
            document.removeEventListener('keydown', handleModalKeydown)
            if (bodyOverflow?.value)
                document.body.style.setProperty('overflow', bodyOverflow.value, bodyOverflow.priority)
            else document.body.style.removeProperty('overflow')
            bodyOverflow = null
        }
        if (!wasTop) return
        const parent = topModal()
        if (closing.before && eligible(closing.before) && (!parent || parent.dialog.contains(closing.before))) {
            closing.before.focus({ preventScroll: true })
        } else if (parent) {
            focusEntry(parent)
        } else {
            const previousTabindex = document.body.getAttribute('tabindex')
            document.body.setAttribute('tabindex', '-1')
            document.body.focus({ preventScroll: true })
            if (previousTabindex === null) document.body.removeAttribute('tabindex')
            else document.body.setAttribute('tabindex', previousTabindex)
        }
    }

    watch(options.open, (open) => (open ? activate() : deactivate()), { flush: 'post' })
    onMounted(() => {
        if (options.open()) activate()
    })
    onBeforeUnmount(deactivate)

    return { requestClose, handleModalKeydown }
}
