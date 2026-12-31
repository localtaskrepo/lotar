import { describe, expect, it } from 'vitest'
import {
    attachmentDisplayName,
    attachmentHoverTitle,
    attachmentKind,
    attachmentUrl,
    extractDroppedUrls,
    linkDisplayName,
    linkHref,
    normalizeUrlCandidate,
} from '../utils/taskAttachments'
import { extractUrlsFromText } from '../utils/textLinks'

const HASH = '0123456789abcdef0123456789abcdef'

describe('task attachment helpers (DEV-116)', () => {
    it('builds hash URLs scoped to the task project and path URLs otherwise', () => {
        expect(attachmentUrl(`notes-${HASH}.txt`, 'REF-1')).toBe(`/api/attachments/h/${HASH}/notes.txt?project=REF`)
        expect(attachmentUrl(`notes.txt.${HASH}`, 'REF-1')).toBe(
            `/api/attachments/h/${HASH}/notes.txt.${HASH}?project=REF`,
        )
        expect(attachmentUrl('dir/plain.txt', 'REF-1')).toBe('/api/attachments/get?path=dir%2Fplain.txt&project=REF')
        expect(attachmentUrl('plain.txt', null)).toBe('/api/attachments/get?path=plain.txt')
        expect(attachmentUrl('  ', 'REF-1')).toBe('/api/attachments/get?path=')
    })

    it('strips content hashes from display names', () => {
        expect(attachmentDisplayName(`a/b/report-${HASH}.pdf`)).toBe('report.pdf')
        expect(attachmentDisplayName(`-${HASH}.png`)).toBe('attachment.png')
        expect(attachmentDisplayName('plain.txt')).toBe('plain.txt')
        expect(attachmentDisplayName('')).toBe('attachment')
    })

    it('resolves hover paths against the configured attachments dir', () => {
        expect(attachmentHoverTitle('x.txt', null)).toBe('.tasks/@attachments/x.txt')
        expect(attachmentHoverTitle('/x.txt', 'custom/')).toBe('.tasks/custom/x.txt')
        expect(attachmentHoverTitle('x.txt', '/abs/store/')).toBe('/abs/store/x.txt')
    })

    it('detects images by display name and formats link labels', () => {
        expect(attachmentKind(`shot-${HASH}.PNG`)).toBe('image')
        expect(attachmentKind('doc.pdf')).toBe('pdf')
        expect(linkDisplayName('https://example.com/a?b=1#c')).toBe('example.com/a?b=1#c')
        expect(linkDisplayName('not a url')).toBe('not a url')
    })

    it('gives no address for a link whose scheme runs script, however it is spelled', () => {
        for (const link of [
            'javascript:alert(1)',
            ' JavaScript:alert(1)',
            'java\tscript:alert(1)',
            'java\r\nscript:alert(1)',
            '\u0001javascript:alert(1)',
            '\u00a0javascript:alert(1)',
            'da\nta:text/html,x',
            '\u001bvbscript:x',
        ]) {
            expect(linkHref(link), JSON.stringify(link)).toBeUndefined()
            expect(linkDisplayName(link)).toBe(link.trim())
        }
        for (const link of [
            'https://example.com/?next=javascript:alert(1)',
            'http://example.com',
            'mailto:someone@example.com',
            't3code://threads/1',
            'docs/notes.md',
        ]) {
            expect(linkHref(link)).toBe(link)
        }
    })

    it('normalizes only absolute http(s) URLs and dedupes text matches', () => {
        expect(normalizeUrlCandidate('<https://example.com/x>')).toBe('https://example.com/x')
        expect(normalizeUrlCandidate('https://example.com/x).')).toBe('https://example.com/x')
        expect(normalizeUrlCandidate('ftp://example.com')).toBeNull()
        expect(extractUrlsFromText('see https://a.test/1, and https://a.test/1 or http://b.test.')).toEqual([
            'https://a.test/1',
            'http://b.test',
        ])
    })

    it.each([
        ['`https://x.test/a`', ['https://x.test/a']],
        ['**https://x.test/a**', ['https://x.test/a']],
        ['[https://x.test/a](https://x.test/a)', ['https://x.test/a']],
        ['[d](https://x.test/a),[e](https://y.test/b)', ['https://x.test/a', 'https://y.test/b']],
        [
            'https://en.wikipedia.org/wiki/Rust_(programming_language)',
            ['https://en.wikipedia.org/wiki/Rust_(programming_language)'],
        ],
        ['[Rust](https://x.test/Rust_(language))', ['https://x.test/Rust_(language)']],
        ['[Rust](https://x.test/Rust_\\(language\\))', ['https://x.test/Rust_(language)']],
        ['(see https://x.test/a)', ['https://x.test/a']],
        ['(see https://x.test/a_(b)).', ['https://x.test/a_(b)']],
        ['[see https://x.test/a_b]', ['https://x.test/a_b']],
        ['[![shot](https://x.test/p.png)](https://x.test/a)', ['https://x.test/p.png', 'https://x.test/a']],
        ['[x][1]\n\n[1]: https://x.test/a', ['https://x.test/a']],
        ['| a |\n|---|\n| https://x.test/a|', ['https://x.test/a']],
        ['```\ncurl https://x.test/a\n```', ['https://x.test/a']],
        ['<a href="https://x.test/a">x</a>', ['https://x.test/a']],
        ['<https://x.test/a>, https://x.test/a. ftp://x.test/a', ['https://x.test/a']],
        ['[x](https://x.test/Käse)', ['https://x.test/Käse']],
        ['http://localhost:3000/a_b', ['http://localhost:3000/a_b']],
        ['https://x.test/api?ids=[1,2]', ['https://x.test/api?ids=[1,2]']],
        ['https://x.test/api?ids=[1,2], and', ['https://x.test/api?ids=[1,2]']],
        ['(https://x.test/api?ids=[1,2]).', ['https://x.test/api?ids=[1,2]']],
        ['tab\there https://x.test/api?ids=[1,2]', ['https://x.test/api?ids=[1,2]']],
        ['**https://x.test/api?ids=[1,2]**', ['https://x.test/api?ids=[1,2]']],
        ['https://x.test/?a[b][c_d]=1&e=[2] x', ['https://x.test/?a[b][c_d]=1&e=[2]']],
        ['https://x.test/?a=[1,[2],3] x', ['https://x.test/?a=[1,[2],3]']],
        ['(see https://x.test/Washington_(D.C.)).', ['https://x.test/Washington_(D.C.)']],
        ['http://[::1]:3000/a', ['http://[::1]:3000/a']],
        ['no address', []],
    ])('finds the addresses in %j (DEV-2464)', (text, urls) => {
        expect(extractUrlsFromText(text)).toEqual(urls)
        // The panel cleans each address again before it saves it.
        expect(urls.map(normalizeUrlCandidate)).toEqual(urls)
    })

    it.each([
        ["`curl 'https://x.test/a'`", ['https://x.test/a']],
        ["`fetch('https://x.test/a')`", ['https://x.test/a']],
        ["```\ncurl 'https://x.test/a'\n```", ['https://x.test/a']],
        ["`fetch('https://x.test/a').then(show)`", ['https://x.test/a']],
        ["`['https://x.test/a','https://y.test/b']`", ['https://x.test/a', 'https://y.test/b']],
        ["`git commit -m 'see https://x.test/a'`", ['https://x.test/a']],
        ["see 'https://x.test/a'", ['https://x.test/a']],
        ["https://x.test/it's", ["https://x.test/it's"]],
        ["`https://x.test/it's`", ["https://x.test/it's"]],
        ["`curl 'https://x.test/it's'`", ["https://x.test/it's"]],
        ["`https://x.test/Items('a')`", ["https://x.test/Items('a')"]],
        ["`https://x.test/?q='a'`", ["https://x.test/?q='a'"]],
    ])('leaves the quotes around an address out in %j (DEV-2474)', (text, urls) => {
        expect(extractUrlsFromText(text)).toEqual(urls)
        expect(urls.map(normalizeUrlCandidate)).toEqual(urls)
    })

    it('keeps a closing bracket of a dropped address that has its opening one (DEV-2464)', () => {
        const drop = (address: string) =>
            extractDroppedUrls({
                dataTransfer: { getData: (type: string) => (type === 'text/uri-list' ? address : '') },
            } as unknown as DragEvent)
        expect(drop('https://x.test/Rust_(language)')).toEqual(['https://x.test/Rust_(language)'])
        expect(drop('https://x.test/a).')).toEqual(['https://x.test/a'])
        expect(drop('(https://x.test/a_(b))')).toEqual(['https://x.test/a_(b)'])
    })

    it('reads dropped URLs from uri-list and Firefox payloads', () => {
        const data: Record<string, string> = {
            'text/uri-list': '# comment\nhttps://a.test/1\r\nnot-a-url\n',
            'text/x-moz-url': 'https://b.test/2\nTitle',
        }
        const event = { dataTransfer: { getData: (type: string) => data[type] ?? '' } } as unknown as DragEvent
        expect(extractDroppedUrls(event)).toEqual(['https://a.test/1', 'https://b.test/2'])
    })
})
