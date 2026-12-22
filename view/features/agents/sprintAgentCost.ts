import { ref } from 'vue'
import { api } from '../../api/client'
import type { AgentUsageRow } from '../../api/agentTypes'
import type { FeatureSprintMeta } from '../registry'

const bySprint = ref(new Map<number, AgentUsageRow>())
const costFormat = new Intl.NumberFormat(undefined, { style: 'currency', currency: 'USD' })
let generation = 0

async function refresh() {
    const current = ++generation
    try {
        const report = await api.agentUsage({ group: 'sprint' })
        if (current !== generation) return
        bySprint.value = new Map(
            report.rows.filter((row) => /^\d+$/.test(row.key)).map((row) => [Number(row.key), row]),
        )
    } catch {
        if (current === generation) bySprint.value = new Map()
        // The cost is extra information: the page without it is still complete.
    }
}

function summary(sprintId: number): string {
    const row = bySprint.value.get(sprintId)
    if (!row?.jobs) return ''
    const cost = row.priced_jobs ? costFormat.format(row.list_price_cost_usd) : 'not priced'
    return `${cost} · ${row.jobs} ${row.jobs === 1 ? 'job' : 'jobs'}`
}

/** Each sprint's agent jobs and their list-price cost, from the usage history (DEV-1297). */
export const sprintAgentCost: FeatureSprintMeta = { id: 'agent-cost', label: 'Agent cost', value: summary, refresh }
