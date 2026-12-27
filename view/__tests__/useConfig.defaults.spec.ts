import { describe, expect, it, vi } from 'vitest'
import { useConfig } from '../composables/useConfig'

const showConfigMock = vi.hoisted(() => vi.fn())
vi.mock('../api/client', () => ({ api: { showConfig: showConfigMock } }))

describe('default status and priority of a new task (DEV-2002)', () => {
    it.each([
        ['listed', 'Done', 'High', 'Done', 'High'],
        ['listed in another letter case', 'done', 'HIGH', 'Done', 'High'],
        ['not listed', 'Backlog', 'Medium', 'Open', 'Low'],
        ['not set', null, null, 'Open', 'Low'],
    ])('%s', async (_case, default_status, default_priority, status, priority) => {
        showConfigMock.mockResolvedValueOnce({
            issue_states: ['Open', 'Done'],
            issue_priorities: ['Low', 'High'],
            default_status,
            default_priority,
        })
        const config = useConfig()
        await config.refresh('ACME')
        expect(config.defaults.value).toMatchObject({ status, priority })
    })
})
