<template>
  <UiCard data-testid="notifications-card">
    <h3>Notifications</h3>
    <div class="col" style="gap: 8px" :aria-busy="busy">
      <template v-if="hindrance">
        <p class="notifications__line">{{ hindrance.problem }}</p>
        <p v-if="hindrance.remedy" class="muted notifications__line">{{ hindrance.remedy }}</p>
      </template>
      <template v-else>
        <div v-if="state" class="row" style="gap: 8px; align-items: center; flex-wrap: wrap">
          <UiButton v-if="state === 'off'" :disabled="busy" @click="run(turnOnNotifications)">
            Turn on notifications
          </UiButton>
          <template v-else>
            <span>On for this device</span>
            <UiButton :disabled="busy" @click="test">Send a test</UiButton>
            <UiButton
              variant="ghost"
              aria-label="Turn off notifications"
              :disabled="busy"
              @click="run(turnOffNotifications)"
              >Turn off</UiButton
            >
          </template>
        </div>
        <div v-if="state === 'on' && options" class="notifications__choices">
          <label v-for="kind in KINDS" :key="kind.key" class="notifications__choice">
            <span class="notifications__label">
              <span>{{ kind.title }}</span>
              <span v-if="kind.about" class="muted">{{ kind.about }}</span>
            </span>
            <UiSelect
              class="notifications__level"
              :data-testid="`notifications-${kind.key}`"
              :model-value="options[kind.key]"
              :disabled="saving"
              @update:model-value="(level: string) => save({ [kind.key]: level as PushLevel })"
            >
              <option value="sound">Sound</option>
              <option value="silent">Silent</option>
              <option value="off">Off</option>
            </UiSelect>
          </label>
          <label v-if="canKeep" class="notifications__keep">
            <input
              type="checkbox"
              :checked="options.keep_on_screen"
              :disabled="saving"
              @change="(event) => save({ keep_on_screen: (event.target as HTMLInputElement).checked })"
            />
            <span>Keep notifications on screen until I dismiss them</span>
          </label>
          <p class="muted notifications__line">
            Ringtone, volume and vibration are set in this device’s own notification settings. These choices apply to
            this device only.
          </p>
        </div>
        <p v-else class="muted notifications__line">
          Sends a notification to this device when a ticket starts waiting for you, also while LoTaR is closed. Tapping
          it opens the ticket.
        </p>
        <p v-if="nothingWaits" class="notifications__line">
          No project says which statuses wait for a person (<code>issue.waiting_states</code>), so nothing is sent.
        </p>
      </template>
      <div v-if="problem" class="row" style="gap: 8px; align-items: center; flex-wrap: wrap" role="alert">
        <span>{{ problem }}</span>
        <UiButton v-if="!state" :disabled="busy" @click="load">Try again</UiButton>
      </div>
    </div>
  </UiCard>
</template>

<script setup lang="ts">
import { computed, onMounted, ref } from 'vue'
import { api } from '../api/client'
import type { PushLevel, PushOptions } from '../api/types'
import { errorText } from '../utils/errors'
import {
  type NotificationsState,
  readNotificationOptions,
  readNotificationsState,
  saveNotificationOptions,
  sendTestNotification,
  turnOffNotifications,
  turnOnNotifications,
} from '../utils/notifications'
import { showToast } from './toast'
import UiButton from './UiButton.vue'
import UiCard from './UiCard.vue'
import UiSelect from './UiSelect.vue'

type Kind = Exclude<keyof PushOptions, 'keep_on_screen'>

const KINDS: { key: Kind; title: string; about?: string }[] = [
  {
    key: 'waiting',
    title: 'A ticket starts waiting for you',
    about: 'It gets a waiting status and is assigned to you.',
  },
  {
    key: 'followed',
    title: 'A ticket you follow changes',
    about: 'A comment, a new status or assignee, or a finished agent job. Follow a ticket with its bell.',
  },
  { key: 'assigned', title: 'A ticket is assigned to you', about: 'Also when it isn’t waiting.' },
  { key: 'job_failed', title: 'An agent job fails', about: 'On any ticket.' },
  { key: 'queue_stalled', title: 'The agent queue stalls', about: 'Tickets wait, but no job starts.' },
  { key: 'failure', title: 'A sync or automation rule fails' },
  { key: 'automation', title: 'An automation rule notifies you', about: 'In the words of whoever wrote the rule.' },
]

const HINDRANCES: Partial<Record<NotificationsState, { problem: string; remedy?: string }>> = {
  insecure: {
    problem: 'Notifications need a secure address.',
    remedy: 'Open LoTaR over https, or on localhost on the machine it runs on.',
  },
  install: {
    problem: 'Add LoTaR to the Home Screen first.',
    remedy: 'In Safari, tap Share, then Add to Home Screen. Open LoTaR from there and turn notifications on here.',
  },
  unsupported: { problem: 'This browser has no notifications.' },
  blocked: {
    problem: 'Notifications are blocked for this site.',
    remedy: 'Allow them in the browser’s site settings, then come back here.',
  },
}

/** null until it is known. */
const state = ref<NotificationsState | null>(null)
const nothingWaits = ref(false)
const busy = ref(false)
const problem = ref('')
const hindrance = computed(() => state.value && HINDRANCES[state.value])
/** What this device is told about, once it is on and read. */
const options = ref<PushOptions | null>(null)
const saving = ref(false)
const canKeep = 'requireInteraction' in (window.Notification?.prototype ?? {})

async function run(action: () => Promise<NotificationsState>) {
  busy.value = true
  problem.value = ''
  try {
    state.value = await action()
    options.value = state.value === 'on' ? await readNotificationOptions() : null
  } catch (error) {
    problem.value = errorText(error)
  } finally {
    busy.value = false
  }
}

async function save(change: Partial<PushOptions>) {
  const before = options.value
  if (!before) return
  saving.value = true
  problem.value = ''
  options.value = { ...before, ...change }
  try {
    await saveNotificationOptions(options.value)
  } catch (error) {
    options.value = before
    problem.value = errorText(error)
  } finally {
    saving.value = false
  }
}

function test() {
  return run(async () => {
    try {
      await sendTestNotification()
      showToast('Test notification sent')
    } catch (error) {
      // The push service may have said that this browser is gone; then they are off.
      state.value = await readNotificationsState()
      throw error
    }
    return 'on'
  })
}

async function load() {
  await run(async () => {
    const [current, waiting] = await Promise.all([readNotificationsState(), api.waitingForYou()])
    nothingWaits.value = !waiting.statuses.length
    return current
  })
}

onMounted(load)
</script>

<style scoped>
.notifications__line {
  margin: 0;
}

.notifications__choices {
  display: flex;
  flex-direction: column;
  gap: var(--space-2, 0.5rem);
}

.notifications__choice {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: var(--space-3, 0.75rem);
  padding-top: var(--space-2, 0.5rem);
  border-top: 1px solid var(--color-border);
}

.notifications__label {
  display: flex;
  flex-direction: column;
}

select.notifications__level {
  flex: 0 0 7rem;
  appearance: auto;
  padding-right: var(--space-2, 0.5rem);
}

.notifications__keep {
  display: flex;
  align-items: center;
  gap: var(--space-2, 0.5rem);
}
</style>
