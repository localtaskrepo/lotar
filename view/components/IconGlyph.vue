<template>
  <svg
    class="icon-glyph"
    viewBox="0 0 24 24"
    fill="none"
    aria-hidden="true"
    focusable="false"
    shape-rendering="geometricPrecision"
  >
    <path
      v-for="(d, index) in activeIcon.paths"
      :key="`${name}-${index}`"
      :d="d"
      :stroke="activeIcon.stroke || 'currentColor'"
      :stroke-width="activeIcon.strokeWidth || 1.8"
      :stroke-linecap="activeIcon.linecap || 'round'"
      :stroke-linejoin="activeIcon.linejoin || 'round'"
      vector-effect="non-scaling-stroke"
      fill="none"
    />
  </svg>
</template>

<script setup lang="ts">
import { computed } from 'vue'

type IconName =
  | 'plus'
  | 'tag'
  | 'check'
  | 'bell'
  | 'user-add'
  | 'user-remove'
  | 'flag'
  | 'flag-remove'
  | 'trash'
  | 'list'
  | 'refresh'
  | 'help'
  | 'close'
  | 'expand'
  | 'collapse'
  | 'dots-horizontal'
  | 'chevron-left'
  | 'chevron-right'
  | 'chevron-down'
  | 'chevron-up'
  | 'chevrons-down'
  | 'chevrons-up'
  | 'send'
  | 'edit'
  | 'columns'
  | 'file'
  | 'paperclip'
  | 'image'
  | 'github'
  | 'jira'
  | 'search'
  | 'eye'
  | 'eye-off'
  | 'download'
  | 'filter'
  | 'pause'
  | 'play'
  | 'star'
  | 'external'
  | 'agent'
  | 'settings'
  | 'activity'
  | 'calendar'
  | 'stopwatch'
  | 'package'
  | 'dependencies'
  | 'chart'
  | 'bolt'
  | 'scan'
  | 'sliders'
  | 'alert'

type IconDef = {
  paths: string[]
  strokeWidth?: number
  linecap?: 'round' | 'square' | 'butt'
  linejoin?: 'round' | 'miter' | 'bevel'
  stroke?: string
}

