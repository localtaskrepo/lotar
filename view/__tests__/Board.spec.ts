import { flushPromises, mount } from '@vue/test-utils'
import { afterEach, beforeEach, describe, expect, it, type Mock, vi } from 'vitest'
import { reactive } from 'vue'
import type { TaskDTO } from '../api/types'
import {
    baseTask,
    boardHandleFor,
    boardQueryHandle,
    boardQueryHandles,
    createBoardHandle,
    configStore,
    openTaskPanelMock,
    projectsStore,
    route,
    routerPushMock,
    setStatusMock,
    showConfigMock,
    sprintsStore,
    taskMap,
    taskVersion,
    tasksStore,
} from './boardHarness'
// After the harness: its mocks must be registered before these load.
import Board from '../pages/Board.vue'
import { showToast } from '../components/toast'
import { invalidateCompletionPolicies } from '../composables/useCompletionPolicy'

describe('Board field visibility', () => {
    beforeEach(() => {
        vi.useFakeTimers()
        vi.setSystemTime(new Date('2026-01-05T12:00:00'))

        route.state.query = { project: 'ACME' }
        taskMap.value = new Map()
        taskVersion.value = 0
        boardQueryHandles.clear()
        tasksStore.getQuery.mockClear()
        boardQueryHandle.refresh.mockClear()
        projectsStore.refresh.mockClear()
        sprintsStore.refresh.mockClear()
        configStore.refresh.mockClear()
        routerPushMock.mockClear()
        openTaskPanelMock.mockClear()
        if (typeof localStorage !== 'undefined') {
            localStorage.clear()
        }
    })

    afterEach(() => {
        vi.useRealTimers()
    })

    it.each([{}, { project: '' }, { project: 'ACME' }, { q: '' }, { q: 'routed' }])(
        'hydrates real FilterBar results with route precedence: %j',
        async (query) => {
            const previousRoute = route.state
            route.state = reactive({ query })
            routerPushMock.mockImplementation(({ query: nextQuery }) => {
                route.state.query = nextQuery
            })
            localStorage.setItem('lotar.boards.filter', JSON.stringify({ q: 'repair', type: 'Bug' }))
            const { default: RealFilterBar } =
                await vi.importActual<typeof import('../components/FilterBar.vue')>('../components/FilterBar.vue')
            const wrapper = mount(Board, { global: { stubs: { FilterBar: RealFilterBar } } })
            try {
                await flushPromises()
                await vi.advanceTimersByTimeAsync(400)
                await flushPromises()
                const expectedQuery = Object.keys(query).length ? ('q' in query ? query.q : '') : 'repair'
                const bar = wrapper.getComponent(RealFilterBar)
                expect((bar.get('[data-testid="filter-search"]').element as HTMLInputElement).value).toBe(expectedQuery)
                expect((wrapper.vm as any).filter.q || '').toBe(expectedQuery)
                expect((wrapper.vm as any).filter.type).toBe(Object.keys(query).length ? undefined : 'Bug')
                const initialEmissions = (bar.emitted('update:value') || []).length
                expect(initialEmissions).toBeLessThanOrEqual(1)
                // Selecting a project must use the hydrated filters, not just their draft.
                if (!(wrapper.vm as any).project) {
                    await bar.get('[data-testid="filter-toggle"]').trigger('click')
                    await bar.get('[data-testid="filter-project"]').setValue('ACME')
                    await vi.advanceTimersByTimeAsync(400)
                    await flushPromises()
                }
                expect(tasksStore.getQuery.mock.lastCall?.[0]).toMatchObject(expectedQuery ? { q: expectedQuery } : {})
                if (!Object.keys(query).length)
                    expect(tasksStore.getQuery.mock.lastCall?.[0]).toMatchObject({ q: 'repair', type: ['Bug'] })
                else expect(tasksStore.getQuery.mock.lastCall?.[0]?.type).toBeUndefined()
                const emissions = (bar.emitted('update:value') || []).length
                await vi.advanceTimersByTimeAsync(400)
                await flushPromises()
                expect((bar.emitted('update:value') || []).length).toBe(emissions)
                expect(emissions).toBeLessThanOrEqual(initialEmissions + 1)
            } finally {
                wrapper.unmount()
                route.state = previousRoute
                routerPushMock.mockReset()
            }
        },
    )

    it('ignores task-panel query hops without refreshing or resetting collapsed groups', async () => {
        const previousRoute = route.state
        route.state = reactive({ query: { project: 'ACME' } })
        const wrapper = mount(Board)
        try {
            await flushPromises()
            const vm = wrapper.vm as any
            vm.swimlanes.toggleGroup('kept')
            const queries = tasksStore.getQuery.mock.calls.length
            const configs = configStore.refresh.mock.calls.length
            const handle = boardHandleFor({ project: 'ACME' })
            const refreshes = handle.refresh.mock.calls.length
            for (const taskPanel of ['ACME-1', 'ACME-2', 'ACME-1', undefined]) {
                route.state.query = { project: 'ACME', taskPanel }
                await flushPromises()
            }
            expect(tasksStore.getQuery).toHaveBeenCalledTimes(queries)
            expect(configStore.refresh).toHaveBeenCalledTimes(configs)
            expect(handle.refresh).toHaveBeenCalledTimes(refreshes)
            expect([...vm.swimlanes.collapsedGroups.value]).toEqual(['kept'])
            route.state.query = { project: 'BETA' }
            await flushPromises()
            expect(configStore.refresh).toHaveBeenLastCalledWith('BETA')
        } finally {
            wrapper.unmount()
            route.state = previousRoute
        }
    })

    it("opens the selected project's own board", async () => {
        const wrapper = mount(Board)
        await flushPromises()
        expect(wrapper.find('[data-testid="board-groupby"] option[value="project"]').exists()).toBe(false)
        expect(wrapper.find('h1').text()).toContain('Acme Co')
        expect(tasksStore.getQuery).toHaveBeenCalledWith(expect.objectContaining({ project: 'ACME' }))
        wrapper.unmount()
    })

    describe('all-projects board (DEV-1291)', () => {
        const statusesOf: Record<string, string[]> = {
            ACME: ['Todo', 'Doing', 'Done'],
            BETA: ['Todo', 'Review', 'Done'],
        }
        beforeEach(() => {
            route.state.query = {}
            invalidateCompletionPolicies()
            showConfigMock.mockReset().mockImplementation(async (prefix?: string) => ({
                issue_states: statusesOf[prefix ?? ''] ?? [],
            }))
            setStatusMock.mockClear()
            vi.mocked(showToast).mockClear()
            const tasks = [
                baseTask({ id: 'ACME-1', title: 'Alpha', status: 'Doing' }),
                baseTask({ id: 'BETA-1', title: 'Beta one', status: 'Review' }),
            ]
            taskMap.value = new Map(tasks.map((t) => [t.id, t]))
            taskVersion.value++
        })
        afterEach(() => {
            showConfigMock.mockReset().mockResolvedValue({})
            route.state.query = { project: 'ACME' }
        })

        const columnStatuses = (wrapper: ReturnType<typeof mount>) =>
            wrapper.findAll('.board.grid > .col.column').map((col) => col.attributes('data-status'))

        it('shows the tasks of every project in the union of their statuses', async () => {
            const wrapper = mount(Board)
            await flushPromises()
            expect(tasksStore.getQuery).toHaveBeenCalled()
            expect(tasksStore.getQuery.mock.lastCall?.[0]?.project).toBeUndefined()
            expect(columnStatuses(wrapper)).toEqual(['Todo', 'Review', 'Doing', 'Done'])
            expect(wrapper.find('[data-status="Doing"]').text()).toContain('Alpha')
            expect(wrapper.find('[data-status="Review"]').text()).toContain('Beta one')
            expect(wrapper.find('.empty').exists()).toBe(false)
            wrapper.unmount()
        })

        it('saves the column layout under its own key, apart from each project', async () => {
            const wrapper = mount(Board)
            await flushPromises()
            const vm = wrapper.vm as any
            vm.applyColumnsLayout({ columns: vm.boardLayout.layout.value.columns, hidden: ['review'] })
            await flushPromises()
            expect(columnStatuses(wrapper)).toEqual(['Todo', 'Doing', 'Done'])
            expect(JSON.parse(localStorage.getItem('lotar.boardColumns::@all') ?? '{}').hidden).toEqual(['review'])
            expect(localStorage.getItem('lotar.boardColumns::ACME')).toBeNull()
            expect(localStorage.getItem('lotar.boardColumns')).toBeNull()
            wrapper.unmount()
        })

        it('groups by project with named swimlanes', async () => {
            const wrapper = mount(Board)
            await flushPromises()
            const option = wrapper.find('[data-testid="board-groupby"] option[value="project"]')
            expect(option.exists()).toBe(true)
            await wrapper.find('[data-testid="board-groupby"]').setValue('project')
            await flushPromises()
            expect(wrapper.findAll('.swimlane-label').map((label) => label.text())).toEqual([
                'Acme Co (ACME)',
                'Beta Co (BETA)',
            ])
            wrapper.unmount()
        })

        it("refuses a drop into a status the card's project lacks, visibly and without writing", async () => {
            const wrapper = mount(Board)
            await flushPromises()
            const vm = wrapper.vm as any
            vm.moves.onDragStart(taskMap.value.get('BETA-1'))
            await flushPromises()
            expect(wrapper.find('.col.column[data-status="Doing"]').classes()).toContain('drop-refused')
            expect(wrapper.find('.col.column[data-status="Done"]').classes()).not.toContain('drop-refused')
            const doing = vm.boardColumns.find((col: { label: string }) => col.label === 'Doing')
            await vm.moves.onDrop(doing)
            expect(setStatusMock).not.toHaveBeenCalled()
            expect(showToast).toHaveBeenCalledWith('Not moved: BETA has no status Doing')
            expect(taskMap.value.get('BETA-1')?.status).toBe('Review')

            vm.moves.onDragStart(taskMap.value.get('BETA-1'))
            await vm.moves.onDrop(vm.boardColumns.find((col: { label: string }) => col.label === 'Done'))
            expect(setStatusMock).toHaveBeenCalledWith('BETA-1', 'Done')
            wrapper.unmount()
        })

        it("dims a status the card's project lacks in the Move to list, with a note", async () => {
            const wrapper = mount(Board, { global: { stubs: { teleport: true } } })
            await flushPromises()
            const vm = wrapper.vm as any
            vm.openCardActions(taskMap.value.get('ACME-1'))
            await flushPromises()
            const items = wrapper.findAll('[data-testid="board-card-actions-dialog"] .card-actions__item')
            const byLabel = (label: string) => items.find((item) => item.find('span').text() === label)!
            expect(byLabel('Review').attributes('disabled')).toBeDefined()
            expect(byLabel('Review').text()).toContain('not in ACME')
            expect(byLabel('Review').attributes('title')).toBe('ACME has no status Review')
            expect(byLabel('Done').attributes('disabled')).toBeUndefined()
            expect(byLabel('Done').text()).not.toContain('not in')
            wrapper.unmount()
        })

        it('leaves drops to the server for a project whose config failed to load', async () => {
            showConfigMock.mockImplementation(async (prefix?: string) => {
                if (prefix === 'BETA') throw new Error('offline')
                return { issue_states: statusesOf[prefix ?? ''] ?? [] }
            })
            const wrapper = mount(Board)
            await flushPromises()
            const vm = wrapper.vm as any
            expect(columnStatuses(wrapper)).toEqual(['Todo', 'Doing', 'Done', '__other__'])
            vm.moves.onDragStart(taskMap.value.get('BETA-1'))
            await vm.moves.onDrop(vm.boardColumns.find((col: { label: string }) => col.label === 'Doing'))
            expect(setStatusMock).toHaveBeenCalledWith('BETA-1', 'Doing')
            wrapper.unmount()
        })

        it('shows an empty state when there are no projects', async () => {
            const previous = projectsStore.projects.value
            projectsStore.projects.value = []
            const wrapper = mount(Board)
            try {
                await flushPromises()
                expect(wrapper.find('.empty h3').text()).toBe('No projects yet')
                expect(wrapper.find('.board.grid').exists()).toBe(false)
            } finally {
                wrapper.unmount()
                projectsStore.projects.value = previous
            }
        })
    })

    it('opens the create panel with the column status prefilled when the header add button is clicked', async () => {
        const tasks = [baseTask({ id: 'ACME-1', title: 'Alpha' })]
        taskMap.value = new Map(tasks.map((t) => [t.id, t]))
        taskVersion.value++

        const wrapper = mount(Board)
        await flushPromises()

        const addBtn = wrapper.find('[data-status="Todo"] .board-col-add')
        expect(addBtn.exists()).toBe(true)

        await addBtn.trigger('click')

        expect(openTaskPanelMock).toHaveBeenCalledWith(
            expect.objectContaining({
                taskId: 'new',
                initialStatus: 'Todo',
            }),
        )
    })

    it('hides card fields per-project and persists to localStorage', async () => {
        const tasks = [
            baseTask({ id: 'ACME-1', title: 'Alpha' }),
            baseTask({ id: 'BETA-2', title: 'Beta', assignee: 'bob', status: 'Doing' }),
        ]
        taskMap.value = new Map(tasks.map((t) => [t.id, t]))
        taskVersion.value++

        const wrapper = mount(Board)
        await flushPromises()

        const firstCard = wrapper.findAll('article.card.task')[0]!
        expect(firstCard.text()).toContain('ACME-1')
        expect(firstCard.text()).toContain('Alpha')
        expect(firstCard.text()).toContain('high')
        expect(firstCard.text()).toContain('alice')
        expect(firstCard.text()).toContain('Due')
        expect(firstCard.text()).toContain('one')

        // Open the popover so the field checkboxes are in the DOM.
        const fieldsButton = wrapper.findAll('button').find((b) => b.text().trim() === 'Fields')
        if (fieldsButton) await fieldsButton.trigger('click')
        await flushPromises()

        // Open is not required for DOM presence in tests; just flip the checkboxes.
        const labels = wrapper.findAll('label.column-option')
        const labelTexts = labels.map((l) => l.text())
        const byLabel = (label: string) => {
            const labelEl = labels.find((l) => l.text().trim() === label)
            if (!labelEl) throw new Error(`Label not found: ${label}; available: ${labelTexts.join('|')}`)
            return labelEl.find('input[type="checkbox"]')
        }

        await byLabel('ID').setValue(false)
        await byLabel('Title').setValue(false)
        await byLabel('Priority').setValue(false)
        await flushPromises()

        expect(firstCard.text()).not.toContain('ACME-1')
        expect(firstCard.text()).not.toContain('Alpha')
        expect(firstCard.text()).not.toContain('high')

        await byLabel('Assignee').setValue(false)
        await byLabel('Due').setValue(false)
        await byLabel('Tags').setValue(false)
        await byLabel('Sprints').setValue(false)
        await flushPromises()

        expect(firstCard.text()).not.toContain('alice')
        expect(firstCard.text()).not.toContain('Due')
        expect(firstCard.text()).not.toContain('one')

        const saved = JSON.parse(localStorage.getItem('lotar.boardFields.columns::ACME') || '[]')
        for (const hidden of ['id', 'title', 'priority', 'assignee', 'due_date', 'tags', 'sprints']) {
            expect(saved).not.toContain(hidden)
        }

        // Different project should not inherit ACME settings.
        route.state.query = { project: 'BETA' }
        const wrapper2 = mount(Board)
        await flushPromises()

        const betaCard = wrapper2.findAll('article.card.task')[0]!
        expect(betaCard.text()).toContain('BETA-2')
        expect(betaCard.text()).toContain('Beta')
    })

    it('renders custom field values on cards when enabled', async () => {
        configStore.customFields.value = ['sprint']
        const tasks = [
            baseTask({ id: 'ACME-1', title: 'Alpha', custom_fields: { sprint: 'Sprint-42' } }),
            baseTask({ id: 'ACME-2', title: 'Beta', custom_fields: {} }),
        ]
        taskMap.value = new Map(tasks.map((t) => [t.id, t]))
        taskVersion.value++

        const wrapper = mount(Board)
        await flushPromises()

        const cards = wrapper.findAll('article.card.task')
        expect(cards[0]!.text()).not.toContain('Sprint-42')

        const fieldsButton = wrapper.findAll('button').find((b) => b.text().trim() === 'Fields')
        if (fieldsButton) await fieldsButton.trigger('click')
        await flushPromises()

        const labels = wrapper.findAll('label.column-option')
        const sprintCheck = labels.find((l) => l.text().trim() === 'Sprint')?.find('input[type="checkbox"]')
        expect(sprintCheck).toBeTruthy()
        await sprintCheck!.setValue(true)
        await flushPromises()

        expect(cards[0]!.text()).toContain('Sprint:')
        expect(cards[0]!.text()).toContain('Sprint-42')
        expect(cards[1]!.text()).not.toContain('Sprint:')

        const saved = JSON.parse(localStorage.getItem('lotar.boardFields.columns::ACME') || '[]')
        expect(saved).toContain('custom:sprint')
    })

    it('labels custom fields in Group by as words, not raw keys (DEV-1401)', async () => {
        configStore.customFields.value = ['source_repo', 'finding_seen']
        const wrapper = mount(Board)
        await flushPromises()

        const option = wrapper.find('[data-testid="board-groupby"] option[value="field:source_repo"]')
        expect(option.text()).toBe('Source repo')
        expect(wrapper.find('[data-testid="board-groupby"] option[value="field:finding_seen"]').text()).toBe(
            'Finding seen',
        )
        wrapper.unmount()
    })

    it('keeps Group by choices distinct when field labels collide (DEV-1401)', async () => {
        configStore.customFields.value = ['source_repo', 'source repo', 'type']
        const wrapper = mount(Board)
        await flushPromises()

        const options = wrapper.findAll('[data-testid="board-groupby"] option')
        const texts = options.map((o) => o.text())
        expect(new Set(texts).size).toBe(texts.length)
        const fieldOption = (name: string) => options.find((o) => o.attributes('value') === `field:${name}`)?.text()
        expect(fieldOption('source_repo')).toBe('Source repo (source_repo)')
        expect(fieldOption('source repo')).toBe('Source repo (source repo)')
        expect(fieldOption('type')).toBe('Type (type)')
        wrapper.unmount()
    })

    it('keeps Group by choices distinct as rendered when keys differ only in spaces (DEV-1420)', async () => {
        configStore.customFields.value = ['sample_key', 'sample- key', '- -', '-  -']
        const wrapper = mount(Board)
        await flushPromises()

        const options = wrapper.findAll('[data-testid="board-groupby"] option')
        const texts = options.map((o) => (o.element as HTMLOptionElement).text)
        expect(new Set(texts.map((text) => text.toLowerCase())).size).toBe(texts.length)
        const fieldOption = (name: string) =>
            options.find((o) => o.attributes('value') === `field:${name}`)?.element as HTMLOptionElement | undefined
        expect(fieldOption('sample_key')?.text).toBe('Sample key (sample_key)')
        expect(fieldOption('sample- key')?.text).toBe('Sample key (sample- key)')
        expect(fieldOption('- -')?.text).toBe('- - (- -)')
        expect(fieldOption('-  -')?.text).toBe('- - (- -) 2')
        wrapper.unmount()
    })

    it('keeps Group by choices distinct after suffixing and never blank (DEV-1401)', async () => {
        configStore.customFields.value = [
            'source_repo',
            'source repo',
            'source repo (source repo)',
            'type',
            'type (type)',
            '__',
        ]
        const wrapper = mount(Board)
        await flushPromises()

        const options = wrapper.findAll('[data-testid="board-groupby"] option')
        const texts = options.map((o) => o.text())
        expect(texts.every((text) => text.length > 0)).toBe(true)
        expect(new Set(texts.map((text) => text.toLowerCase())).size).toBe(texts.length)
        const values = options.map((o) => o.attributes('value')).filter((value) => value?.startsWith('field:'))
        expect(values).toEqual(configStore.customFields.value.map((name) => `field:${name}`))
        expect(options.find((o) => o.attributes('value') === 'field:__')?.text()).toBe('__')
        wrapper.unmount()
    })
})

