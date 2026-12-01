import { describe, expect, it } from 'vitest'
import {
    edgeLabelChars,
    fitLabel,
    formatTick,
    labelOverhang,
    labelStride,
    niceTicks,
    seriesColor,
    tickMargin,
    tooltipX,
} from '../components/insights/chartFrame'

describe('chartFrame', () => {
    it('picks clean ticks that cover the maximum', () => {
        expect(niceTicks(0)).toEqual([0, 1])
        expect(niceTicks(7)).toEqual([0, 2, 4, 6, 8])
        expect(niceTicks(130)).toEqual([0, 50, 100, 150])
        // Counts never get fractional steps; durations may.
        expect(niceTicks(2)).toEqual([0, 1, 2])
        expect(niceTicks(2, false)).toEqual([0, 0.5, 1, 1.5, 2])
        // Fractional steps carry no float noise.
        expect(niceTicks(0.049, false)).toEqual([0, 0.02, 0.04, 0.06])
        expect(niceTicks(0.3, false)).toEqual([0, 0.1, 0.2, 0.3])
    })

    it('ends for maxima a float step cannot reach', () => {
        expect(niceTicks(Number.MIN_VALUE, false)).toEqual([0, 1])
        expect(niceTicks(Number.POSITIVE_INFINITY)).toEqual([0, 1])
        expect(niceTicks(Number.NaN)).toEqual([0, 1])
    })

    it('shortens large ticks and sizes the margin to the longest', () => {
        const plain = (value: number) => String(value)
        expect(formatTick(999, plain)).toBe('999')
        expect(formatTick(1500, plain)).toBe('1.5K')
        expect(formatTick(2500000, plain)).toBe('2.5M')
        expect(formatTick(4e12, plain)).toBe('4T')
        expect(formatTick(0.00004, plain)).toBe('0.00004')
        expect(tickMargin(['0', '20', '40'])).toBe(40)
        expect(tickMargin(['0', '0.000001'])).toBe(64)
    })

    it('thins x labels when they would collide', () => {
        expect(labelStride(['Jan', 'Feb'], 200)).toBe(1)
        expect(labelStride(['Week of Jan 12', 'Week of Jan 19'], 30)).toBe(4)
        expect(labelStride([], 0)).toBe(19)
    })

    it('reserves half an edge label past the plot', () => {
        expect(labelOverhang('Production')).toBe(37)
        expect(labelOverhang(undefined)).toBe(2)
    })

    it('shortens labels to the room an edge label may take', () => {
        expect(edgeLabelChars(316)).toBe(17)
        expect(edgeLabelChars(60)).toBe(4)
        expect(fitLabel('Production', 17)).toBe('Production')
        expect(fitLabel('North America production', 10)).toBe('North Ame…')
        // A fitted edge label reserves at most a fifth of the chart.
        expect(labelOverhang(fitLabel('x'.repeat(80), edgeLabelChars(316)))).toBeLessThanOrEqual(316 / 5)
    })

    it('flips the tooltip left when it would overflow', () => {
        expect(tooltipX(100, 80, 120, 600)).toBe(100)
        expect(tooltipX(520, 500, 120, 600)).toBe(380)
        expect(tooltipX(40, 20, 120, 100)).toBe(0)
    })

    it('uses the muted colour beyond the four categorical slots', () => {
        expect(seriesColor(0)).toBe('var(--viz-1)')
        expect(seriesColor(4)).toBe('var(--viz-muted)')
    })
})