const ICONS: Record<IconName, IconDef> = {
  agent: {
    paths: [
      'M6 9a2 2 0 012-2h8a2 2 0 012 2v7a2 2 0 01-2 2H8a2 2 0 01-2-2z',
      'M12 7V4',
      'M12 4h.01',
      'M9.5 12h.01',
      'M14.5 12h.01',
      'M10 15h4',
      'M4 12v2',
      'M20 12v2',
    ],
  },
  pause: {
    paths: ['M9 6v12', 'M15 6v12'],
  },
  play: {
    paths: ['M8 5.5v13a1 1 0 001.5.86l11-6.5a1 1 0 000-1.72l-11-6.5A1 1 0 008 5.5z'],
  },
  star: {
    paths: ['M12 3l2.7 5.6 6.1.9-4.4 4.3 1 6.1L12 17l-5.4 2.9 1-6.1-4.4-4.3 6.1-.9z'],
  },
  external: {
    paths: ['M14 4h6v6', 'M20 4l-9 9', 'M18 14v5a1 1 0 01-1 1H5a1 1 0 01-1-1V7a1 1 0 011-1h5'],
  },
  filter: {
    paths: ['M4 5h16l-6 7v6l-4 2v-8L4 5z'],
  },
  plus: {
    paths: ['M12 4v16', 'M4 12h16'],
  },
  download: {
    paths: ['M12 3v12', 'M8 11l4 4 4-4', 'M4 17v2a2 2 0 002 2h12a2 2 0 002-2v-2'],
  },
  tag: {
    paths: ['M5 7V5a2 2 0 012-2h6l6 6-9 9-5-5A2 2 0 015 7z', 'M11 7h.01'],
  },
  check: {
    paths: ['M5 13l4 4L19 7'],
  },
  bell: {
    paths: ['M6 16v-5a6 6 0 0112 0v5l2 2H4z', 'M10 21h4'],
    linejoin: 'round',
  },
  'user-add': {
    paths: ['M12 12a4 4 0 100-8 4 4 0 000 8z', 'M6 21v-1a6 6 0 0112 0v1', 'M18.5 8h4', 'M20.5 6v4'],
  },
  'user-remove': {
    paths: ['M12 12a4 4 0 100-8 4 4 0 000 8z', 'M6 21v-1a6 6 0 0112 0v1', 'M18 7.5l4 4', 'M22 7.5l-4 4'],
  },
  flag: {
    paths: ['M6 4v16', 'M6 4h11l-2.5 4L17 12H6'],
  },
  'flag-remove': {
    paths: ['M6 4v16', 'M6 4h11l-2.5 4L17 12H6', 'M10 17h8'],
  },
  trash: {
    paths: ['M9 4h6', 'M10 4l1-1h2l1 1', 'M6 7h12', 'M8 7v12h8V7', 'M11 11v6', 'M13 11v6'],
  },
  list: {
    paths: ['M8 7h11', 'M8 12h11', 'M8 17h11', 'M4.5 7h.01', 'M4.5 12h.01', 'M4.5 17h.01'],
  },
  refresh: {
    paths: ['M4 12A8 8 0 0112 4h3', 'M15 4l3 3-3 3', 'M20 12A8 8 0 0112 20H9', 'M9 20l-3-3 3-3'],
  },
  help: {
    paths: [
      'M21 12a9 9 0 11-18 0 9 9 0 0118 0z',
      'M8.227 9a3.001 3.001 0 115.546 1.5c-.457.77-1.414 1.28-1.773 2.25',
      'M12 17h.01',
    ],
  },
  close: {
    paths: ['M6 6l12 12', 'M6 18L18 6'],
  },
  // Arrows pointing out to the corners, and back in (DEV-239 task view).
  expand: {
    paths: ['M14 4h6v6', 'M20 4l-6 6', 'M10 20H4v-6', 'M4 20l6-6'],
  },
  collapse: {
    paths: ['M20 10h-6V4', 'M14 10l6-6', 'M4 14h6v6', 'M10 14l-6 6'],
  },
  'dots-horizontal': {
    paths: ['M6 12h.01', 'M12 12h.01', 'M18 12h.01'],
    strokeWidth: 2.8,
  },
  'chevron-left': {
    paths: ['M15 6l-6 6 6 6'],
  },
  'chevron-right': {
    paths: ['M9 6l6 6-6 6'],
  },
  send: {
    paths: ['M3 3l18 9-18 9 4-9-4-9z', 'M3 12h11'],
    linejoin: 'round',
  },
  edit: {
    paths: ['M5 19h4L20 8l-4-4L5 15v4', 'M15 4l5 5'],
  },
  columns: {
    paths: ['M4 5h5v14H4z', 'M9.5 5h5v14h-5z', 'M15 5h5v14h-5z'],
    linejoin: 'miter',
  },
  file: {
    paths: ['M14 2H6a2 2 0 00-2 2v16a2 2 0 002 2h12a2 2 0 002-2V8z', 'M14 2v6h6'],
  },
  paperclip: {
    paths: [
      'M21.44 11.05l-9.19 9.19a6 6 0 01-8.49-8.49l9.19-9.19a4 4 0 015.66 5.66l-9.2 9.19a2 2 0 01-2.83-2.83l8.49-8.48',
    ],
  },
  image: {
    paths: [
      'M5 3h14a2 2 0 012 2v14a2 2 0 01-2 2H5a2 2 0 01-2-2V5a2 2 0 012-2z',
      'M8.5 10a1.5 1.5 0 100-3 1.5 1.5 0 000 3z',
      'M21 15l-5-5L5 21',
    ],
  },
  github: {
    paths: [
      'M9 19c-5 1.5-5-2.5-7-3m14 6v-3.87a3.37 3.37 0 0 0-.94-2.61c3.14-.35 6.44-1.54 6.44-7A5.44 5.44 0 0 0 20 4.77 5.07 5.07 0 0 0 19.91 1S18.73.65 16 2.48a13.38 13.38 0 0 0-7 0C6.27.65 5.09 1 5.09 1A5.07 5.07 0 0 0 5 4.77a5.44 5.44 0 0 0-1.5 3.78c0 5.42 3.3 6.61 6.44 7A3.37 3.37 0 0 0 9 18.13V22',
    ],
  },
  jira: {
    paths: ['M5 12l7-7 7 7-7 7-7-7z', 'M9 12l3-3 3 3-3 3-3-3z'],
  },
  search: {
    paths: ['M11 17a6 6 0 100-12 6 6 0 000 12z', 'M21 21l-4.35-4.35'],
  },
  // Gear and pulse line, after Feather icons (MIT).
  settings: {
    paths: [
      'M15 12a3 3 0 11-6 0 3 3 0 016 0z',
      'M19.4 15a1.65 1.65 0 00.33 1.82l.06.06a2 2 0 11-2.83 2.83l-.06-.06a1.65 1.65 0 00-1.82-.33 1.65 1.65 0 00-1 1.51V21a2 2 0 11-4 0v-.09A1.65 1.65 0 009 19.4a1.65 1.65 0 00-1.82.33l-.06.06a2 2 0 11-2.83-2.83l.06-.06A1.65 1.65 0 004.6 15a1.65 1.65 0 00-1.51-1H3a2 2 0 110-4h.09A1.65 1.65 0 004.6 9a1.65 1.65 0 00-.33-1.82l-.06-.06a2 2 0 112.83-2.83l.06.06A1.65 1.65 0 009 4.6a1.65 1.65 0 001-1.51V3a2 2 0 114 0v.09a1.65 1.65 0 001 1.51 1.65 1.65 0 001.82-.33l.06-.06a2 2 0 112.83 2.83l-.06.06A1.65 1.65 0 0019.4 9a1.65 1.65 0 001.51 1H21a2 2 0 110 4h-.09a1.65 1.65 0 00-1.51 1z',
    ],
  },
  activity: {
    paths: ['M22 12h-4l-3 9L9 3l-3 9H2'],
  },
  eye: {
    paths: ['M1 12s4-8 11-8 11 8 11 8-4 8-11 8S1 12 1 12z', 'M12 15a3 3 0 100-6 3 3 0 000 6z'],
  },
  'eye-off': {
    paths: [
      'M17.94 17.94A10.07 10.07 0 0112 20c-7 0-11-8-11-8a18.45 18.45 0 015.06-5.94M9.9 4.24A9.12 9.12 0 0112 4c7 0 11 8 11 8a18.5 18.5 0 01-2.16 3.19m-6.72-1.07a3 3 0 11-4.24-4.24',
      'M1 1l22 22',
    ],
  },
  'chevron-down': {
    paths: ['M6 9l6 6 6-6'],
  },
  'chevron-up': {
    paths: ['M6 15l6-6 6 6'],
  },
  'chevrons-down': {
    paths: ['M6 7l6 6 6-6', 'M6 13l6 6 6-6'],
  },
  'chevrons-up': {
    paths: ['M6 17l6-6 6 6', 'M6 11l6-6 6 6'],
  },
  // Main navigation pages (DEV-1319): the collapsed sidebar shows only these.
  calendar: {
    paths: ['M5 6h14a1 1 0 011 1v12a1 1 0 01-1 1H5a1 1 0 01-1-1V7a1 1 0 011-1z', 'M4 10h16', 'M8 4v4', 'M16 4v4'],
  },
  stopwatch: {
    paths: ['M12 21a7.5 7.5 0 100-15 7.5 7.5 0 000 15z', 'M12 10v3.5l2.5 1.5', 'M10 3h4'],
  },
  package: {
    paths: ['M4 7.5l8-4 8 4v9l-8 4-8-4z', 'M4 7.5l8 4 8-4', 'M12 11.5v9'],
  },
  dependencies: {
    paths: ['M4 4h6v6H4z', 'M14 14h6v6h-6z', 'M10 7h4a3 3 0 013 3v4'],
  },
  chart: {
    paths: ['M4 20h16', 'M7 20v-6', 'M12 20V5', 'M17 20v-10'],
  },
  bolt: {
    paths: ['M13 3L5 14h6l-1 7 8-11h-6l1-7z'],
  },
  scan: {
    paths: [
      'M4 8V5a1 1 0 011-1h3',
      'M16 4h3a1 1 0 011 1v3',
      'M20 16v3a1 1 0 01-1 1h-3',
      'M8 20H5a1 1 0 01-1-1v-3',
      'M7 12h10',
    ],
  },
  sliders: {
    paths: ['M4 7h9', 'M17 7h3', 'M15 5v4', 'M4 17h3', 'M11 17h9', 'M9 15v4'],
  },
  alert: {
    paths: ['M12 4L2.5 20h19L12 4z', 'M12 10v4.5', 'M12 17.5h.01'],
  },
}

const props = defineProps<{ name: IconName }>()

const activeIcon = computed(() => ICONS[props.name] ?? ICONS.plus)
</script>

<style scoped>
.icon-glyph {
  width: 1em;
  height: 1em;
  display: inline-block;
}
</style>
