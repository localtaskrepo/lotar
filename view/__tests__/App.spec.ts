import { flushPromises, mount } from '@vue/test-utils'
import { describe, expect, it, vi } from 'vitest'
import { ref } from 'vue'
import { createMemoryHistory, createRouter } from 'vue-router'
import App from '../App.vue'
import logoLight from '../assets/branding/lotar-logo.svg'
import logoDark from '../assets/branding/lotar-logo-dark.svg'
import { useTaskPanelController } from '../composables/useTaskPanelController'
import { navTabs, useNavTabs } from '../composables/useNavTabs'
import Preferences from '../pages/Preferences.vue'
import { registerAgentsFeature } from './agentsFeature'

registerAgentsFeature()

vi.mock('../composables/useTaskStore', () => ({
    useTaskStore: () => ({
        connectSse: vi.fn(),
        disconnectSse: vi.fn(),
        onTaskError: vi.fn(() => vi.fn()),
        version: ref(0),
        _map: ref(new Map()),
        isHardDeleted: vi.fn(() => false),
    }),
}))

const { state: taskPanelState, openTaskPanel, closeTaskPanel } = useTaskPanelController()

function createTestRouter() {
    return createRouter({
        history: createMemoryHistory(),
        routes: [
            { path: '/', component: { template: '<div />' } },
            { path: '/insights', component: { template: '<div />' } },
            { path: '/dependencies', component: { template: '<h1>Dependencies route</h1>' } },
            { path: '/preferences', component: Preferences },
            { path: '/task/:id', component: { template: '<div />' } },
        ],
    })
}

async function mountApp(path: string, query?: Record<string, string | string[]>) {
    const router = createTestRouter()
    await router.push({ path, query })
    await router.isReady()
    const wrapper = mount(App, {
        global: {
            plugins: [router],
            stubs: {
                TaskPanelHost: true,
                ToastHost: true,
                ActivityDrawer: {
                    name: 'ActivityDrawer',
                    props: ['open'],
                    emits: ['close'],
                    template: "<div class='activity-drawer' :data-open=\"open ? 'true' : 'false'\" />",
                },
            },
        },
    })
    return wrapper
}

function findActivityButton(wrapper: ReturnType<typeof mount>) {
    const button = wrapper.findAll('button').find((b) => b.text() === 'Activity')
    expect(button, 'Activity button should be rendered').toBeTruthy()
    return button!
}

