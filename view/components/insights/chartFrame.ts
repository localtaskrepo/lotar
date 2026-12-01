import { nextTick, onBeforeUnmount, onMounted, ref, watch } from 'vue'

/** Categorical series colours in fixed order; extra series use the muted colour. */
export const SERIES_COLORS = ['var(--viz-1)', 'var(--viz-2)', 'var(--viz-3)', 'var(--viz-4)']
export const seriesColor = (index: number) => SERIES_COLORS[index] ?? 'var(--viz-muted)'

/** Clean ticks from zero: steps of 1, 2 or 5 times a power of ten, about four gridlines. */
export function niceTicks(max: number, integer = true): number[] {
    if (!(max > 0) || !Number.isFinite(max)) return [0, 1]
    const raw = max / 4
    const power = 10 ** Math.floor(Math.log10(raw))
    let step = [1, 2, 5, 10].map((m) => m * power).find((candidate) => candidate >= raw) ?? power * 10
    if (integer) step = Math.max(1, Math.round(step))
    // A step too small for a float (a subnormal maximum) would never reach it.
    if (!(step > 0) || !Number.isFinite(step)) return [0, 1]
    // Multiply instead of adding, rounded to the step's decimals, so 0.1 steps read 0.3, not 0.30000000000000004.
    const decimals = Math.min(20, Math.max(0, -Math.floor(Math.log10(step))))
    const out = [0]
    let last = 0
    for (let index = 1; last < max && index <= 10; index += 1) {
        last = Number((index * step).toFixed(decimals))
        out.push(last)
    }
    return out
}

const COMPACT_UNITS: [number, string][] = [
    [1e12, 'T'],
    [1e9, 'B'],
    [1e6, 'M'],
    [1e3, 'K'],
]

/** A y tick: thousands and up shortened (2.5M), smaller values through `format`. */
export function formatTick(value: number, format: (value: number) => string): string {
    const unit = COMPACT_UNITS.find(([size]) => value >= size)
    return unit ? `${Number((value / unit[0]).toPrecision(3))}${unit[1]}` : format(value)
}

/** Left plot margin that fits the longest y tick (about 7px per character), at least 40px. */
export function tickMargin(tickLabels: string[]): number {
    const longest = Math.max(0, ...tickLabels.map((label) => label.length))
    return Math.max(40, Math.ceil(longest * 7 + 8))
}

/** Half an x label (about 7px per character) plus 2px: the room a centered label needs past its point. */
export function labelOverhang(label: string | undefined): number {
    return Math.ceil(((label ?? '').length * 7) / 2) + 2
}

/** Characters an x label may keep so half of it, past the plot's edge, takes at most a fifth of the chart. */
export function edgeLabelChars(width: number): number {
    return Math.max(4, Math.floor((width * 0.4 - 4) / 7))
}

/** A label cut to `max` characters, ending in an ellipsis when cut. */
export function fitLabel(label: string, max: number): string {
    return label.length <= max ? label : `${label.slice(0, Math.max(1, max - 1))}…`
}

/** Show every nth x label so labels about 7px per character never collide. */
export function labelStride(labels: string[], spacing: number): number {
    const longest = Math.max(1, ...labels.map((label) => label.length))
    return Math.max(1, Math.ceil((longest * 7 + 12) / Math.max(1, spacing)))
}

/** Place a tooltip right of `rightEdge`, or left of `leftEdge` when it would overflow `width`. */
export function tooltipX(rightEdge: number, leftEdge: number, tooltipWidth: number, width: number): number {
    return rightEdge + tooltipWidth <= width ? rightEdge : Math.max(0, leftEdge - tooltipWidth)
}

/**
 * Shared chart state: the measured host width, the hovered index (cleared when
 * the labels change) and the rendered tooltip width for placement.
 */
export function useChartFrame(labels: () => string[], initialTooltipWidth: number) {
    const host = ref<HTMLElement | null>(null)
    const tooltip = ref<HTMLElement | null>(null)
    const width = ref(600)
    const tooltipWidth = ref(initialTooltipWidth)
    const active = ref<number | null>(null)
    let observer: ResizeObserver | null = null

    onMounted(() => {
        const measure = () => {
            const measured = host.value?.clientWidth
            if (measured) width.value = Math.max(240, Math.floor(measured))
        }
        measure()
        if (typeof ResizeObserver !== 'undefined' && host.value) {
            observer = new ResizeObserver(measure)
            observer.observe(host.value)
        }
    })
    onBeforeUnmount(() => observer?.disconnect())

    // A new period or filter replaces the labels: drop a stale hover.
    watch(
        () => labels().join('|'),
        () => (active.value = null),
    )
    watch(active, async (value) => {
        if (value === null) return
        await nextTick()
        if (tooltip.value) tooltipWidth.value = tooltip.value.offsetWidth
    })

    return { host, tooltip, width, tooltipWidth, active }
}
