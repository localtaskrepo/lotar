<template>
  <button
    v-if="activities.length"
    ref="trigger"
    type="button"
    :class="['agent-activity', `agent-activity--${status}`, { 'agent-activity--asks': asks || warning }]"
    :aria-label="description"
    :aria-expanded="open"
    :aria-controls="open ? popoverId : undefined"
    data-testid="agent-activity"
    :data-status="status"
    @click.stop.prevent="toggle"
    @keydown.enter.stop
    @keydown.space.stop
    @keydown.esc="onEscape"
    @keydown.tab="onTriggerTab"
    @focus="onFocus"
    @blur="onFocusOut"
    @pointerenter="onPointerEnter"
    @pointerleave="onPointerLeave"
  >
    <IconGlyph :name="status === 'paused' ? 'pause' : 'agent'" class="agent-activity__icon" aria-hidden="true" />
    <span v-if="label" class="agent-activity__label">{{ badgeText }}</span>
    <!-- Inside the badge so the badge stays the one root that takes a parent's class; moved
         into the dialog the badge is in, as a modal keeps focus inside itself. -->
    <Teleport v-if="open" :to="teleportTarget">
      <div
        :id="popoverId"
        ref="popover"
        class="agent-activity-pop"
        role="dialog"
        tabindex="-1"
        :aria-label="`Agent work on ${taskId}`"
        :style="position"
        data-testid="agent-activity-popover"
        @pointerenter="cancelClose"
        @pointerleave="onPointerLeave"
        @keydown.esc="onEscape"
        @keydown.tab="onPopoverTab"
        @focusout="onFocusOut"
      >
        <section
          v-for="activity in activities"
          :key="activity.jobId ?? `queue-${activity.taskId}-${activity.agent}-${activity.queuedAt}`"
          class="agent-activity-pop__job"
          :data-status="activity.status"
        >
          <div class="agent-activity-pop__head">
            <strong>{{ activity.agent }} · {{ stateText(activity) }}</strong>
            <a :href="linkFor(activity)" class="agent-activity-pop__link" @click="follow($event, activity)">{{
              activity.jobId ? 'Job log' : 'Agents'
            }}</a>
          </div>
          <div v-if="setup(activity)" class="agent-activity-pop__muted">{{ setup(activity) }}</div>
          <p v-if="activity.question" class="agent-activity-pop__text agent-activity-pop__text--asks">
            Asks: {{ activity.question }}
          </p>
          <p v-else-if="activity.message" class="agent-activity-pop__text">{{ activity.message }}</p>
          <p v-if="activity.warning" class="agent-activity-pop__text agent-activity-pop__text--asks">
            {{ activity.warning.label }}{{ activity.warning.text ? `: ${activity.warning.text}` : '' }}
          </p>
          <!-- Markdown, as on the Agents page: a hint names a command in a code span (DEV-1380). -->
          <!-- A wrapper, as MarkdownContent has several roots and takes no scoped class. No automatic
               links: a ticket ID in a wait text stays muted text, as before. -->
          <div
            v-if="activity.status !== 'running' && activity.waitsFor"
            class="agent-activity-pop__muted agent-activity-pop__waits"
          >
            <MarkdownContent :source="titleCase(activity.waitsFor)" :task-references="false" :file-references="false" />
          </div>
          <div v-if="activity.messageAt" class="agent-activity-pop__muted">
            Last activity {{ relative(activity.messageAt) }}
          </div>
        </section>
      </div>
    </Teleport>
  </button>
</template>

<script setup lang="ts">
import { computed, getCurrentInstance, nextTick, onBeforeUnmount, ref, useId, watch } from 'vue'
import { describeAgentActivity, leadingStatus, useAgentActivity, type AgentActivity } from './useAgentActivity'
import { formatDuration } from './agentJobs'
import { formatDateTime, formatRelativeTime } from '../../utils/date'
import { titleCase } from '../../utils/text'
import IconGlyph from '../../components/IconGlyph.vue'
import MarkdownContent from '../../components/MarkdownContent.vue'

/**
 * Shows that an agent is working on, queued for or paused on a task (DEV-249,
 * DEV-1362). Hover or a tap opens who works on it, on what, for how long, what
 * it did last and a link to its job log; a takeover or stall shows as a
 * warning until the job's next event. Keyboard focus opens it too, and Tab
 * moves into its links.
 */
const props = withDefaults(defineProps<{ taskId: string | null | undefined; label?: boolean }>(), { label: false })

const { activityFor } = useAgentActivity()
const activities = activityFor(() => props.taskId)
const status = computed(() => leadingStatus(activities.value) ?? 'queued')
const asks = computed(() => activities.value.some((activity) => activity.question))
/** A takeover or stall the job just reported (DEV-1013). */
const warning = computed(() => activities.value.find((activity) => activity.warning)?.warning?.label ?? null)
const description = computed(() => describeAgentActivity(activities.value))
const badgeText = computed(() => {
  if (asks.value) return 'Asks'
  if (warning.value) return warning.value
  return status.value === 'running' ? 'Working' : status.value === 'paused' ? 'Paused' : 'Queued'
})