describe('App shell', () => {
    it('shares the navigation registry and toggles Dependencies without blocking its URL', async () => {
        const { hiddenTabs } = useNavTabs()
        const previous = new Set(hiddenTabs.value)
        hiddenTabs.value = new Set()
        const wrapper = await mountApp('/preferences')
        try {
            expect(wrapper.findAll('.nav__link').map((link) => link.attributes('href'))).toEqual([
                ...navTabs.value.map((tab) => tab.path),
                '/preferences',
            ])
            const link = wrapper.get('.nav__link[href="/dependencies"]')
            expect(link.text()).toBe('Dependencies')
            const label = wrapper.findAll('label').find((item) => item.text() === 'Dependencies')
            expect(label).toBeDefined()
            const checkbox = label!.get('input')
            expect((checkbox.element as HTMLInputElement).checked).toBe(true)
            await checkbox.setValue(false)
            expect(wrapper.find('.nav__link[href="/dependencies"]').exists()).toBe(false)
            expect(JSON.parse(localStorage.getItem('lotar.preferences.hiddenTabs')!)).toEqual(['/dependencies'])
            for (const text of ['Reset saved columns and sorting', 'Clear last used filter']) {
                await wrapper
                    .findAll('button')
                    .find((button) => button.text() === text)!
                    .trigger('click')
            }
            expect(wrapper.find('.nav__link[href="/dependencies"]').exists()).toBe(false)
            expect(JSON.parse(localStorage.getItem('lotar.preferences.hiddenTabs')!)).toEqual(['/dependencies'])
            await wrapper.vm.$router.push('/dependencies')
            await flushPromises()
            expect(wrapper.text()).toContain('Dependencies route')
            expect(wrapper.find('.nav__link[href="/dependencies"]').exists()).toBe(false)
            await wrapper.vm.$router.push('/preferences')
            await flushPromises()
            await wrapper
                .findAll('label')
                .find((item) => item.text() === 'Dependencies')!
                .get('input')
                .setValue(true)
            await wrapper.get('.nav__link[href="/dependencies"]').trigger('click')
            await flushPromises()
            expect(wrapper.get('.nav__link[href="/dependencies"]').classes()).toContain('active')
        } finally {
            wrapper.unmount()
            hiddenTabs.value = previous
        }
    })

    it('shows every page and Activity in the nav, with no More button', async () => {
        const wrapper = await mountApp('/insights')
        expect(wrapper.find('.nav__more').exists()).toBe(false)
        expect(wrapper.find('.nav__activity').exists()).toBe(true)
        const insights = wrapper.get('.nav__link[href="/insights"]')
        expect(insights.classes()).toContain('active')
        expect(insights.attributes('aria-current')).toBe('page')
        expect(wrapper.findAll('.nav__link.active')).toHaveLength(1)
        wrapper.unmount()
    })

    // DEV-1160: on phones Preferences and Activity show only their icons, as
    // before DEV-1059; the aria-label keeps their names for screen readers.
    it('gives Preferences and Activity an icon and an accessible name', async () => {
        const wrapper = await mountApp('/preferences')
        const preferences = wrapper.get('.nav__link[href="/preferences"]')
        expect(preferences.classes()).toEqual(expect.arrayContaining(['nav__item--icon', 'active']))
        expect(preferences.attributes('aria-label')).toBe('Preferences')
        expect(preferences.attributes('title')).toBe('Preferences')
        expect(preferences.attributes('aria-current')).toBe('page')
        expect(preferences.find('.nav__icon').exists()).toBe(true)
        const activity = wrapper.get('.nav__activity')
        expect(activity.classes()).toContain('nav__item--icon')
        expect(activity.attributes('aria-label')).toBe('Activity')
        expect(activity.attributes('title')).toBe('Activity')
        expect(activity.find('.nav__icon').exists()).toBe(true)
        // The other pages keep their text; their icon shows only in the collapsed sidebar.
        const insights = wrapper.get('.nav__link[href="/insights"]')
        expect(insights.classes()).not.toContain('nav__item--icon')
        expect(insights.attributes('aria-label')).toBeUndefined()
        expect(insights.find('.nav__icon').exists()).toBe(true)
        wrapper.unmount()
    })

    // DEV-1319: the sidebar folds into icons, named by tooltip and aria-label.
    // DEV-1399: the logo is the toggle; the sidebar has no other one.
    it('collapses the sidebar to icons and remembers it', async () => {
        localStorage.removeItem('lotar.preferences.layout.sidebarCollapsed')
        const wrapper = await mountApp('/insights')
        const toggle = wrapper.get('[data-testid="sidebar-toggle"]')
        expect(toggle.element.tagName).toBe('BUTTON')
        expect(toggle.classes()).toContain('brand')
        expect(toggle.attributes('aria-label')).toBe('Collapse sidebar')
        expect(wrapper.findAll('[aria-controls="main-nav"]')).toHaveLength(1)
        expect(toggle.attributes('aria-expanded')).toBe('true')
        expect(toggle.attributes('aria-controls')).toBe('main-nav')
        expect(wrapper.find('#main-nav').exists()).toBe(true)
        await toggle.trigger('click')
        expect(wrapper.get('.app-shell').classes()).toContain('app-shell--collapsed')
        expect(toggle.attributes('aria-expanded')).toBe('false')
        expect(toggle.attributes('aria-label')).toBe('Expand sidebar')
        const insights = wrapper.get('.nav__link[href="/insights"]')
        expect(insights.attributes('aria-label')).toBe('Insights')
        expect(insights.attributes('title')).toBe('Insights')
        expect(localStorage.getItem('lotar.preferences.layout.sidebarCollapsed')).toBe('true')
        // Folding the sidebar stays on the page.
        expect(wrapper.vm.$router.currentRoute.value.path).toBe('/insights')
        wrapper.unmount()

        const reloaded = await mountApp('/insights')
        expect(reloaded.get('.app-shell').classes()).toContain('app-shell--collapsed')
        await reloaded.get('[data-testid="sidebar-toggle"]').trigger('click')
        expect(reloaded.get('.app-shell').classes()).not.toContain('app-shell--collapsed')
        expect(localStorage.getItem('lotar.preferences.layout.sidebarCollapsed')).toBe('false')
        reloaded.unmount()
    })

    it('switches to the top bar from Preferences, which wins over a collapsed sidebar', async () => {
        localStorage.setItem('lotar.preferences.layout.sidebarCollapsed', 'true')
        localStorage.removeItem('lotar.preferences.layout.navigation')
        const wrapper = await mountApp('/preferences')
        expect(wrapper.get('.app-shell').classes()).toContain('app-shell--collapsed')
        await wrapper.get('[data-testid="preferences-nav-layout"]').setValue('topbar')
        await flushPromises()
        const shell = wrapper.get('.app-shell')
        expect(shell.classes()).toContain('app-shell--topbar')
        expect(shell.classes()).not.toContain('app-shell--collapsed')
        expect(wrapper.find('[data-testid="sidebar-toggle"]').exists()).toBe(false)
        // Without a sidebar the logo links home.
        const brand = wrapper.get('.brand')
        expect(brand.element.tagName).toBe('A')
        expect(brand.attributes('href')).toBe('/')
        expect(brand.attributes('aria-expanded')).toBeUndefined()
        expect(localStorage.getItem('lotar.preferences.layout.navigation')).toBe('topbar')
        await wrapper.get('[data-testid="preferences-nav-layout"]').setValue('sidebar')
        await flushPromises()
        expect(wrapper.get('.app-shell').classes()).not.toContain('app-shell--topbar')
        wrapper.unmount()
        localStorage.removeItem('lotar.preferences.layout.sidebarCollapsed')
        localStorage.removeItem('lotar.preferences.layout.navigation')
    })

    it('ends the page with the app version for phones, which hide the sidebar', async () => {
        const wrapper = await mountApp('/insights')
        const pageVersion = wrapper.get('main .page-version')
        expect(pageVersion.text()).toMatch(/^LoTaR v/)
        expect(pageVersion.text()).toBe(wrapper.get('.nav__version').text())
        wrapper.unmount()
    })

    it('keeps Tasks active on task detail URLs', async () => {
        const wrapper = await mountApp('/task/DEV-7')
        expect(wrapper.get('.nav__link[href="/"]').classes()).toContain('active')
        wrapper.unmount()
    })

    it('renders supplied light and dark branding in one accessible sidebar toggle', async () => {
        const wrapper = await mountApp('/insights')
        const brand = wrapper.get('.brand')
        expect(brand.attributes('aria-label')).toBe('Collapse sidebar')
        expect(brand.findAll('img')).toHaveLength(2)
        expect(brand.find('.brand__logo--light').attributes('src')).toBe(logoLight)
        expect(brand.find('.brand__logo--dark').attributes('src')).toBe(logoDark)
        for (const image of brand.findAll('img')) expect(image.attributes('alt')).toBe('')
        expect(wrapper.find('[data-testid="global-new-task"]').exists()).toBe(true)
        wrapper.unmount()
    })

    it('returns to Tasks through the branded home link in the top bar', async () => {
        localStorage.setItem('lotar.preferences.layout.navigation', 'topbar')
        const router = createTestRouter()
        await router.push('/insights')
        await router.isReady()
        const wrapper = mount(App, {
            global: { plugins: [router], stubs: { TaskPanelHost: true, ToastHost: true, ActivityDrawer: true } },
        })
        const brand = wrapper.get('a.brand')
        expect(brand.attributes('aria-label')).toBe('LoTaR home')
        await brand.trigger('click')
        await router.isReady()
        await flushPromises()
        expect(router.currentRoute.value.path).toBe('/')
        wrapper.unmount()
        localStorage.removeItem('lotar.preferences.layout.navigation')
    })

    it('renders nav links', async () => {
        const wrapper = await mountApp('/')
        expect(wrapper.text()).toContain('Tasks')
        expect(wrapper.text()).toContain('Insights')
        wrapper.unmount()
    })

    it('renders the global new task button on non-Task routes', async () => {
        closeTaskPanel()
        const wrapper = await mountApp('/insights')
        const button = wrapper.find('[data-testid="global-new-task"]')
        expect(button.exists()).toBe(true)
        // Native button semantics keep Enter/Space activation working; jsdom cannot
        // synthesize the keydown-to-click step, so assert the element contract.
        expect(button.element.tagName).toBe('BUTTON')
        expect(button.attributes('type')).toBe('button')
        expect(button.attributes('aria-label')).toBe('New task')
        expect(button.attributes('title')).toBe('New task')
        expect(button.text()).toContain('Task')
        wrapper.unmount()
    })

    it('opens the new task panel with the explicit project query', async () => {
        closeTaskPanel()
        const wrapper = await mountApp('/', { project: 'DEV' })
        await wrapper.find('[data-testid="global-new-task"]').trigger('click')
        await wrapper.vm.$nextTick()
        expect(taskPanelState.open).toBe(true)
        expect(taskPanelState.taskId).toBe('new')
        expect(taskPanelState.initialProject).toBe('DEV')
        wrapper.unmount()
        closeTaskPanel()
    })

    it('uses the first value when the project query is repeated', async () => {
        closeTaskPanel()
        const wrapper = await mountApp('/', { project: ['ABC', 'XYZ'] })
        await wrapper.find('[data-testid="global-new-task"]').trigger('click')
        expect(taskPanelState.initialProject).toBe('ABC')
        wrapper.unmount()
        closeTaskPanel()
    })

    it('uses null project context when none is known instead of a first project', async () => {
        closeTaskPanel()
        const wrapper = await mountApp('/insights')
        await wrapper.find('[data-testid="global-new-task"]').trigger('click')
        expect(taskPanelState.open).toBe(true)
        expect(taskPanelState.taskId).toBe('new')
        expect(taskPanelState.initialProject).toBeNull()
        wrapper.unmount()
        closeTaskPanel()
    })

    it('derives project context from the task detail route id', async () => {
        closeTaskPanel()
        const wrapper = await mountApp('/task/DEV-7')
        await wrapper.find('[data-testid="global-new-task"]').trigger('click')
        expect(taskPanelState.initialProject).toBe('DEV')
        wrapper.unmount()
        closeTaskPanel()

        const precedence = await mountApp('/task/OPS-3', { project: 'QA' })
        await precedence.find('[data-testid="global-new-task"]').trigger('click')
        expect(taskPanelState.initialProject).toBe('QA')
        precedence.unmount()
        closeTaskPanel()
    })

    it('does not reset an already open task panel', async () => {
        closeTaskPanel()
        openTaskPanel({ taskId: 'PRJ-7' })
        const wrapper = await mountApp('/')
        const button = wrapper.find('[data-testid="global-new-task"]')
        expect(button.attributes('disabled')).toBeDefined()
        await button.trigger('click')
        await wrapper.vm.$nextTick()
        expect(taskPanelState.open).toBe(true)
        expect(taskPanelState.taskId).toBe('PRJ-7')
        wrapper.unmount()
        closeTaskPanel()
    })

    it('closes Activity when the global new task panel opens', async () => {
        closeTaskPanel()
        const wrapper = await mountApp('/')
        await findActivityButton(wrapper).trigger('click')
        await wrapper.vm.$nextTick()
        expect(wrapper.find('.activity-drawer').attributes('data-open')).toBe('true')

        await wrapper.find('[data-testid="global-new-task"]').trigger('click')
        await wrapper.vm.$nextTick()
        expect(taskPanelState.open).toBe(true)
        expect(taskPanelState.taskId).toBe('new')
        expect(wrapper.find('.activity-drawer').attributes('data-open')).toBe('false')
        wrapper.unmount()
        closeTaskPanel()
    })

    it('prevents TaskPanel and ActivityDrawer overlap', async () => {
        closeTaskPanel()
        const wrapper = await mountApp('/')

        // Open task panel, then open Activity: panel should close.
        openTaskPanel({ taskId: 'PRJ-1' })
        await wrapper.vm.$nextTick()
        expect(taskPanelState.open).toBe(true)

        await findActivityButton(wrapper).trigger('click')
        await wrapper.vm.$nextTick()
        expect(taskPanelState.open).toBe(false)
        expect(wrapper.find('.activity-drawer').attributes('data-open')).toBe('true')

        // If Activity is open, opening the task panel should close Activity.
        openTaskPanel({ taskId: 'PRJ-2' })
        await wrapper.vm.$nextTick()
        expect(taskPanelState.open).toBe(true)
        expect(wrapper.find('.activity-drawer').attributes('data-open')).toBe('false')

        wrapper.unmount()
        closeTaskPanel()
    })
})
