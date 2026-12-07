import { flushPromises } from '@vue/test-utils'
import { describe, expect, it, vi } from 'vitest'
import { ref } from 'vue'
import { useReferencePreview } from '../composables/useReferencePreview'

const referenceSnippet = vi.hoisted(() =>
    vi.fn(async (code: string, _context: unknown, project?: string) => ({
        path: code,
        start_line: 1,
        end_line: 1,
        highlight_start: 1,
        highlight_end: 1,
        total_lines: 1,
        lines: [{ number: 1, text: `${project} line` }],
        has_more_before: false,
        has_more_after: false,
    })),
)

vi.mock('../api/client', () => ({ api: { referenceSnippet } }))

describe('useReferencePreview', () => {
    // DEV-1147: in a hub the same path exists in two repositories; each ticket shows its own.
    it('loads and caches the snippet per project', async () => {
        const project = ref('ONE')
        const preview = useReferencePreview(() => project.value)

        preview.onReferenceEnter('src/lib.rs')
        await flushPromises()
        expect(referenceSnippet).toHaveBeenLastCalledWith('src/lib.rs', { before: 6, after: 6 }, 'ONE')
        expect(preview.hoveredReferenceSnippet.value?.lines[0]?.text).toBe('ONE line')

        project.value = 'TWO'
        expect(preview.hoveredReferenceSnippet.value).toBeNull()
        preview.onReferenceEnter('src/lib.rs')
        await flushPromises()
        expect(referenceSnippet).toHaveBeenLastCalledWith('src/lib.rs', { before: 6, after: 6 }, 'TWO')
        expect(preview.hoveredReferenceSnippet.value?.lines[0]?.text).toBe('TWO line')

        project.value = 'ONE'
        preview.onReferenceEnter('src/lib.rs')
        await flushPromises()
        expect(referenceSnippet).toHaveBeenCalledTimes(2)
        expect(preview.hoveredReferenceSnippet.value?.lines[0]?.text).toBe('ONE line')
    })
})
