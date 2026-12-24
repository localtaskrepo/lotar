import { computed, onBeforeUnmount, onMounted, ref } from 'vue'
import { api } from '../../api/client'
import type { ProviderUsageReading } from '../../api/agentTypes'
import { useSse } from '../../composables/useSse'
import { errorMessage } from '../../utils/errors'
import { usagePanel } from './providerUsage'

/** `GET /api/usage` for the Agents page: one read per visit, again when a `usage_changed` event makes it stale. */
export function useProviderUsage() {
    const readings = ref<ProviderUsageReading[]>([])
    const loaded = ref(false)
    const loading = ref(false)
    const error = ref('')
    const now = ref(Date.now())
    const panel = computed(() => usagePanel(readings.value, now.value))

    let latest = 0
    async function load() {
        const run = ++latest
        loading.value = true
        try {
            const response = await api.providerUsage()
            if (run !== latest) return
            readings.value = response.readings
            loaded.value = true
            error.value = ''
        } catch (err) {
            if (run === latest) error.value = errorMessage(err)
        } finally {
            if (run === latest) {
                now.value = Date.now()
                loading.value = false
            }
        }
    }

    // Bursts of readings (one per window) refetch once.
    let reloadTimer: ReturnType<typeof setTimeout> | null = null
    function scheduleLoad() {
        if (reloadTimer) clearTimeout(reloadTimer)
        reloadTimer = setTimeout(() => {
            reloadTimer = null
            void load()
        }, 250)
    }

    // A reset passing changes the panel without a new reading.
    let clock: ReturnType<typeof setInterval> | null = null
    let sse: ReturnType<typeof useSse> | null = null

    onMounted(() => {
        void load()
        sse = useSse('/api/events', { kinds: 'usage_changed' }, { onReconnect: scheduleLoad })
        sse.on('usage_changed', scheduleLoad)
        clock = setInterval(() => (now.value = Date.now()), 30_000)
    })

    onBeforeUnmount(() => {
        sse?.off('usage_changed', scheduleLoad)
        sse?.close()
        if (reloadTimer) clearTimeout(reloadTimer)
        if (clock) clearInterval(clock)
    })

    return { panel, loaded, loading, error, now, load }
}