describe('Board group-by swimlanes', () => {
    beforeEach(() => {
        vi.useFakeTimers()
        vi.setSystemTime(new Date('2026-01-05T12:00:00'))
        route.state.query = { project: 'ACME' }
        taskMap.value = new Map()
        taskVersion.value = 0
        tasksStore.getQuery.mockClear()
        boardQueryHandle.refresh.mockClear()
        if (typeof localStorage !== 'undefined') {
            localStorage.clear()
        }
    })
    afterEach(() => {
        vi.useRealTimers()
    })

    it('shows swimlane headers when grouped by assignee', async () => {
        const tasks = [
            baseTask({ id: 'ACME-1', assignee: 'alice', status: 'Todo' }),
            baseTask({ id: 'ACME-2', assignee: 'bob', status: 'Todo' }),
            baseTask({ id: 'ACME-3', assignee: null, status: 'Todo' }),
        ]
        taskMap.value = new Map(tasks.map((t) => [t.id, t]))
        taskVersion.value++

        const wrapper = mount(Board)
        await flushPromises()

        // No swimlane headers initially
        expect(wrapper.findAll('.swimlane-header')).toHaveLength(0)

        // Select group-by assignee
        const select = wrapper.find('[data-testid="board-groupby"]')
        await select.setValue('assignee')
        await flushPromises()

        const headers = wrapper.findAll('.swimlane-header')
        expect(headers.length).toBeGreaterThanOrEqual(2) // alice, bob, (none)
        const headerTexts = headers.map((h) => h.text())
        expect(headerTexts.some((t) => t.includes('alice'))).toBe(true)
        expect(headerTexts.some((t) => t.includes('bob'))).toBe(true)
    })

    it('shows swimlane headers when grouped by priority', async () => {
        const tasks = [
            baseTask({ id: 'ACME-1', priority: 'Critical', status: 'Todo' }),
            baseTask({ id: 'ACME-2', priority: 'Low', status: 'Todo' }),
        ]
        taskMap.value = new Map(tasks.map((t) => [t.id, t]))
        taskVersion.value++

        const wrapper = mount(Board)
        await flushPromises()

        const select = wrapper.find('[data-testid="board-groupby"]')
        await select.setValue('priority')
        await flushPromises()

        const headers = wrapper.findAll('.swimlane-header')
        expect(headers.length).toBeGreaterThanOrEqual(2)
        const headerTexts = headers.map((h) => h.text())
        expect(headerTexts.some((t) => t.includes('Critical'))).toBe(true)
        expect(headerTexts.some((t) => t.includes('low'))).toBe(true) // as the configured list spells it
    })

    it('groups by parent with the parent title in the lane heading (DEV-1061)', async () => {
        const tasks = [
            baseTask({ id: 'ACME-1', title: 'Checkout', status: 'Todo' }),
            baseTask({ id: 'ACME-2', status: 'Todo', relationships: { parent: 'ACME-1' } }),
            baseTask({ id: 'ACME-3', status: 'Todo' }),
        ]
        taskMap.value = new Map(tasks.map((t) => [t.id, t]))
        taskVersion.value++

        const wrapper = mount(Board)
        await flushPromises()

        await wrapper.find('[data-testid="board-groupby"]').setValue('parent')
        await flushPromises()

        const headerTexts = wrapper.findAll('.swimlane-header').map((h) => h.text())
        expect(headerTexts[0]).toContain('ACME-1 Checkout')
        expect(headerTexts[headerTexts.length - 1]).toContain('(none)')
    })

    it('puts a card its parent lists in children into that lane, own parent first (DEV-1068)', async () => {
        const tasks = [
            baseTask({
                id: 'ACME-1',
                title: 'Checkout',
                status: 'Todo',
                relationships: { children: ['ACME-2', 'ACME-3'] },
            }),
            baseTask({ id: 'ACME-2', title: 'Listed only', status: 'Todo' }),
            baseTask({ id: 'ACME-3', title: 'Own parent', status: 'Todo', relationships: { parent: 'ACME-4' } }),
            baseTask({ id: 'ACME-4', title: 'Payments', status: 'Todo' }),
        ]
        taskMap.value = new Map(tasks.map((t) => [t.id, t]))
        taskVersion.value++

        const wrapper = mount(Board)
        await flushPromises()
        await wrapper.find('[data-testid="board-groupby"]').setValue('parent')
        await flushPromises()

        const lanes = wrapper.findAll('.swimlane-header').map((h) => h.text())
        expect(lanes[0]).toContain('ACME-1 Checkout')
        expect(lanes[1]).toContain('ACME-4 Payments')
        const vm = wrapper.vm as any
        const todo = vm.boardColumns.find((col: any) => col.label === 'Todo')
        expect(vm.swimlanes.groupedColumnTasks(todo, 'ACME-1').map((t: TaskDTO) => t.id)).toEqual(['ACME-2'])
        expect(vm.swimlanes.groupedColumnTasks(todo, 'ACME-4').map((t: TaskDTO) => t.id)).toEqual(['ACME-3'])
        expect(tasksStore.fetchOne).not.toHaveBeenCalled()
        wrapper.unmount()
    })

    it('shows a parent-less card two loaded tasks list in children once in each lane (DEV-1109)', async () => {
        const tasks = [
            baseTask({ id: 'ACME-1', title: 'Checkout', status: 'Todo', relationships: { children: ['ACME-3'] } }),
            baseTask({ id: 'ACME-2', title: 'Payments', status: 'Todo', relationships: { children: ['ACME-3'] } }),
            baseTask({ id: 'ACME-3', title: 'Shared', status: 'Todo' }),
        ]
        taskMap.value = new Map(tasks.map((t) => [t.id, t]))
        taskVersion.value++

        const wrapper = mount(Board)
        await flushPromises()
        await wrapper.find('[data-testid="board-groupby"]').setValue('parent')
        await flushPromises()

        const lanes = wrapper.findAll('.swimlane-header').map((h) => h.text())
        expect(lanes.some((text) => text.includes('ACME-1 Checkout'))).toBe(true)
        expect(lanes.some((text) => text.includes('ACME-2 Payments'))).toBe(true)
        const vm = wrapper.vm as any
        const todo = vm.boardColumns.find((col: any) => col.label === 'Todo')
        expect(vm.swimlanes.groupedColumnTasks(todo, 'ACME-1').map((t: TaskDTO) => t.id)).toEqual(['ACME-3'])
        expect(vm.swimlanes.groupedColumnTasks(todo, 'ACME-2').map((t: TaskDTO) => t.id)).toEqual(['ACME-3'])
        expect(vm.swimlanes.groupedColumnTasks(todo, '(none)').map((t: TaskDTO) => t.id)).not.toContain('ACME-3')
        expect(tasksStore.fetchOne).not.toHaveBeenCalled()
        wrapper.unmount()
    })

    it('fetches a parent the filter hides once and names it in the lane heading (DEV-1068)', async () => {
        const child = baseTask({ id: 'ACME-2', status: 'Todo', relationships: { parent: 'ACME-9' } })
        taskMap.value = new Map([[child.id, child]])
        taskVersion.value++
        const fetchOne = tasksStore.fetchOne as unknown as Mock<(id: string) => Promise<TaskDTO | null>>
        fetchOne.mockClear()
        fetchOne.mockImplementation(async (id: string) => {
            // The entity lands in the store, not in the board query's rows.
            const parent = baseTask({ id, title: 'Hidden epic', status: 'Done' })
            taskMap.value.set(id, parent)
            taskMap.value = new Map(taskMap.value)
            return parent
        })
        const handle = createBoardHandle('hidden-parent', undefined, undefined, undefined, new Set(['ACME-2']))
        tasksStore.getQuery.mockImplementation(() => handle)
        const wrapper = mount(Board)
        try {
            await flushPromises()
            await wrapper.find('[data-testid="board-groupby"]').setValue('parent')
            await flushPromises()

            expect(fetchOne).toHaveBeenCalledTimes(1)
            expect(fetchOne).toHaveBeenCalledWith('ACME-9')
            const lanes = wrapper.findAll('.swimlane-header').map((h) => h.text())
            expect(lanes[0]).toContain('ACME-9 Hidden epic')
            expect(lanes.some((t) => t.includes('(none)'))).toBe(false)
        } finally {
            wrapper.unmount()
            fetchOne.mockReset()
            fetchOne.mockImplementation(async () => null)
            tasksStore.getQuery.mockImplementation((filter?: Record<string, unknown>) => boardHandleFor(filter))
        }
    })

    it('keeps the bare ID when a hidden parent cannot be fetched (DEV-1068)', async () => {
        const child = baseTask({ id: 'ACME-2', status: 'Todo', relationships: { parent: 'ACME-9' } })
        taskMap.value = new Map([[child.id, child]])
        taskVersion.value++
        const fetchOne = tasksStore.fetchOne as unknown as Mock<(id: string) => Promise<TaskDTO | null>>
        fetchOne.mockClear()
        fetchOne.mockImplementation(async () => {
            throw new Error('offline')
        })
        const wrapper = mount(Board)
        try {
            await flushPromises()
            await wrapper.find('[data-testid="board-groupby"]').setValue('parent')
            await flushPromises()
            taskVersion.value++
            await flushPromises()

            expect(fetchOne).toHaveBeenCalledTimes(1)
            const lanes = wrapper.findAll('.swimlane-header').map((h) => h.text())
            expect(lanes[0]).toContain('ACME-9')
            expect(lanes[0]).not.toContain('undefined')
        } finally {
            wrapper.unmount()
            fetchOne.mockReset()
            fetchOne.mockImplementation(async () => null)
        }
    })
})

