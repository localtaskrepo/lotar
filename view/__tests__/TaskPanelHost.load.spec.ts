import { flushPromises, mount } from '@vue/test-utils'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'

// DEV-992: the panel chunk loads on first open; a failed download must offer
// Retry and Close in a modal dialog (no page reload), and a later open must try again.
let failures = 0
let inPlaceLoads = 0
const PanelStub = { name: 'TaskPanel', props: ['open', 'taskId'], template: '<div data-testid="panel" />' }

describe('TaskPanelHost panel loading (DEV-992)', () => {
    let TaskPanelHost: (typeof import('../components/TaskPanelHost.vue'))['default']
    let controller: ReturnType<(typeof import('../composables/useTaskPanelController'))['useTaskPanelController']>
    let wrapper: ReturnType<typeof mount> | null = null

    beforeEach(async () => {
        // A fresh module graph per test, so each one starts with an unloaded panel.
        vi.resetModules()
        failures = 1
        inPlaceLoads = 0
        vi.doMock('../utils/chunkLoad', async (importOriginal) => {
            const actual = await importOriginal<typeof import('../utils/chunkLoad')>()
            return {
                ...actual,
                loadWithInPlaceRecovery: <T>(load: () => Promise<T>) => {
                    inPlaceLoads += 1
                    return actual.loadWithInPlaceRecovery(load)
                },
            }
        })
        vi.doMock('../components/TaskPanel.vue', () => {
            if (failures > 0) {
                failures -= 1
                throw new Error('Failed to fetch dynamically imported module')
            }
            return { __esModule: true, default: PanelStub }
        })
        TaskPanelHost = (await import('../components/TaskPanelHost.vue')).default
        controller = (await import('../composables/useTaskPanelController')).useTaskPanelController()
    })

    afterEach(() => {
        controller.closeTaskPanel()
        wrapper?.unmount()
        document.body.innerHTML = ''
    })

    async function openAndSettle(taskId: string) {
        controller.openTaskPanel({ taskId })
        await flushPromises()
        await flushPromises()
    }

    const errorDialog = () => document.body.querySelector('[role="dialog"]')
    const button = (label: string) =>
        [...document.body.querySelectorAll('button')].find((b) => b.textContent.trim() === label) as HTMLButtonElement

    it('shows Retry after a failed load and opens the panel once it loads', async () => {
        wrapper = mount(TaskPanelHost, { attachTo: document.body })
        await openAndSettle('A-1')

        expect(errorDialog()?.textContent).toContain("The task panel didn't load")
        expect(document.activeElement).toBe(button('Retry'))
        // Loaded so the stale-chunk reload leaves this failure to the dialog.
        expect(inPlaceLoads).toBe(1)

        button('Retry').click()
        await flushPromises()
        await flushPromises()

        expect(errorDialog()).toBeNull()
        expect(wrapper.findComponent({ name: 'TaskPanel' }).props()).toMatchObject({ open: true, taskId: 'A-1' })
    })

    it('Close closes the panel, and the next open loads again', async () => {
        wrapper = mount(TaskPanelHost, { attachTo: document.body })
        await openAndSettle('A-1')

        button('Close').click()
        await flushPromises()
        expect(controller.state.open).toBe(false)
        expect(errorDialog()).toBeNull()

        await openAndSettle('A-2')
        expect(errorDialog()).toBeNull()
        expect(wrapper.findComponent({ name: 'TaskPanel' }).props()).toMatchObject({ open: true, taskId: 'A-2' })
    })

    it('keeps Tab inside the dialog and closes it on Escape', async () => {
        wrapper = mount(TaskPanelHost, { attachTo: document.body })
        await openAndSettle('A-1')

        const tab = (shiftKey = false) =>
            document.activeElement?.dispatchEvent(
                new KeyboardEvent('keydown', { key: 'Tab', shiftKey, bubbles: true, cancelable: true }),
            )
        tab(true)
        expect(document.activeElement).toBe(button('Close'))
        tab()
        expect(document.activeElement).toBe(button('Retry'))

        document.activeElement?.dispatchEvent(
            new KeyboardEvent('keydown', { key: 'Escape', bubbles: true, cancelable: true }),
        )
        await flushPromises()
        expect(controller.state.open).toBe(false)
        expect(errorDialog()).toBeNull()
    })
})
