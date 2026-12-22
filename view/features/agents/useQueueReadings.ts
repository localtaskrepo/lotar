import { computed, onBeforeUnmount, ref, watch } from 'vue'
import type { ProviderUsageReading, StatusFeed } from '../../api/agentTypes'
import { api } from '../../api/client'
import { errorText } from '../../utils/errors'
import type { QueueReadings } from './queueLimits'

const REFRESH_MS = 30_000

/** The machine's and providers' readings for the queue's limits, read only while `active` (DEV-1595). */
export function useQueueReadings(active: () => boolean) {
    const feed = ref<StatusFeed | null>(null)
    const usage = ref<ProviderUsageReading[]>([])
    const now = ref(Date.now())
    const error = ref('')
    const loading = ref(false)
    let seq = 0
    let timer: ReturnType<typeof setInterval> | null = null

    async function load() {
        const mine = ++seq
        loading.value = true
        const [status, readings] = await Promise.allSettled([api.status(), api.providerUsage()])
        if (mine !== seq) return
        now.value = Date.now()
        if (status.status === 'fulfilled') feed.value = status.value
        if (readings.status === 'fulfilled') usage.value = readings.value.readings
        const failed = [status, readings].find((result) => result.status === 'rejected')
        error.value = failed ? errorText(failed.reason) : ''
        loading.value = false
    }

    function stop() {
        if (timer) clearInterval(timer)
        timer = null
        // An answer that comes later is out of date.
        seq += 1
        loading.value = false
    }

    watch(
        active,
        (shown) => {
            stop()
            if (!shown) return
            void load()
            timer = setInterval(() => {
                if (!document.hidden) void load()
            }, REFRESH_MS)
        },
        { immediate: true },
    )
    onBeforeUnmount(stop)

    const readings = computed<QueueReadings>(() => ({ feed: feed.value, usage: usage.value, now: now.value }))
    return { readings, error, loading, load }
}
