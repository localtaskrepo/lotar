import { expect, it, vi } from 'vitest'
import type { TaskDTO } from '../api/types'
import { useTaskPanelStagedAttachments } from '../composables/task-panel/useTaskPanelStagedAttachments'

const { uploadTaskAttachment, updateTask } = vi.hoisted(() => ({
    uploadTaskAttachment: vi.fn(),
    updateTask: vi.fn(),
}))
vi.mock('../api/client', () => ({ api: { uploadTaskAttachment, updateTask } }))

it('points links to staged files at the uploaded ones, also with a title or in angle brackets', async () => {
    const description =
        '![a](attachment:staged-1) ![a](attachment:staged-1 "t") [a](<attachment:staged-1>) [b](attachment:staged-12)'
    const created = { id: 'TP-1', description } as TaskDTO
    uploadTaskAttachment.mockResolvedValue({ stored_path: 'a.png', task: created })
    updateTask.mockImplementation(async (id: string, patch: Partial<TaskDTO>) => ({ ...created, ...patch, id }))

    const staged = useTaskPanelStagedAttachments()
    staged.stageFiles([new File(['x'], 'a.txt')])
    const { task } = await staged.uploadStaged(created)

    expect(task.description).toBe(
        '![a](attachment:a.png) ![a](attachment:a.png "t") [a](<attachment:a.png>) [b](attachment:staged-12)',
    )
})
