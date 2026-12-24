import { reactive } from 'vue'
import { storageGetFlag, storageSetFlag } from '../../utils/storage'

/** The parts of the Agents page that start collapsed. */
export type AgentFoldId = 'queue' | 'prerequisites' | 'history' | 'hosts' | 'waits' | 'usage' | 'profiles'

const FOLDS: AgentFoldId[] = ['queue', 'prerequisites', 'history', 'hosts', 'waits', 'usage', 'profiles']
const storageKey = (id: AgentFoldId) => `lotar.agents.open.${id}`

/**
 * Which collapsed sections of the Agents page are open (DEV-1613). What the reader opens or closes is kept across
 * reloads; `reveal`, for a link into a section, opens it for this visit and leaves the kept state alone.
 */
export function useAgentFolds() {
    const open = reactive(Object.fromEntries(FOLDS.map((id) => [id, storageGetFlag(storageKey(id))]))) as Record<
        AgentFoldId,
        boolean
    >
    return {
        open,
        toggle(id: AgentFoldId) {
            open[id] = !open[id]
            storageSetFlag(storageKey(id), open[id])
        },
        reveal(id: AgentFoldId) {
            open[id] = true
        },
    }
}