describe('Board member badges', () => {
    beforeEach(() => {
        vi.useFakeTimers()
        vi.setSystemTime(new Date('2026-01-05T12:00:00'))
        route.state.query = { project: 'ACME' }
        taskMap.value = new Map()
        taskVersion.value = 0
        tasksStore.getQuery.mockClear()
        boardQueryHandle.refresh.mockClear()
        if (typeof localStorage !== 'undefined') {
            localStorage.clear()
        }
    })
    afterEach(() => {
        vi.useRealTimers()
    })

    it('renders member badges with initials for assignee', async () => {
        const tasks = [baseTask({ id: 'ACME-1', assignee: 'alice', status: 'Todo' })]
        taskMap.value = new Map(tasks.map((t) => [t.id, t]))
        taskVersion.value++

        const wrapper = mount(Board)
        await flushPromises()

        const badge = wrapper.find('.member-badge.small')
        expect(badge.exists()).toBe(true)
        expect(badge.text()).toBe('AL')
    })
})

describe('Board progressive disclosure', () => {
    beforeEach(() => {
        vi.useFakeTimers()
        vi.setSystemTime(new Date('2026-01-05T12:00:00'))
        route.state.query = { project: 'ACME' }
        taskMap.value = new Map()
        taskVersion.value = 0
        tasksStore.getQuery.mockClear()
        boardQueryHandle.refresh.mockClear()
        if (typeof localStorage !== 'undefined') {
            localStorage.clear()
        }
    })
    afterEach(() => {
        vi.useRealTimers()
    })

    it('shows "show more" button when column exceeds page size', async () => {
        // Create 35 tasks in Todo (default page size is 30)
        const tasks: TaskDTO[] = []
        for (let i = 1; i <= 35; i++) {
            tasks.push(
                baseTask({
                    id: `ACME-${i}`,
                    title: `Task ${i}`,
                    status: 'Todo',
                    modified: `2026-01-02T${String(i).padStart(2, '0')}:00:00Z`,
                }),
            )
        }
        taskMap.value = new Map(tasks.map((t) => [t.id, t]))
        taskVersion.value++

        const wrapper = mount(Board)
        await flushPromises()

        // Should show "Show N more…" button
        const showMoreBtn = wrapper.find('.show-more-btn')
        expect(showMoreBtn.exists()).toBe(true)
        expect(showMoreBtn.text()).toContain('more')

        // Cards visible should be 30
        const cards = wrapper.findAll('article.card.task')
        expect(cards.length).toBe(30)

        // Click show more
        await showMoreBtn.trigger('click')
        await flushPromises()

        // Now all 35 should be visible
        expect(wrapper.findAll('article.card.task').length).toBe(35)
        expect(wrapper.find('.show-more-btn').exists()).toBe(false)
    })

    it('leaves Enter to the column controls instead of cancelling it (DEV-288)', async () => {
        // The previous test expanded the column for this session.
        sessionStorage.clear()
        const tasks: TaskDTO[] = []
        for (let i = 1; i <= 35; i++) {
            tasks.push(
                baseTask({
                    id: `ACME-${i}`,
                    status: 'Todo',
                    modified: `2026-01-02T${String(i).padStart(2, '0')}:00:00Z`,
                }),
            )
        }
        taskMap.value = new Map(tasks.map((t) => [t.id, t]))
        taskVersion.value++

        const wrapper = mount(Board)
        await flushPromises()

        const pressEnter = (element: Element) => {
            const event = new KeyboardEvent('keydown', { key: 'Enter', bubbles: true, cancelable: true })
            element.dispatchEvent(event)
            return event.defaultPrevented
        }
        // A cancelled Enter keydown suppresses the button's activation.
        expect(pressEnter(wrapper.get('[data-status="Todo"] .board-col-add').element)).toBe(false)
        expect(pressEnter(wrapper.get('.show-more-btn').element)).toBe(false)
        wrapper.unmount()
    })

    it('caps each swimlane cell and shows more on request (DEV-1400)', async () => {
        sessionStorage.clear()
        const tasks: TaskDTO[] = []
        for (let i = 1; i <= 35; i++) {
            tasks.push(
                baseTask({
                    id: `ACME-${i}`,
                    status: 'Todo',
                    priority: i <= 3 ? 'Low' : 'High',
                    modified: `2026-01-02T${String(i).padStart(2, '0')}:00:00Z`,
                }),
            )
        }
        taskMap.value = new Map(tasks.map((t) => [t.id, t]))
        taskVersion.value++

        const wrapper = mount(Board)
        await flushPromises()
        await wrapper.find('[data-testid="board-groupby"]').setValue('priority')
        await flushPromises()

        const counts = wrapper.findAll('.swimlane-count').map((count) => count.text())
        expect(counts).toEqual(['32', '3'])
        // High: 32 tickets, 10 shown; Low: 3 shown, no button.
        expect(wrapper.findAll('article.card.task')).toHaveLength(13)
        const buttons = wrapper.findAll('.column-group-cell .show-more-btn')
        expect(buttons.map((button) => button.text())).toEqual(['Show 22 more…'])

        await buttons[0]!.trigger('click')
        await flushPromises()
        expect(wrapper.findAll('article.card.task')).toHaveLength(35)
        expect(wrapper.find('.column-group-cell .show-more-btn').exists()).toBe(false)
        wrapper.unmount()
    })

    it('hides "show more" when all cards fit within page size', async () => {
        const tasks = [baseTask({ id: 'ACME-1', status: 'Todo' })]
        taskMap.value = new Map(tasks.map((t) => [t.id, t]))
        taskVersion.value++

        const wrapper = mount(Board)
        await flushPromises()

        expect(wrapper.find('.show-more-btn').exists()).toBe(false)
    })
})