// From the app, not `vue-router`: the badge also shows where no router is installed.
const router = getCurrentInstance()?.appContext.config.globalProperties.$router ?? null
const popoverId = `agent-activity-${useId()}`
const trigger = ref<HTMLElement | null>(null)
const popover = ref<HTMLElement | null>(null)
const open = ref(false)
const position = ref<Record<string, string>>({})
const teleportTarget = ref<HTMLElement | string>('body')
const now = ref(Date.now())
const POP_WIDTH = 300
const MARGIN = 8
let hoverTimer: ReturnType<typeof setTimeout> | null = null
let clock: ReturnType<typeof setInterval> | null = null

function since(value: string | null): string {
  const start = value ? Date.parse(value) : Number.NaN
  return Number.isNaN(start) ? '' : formatDuration(Math.max(0, now.value - start))
}

function stateText(activity: AgentActivity): string {
  if (activity.status === 'paused') {
    return activity.pausedUntil
      ? `Paused until ${formatDateTime(activity.pausedUntil, { mediumShort: true })}`
      : 'Paused'
  }
  if (activity.status === 'queued') {
    const waited = since(activity.queuedAt)
    return waited ? `Queued ${waited}` : 'Queued'
  }
  const ran = since(activity.startedAt)
  return ran ? `Working ${ran}` : 'Working'
}

function setup(activity: AgentActivity): string {
  return [activity.runner, activity.model].filter(Boolean).join(' · ')
}

function relative(value: string): string {
  return formatRelativeTime(value)
}

function linkFor(activity: AgentActivity): string {
  return activity.jobId ? `/agents?job=${encodeURIComponent(activity.jobId)}` : '/agents'
}

function follow(event: MouseEvent, activity: AgentActivity) {
  event.stopPropagation()
  close()
  if (!router || event.metaKey || event.ctrlKey || event.shiftKey || event.button !== 0) return
  event.preventDefault()
  void router.push(linkFor(activity))
}

function triggerElement(): HTMLElement | null {
  return trigger.value
}

const GAP = 6

/**
 * Below the badge, inside the window, or above it when there is more room
 * there; a popover taller than that room scrolls inside.
 */
function place() {
  const anchor = triggerElement()
  if (!anchor) return
  const rect = anchor.getBoundingClientRect()
  const width = Math.min(POP_WIDTH, window.innerWidth - MARGIN * 2)
  const left = Math.min(Math.max(MARGIN, rect.left), window.innerWidth - width - MARGIN)
  const height = popover.value?.scrollHeight ?? 0
  const roomBelow = window.innerHeight - rect.bottom - GAP - MARGIN
  const roomAbove = rect.top - GAP - MARGIN
  const above = height > roomBelow && roomAbove > roomBelow
  const room = Math.max(0, above ? roomAbove : roomBelow)
  const top = above ? rect.top - GAP - Math.min(height, room) : rect.bottom + GAP
  position.value = { left: `${left}px`, top: `${top}px`, width: `${width}px`, maxHeight: `${room}px` }
}

function show() {
  if (open.value) return
  now.value = Date.now()
  teleportTarget.value = triggerElement()?.closest<HTMLElement>('[aria-modal="true"]') ?? 'body'
  open.value = true
  place()
  void nextTick(place)
}

function close() {
  cancelClose()
  open.value = false
}

function toggle() {
  if (open.value) close()
  else show()
}

function popoverLinks(): HTMLElement[] {
  return Array.from(popover.value?.querySelectorAll<HTMLElement>('a[href]') ?? [])
}

/** Set while focus goes back to the badge after its details closed. */
let refocusing = false

/** Keyboard focus opens the details; a tap's focus leaves that to the click. */
function onFocus() {
  if (refocusing) refocusing = false
  else if (triggerElement()?.matches(':focus-visible')) show()
}

/** Close and give focus back to the badge, without opening it again. */
function closeToTrigger() {
  close()
  refocusing = true
  triggerElement()?.focus()
  refocusing = false
}

/** Focus left the badge and its popover. */
function onFocusOut(event: FocusEvent) {
  const next = event.relatedTarget as Node | null
  if (next && (triggerElement()?.contains(next) || popover.value?.contains(next))) return
  close()
}

/** Tab from the open badge goes to its links, which sit elsewhere in the page. */
function onTriggerTab(event: KeyboardEvent) {
  const first = popoverLinks()[0]
  if (!open.value || event.shiftKey || !first) return
  event.preventDefault()
  first.focus()
}

/** Shift+Tab from the first link goes back to the badge; Tab past the last leaves it. */
function onPopoverTab(event: KeyboardEvent) {
  const links = popoverLinks()
  const atStart = event.shiftKey && event.target === links[0]
  const atEnd = !event.shiftKey && event.target === links[links.length - 1]
  if (!atStart && !atEnd) return
  event.preventDefault()
  if (atEnd) closeToTrigger()
  else triggerElement()?.focus()
}

