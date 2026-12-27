<template>
  <div class="bar-chart" :style="{ width: width + 'px', height: height + 'px' }">
    <canvas ref="canvasEl"></canvas>
  </div>
</template>

<script setup lang="ts">
import {
  BarController,
  BarElement,
  CategoryScale,
  Chart,
  Legend,
  LinearScale,
  Tooltip,
  type ChartOptions,
} from 'chart.js'
import { computed, onBeforeUnmount, onMounted, shallowRef, watch } from 'vue'
import { useThemeColors } from '../composables/useThemeColors'
import { titleCase } from '../utils/text'

Chart.register(BarController, BarElement, CategoryScale, Legend, LinearScale, Tooltip)

/** One group on the x axis: a bar per entry of `values`, side by side, each from zero. */
type BarChartGroup = {
  key: string
  values: Record<string, number>
}

const props = withDefaults(
  defineProps<{
    series: BarChartGroup[]
    width?: number
    height?: number
  }>(),
  { width: 360, height: 160 },
)

const canvasEl = shallowRef<HTMLCanvasElement | null>(null)
const chart = shallowRef<Chart<'bar'> | null>(null)

const themeColor = useThemeColors()

const paletteCssVars = [
  '--color-chart-1',
  '--color-chart-2',
  '--color-chart-3',
  '--color-chart-4',
  '--color-chart-5',
  '--color-chart-6',
  '--color-chart-7',
  '--color-chart-8',
]

/** Longer names squeeze the bars on a phone: the axis shortens them, the tooltip shows them whole. */
const MAX_TICK_LENGTH = 16

function tickLabel(label: string) {
  return label.length > MAX_TICK_LENGTH ? `${label.slice(0, MAX_TICK_LENGTH - 1).trimEnd()}…` : label
}

const labels = computed(() => props.series.map((group) => group.key))
const categories = computed(() => [...new Set(props.series.flatMap((group) => Object.keys(group.values)))])

const datasets = computed(() =>
  categories.value.map((category, index) => {
    const color = themeColor(paletteCssVars[index % paletteCssVars.length] ?? '--color-accent')
    return {
      label: titleCase(category),
      data: props.series.map((group) => group.values[category] ?? 0),
      backgroundColor: color,
      hoverBackgroundColor: color,
      borderRadius: 6,
      maxBarThickness: 48,
    }
  }),
)

const options = computed<ChartOptions<'bar'>>(() => {
  const muted = themeColor('--color-muted')
  return {
    responsive: true,
    maintainAspectRatio: false,
    animation: false,
    scales: {
      x: {
        ticks: {
          color: muted,
          callback(value) {
            return tickLabel(this.getLabelForValue(Number(value)))
          },
        },
        grid: { display: false },
      },
      y: {
        ticks: { color: muted },
        beginAtZero: true,
        grid: { color: themeColor('--color-border') },
      },
    },
    plugins: {
      legend: {
        display: true,
        labels: {
          boxWidth: 12,
          boxHeight: 12,
          padding: 10,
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
      type: 'bar',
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

// A changed width or height needs no redraw here: Chart.js follows the box.
watch([labels, datasets, options], upsertChart)

onMounted(upsertChart)

onBeforeUnmount(() => {
  chart.value?.destroy()
  chart.value = null
})
</script>

<style scoped>
.bar-chart {
  /* `width` is the most it takes: the chart follows this box, which shrinks with the dialog. */
  display: inline-block;
  position: relative;
  max-width: 100%;
}
</style>