describe('Board group-by type', () => {
    beforeEach(() => {
        vi.useFakeTimers()
        vi.setSystemTime(new Date('2026-01-05T12:00:00'))
        route.state.query = { project: 'ACME' }
        taskMap.value = new Map()
        taskVersion.value = 0
        tasksStore.getQuery.mockClear()
        boardQueryHandle.refresh.mockClear()
        if (typeof localStorage !== 'undefined') {
            localStorage.clear()
        }
    })
    afterEach(() => {
        vi.useRealTimers()
    })

    it('shows swimlane headers when grouped by type', async () => {
        const tasks = [
            baseTask({ id: 'ACME-1', task_type: 'bug', status: 'Todo' }),
            baseTask({ id: 'ACME-2', task_type: 'feature', status: 'Todo' }),
            baseTask({ id: 'ACME-3', task_type: 'bug', status: 'Doing' }),
        ]
        taskMap.value = new Map(tasks.map((t) => [t.id, t]))
        taskVersion.value++

        const wrapper = mount(Board)
        await flushPromises()

        const select = wrapper.find('[data-testid="board-groupby"]')
        await select.setValue('type')
        await flushPromises()

        const headers = wrapper.findAll('.swimlane-header')
        expect(headers.length).toBeGreaterThanOrEqual(2)
        const headerTexts = headers.map((h) => h.text())
        expect(headerTexts.some((t) => t.includes('bug'))).toBe(true)
        expect(headerTexts.some((t) => t.includes('feature'))).toBe(true)
    })
})

