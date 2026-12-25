import { describe, expect, it } from 'vitest'
import type { ProjectDTO } from '../api/types'
import {
    normalizePrefixInput,
    prefixFormatError,
    suggestUniquePrefix,
    validateProjectPrefix,
} from '../utils/projectPrefix'

const FORMAT_ERROR = 'Use letters, digits, hyphens and underscores, starting with a letter or digit, up to 64 bytes.'

/** The cases of `dev1834_default_project_prefix_test.rs`: the page takes what the server takes (DEV-1834). */
describe('project prefix format', () => {
    it.each(['ABC', 'dev-ops', 'ÉÀÈÙÂÊÎÔÛÇËÏ', 'A'.repeat(21), 'A'.repeat(64), 'É'.repeat(32)])(
        'accepts %s',
        (prefix) => {
            expect(prefixFormatError(prefix)).toBeNull()
            expect(validateProjectPrefix(prefix)).toBeNull()
        },
    )

    it.each(['_AB', '-AB', 'A B', 'A/B', 'AB!', '@team', 'A'.repeat(65), 'É'.repeat(33)])('refuses %s', (prefix) => {
        expect(prefixFormatError(prefix)).toBe(FORMAT_ERROR)
        expect(validateProjectPrefix(prefix)).toBe(FORMAT_ERROR)
    })

    it('keeps a long or accented prefix as typed, without signs', () => {
        expect(normalizePrefixInput('été ops!')).toBe('ÉTÉOPS')
        expect(normalizePrefixInput('a'.repeat(65))).toBe('A'.repeat(65))
    })

    it('suggests a prefix the server takes', () => {
        const taken: ProjectDTO[] = [{ name: 'Summer', prefix: 'ÉTÉ' }]
        expect(suggestUniquePrefix('Été', taken)).toBe('ÉTÉ2')
        expect(suggestUniquePrefix('_x', [])).toBe('X')
    })
})
