import { flushPromises, mount } from '@vue/test-utils'
import { describe, expect, it } from 'vitest'
import type { TaskDTO } from '../api/types'
import BoardCardMeta from '../components/BoardCardMeta.vue'
import { useTaskStore } from '../composables/useTaskStore'

const sprint = { label: (id: number) => `#${id}`, stateClass: () => '', tooltip: (id: number) => `Sprint #${id}` }

function mountCard(relationships: Record<string, unknown>, fields: Record<string, boolean>, plain = false) {
    const task = {
        id: 'DEV-1',
        status: 'Todo',
        tags: [],
        sprints: [],
        modified: '2026-10-01T00:00:00Z',
        relationships,
    } as any
    return mount(BoardCardMeta, {
        props: {
            task,
            fields,
            plain,
            hasHeader: true,
            dueInfo: { label: '', overdue: false },
            modifiedInfo: '',
            sprint,
        },
    })
}

describe('BoardCardMeta relationships (DEV-418)', () => {
    it('lists related IDs per kind, blocks first, while the field is shown', () => {
        const card = mountCard(
            { depends_on: ['DEV-9'], blocks: ['DEV-2', 'DEV-5'], related: ['other:OPS-4'] },
            { relationships: true },
        )
        const chips = card.findAll('.relation-chip')
        expect(chips.map((chip) => chip.attributes('aria-label'))).toEqual([
            'Blocks DEV-2, DEV-5',
            'Depends on DEV-9',
            'Related other:OPS-4',
        ])
        expect(chips[0]!.find('.relation-chip__label').text()).toBe('Blocks')
        expect(chips[0]!.findAll('.relation-chip__id').map((id) => id.text())).toEqual(['DEV-2', 'DEV-5'])
        expect(chips[0]!.classes()).toContain('relation-chip--blocks')
    })

    it('shortens long lists and lists every task on hover, with title and status when loaded (DEV-1609)', async () => {
        const children = ['DEV-2', 'DEV-3', 'DEV-4', 'DEV-5', 'DEV-6']
        useTaskStore().upsert({ id: 'DEV-6', title: 'Last child', status: 'Review' } as TaskDTO)
        const card = mountCard({ children }, { relationships: true })
        const chip = card.find('.relation-chip')
        expect(chip.findAll('.relation-chip__id').map((id) => id.text())).toEqual(['DEV-2', 'DEV-3', 'DEV-4'])
        expect(chip.find('.relation-chip__more').text()).toBe('+2')
        expect(chip.attributes('title')).toBeUndefined()
        expect(chip.get('button').attributes('aria-label')).toBe('DEV-1 Children: +2 more')
        await chip.trigger('mouseenter')
        await flushPromises()
        const rows = [...document.querySelectorAll('.ui-hover-card li')].map((row) =>
            [...row.querySelectorAll('span')].map((cell) => cell.textContent),
        )
        expect(rows).toEqual([['DEV-2'], ['DEV-3'], ['DEV-4'], ['DEV-5'], ['DEV-6', 'Last child', 'Review']])
        card.unmount()
    })

    it('has no control inside a link, only the browser hover text (DEV-1609)', () => {
        const children = ['DEV-2', 'DEV-3', 'DEV-4', 'DEV-5']
        const card = mountCard({ children }, { relationships: true }, true)
        expect(card.find('button').exists()).toBe(false)
        expect(card.get('.relation-chip').attributes('title')).toBe(`Children ${children.join(', ')}`)
        expect(card.get('.relation-chip__more').text()).toBe('+1')
    })

    it('shows nothing when the field is off or the task has no relationships', () => {
        expect(
            mountCard({ blocks: ['DEV-2'] }, { relationships: false })
                .find('.relation-chip')
                .exists(),
        ).toBe(false)
        expect(mountCard({}, { relationships: true }).find('.task-meta__relations').exists()).toBe(false)
    })
})

describe('BoardCardMeta project label (DEV-1404)', () => {
    function mountWithProject(fields: Record<string, boolean>, projectName: string) {
        const task = { id: 'QIS-4', status: 'Todo', tags: [], sprints: [], modified: '' } as any
        return mount(BoardCardMeta, {
            props: {
                task,
                fields,
                projectName,
                hasHeader: true,
                dueInfo: { label: '', overdue: false },
                modifiedInfo: '',
                sprint,
            },
        })
    }

    it('shows the project name while the field is on', () => {
        const label = mountWithProject({ project: true }, 'Quarter Inch Studio').find(
            '[data-testid="board-card-project"]',
        )
        expect(label.text()).toBe('Quarter Inch Studio')
    })

    it('shows nothing when the field is off or the name is empty', () => {
        expect(mountWithProject({ project: false }, 'Staff').find('[data-testid="board-card-project"]').exists()).toBe(
            false,
        )
        expect(mountWithProject({ project: true }, '').find('[data-testid="board-card-project"]').exists()).toBe(false)
    })
})