describe('Board collapsible groups', () => {
    beforeEach(() => {
        vi.useFakeTimers()
        vi.setSystemTime(new Date('2026-01-05T12:00:00'))
        route.state.query = { project: 'ACME' }
        taskMap.value = new Map()
        taskVersion.value = 0
        tasksStore.getQuery.mockClear()
        boardQueryHandle.refresh.mockClear()
        if (typeof localStorage !== 'undefined') {
            localStorage.clear()
        }
    })
    afterEach(() => {
        vi.useRealTimers()
    })

    it('collapses and expands groups when clicking the swimlane header', async () => {
        const tasks = [
            baseTask({ id: 'ACME-1', assignee: 'alice', status: 'Todo' }),
            baseTask({ id: 'ACME-2', assignee: 'bob', status: 'Todo' }),
        ]
        taskMap.value = new Map(tasks.map((t) => [t.id, t]))
        taskVersion.value++

        const wrapper = mount(Board)
        await flushPromises()

        // Group by assignee
        const select = wrapper.find('[data-testid="board-groupby"]')
        await select.setValue('assignee')
        await flushPromises()

        // Both cards should be visible initially
        expect(wrapper.findAll('article.card.task').length).toBe(2)

        // Click the first swimlane header to collapse it
        const headers = wrapper.findAll('.swimlane-header')
        expect(headers.length).toBeGreaterThanOrEqual(2)
        await headers[0]!.trigger('click')
        await flushPromises()

        // One group's cards should be hidden
        expect(wrapper.findAll('article.card.task').length).toBe(1)

        // Header should have collapsed class
        expect(headers[0]!.classes()).toContain('collapsed')

        // Click again to expand
        await headers[0]!.trigger('click')
        await flushPromises()

        expect(wrapper.findAll('article.card.task').length).toBe(2)
    })
})

