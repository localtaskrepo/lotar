<template>
  <div class="burndown-chart" :style="{ width: width + 'px', height: height + 'px' }">
    <canvas ref="canvasEl"></canvas>
  </div>
</template>

<script setup lang="ts">
import type { SprintMetric } from '../../composables/useSprintAnalytics'
import {
  CategoryScale,
  Chart,
  Legend,
  LineController,
  LineElement,
  LinearScale,
  PointElement,
  Tooltip,
  type ChartOptions,
} from 'chart.js'
import { computed, onBeforeUnmount, onMounted, shallowRef, watch } from 'vue'
import { useThemeColors } from '../../composables/useThemeColors'
import { formatTaskDate } from '../../utils/date'
import type { SprintBurndownPointPayload } from '../../api/types'

Chart.register(LineController, LineElement, PointElement, CategoryScale, LinearScale, Tooltip, Legend)

const props = withDefaults(
  defineProps<{
    series: SprintBurndownPointPayload[]
    metric?: SprintMetric
    width?: number
    height?: number
  }>(),
  {
    metric: 'tasks',
    width: 560,
    height: 240,
  },
)

const canvasEl = shallowRef<HTMLCanvasElement | null>(null)
const chart = shallowRef<Chart<'line'> | null>(null)

const themeColor = useThemeColors()

// `date` is the start of a day on the server: its date part is the day counted, whatever the browser's time zone.
function formatLabel(value: string) {
  return formatTaskDate(value.slice(0, 10), { month: 'short', day: 'numeric' })
}

function extractValue(
  point: SprintBurndownPointPayload,
  metric: SprintMetric,
  kind: 'remaining' | 'ideal',
): number | null {
  if (metric === 'points') {
    const key = kind === 'remaining' ? point.remaining_points : point.ideal_points
    return typeof key === 'number' ? key : null
  }
  if (metric === 'hours') {
    const key = kind === 'remaining' ? point.remaining_hours : point.ideal_hours
    return typeof key === 'number' ? key : null
  }
  return kind === 'remaining' ? (point.remaining_tasks ?? null) : point.ideal_tasks
}

const labels = computed(() => props.series.map((point) => formatLabel(point.date)))

const remaining = computed(() => props.series.map((point) => extractValue(point, props.metric, 'remaining')))

const ideal = computed(() => props.series.map((point) => extractValue(point, props.metric, 'ideal')))

const datasets = computed(() => {
  const accent = themeColor('--color-accent')
  return [
    {
      label: 'Remaining',
      data: remaining.value,
      borderColor: accent,
      backgroundColor: accent,
      pointRadius: 2,
      tension: 0.3,
      spanGaps: true,
    },
    {
      label: 'Ideal',
      data: ideal.value,
      borderColor: themeColor('--color-accent-soft'),
      backgroundColor: 'transparent',
      borderDash: [4, 4],
      pointRadius: 0,
      tension: 0.2,
      spanGaps: true,
    },
  ]
})

const options = computed<ChartOptions<'line'>>(() => {
  const border = themeColor('--color-border')
  const muted = themeColor('--color-muted')
  return {
    responsive: true,
    maintainAspectRatio: false,
    animation: false,
    scales: {
      x: {
        ticks: { color: muted },
        grid: { color: border },
      },
      y: {
        ticks: { color: muted },
        grid: { color: border },
        beginAtZero: true,
      },
    },
    plugins: {
      legend: {
        display: true,
        labels: {
          boxWidth: 12,
          boxHeight: 12,
          padding: 12,
          color: muted,
        },
      },
      tooltip: { enabled: true },
    },
  }
})

function upsertChart() {
  if (!canvasEl.value) return

  if (!chart.value) {
    // No 2D context (canvas unsupported): leave the chart out.
    const context = canvasEl.value.getContext('2d')
    if (!context) return
    chart.value = new Chart(context, {
      type: 'line',
      data: { labels: labels.value, datasets: datasets.value },
      options: options.value,
    })
  } else {
    chart.value.data.labels = labels.value
    chart.value.data.datasets = datasets.value
    chart.value.options = options.value
    chart.value.update()
  }
}

watch([labels, datasets, options], upsertChart)

onMounted(() => {
  upsertChart()
})

onBeforeUnmount(() => {
  if (chart.value) {
    chart.value.destroy()
    chart.value = null
  }
})
</script>

<style scoped>
.burndown-chart {
  /* `width` is the most it takes: the chart follows this box, which shrinks with the dialog. */
  position: relative;
  max-width: 100%;
}
</style>
