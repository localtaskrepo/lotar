<template>
  <figure v-if="result.ok" class="markdown-chart" :data-chart-type="result.spec.type" data-testid="markdown-chart">
    <figcaption v-if="caption" class="markdown-chart__title">{{ caption }}</figcaption>
    <ColumnChart
      v-if="result.spec.type === 'bar'"
      :labels="result.spec.x"
      :series="series"
      :stacked="result.spec.stacked"
      :integer="integer"
      :format="formatChartNumber"
      :summary="summary"
    />
    <TrendChart
      v-else-if="result.spec.type === 'line'"
      :labels="result.spec.x"
      :series="series"
      :integer="integer"
      :format="formatChartNumber"
      :summary="summary"
    />
    <div v-else class="markdown-chart__pie" role="img" :aria-label="summary">
      <PieChart :data="slices" />
    </div>
  </figure>
  <div v-else class="markdown-chart markdown-chart--invalid" data-testid="markdown-chart-invalid">
    <!-- eslint-disable-next-line vue/no-v-html -- the code block html comes from renderMarkdownToHtml, sanitized with DOMPurify -->
    <div v-html="html"></div>
    <p class="markdown-chart__reason">Chart not drawn: {{ result.reason }}.</p>
  </div>
</template>

<script setup lang="ts">
import { computed } from 'vue'
import { chartSummary, formatChartNumber, type ChartParseResult } from '../utils/chartSpec'
import ColumnChart from './insights/ColumnChart.vue'
import TrendChart from './insights/TrendChart.vue'
import PieChart from './PieChart.vue'

const props = defineProps<{
  result: ChartParseResult
  /** The block as rendered code, shown when the spec can't be drawn. */
  html: string
}>()

const spec = computed(() => (props.result.ok ? props.result.spec : null))

// Ticks have little room, so the unit goes in the caption.
const caption = computed(() => {
  if (!spec.value) return ''
  const { title, unit } = spec.value
  if (title && unit) return `${title} (${unit})`
  return title ?? unit ?? ''
})

const series = computed(() => spec.value?.series.map((entry) => ({ label: entry.name, values: entry.values })) ?? [])

const integer = computed(() => series.value.every((entry) => entry.values.every(Number.isInteger)))

const slices = computed(() => {
  const values = spec.value?.series[0]?.values ?? []
  return (spec.value?.x ?? []).map((label, index) => ({
    label,
    value: values[index] ?? 0,
  }))
})

const summary = computed(() => (spec.value ? chartSummary(spec.value) : ''))
</script>

<style scoped>
.markdown-chart {
  margin: var(--space-2) 0 var(--space-3);
  min-width: 0;
}

.markdown-chart__title {
  margin-bottom: var(--space-2);
  font-weight: 600;
}

.markdown-chart__pie {
  display: flex;
  flex-wrap: wrap;
  align-items: flex-start;
  gap: var(--space-3);
}

.markdown-chart__reason {
  margin: calc(-1 * var(--space-1)) 0 0;
  font-size: var(--text-xs, 0.75rem);
  color: var(--color-muted);
}
</style>