describe('Board ticket highlight', () => {
    beforeEach(() => {
        vi.useFakeTimers()
        vi.setSystemTime(new Date('2026-01-05T12:00:00'))
        route.state.query = { project: 'ACME' }
        taskMap.value = new Map()
        taskVersion.value = 0
        tasksStore.getQuery.mockClear()
        boardQueryHandle.refresh.mockClear()
        if (typeof localStorage !== 'undefined') {
            localStorage.clear()
        }
    })
    afterEach(() => {
        vi.useRealTimers()
    })

    it('highlights a card on single click and deselects on second click', async () => {
        const tasks = [baseTask({ id: 'ACME-1', status: 'Todo' }), baseTask({ id: 'ACME-2', status: 'Todo' })]
        taskMap.value = new Map(tasks.map((t) => [t.id, t]))
        taskVersion.value++

        const wrapper = mount(Board)
        await flushPromises()

        const cards = wrapper.findAll('article.card.task')
        expect(cards.length).toBe(2)

        // No card should be highlighted initially
        expect(wrapper.findAll('.task--selected').length).toBe(0)

        // Click first card
        await cards[0]!.trigger('click')
        await flushPromises()

        expect(cards[0]!.classes()).toContain('task--selected')
        expect(cards[1]!.classes()).not.toContain('task--selected')

        // Click same card again to deselect
        await cards[0]!.trigger('click')
        await flushPromises()

        expect(cards[0]!.classes()).not.toContain('task--selected')
    })
})

