import type { JobOutcome } from '../../api/agentTypes'

/** The lines `lotar status`/`lotar assignee` print for a held-back change. */
export function describeJobOutcome(outcome: JobOutcome): string[] {
    const lines: string[] = []
    if (outcome.status) lines.push(`${outcome.status} will be set when job ${outcome.job_id} ends`)
    if (outcome.assignee === '') lines.push(`The assignee will be cleared when job ${outcome.job_id} ends`)
    else if (outcome.assignee) lines.push(`${outcome.assignee} will be assigned when job ${outcome.job_id} ends`)
    for (const field of outcome.cleared ?? []) {
        lines.push(`deferred ${field} cleared; the job's rules decide when job ${outcome.job_id} ends`)
    }
    return lines
}

/** The toast for a change held back for the ticket's running job (DEV-320). */
export function describeDeferred(deferred: unknown): { title: string; message: string } | null {
    const outcome = deferred as JobOutcome
    if (!outcome.job_id) return null
    return { title: 'Agent job running', message: describeJobOutcome(outcome).join('. ') }
}
