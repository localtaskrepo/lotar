import { ref } from 'vue'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { useColumnDragReorder } from '../composables/useColumnDragReorder'
import type { ColKey } from '../composables/useColumns'

function makeDataTransfer(initial: Record<string, string> = {}) {
    const store: Record<string, string> = { ...initial }
    return {
        effectAllowed: 'none',
        setData: (type: string, value: string) => {
            store[type] = value
        },
        getData: (type: string) => store[type] || '',
        __store: store,
    }
}

function makeEvent(options: { dataTransfer?: any; clientX?: number; currentTarget?: any } = {}) {
    return {
        dataTransfer: options.dataTransfer,
        clientX: options.clientX ?? 0,
        currentTarget: 'currentTarget' in options ? options.currentTarget : null,
    } as any
}

function makeTarget(rect: { left: number; width: number }) {
    return { getBoundingClientRect: () => ({ left: rect.left, width: rect.width }) } as any
}

describe('useColumnDragReorder', () => {
    beforeEach(() => {
        vi.useFakeTimers({ toFake: ['Date'] })
        vi.setSystemTime(new Date('2026-01-01T00:00:00Z'))
    })
    afterEach(() => {
        vi.useRealTimers()
    })

    function setup(order: ColKey[] = ['id', 'title', 'status', 'priority', 'reporter', 'modified']) {
        const columnOrder = ref<ColKey[]>([...order])
        const onSort = vi.fn()
        const dnd = useColumnDragReorder({ columnOrder, onSort })
        return { columnOrder, onSort, dnd }
    }

    it('moves a column before the drop target', () => {
        const { columnOrder, dnd } = setup()
        dnd.moveColumn('priority', 'title', 'before')
        expect(columnOrder.value).toEqual(['id', 'priority', 'title', 'status', 'reporter', 'modified'])
    })

    it('moves a column after the drop target', () => {
        const { columnOrder, dnd } = setup()
        dnd.moveColumn('id', 'status', 'after')
        expect(columnOrder.value).toEqual(['title', 'status', 'id', 'priority', 'reporter', 'modified'])
    })

    it('ignores no-op and unknown-target moves without replacing the order array', () => {
        const { columnOrder, dnd } = setup()
        const original = columnOrder.value
        dnd.moveColumn('status', 'status', 'after')
        dnd.moveColumn('title', 'custom:Missing', 'before')
        expect(columnOrder.value).toBe(original)
    })

    it('keeps slots for columns that are not currently visible', () => {
        const { columnOrder, dnd } = setup()
        dnd.moveColumn('modified', 'id', 'before')
        expect(columnOrder.value.filter((c) => c === 'reporter')).toEqual(['reporter'])
        expect(columnOrder.value).toHaveLength(6)
        expect(columnOrder.value).toEqual(['modified', 'id', 'title', 'status', 'priority', 'reporter'])
    })

    it('starts a drag with the column key as its data, which Firefox needs to drag at all', () => {
        const { dnd } = setup()
        const dt = makeDataTransfer()
        dnd.onColDragStart('priority', makeEvent({ dataTransfer: dt }))
        expect(dt.effectAllowed).toBe('move')
        expect(dt.__store).toEqual({ 'text/plain': 'priority' })
        expect(dnd.draggingCol.value).toBe('priority')
        expect(dnd.dragOverCol.value).toBeNull()
        expect(dnd.dragOverPos.value).toBe('before')
    })

    it.each([
        ['a ticket row', { 'text/plain': 'AAA-1' }],
        ['text that names a column', { 'text/plain': 'modified' }],
        ['a link', { 'text/uri-list': 'https://example.com/', 'text/plain': 'https://example.com/' }],
        ['a file', {}],
    ])('ignores %s dragged over and dropped on a header', (_what, data: Record<string, string>) => {
        const { columnOrder, onSort, dnd } = setup()
        const original = columnOrder.value
        const event = makeEvent({
            dataTransfer: makeDataTransfer(data),
            currentTarget: makeTarget({ left: 100, width: 200 }),
            clientX: 299,
        })

        dnd.onColDragOver('status', event)
        expect(dnd.dragOverCol.value).toBeNull()
        expect(dnd.dragOverPos.value).toBe('before')

        dnd.onColDrop('status')
        expect(columnOrder.value).toBe(original)

        // No column was dragged, so the next header click sorts.
        dnd.onHeaderActivate('title')
        expect(onSort).toHaveBeenCalledWith('title')
    })

    it('computes before/after from the pointer position against the target midpoint', () => {
        const { dnd } = setup()
        const target = makeTarget({ left: 100, width: 200 }) // midpoint x = 200
        dnd.onColDragStart('id', makeEvent({ dataTransfer: makeDataTransfer() }))

        dnd.onColDragOver('title', makeEvent({ currentTarget: target, clientX: 199 }))
        expect(dnd.dragOverCol.value).toBe('title')
        expect(dnd.dragOverPos.value).toBe('before')

        dnd.onColDragOver('title', makeEvent({ currentTarget: target, clientX: 200 }))
        expect(dnd.dragOverPos.value).toBe('before')

        dnd.onColDragOver('title', makeEvent({ currentTarget: target, clientX: 201 }))
        expect(dnd.dragOverPos.value).toBe('after')

        // Missing target or zero-width rect falls back to 'before'.
        dnd.onColDragOver('title', makeEvent({ currentTarget: null, clientX: 999 }))
        expect(dnd.dragOverPos.value).toBe('before')
        dnd.onColDragOver('title', makeEvent({ currentTarget: makeTarget({ left: 0, width: 0 }), clientX: 0 }))
        expect(dnd.dragOverPos.value).toBe('before')
    })

    it('resets indicator state on drop and swallows the next click for 250ms', () => {
        const { onSort, dnd } = setup()
        const dt = makeDataTransfer()
        dnd.onColDragStart('priority', makeEvent({ dataTransfer: dt }))
        dnd.onColDragOver(
            'status',
            makeEvent({ dataTransfer: dt, currentTarget: makeTarget({ left: 100, width: 200 }) }),
        )
        dnd.onColDrop('status')

        expect(dnd.draggingCol.value).toBeNull()
        expect(dnd.dragOverCol.value).toBeNull()
        expect(dnd.dragOverPos.value).toBe('before')

        dnd.onHeaderActivate('title')
        expect(onSort).not.toHaveBeenCalled()

        vi.setSystemTime(new Date(Date.now() + 249))
        dnd.onHeaderActivate('title')
        expect(onSort).not.toHaveBeenCalled()

        vi.setSystemTime(new Date(Date.now() + 1))
        dnd.onHeaderActivate('title')
        expect(onSort).toHaveBeenCalledTimes(1)
        expect(onSort).toHaveBeenCalledWith('title')
    })

    it('aborts cleanly on dragend without reordering and keeps the click guard armed', () => {
        const { columnOrder, onSort, dnd } = setup()
        const dt = makeDataTransfer()
        dnd.onColDragStart('priority', makeEvent({ dataTransfer: dt }))
        dnd.onColDragOver(
            'status',
            makeEvent({ dataTransfer: dt, currentTarget: makeTarget({ left: 100, width: 200 }) }),
        )
        dnd.onColDragEnd()

        expect(dnd.draggingCol.value).toBeNull()
        expect(dnd.dragOverCol.value).toBeNull()
        expect(dnd.dragOverPos.value).toBe('before')
        expect(columnOrder.value.indexOf('priority')).toBeGreaterThan(columnOrder.value.indexOf('status'))

        dnd.onHeaderActivate('status')
        expect(onSort).not.toHaveBeenCalled()
        vi.setSystemTime(new Date(Date.now() + 250))
        dnd.onHeaderActivate('status')
        expect(onSort).toHaveBeenCalledWith('status')
    })
})