/** Escape closes the details, not the dialog around the badge. */
function onEscape(event: KeyboardEvent) {
  if (!open.value) return
  event.preventDefault()
  event.stopPropagation()
  closeToTrigger()
}

function cancelClose() {
  if (hoverTimer) clearTimeout(hoverTimer)
  hoverTimer = null
}

function onPointerEnter(event: PointerEvent) {
  if (event.pointerType !== 'mouse') return
  cancelClose()
  hoverTimer = setTimeout(show, 150)
}

function onPointerLeave(event: PointerEvent) {
  if (event.pointerType !== 'mouse') return
  cancelClose()
  hoverTimer = setTimeout(close, 200)
}

function onOutside(event: Event) {
  const target = event.target as Node | null
  if (!target) return
  if (triggerElement()?.contains(target) || popover.value?.contains(target)) return
  close()
}

function onScroll(event: Event) {
  const target = event.target
  if (popover.value && target instanceof Node && popover.value.contains(target)) return
  const anchor = triggerElement()
  // Only close when the scrolling container actually moves the badge (not e.g. a table behind a modal).
  if (target instanceof Node && anchor && !target.contains(anchor)) return
  close()
}

watch(open, (value) => {
  if (value) {
    document.addEventListener('pointerdown', onOutside, true)
    window.addEventListener('scroll', onScroll, true)
    window.addEventListener('resize', close)
    clock = setInterval(() => (now.value = Date.now()), 15_000)
  } else {
    document.removeEventListener('pointerdown', onOutside, true)
    window.removeEventListener('scroll', onScroll, true)
    window.removeEventListener('resize', close)
    if (clock) clearInterval(clock)
    clock = null
  }
})

// The job ended: nothing left to show.
watch(
  () => activities.value.length,
  (count) => {
    if (!count) close()
  },
)

onBeforeUnmount(close)
</script>

<style scoped>
.agent-activity {
  display: inline-flex;
  align-items: center;
  gap: 4px;
  vertical-align: middle;
  margin: 0 0 0 6px;
  padding: 1px 6px;
  border: 1px solid transparent;
  border-radius: var(--radius-pill, 999px);
  color: var(--color-accent-strong, var(--color-accent));
  background: color-mix(in oklab, var(--color-accent) 14%, transparent);
  font: inherit;
  font-size: var(--text-xs, 0.75rem);
  font-weight: 600;
  line-height: 1.4;
  cursor: pointer;
  white-space: nowrap;
}

.agent-activity:focus-visible {
  outline: 2px solid var(--color-accent);
  outline-offset: 1px;
}

.agent-activity__icon {
  width: 14px;
  height: 14px;
  animation: agent-activity-pulse 1.6s ease-in-out infinite;
}

.agent-activity--queued,
.agent-activity--paused {
  color: var(--color-muted);
  background: color-mix(in oklab, var(--color-muted) 14%, transparent);
}

/* Paused: a dashed outline and a pause mark, not only another colour. */
.agent-activity--paused {
  border: 1px dashed var(--color-muted);
  background: transparent;
}

.agent-activity--asks {
  /* A question, a takeover or a stall: the warning tone. */
  color: var(--color-warning-text);
  background: color-mix(in oklab, var(--color-warning) 16%, transparent);
}

.agent-activity--queued .agent-activity__icon,
.agent-activity--paused .agent-activity__icon {
  animation: none;
}

@keyframes agent-activity-pulse {
  0%,
  100% {
    opacity: 1;
  }
  50% {
    opacity: 0.45;
  }
}

@media (prefers-reduced-motion: reduce) {
  .agent-activity__icon {
    animation: none;
  }
}

.agent-activity-pop {
  position: fixed;
  box-sizing: border-box;
  z-index: var(--z-modal-max, 1300);
  display: flex;
  flex-direction: column;
  gap: 10px;
  padding: 10px 12px;
  border: 1px solid var(--color-border);
  border-radius: var(--radius-md, 8px);
  background: var(--color-surface-contrast, var(--color-bg));
  color: var(--color-fg, inherit);
  box-shadow: var(--shadow-popover, 0 8px 24px rgb(15 23 42 / 0.16));
  font-size: var(--text-sm, 0.85rem);
  line-height: 1.4;
  text-align: left;
  white-space: normal;
  overflow-y: auto;
  overscroll-behavior: contain;
}

.agent-activity-pop__job + .agent-activity-pop__job {
  padding-top: 10px;
  border-top: 1px solid var(--color-border);
}

.agent-activity-pop__head {
  display: flex;
  align-items: baseline;
  justify-content: space-between;
  gap: 8px;
}

.agent-activity-pop__link {
  flex: none;
  color: var(--color-accent-strong, var(--color-accent));
}

.agent-activity-pop__muted {
  color: var(--color-muted);
  font-size: var(--text-xs, 0.75rem);
}

.agent-activity-pop__waits {
  overflow-wrap: anywhere;
}

.agent-activity-pop__text {
  margin: 4px 0;
  overflow-wrap: anywhere;
}

.agent-activity-pop__text--asks {
  color: var(--color-warning-text);
}
</style>