describe('Board aligned swimlanes', () => {
    beforeEach(() => {
        vi.useFakeTimers()
        vi.setSystemTime(new Date('2026-01-05T12:00:00'))
        route.state.query = { project: 'ACME' }
        taskMap.value = new Map()
        taskVersion.value = 0
        tasksStore.getQuery.mockClear()
        boardQueryHandle.refresh.mockClear()
        if (typeof localStorage !== 'undefined') {
            localStorage.clear()
        }
    })
    afterEach(() => {
        vi.useRealTimers()
    })

    it('aligns groups across columns with shared swimlane headers', async () => {
        const tasks = [
            baseTask({ id: 'ACME-1', assignee: 'alice', status: 'Todo' }),
            baseTask({ id: 'ACME-2', assignee: 'bob', status: 'Todo' }),
            baseTask({ id: 'ACME-3', assignee: 'alice', status: 'Doing' }),
        ]
        taskMap.value = new Map(tasks.map((t) => [t.id, t]))
        taskVersion.value++

        const wrapper = mount(Board)
        await flushPromises()

        const select = wrapper.find('[data-testid="board-groupby"]')
        await select.setValue('assignee')
        await flushPromises()

        // Swimlane headers should span all columns (one per unique group)
        const swimlaneRows = wrapper.findAll('.swimlane-row')
        expect(swimlaneRows.length).toBe(2) // alice, bob

        // Each swimlane row should have gridColumn 1 / -1
        for (const row of swimlaneRows) {
            expect(row.attributes('style')).toContain('grid-column')
        }

        // All 3 tasks should be visible
        expect(wrapper.findAll('article.card.task').length).toBe(3)
    })
})

