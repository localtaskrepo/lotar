import { flushPromises, mount } from '@vue/test-utils'
import { afterEach, describe, expect, it, vi } from 'vitest'
import ActivityDrawer from '../components/ActivityDrawer.vue'
import TaskPanelTimelineTab from '../components/task-panel/TaskPanelTimelineTab.vue'
import { useTaskPanelActivity } from '../composables/task-panel/useTaskPanelActivity'
import { _resetActivityStore } from '../composables/useActivity'

const api = vi.hoisted(() => ({ activityFeed: vi.fn(), taskTimeline: vi.fn() }))
vi.mock('../api/client', () => ({ api }))

type Change = { old?: string; new?: string }

/** The texts the task panel's timeline and the activity drawer show for one relationships change. */
async function shown(change: Change) {
    const at = '2026-01-01T00:00:00Z'
    const changes = [{ field: 'relationships', kind: 'relationships', ...change }]
    api.taskTimeline.mockResolvedValue({ task_id: 'DEV-1', entries: [{ kind: 'change', at, changes }] })
    api.activityFeed.mockResolvedValue([
        {
            commit: 'sha',
            author: 'Ada',
            email: '',
            date: at,
            message: '',
            task_id: 'DEV-1',
            history: [{ at, changes }],
        },
    ])
    _resetActivityStore()
    const { formatDate, formatFieldName, formatChangeValue, formatCommit } = useTaskPanelActivity()
    const timeline = mount(TaskPanelTimelineTab, {
        props: { mode: 'edit', taskId: 'DEV-1', formatDate, formatFieldName, formatChangeValue, formatCommit },
    })
    const drawer = mount(ActivityDrawer, { props: { open: true }, global: { stubs: { teleport: true } } })
    await flushPromises()
    const texts = {
        timeline: timeline.find('.task-panel__history-change-values').text(),
        drawer: drawer.find('.change-values').text(),
    }
    timeline.unmount()
    drawer.unmount()
    return texts
}

const ids = Array.from({ length: 30 }, (_, index) => `DEV-${1000 + index}`)

describe('link changes in the timeline and the activity drawer (DEV-2164)', () => {
    afterEach(() => _resetActivityStore())

    it.each<[string, Change, string]>([
        [
            'an addition of two kinds',
            { new: 'added: {"depends_on":["APP-2"],"related":["APP-3"]}' },
            '+ depends-on APP-2, + related APP-3',
        ],
        ['a removal', { old: 'removed: {"related":["APP-3"]}' }, '- related APP-3'],
        [
            'a move between kinds',
            { old: 'removed: {"depends_on":["APP-2"]}', new: 'added: {"blocks":["APP-2"]}' },
            '- depends-on APP-2, + blocks APP-2',
        ],
        [
            'another parent',
            { old: 'removed: {"parent":"APP-2"}', new: 'added: {"parent":"APP-3"}' },
            '- parent APP-2, + parent APP-3',
        ],
        ['many links', { new: `added: {"related":${JSON.stringify(ids)}}` }, `+ related ${ids.join(', ')}`],
        [
            'an unknown kind',
            { new: 'added: {"informs_on":["APP-2"],"blocks":["APP-3"],"weight":2}' },
            '+ blocks APP-3, + informs_on APP-2, + weight 2',
        ],
    ])('says %s in words', async (_name, change, text) => {
        expect(await shown(change)).toEqual({ timeline: text, drawer: text })
    })

    it.each<[string, Change, string]>([
        ['a snapshot', { new: '{"related":["APP-2"]}' }, '{"related":["APP-2"]}'],
        ['non-string keys', { new: 'added:\nodd:\n  1: APP-2' }, 'added:\nodd:\n  1: APP-2'],
        ['a cut value', { new: 'added: {"related":["APP-2…' }, 'added: {"related":["APP-2…'],
        ['a wrong type', { new: 'added: {"related":5}' }, 'added: {"related":5}'],
        ['no links', { new: 'added: {}' }, 'added: {}'],
        ['null', { new: 'added: null' }, 'added: null'],
    ])('keeps %s as stored', async (_name, change, text) => {
        expect(await shown(change)).toEqual({ timeline: text, drawer: text })
    })
})
