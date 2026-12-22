import { flushPromises } from '@vue/test-utils'
import { beforeEach, describe, expect, it, vi } from 'vitest'
import { computed, reactive, ref } from 'vue'

const { api } = vi.hoisted(() => ({ api: { reorderTaskAttachments: vi.fn() } }))
vi.mock('../api/client', () => ({ api }))
vi.mock('../components/toast', () => ({ showToast: vi.fn() }))

import { showToast } from '../components/toast'
import { useAttachmentReorder } from '../composables/task-panel/useAttachmentReorder'

function setup({ canAttach = true } = {}) {
    const task = reactive<any>({
        id: 'A-1',
        references: [
            { attachment: 'one.png' },
            { attachment: 'notes.txt' },
            { link: 'https://example.com' },
            { attachment: 'two.png' },
        ],
    })
    const attachments = computed(() => task.references.filter((entry: any) => entry.attachment))
    const ending = (suffix: string) =>
        computed(() => attachments.value.filter((e: any) => e.attachment.endsWith(suffix)))
    const respond = vi.fn()
    const reorder = useAttachmentReorder({
        panel: { task, requestScope: () => () => true } as any,
        attachments,
        galleryAttachments: ending('.png'),
        fileAttachments: ending('.txt'),
        canAttachFiles: ref(canAttach),
        referenceResponse: () => respond,
    })
    const order = () => attachments.value.map((entry: any) => entry.attachment)
    return { task, reorder, order, respond }
}

const key = (name: string) => ({ altKey: true, key: name, preventDefault: vi.fn() }) as unknown as KeyboardEvent
const drag = () =>
    ({
        preventDefault: vi.fn(),
        stopPropagation: vi.fn(),
        dataTransfer: { clearData: vi.fn(), setData: vi.fn() },
    }) as unknown as DragEvent

describe('useAttachmentReorder', () => {
    beforeEach(() => {
        vi.mocked(showToast).mockReset()
        api.reorderTaskAttachments.mockReset().mockResolvedValue({ id: 'A-1' })
    })

    it('moves an image within the images and leaves files and links where they are', async () => {
        const { task, reorder, respond } = setup()
        reorder.useAsCover('two.png')
        expect(task.references).toEqual([
            { attachment: 'two.png' },
            { attachment: 'notes.txt' },
            { link: 'https://example.com' },
            { attachment: 'one.png' },
        ])
        await flushPromises()
        expect(api.reorderTaskAttachments).toHaveBeenCalledWith({
            id: 'A-1',
            attachments: ['two.png', 'notes.txt', 'one.png'],
        })
        expect(respond).toHaveBeenCalledWith({ id: 'A-1' })
    })

    it('drops a tile onto another of its group only', async () => {
        const { reorder, order } = setup()
        reorder.onReorderDragStart(drag(), 'gallery', 'one.png')
        reorder.onReorderDragOver(drag(), 'files', 'notes.txt')
        expect(reorder.dropTarget.value).toBeNull()
        reorder.onReorderDragOver(drag(), 'gallery', 'two.png')
        expect(reorder.dropTarget.value).toBe('two.png')
        reorder.onReorderDrop(drag(), 'gallery', 'two.png')
        expect(reorder.dropTarget.value).toBeNull()
        expect(order()).toEqual(['two.png', 'notes.txt', 'one.png'])
        await flushPromises()
    })

    it('moves with Alt+Arrow and sends nothing at the edge or without permission', async () => {
        const { reorder, order } = setup()
        reorder.onReorderKey(key('ArrowLeft'), 'gallery', 'one.png')
        expect(api.reorderTaskAttachments).not.toHaveBeenCalled()
        reorder.onReorderKey(key('ArrowRight'), 'gallery', 'one.png')
        expect(order()).toEqual(['two.png', 'notes.txt', 'one.png'])
        await flushPromises()

        const readOnly = setup({ canAttach: false })
        readOnly.reorder.onReorderKey(key('ArrowRight'), 'gallery', 'one.png')
        expect(api.reorderTaskAttachments).toHaveBeenCalledTimes(1)
    })

    it('puts the old order back and says so when the server refuses', async () => {
        vi.spyOn(console, 'warn').mockImplementation(() => undefined)
        api.reorderTaskAttachments.mockRejectedValue(new Error('busy'))
        const { reorder, order } = setup()
        reorder.useAsCover('two.png')
        await flushPromises()
        expect(order()).toEqual(['one.png', 'notes.txt', 'two.png'])
        expect(showToast).toHaveBeenCalledWith('Could not save the new attachment order')
    })
})