describe('Board grouping persistence', () => {
    beforeEach(() => {
        vi.useFakeTimers()
        vi.setSystemTime(new Date('2026-01-05T12:00:00'))
        route.state.query = { project: 'ACME' }
        taskMap.value = new Map()
        taskVersion.value = 0
        tasksStore.getQuery.mockClear()
        boardQueryHandle.refresh.mockClear()
        if (typeof localStorage !== 'undefined') {
            localStorage.clear()
        }
    })
    afterEach(() => {
        vi.useRealTimers()
    })

    it('persists groupBy to localStorage when changed', async () => {
        const tasks = [baseTask({ id: 'ACME-1', status: 'Todo' })]
        taskMap.value = new Map(tasks.map((t) => [t.id, t]))
        taskVersion.value++

        const wrapper = mount(Board)
        await flushPromises()

        const select = wrapper.find('[data-testid="board-groupby"]')
        await select.setValue('priority')
        await flushPromises()

        expect(localStorage.getItem('lotar.boardGroupBy::ACME')).toBe('priority')
    })

    it('restores groupBy from localStorage on mount', async () => {
        localStorage.setItem('lotar.boardGroupBy::ACME', 'assignee')
        const tasks = [
            baseTask({ id: 'ACME-1', assignee: 'alice', status: 'Todo' }),
            baseTask({ id: 'ACME-2', assignee: 'bob', status: 'Todo' }),
        ]
        taskMap.value = new Map(tasks.map((t) => [t.id, t]))
        taskVersion.value++

        const wrapper = mount(Board)
        await flushPromises()

        // Should already show swimlane headers without user action
        const headers = wrapper.findAll('.swimlane-header')
        expect(headers.length).toBeGreaterThanOrEqual(2)
    })

    it('resets groupBy when clear-filters button is clicked', async () => {
        const tasks = [baseTask({ id: 'ACME-1', assignee: 'alice', status: 'Todo' })]
        taskMap.value = new Map(tasks.map((t) => [t.id, t]))
        taskVersion.value++

        const wrapper = mount(Board)
        await flushPromises()

        // Set group-by
        const select = wrapper.find('[data-testid="board-groupby"]')
        await select.setValue('assignee')
        await flushPromises()
        expect(wrapper.findAll('.swimlane-header').length).toBeGreaterThanOrEqual(1)

        // Click the clear filters button
        const clearBtn = wrapper.find('button[aria-label="Clear filters"]')
        await clearBtn.trigger('click')
        await flushPromises()

        // Grouping should be reset
        expect(wrapper.findAll('.swimlane-header').length).toBe(0)
        expect(localStorage.getItem('lotar.boardGroupBy::ACME')).toBe('none')
    })
})
