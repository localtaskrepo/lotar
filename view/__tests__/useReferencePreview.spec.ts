import { flushPromises } from '@vue/test-utils'
import { beforeEach, describe, expect, it, vi } from 'vitest'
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

    // DEV-2123: a failed "Show earlier/later lines" keeps the loaded lines and can be pressed again.
    describe('when a request fails', () => {
        function snippetOf(context: { before: number; after: number }) {
            const start = 30 - context.before
            const end = 30 + context.after
            return {
                path: 'src/lib.rs',
                start_line: start,
                end_line: end,
                highlight_start: 30,
                highlight_end: 30,
                total_lines: 100,
                lines: Array.from({ length: end - start + 1 }, (_, index) => ({
                    number: start + index,
                    text: `line ${start + index}`,
                })),
                has_more_before: true,
                has_more_after: true,
            }
        }

        beforeEach(() => {
            referenceSnippet.mockReset()
            referenceSnippet.mockImplementation(async (_code, context) =>
                snippetOf(context as { before: number; after: number }),
            )
        })

        it.each([
            { direction: 'before' as const, range: { before: 10, after: 6 }, lines: [20, 36] },
            { direction: 'after' as const, range: { before: 6, after: 10 }, lines: [24, 40] },
        ])('keeps the lines and retries the same range ($direction)', async ({ direction, range, lines }) => {
            const preview = useReferencePreview()
            const shown = () => [
                preview.hoveredReferenceSnippet.value?.start_line,
                preview.hoveredReferenceSnippet.value?.end_line,
            ]
            const canExpand = () =>
                direction === 'before'
                    ? preview.hoveredReferenceCanExpandBefore.value
                    : preview.hoveredReferenceCanExpandAfter.value

            preview.onReferenceEnter('src/lib.rs')
            await flushPromises()

            referenceSnippet.mockRejectedValueOnce(new Error('Server unavailable'))
            preview.expandReferenceSnippet('src/lib.rs', direction)
            await flushPromises()
            expect(referenceSnippet).toHaveBeenLastCalledWith('src/lib.rs', range, undefined)
            expect(preview.hoveredReferenceError.value).toBe('Server unavailable')
            expect(shown()).toEqual([24, 36])
            expect(canExpand()).toBe(true)

            // Hovering again shows the loaded lines without the old error, and asks for nothing.
            preview.onReferenceEnter('src/lib.rs')
            await flushPromises()
            expect(preview.hoveredReferenceError.value).toBeNull()
            expect(shown()).toEqual([24, 36])
            expect(referenceSnippet).toHaveBeenCalledTimes(2)

            referenceSnippet.mockRejectedValueOnce(new Error('Server unavailable'))
            preview.expandReferenceSnippet('src/lib.rs', direction)
            await flushPromises()
            expect(preview.hoveredReferenceError.value).toBe('Server unavailable')

            preview.expandReferenceSnippet('src/lib.rs', direction)
            await flushPromises()
            expect(referenceSnippet).toHaveBeenCalledTimes(4)
            expect(referenceSnippet).toHaveBeenLastCalledWith('src/lib.rs', range, undefined)
            expect(preview.hoveredReferenceError.value).toBeNull()
            expect(shown()).toEqual(lines)
        })

        it('shows a failed first load and tries again on the next hover', async () => {
            const preview = useReferencePreview()
            referenceSnippet.mockRejectedValueOnce(new Error('Server unavailable'))
            preview.onReferenceEnter('src/lib.rs')
            await flushPromises()
            expect(preview.hoveredReferenceError.value).toBe('Server unavailable')
            expect(preview.hoveredReferenceSnippet.value).toBeNull()

            preview.onReferenceEnter('src/lib.rs')
            await flushPromises()
            expect(referenceSnippet).toHaveBeenCalledTimes(2)
            expect(referenceSnippet).toHaveBeenLastCalledWith('src/lib.rs', { before: 6, after: 6 }, undefined)
            expect(preview.hoveredReferenceError.value).toBeNull()
            expect(preview.hoveredReferenceSnippet.value?.start_line).toBe(24)
        })
    })
})
