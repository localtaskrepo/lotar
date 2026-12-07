import { describe, expect, it, vi } from 'vitest'
import { lookupFile } from '../composables/useFileReferences'

// DEV-1019: a hub serves several repositories, so the same name in tickets of
// two projects names two files, looked up in each project's repository.

const resolveFiles = vi.hoisted(() =>
    vi.fn(async (payload: { project?: string; references: string[] }) => ({
        items: payload.references.map((reference) => ({
            reference,
            path: payload.project ? `${payload.project.toLowerCase()}/${reference}` : reference,
        })),
    })),
)

vi.mock('../api/client', () => ({ api: { resolveFiles } }))

describe('file references by project', () => {
    it('looks a name up in the repository of the project it was written in', async () => {
        expect(lookupFile('guide.md')).toBeUndefined()
        expect(lookupFile('guide.md', '', 'SECOND')).toBeUndefined()
        await vi.waitFor(() => expect(lookupFile('guide.md', '', 'SECOND')).toBe('second/guide.md'))
        expect(lookupFile('guide.md')).toBe('guide.md')
        expect(resolveFiles).toHaveBeenCalledTimes(2)
        expect(resolveFiles).toHaveBeenCalledWith({ base: undefined, project: undefined, references: ['guide.md'] })
        expect(resolveFiles).toHaveBeenCalledWith({ base: undefined, project: 'SECOND', references: ['guide.md'] })
    })
})
