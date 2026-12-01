import { describe, expect, it } from 'vitest'
import { chartSummary, formatChartNumber, parseChartSpec } from '../utils/chartSpec'
import { renderMarkdownToHtml, splitChartBlocks } from '../utils/markdown'

const reason = (text: string) => {
    const result = parseChartSpec(text)
    return result.ok ? null : result.reason
}

describe('parseChartSpec', () => {
    it('reads a bar, a line and a pie spec', () => {
        const bar = parseChartSpec(
            JSON.stringify({
                type: 'bar',
                title: ' Cost ',
                unit: 'USD',
                stacked: true,
                x: ['Mon', 2],
                series: [
                    { name: 'claude', values: [1.5, 2] },
                    { name: 'codex', values: [0, 3] },
                ],
            }),
        )
        expect(bar).toEqual({
            ok: true,
            spec: {
                type: 'bar',
                title: 'Cost',
                unit: 'USD',
                stacked: true,
                x: ['Mon', '2'],
                series: [
                    { name: 'claude', values: [1.5, 2] },
                    { name: 'codex', values: [0, 3] },
                ],
            },
        })
        expect(parseChartSpec('{"type":"line","x":["a"],"series":[{"name":"n","values":[4]}]}').ok).toBe(true)
        expect(parseChartSpec('{"type":"pie","x":["a","b"],"series":[{"name":"n","values":[1,0]}]}').ok).toBe(true)
    })

    it('says why a spec cannot be drawn', () => {
        expect(reason('{"type":')).toMatch(/^not valid JSON/)
        expect(reason('[1, 2]')).toBe('the spec must be a JSON object')
        expect(reason('{"type":"area","x":["a"],"series":[]}')).toBe('"type" must be one of bar, line, pie')
        expect(reason('{"type":"bar","x":["a"],"series":[{"name":"n","values":[1]}],"color":"red"}')).toBe(
            'unknown field "color"',
        )
        expect(reason('{"type":"bar","x":[],"series":[{"name":"n","values":[]}]}')).toBe(
            '"x" must be a non-empty list of labels',
        )
        expect(reason('{"type":"bar","x":["a","b"],"series":[{"name":"n","values":[1]}]}')).toBe(
            'series 1 has 1 values for 2 labels in "x"',
        )
        expect(reason('{"type":"bar","x":["a"],"series":[{"name":"n","values":["1"]}]}')).toBe(
            'series 1 values must be numbers',
        )
        expect(reason('{"type":"line","x":["a"],"series":[{"name":"n","values":[-1]}]}')).toBe(
            'series 1 has a negative value; charts start at zero',
        )
        expect(reason('{"type":"pie","x":["a"],"series":[{"name":"n","values":[1]},{"name":"m","values":[1]}]}')).toBe(
            'a pie chart takes exactly one series',
        )
        expect(reason('{"type":"pie","x":["a"],"series":[{"name":"n","values":[0]}]}')).toBe(
            'a pie chart needs a value above zero',
        )
        expect(reason('{"type":"line","stacked":true,"x":["a"],"series":[{"name":"n","values":[1]}]}')).toBe(
            '"stacked" applies to bar charts only',
        )
        expect(reason('{"type":"bar","x":["a"],"series":[{"name":"n","values":[1]},{"name":"n","values":[2]}]}')).toBe(
            'two series are named "n"',
        )
        // A subnormal value made the tick scale loop forever (review of DEV-951).
        for (const value of ['5e-324', '1e-7', '1e13']) {
            expect(reason(`{"type":"bar","x":["a","b"],"series":[{"name":"n","values":[0,${value}]}]}`)).toBe(
                'series 1 has a value outside 0.000001 to 1 trillion; scale it, such as to thousands',
            )
        }
        expect(reason('{"type":"bar","x":["a","b"],"series":[{"name":"n","values":[0.000001,1000000000000]}]}')).toBe(
            null,
        )
    })

    it('summarises the values for screen readers', () => {
        const result = parseChartSpec(
            '{"type":"bar","title":"Share","unit":"%","x":["a","b"],"series":[{"name":"n","values":[10,90]}]}',
        )
        if (!result.ok) throw new Error(result.reason)
        expect(chartSummary(result.spec)).toBe('Bar chart of Share. n: a 10%, b 90%')
    })

    it('keeps the digits of small values', () => {
        const result = parseChartSpec('{"type":"bar","x":["a","b"],"series":[{"name":"n","values":[0.041,0.0049]}]}')
        if (!result.ok) throw new Error(result.reason)
        expect(chartSummary(result.spec)).toBe('Bar chart. n: a 0.041, b 0.0049')
        expect(formatChartNumber(0.1 + 0.2)).toBe('0.3')
        expect(formatChartNumber(5e-7)).toBe('0.0000005')
        expect(formatChartNumber(1e12)).toBe('1000000000000')
    })
})

describe('splitChartBlocks', () => {
    it('cuts top-level chart blocks out of the rendered html', () => {
        const html = renderMarkdownToHtml(
            'Before\n\n```chart\n{"type":"pie","x":["a"],"series":[{"name":"n","values":[1]}]}\n```\n\nAfter\n\n```js\nconst a = 1\n```',
        )
        const parts = splitChartBlocks(html)
        expect(parts.map((part) => part.kind)).toEqual(['html', 'chart', 'html'])
        expect(parts[0]?.html.trim()).toBe('<p>Before</p>')
        expect(parts[1]?.kind === 'chart' && parts[1].result.ok).toBe(true)
        expect(parts[2]?.html).toContain('<code class="language-js">')
    })

    it('leaves html without chart blocks, and chart blocks inside lists, as one part', () => {
        expect(splitChartBlocks('<p>Hi</p>')).toEqual([{ kind: 'html', html: '<p>Hi</p>' }])
        const nested = renderMarkdownToHtml('- item\n\n  ```chart\n  {}\n  ```')
        expect(splitChartBlocks(nested).map((part) => part.kind)).toEqual(['html'])
    })
})
