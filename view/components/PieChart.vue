<template>
  <div class="pie-chart" :style="{ width: SIZE + 'px', height: SIZE + 'px' }">
    <canvas ref="canvasEl" :width="SIZE" :height="SIZE"></canvas>
  </div>
  <div class="legend" v-if="slices.length">
    <div class="legend-item" v-for="(item, index) in slices" :key="item.label + index">
      <span class="swatch" :style="{ background: item.color }"></span>
      <span>{{ item.label }}</span>
      <span class="muted">{{ item.value }}</span>
    </div>
  </div>
</template>

<script setup lang="ts">
import { ArcElement, Chart, Legend as ChartLegend, DoughnutController, Tooltip } from 'chart.js'
import { computed, onBeforeUnmount, onMounted, shallowRef, watch } from 'vue'
import { useThemeColors } from '../composables/useThemeColors'

Chart.register(DoughnutController, ArcElement, Tooltip, ChartLegend)

const props = defineProps<{
  data: Array<{ label: string; value: number; color?: string }>
}>()

const SIZE = 160
const THICKNESS = 18
const BORDER_WIDTH = Math.max(1, Math.floor(THICKNESS / 8))
const CUTOUT = `${((SIZE - THICKNESS * 2) / SIZE) * 100}%`

const canvasEl = shallowRef<HTMLCanvasElement | null>(null)
const chart = shallowRef<Chart<'doughnut'> | null>(null)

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

const slices = computed(() => {
  const fallback = themeColor('--color-accent')
  const palette = paletteCssVars.map((name) => themeColor(name)?.trim()).filter((value): value is string => !!value)

  const paletteFallback = palette.length ? palette : fallback ? [fallback] : []

  return props.data.map((item, index) => {
    const paletteColor = paletteFallback.length ? paletteFallback[index % paletteFallback.length] : fallback
    const color = item.color ?? paletteColor ?? fallback
    return { ...item, color }
  })
})

const labels = computed(() => slices.value.map((item) => item.label))
const values = computed(() => slices.value.map((item) => item.value))
const backgroundColors = computed(() => slices.value.map((item) => item.color))
const borderColor = computed(() => themeColor('--color-bg'))

function upsertChart() {
  if (!canvasEl.value) return
  if (!chart.value) {
    // No 2D context (canvas unsupported): leave the chart out.
    const context = canvasEl.value.getContext('2d')
    if (!context) return
    chart.value = new Chart(context, {
      type: 'doughnut',
      data: {
        labels: labels.value,
        datasets: [
          {
            data: values.value,
            backgroundColor: backgroundColors.value,
            borderColor: borderColor.value,
            borderWidth: BORDER_WIDTH,
          },
        ],
      },
      options: {
        responsive: false,
        maintainAspectRatio: false,
        animation: false,
        cutout: CUTOUT,
        plugins: {
          legend: { display: false },
          tooltip: { enabled: true },
        },
      },
    })
  } else {
    const dataset = chart.value.data.datasets[0]
    if (dataset) {
      dataset.data = [...values.value]
      dataset.backgroundColor = [...backgroundColors.value]
      dataset.borderColor = borderColor.value
    }
    chart.value.data.labels = [...labels.value]
    chart.value.update()
  }
}

watch([labels, values, backgroundColors, borderColor], upsertChart, { deep: true })

onMounted(() => {
  upsertChart()
})

onBeforeUnmount(() => {
  chart.value?.destroy()
  chart.value = null
})
</script>

<style scoped>
.pie-chart {
  display: inline-block;
}

.legend {
  margin-top: 12px;
  display: flex;
  flex-direction: column;
  gap: 8px;
}

.legend-item {
  display: flex;
  align-items: center;
  gap: 8px;
}

.swatch {
  width: 12px;
  height: 12px;
  border-radius: var(--radius-pill);
  background: var(--color-accent);
}

.legend-item .muted {
  margin-left: auto;
  color: var(--color-muted);
}
</style>
