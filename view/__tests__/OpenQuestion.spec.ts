import { mount } from '@vue/test-utils'
import { describe, expect, it, vi } from 'vitest'

vi.mock('../api/client', () => ({ api: {} }))

import OpenQuestion from '../components/OpenQuestion.vue'
import { plainMarkdownLine } from '../utils/text'

const question = { date: '2026-01-02T00:00:00Z', text: 'Ship it?', question: { options: [{ key: 'y', label: 'Yes' }] } }

describe('OpenQuestion (DEV-692)', () => {
    it("shows a list row's open_question, which has no comments", () => {
        const wrapper = mount(OpenQuestion, { props: { task: { id: 'A-1', open_question: question } } })
        expect(wrapper.text()).toContain('Ship it?')
    })

    it('prefers the comments of a whole task', () => {
        const wrapper = mount(OpenQuestion, {
            props: { task: { id: 'A-1', comments: [], open_question: question } },
        })
        expect(wrapper.text()).not.toContain('Ship it?')
    })
})

describe('OpenQuestion (DEV-1442)', () => {
    it("shows a picture the question links as attachment:<name> from the ticket's attachments", async () => {
        const stored = 'mark-a.0123456789abcdef0123456789abcdef.png'
        const withPicture = { ...question, text: `Which mark?\n\n![Mark A](attachment:${stored})` }
        const wrapper = mount(OpenQuestion, { props: { task: { id: 'A-1', open_question: withPicture } } })
        await wrapper.get('[data-testid="open-question-toggle"]').trigger('click')
        // The Markdown renderer loads on demand (DEV-2495).
        const picture = await vi.waitFor(() => wrapper.get('img'))
        expect(picture.attributes('src')).toContain('/api/attachments/h/0123456789abcdef0123456789abcdef/mark-a.png')
    })
})

describe('OpenQuestion summary (DEV-2497)', () => {
    const summaryOf = (text: string) =>
        mount(OpenQuestion, { props: { task: { id: 'A-1', open_question: { ...question, text } } } })
            .get('[data-testid="open-question-toggle"]')
            .text()

    it.each([
        ['Use the **example page**?', 'Use the example page?'],
        ['**Ship *it* now**, *or __not__ yet*?', 'Ship it now, or not yet?'],
        ['~~Drop~~ _keep my_file.ts_ `old_*name*`?', 'Drop keep my_file.ts old_*name*?'],
        ['## Merge [the branch](https://example.com/a_(b)) ![shot](attachment:a.png)?', 'Merge the branch shot?'],
        ['Copy **src/*.ts**?', 'Copy src/*.ts?'],
        ['Copy *src/**/a.ts* or __src/*.vue__?', 'Copy src/**/a.ts or src/*.vue?'],
        ['***Now** or later*, **2 * 3**?', 'Now or later, 2 * 3?'],
        ['****Now**or****later?', 'Now**orlater?'],
        ['> - See <https://example.com/x>?', 'See https://example.com/x?'],
    ])('shows %s without its Markdown marks', (text, summary) => {
        expect(summaryOf(text)).toBe(summary)
    })

    it.each(['Is 2 * 3 * 4 right?', 'Rename my_old_name to __x?', '#12 or ~5 files?', '1. Now or later?'])(
        'keeps %s, whose characters mark nothing',
        (text) => {
            expect(summaryOf(text)).toBe(text)
        },
    )

    it('keeps escaped characters, without the backslash', () => {
        expect(summaryOf(String.raw`Match \*.ts and \*.vue?`)).toBe('Match *.ts and *.vue?')
    })

    it('shortens the text after taking the marks out', () => {
        expect(summaryOf(`**${'a'.repeat(80)}**`)).toBe('a'.repeat(80))
    })

    it('falls back to a fixed text when only marks are left', () => {
        expect(summaryOf('![](attachment:a.png)\n\nWhich one?')).toBe('Open question')
    })

    // Comparing every mark with all text or marks before it takes over 10 seconds here, a single pass milliseconds.
    it.each([
        ['a pasted field list', 'some_key_name, ', '', 'some_key_name, '],
        ['marks without a partner', '_a ', 'a* ', '_a '],
    ])('stays fast on a long line: %s (DEV-2499)', { timeout: 5_000 }, (_name, first, second, shown) => {
        const text = first.repeat(20_000) + second.repeat(20_000)
        expect(plainMarkdownLine(text)).toBe((shown.repeat(20_000) + second.repeat(20_000)).trim())
    })
})
