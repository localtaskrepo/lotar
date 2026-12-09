// The spec of a ```chart code block in a comment or description (DEV-951):
// a small JSON object drawn with lotar's own chart components. Text views
// show the block as code; the web view draws it, or shows the code with the
// reason it could not.

import { errorText } from './errors'

export type ChartType = 'bar' | 'line' | 'pie'

export interface ChartSeries {
    name: string
    values: number[]
}

export interface ChartSpec {
    type: ChartType
    title?: string
    /** Unit of the values, such as `USD` or `%`. */
    unit?: string
    /** Bar charts: stack the series into one column per label. */
    stacked?: boolean
    /** One label per value: the x axis of bar and line charts, the slices of a pie. */
    x: string[]
    series: ChartSeries[]
}

export type ChartParseResult = { ok: true; spec: ChartSpec } | { ok: false; reason: string }

export const CHART_TYPES: readonly ChartType[] = ['bar', 'line', 'pie']
/** The chart palette has four distinct series colours. */
export const MAX_SERIES = 4
export const MAX_LABELS = 100
export const MAX_SLICES = 8
/** Values outside this range can't be drawn on a scale or read on a tick: 0 or 0.000001 to 1 trillion. */
export const MIN_VALUE = 1e-6
export const MAX_VALUE = 1e12

const KNOWN_KEYS = new Set(['type', 'title', 'unit', 'stacked', 'x', 'series'])

function isRecord(value: unknown): value is Record<string, unknown> {
    return typeof value === 'object' && value !== null && !Array.isArray(value)
}

function fail(reason: string): ChartParseResult {
    return { ok: false, reason }
}

/** Parse and check a chart block's text. Never throws. */
export function parseChartSpec(text: string): ChartParseResult {
    let raw: unknown
    try {
        raw = JSON.parse(text)
    } catch (error) {
        return fail(`not valid JSON (${errorText(error)})`)
    }
    if (!isRecord(raw)) return fail('the spec must be a JSON object')

    const unknown = Object.keys(raw).filter((key) => !KNOWN_KEYS.has(key))
    if (unknown.length) return fail(`unknown field ${unknown.map((key) => `"${key}"`).join(', ')}`)

    const type = CHART_TYPES.find((candidate) => candidate === raw.type)
    if (!type) return fail(`"type" must be one of ${CHART_TYPES.join(', ')}`)
    for (const key of ['title', 'unit'] as const) {
        if (raw[key] !== undefined && typeof raw[key] !== 'string') return fail(`"${key}" must be text`)
    }
    if (raw.stacked !== undefined && typeof raw.stacked !== 'boolean') return fail('"stacked" must be true or false')
    if (raw.stacked && type !== 'bar') return fail('"stacked" applies to bar charts only')

    const x = raw.x
    if (!Array.isArray(x) || !x.length) return fail('"x" must be a non-empty list of labels')
    if (!x.every((label) => typeof label === 'string' || (typeof label === 'number' && Number.isFinite(label)))) {
        return fail('"x" labels must be text or numbers')
    }
    if (x.length > MAX_LABELS) return fail(`"x" has ${x.length} labels; at most ${MAX_LABELS}`)

    const series = raw.series
    if (!Array.isArray(series) || !series.length) return fail('"series" must be a non-empty list')
    if (series.length > MAX_SERIES) return fail(`"series" has ${series.length} entries; at most ${MAX_SERIES}`)
    if (type === 'pie' && series.length !== 1) return fail('a pie chart takes exactly one series')
    if (type === 'pie' && x.length > MAX_SLICES) return fail(`a pie chart has at most ${MAX_SLICES} slices`)

    const checked: ChartSeries[] = []
    for (const [index, entry] of series.entries()) {
        const where = `series ${index + 1}`
        if (!isRecord(entry)) return fail(`${where} must be an object with "name" and "values"`)
        if (typeof entry.name !== 'string' || !entry.name.trim()) return fail(`${where} needs a "name"`)
        const values = entry.values
        if (!Array.isArray(values)) return fail(`${where} needs a "values" list`)
        if (values.length !== x.length) {
            return fail(`${where} has ${values.length} values for ${x.length} labels in "x"`)
        }
        if (!values.every((value) => typeof value === 'number' && Number.isFinite(value))) {
            return fail(`${where} values must be numbers`)
        }
        if (values.some((value) => value < 0)) return fail(`${where} has a negative value; charts start at zero`)
        if (values.some((value) => value !== 0 && (value < MIN_VALUE || value > MAX_VALUE))) {
            return fail(`${where} has a value outside 0.000001 to 1 trillion; scale it, such as to thousands`)
        }
        const names = checked.map((other) => other.name)
        if (names.includes(entry.name)) return fail(`two series are named "${entry.name}"`)
        checked.push({ name: entry.name, values: values as number[] })
    }
    if (type === 'pie' && !checked[0]?.values.some((value) => value > 0)) {
        return fail('a pie chart needs a value above zero')
    }

    const spec: ChartSpec = { type, x: x.map(String), series: checked }
    if (typeof raw.title === 'string' && raw.title.trim()) spec.title = raw.title.trim()
    if (typeof raw.unit === 'string' && raw.unit.trim()) spec.unit = raw.unit.trim()
    if (raw.stacked === true) spec.stacked = true
    return { ok: true, spec }
}

/** A value as written, without float noise from sums (0.1 + 0.2 reads 0.3) or exponents (5e-7 reads 0.0000005). */
export function formatChartNumber(value: number): string {
    return value.toLocaleString('en-US', { maximumSignificantDigits: 12, useGrouping: false })
}

/** Format a value with the spec's unit: `%` sticks to the number, other units follow it. */
export function formatChartValue(value: number, unit?: string): string {
    const number = formatChartNumber(value)
    if (!unit) return number
    return unit === '%' ? `${number}%` : `${number} ${unit}`
}

/** One sentence for screen readers. */
export function chartSummary(spec: ChartSpec): string {
    const kind = { bar: 'Bar chart', line: 'Line chart', pie: 'Pie chart' }[spec.type]
    const of = spec.title ? ` of ${spec.title}` : ''
    const parts = spec.series.map(
        (entry) =>
            `${entry.name}: ${entry.values.map((value, i) => `${spec.x[i]} ${formatChartValue(value, spec.unit)}`).join(', ')}`,
    )
    return `${kind}${of}. ${parts.join('; ')}`
}
