import type { SprintIntegrityDiagnostics } from '../../api/types'
import { showToast } from '../../components/toast'

/** Say which dangling sprint references a write cleaned up and which are still missing. */
export function notifyIntegrity(integrity?: SprintIntegrityDiagnostics | null) {
    if (!integrity) return
    const removed = integrity.auto_cleanup?.removed_references ?? 0
    if (removed) {
        showToast(`Automatically cleaned ${removed} dangling sprint reference${removed === 1 ? '' : 's'}.`)
    }
    const missing = integrity.missing_sprints ?? []
    if (missing.length) {
        showToast(`Missing sprint IDs still detected: ${missing.map((id) => `#${id}`).join(', ')}`)
    }
}
