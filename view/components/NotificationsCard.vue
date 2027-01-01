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
        <p class="muted notifications__line">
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
import { errorText } from '../utils/errors'
import {
  type NotificationsState,
  readNotificationsState,
  sendTestNotification,
  turnOffNotifications,
  turnOnNotifications,
} from '../utils/notifications'
import { showToast } from './toast'
import UiButton from './UiButton.vue'
import UiCard from './UiCard.vue'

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

async function run(action: () => Promise<NotificationsState>) {
  busy.value = true
  problem.value = ''
  try {
    state.value = await action()
  } catch (error) {
    problem.value = errorText(error)
  } finally {
    busy.value = false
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
</style>
