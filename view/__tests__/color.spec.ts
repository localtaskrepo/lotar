import { afterEach, describe, expect, it } from 'vitest'
import { contrastRatio, getContrastingColor } from '../utils/color'
import { applyAccentPreference } from '../utils/theme'

const ACCENTS: [accent: string, text: string][] = [
    ['#0ea5e9', '#000000'],
    ['#22c55e', '#000000'],
    ['#f59e0b', '#000000'],
    ['#ec4899', '#000000'],
    ['#1d4ed8', '#ffffff'],
    ['#fde047', '#000000'],
    // Either side of the luminance (0.179) where black and white contrast equally.
    ['#757575', '#ffffff'],
    ['#777777', '#000000'],
]

describe('contrastRatio', () => {
    it('is the WCAG ratio, whichever colour comes first', () => {
        expect(contrastRatio('#000000', '#ffffff')).toBeCloseTo(21)
        expect(contrastRatio('#ffffff', '#0ea5e9')).toBeCloseTo(2.77, 2)
        expect(contrastRatio('#0ea5e9', '#000000')).toBeCloseTo(7.58, 2)
    })
})

describe('getContrastingColor', () => {
    it.each(ACCENTS)('on %s picks %s', (accent, text) => {
        expect(getContrastingColor(accent)).toBe(text)
    })
})

describe('applyAccentPreference', () => {
    const token = (name: string) => document.documentElement.style.getPropertyValue(name)

    afterEach(() => applyAccentPreference(null))

    it.each(ACCENTS)('keeps button text on %s readable, also on hover', (accent, text) => {
        applyAccentPreference(accent)
        expect(token('--color-accent')).toBe(accent)
        expect(token('--color-accent-contrast')).toBe(text)
        expect(contrastRatio(text, token('--color-accent'))).toBeGreaterThanOrEqual(4.5)
        expect(contrastRatio(text, token('--color-accent-strong'))).toBeGreaterThanOrEqual(4.5)
    })

    it('darkens the hover colour by a fifth when the text stays readable, less when not', () => {
        applyAccentPreference('#0ea5e9')
        expect(token('--color-accent-strong')).toBe('#0b84ba')
        applyAccentPreference('#ec4899')
        expect(token('--color-accent-strong')).not.toBe('#ec4899')
        expect(contrastRatio('#ec4899', '#000000')).toBeGreaterThan(
            contrastRatio(token('--color-accent-strong'), '#000000'),
        )
    })
})
