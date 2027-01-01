import { flushPromises, mount } from '@vue/test-utils'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { toasts } from '../components/toast'
import NotificationsCard from '../components/NotificationsCard.vue'

const api = vi.hoisted(() => ({
    waitingForYou: vi.fn(),
    pushKey: vi.fn(),
    pushDevice: vi.fn(),
    pushSubscribe: vi.fn(),
    pushUnsubscribe: vi.fn(),
    pushTest: vi.fn(),
    pushOptions: vi.fn(),
}))
vi.mock('../api/client', () => ({ api }))

const ENDPOINT = 'https://push.example.com/device'
const KEYS = { p256dh: 'browser-key', auth: 'browser-secret' }

/** A browser with Web Push, whose push service the test plays. */
function stubBrowser({ permission = 'default', answer = 'granted', subscribed = false } = {}) {
    let current: object | null = null
    const subscription = {
        endpoint: ENDPOINT,
        toJSON: () => ({ endpoint: ENDPOINT, keys: KEYS }),
        unsubscribe: vi.fn(async () => {
            current = null
            return true
        }),
    }
    if (subscribed) current = subscription
    const pushManager = {
        getSubscription: async () => current,
        subscribe: vi.fn(async () => (current = subscription)),
    }
    const registration = { pushManager }
    const notification = {
        permission,
        requestPermission: vi.fn(async () => (notification.permission = answer)),
    }
    vi.stubGlobal('isSecureContext', true)
    vi.stubGlobal('PushManager', vi.fn())
    vi.stubGlobal('Notification', notification)
    vi.stubGlobal('navigator', {
        userAgent: 'Test browser',
        maxTouchPoints: 0,
        serviceWorker: {
            getRegistration: async () => registration,
            register: vi.fn(async () => registration),
            ready: Promise.resolve(registration),
        },
    })
    return { pushManager, subscription, notification }
}

async function mountCard() {
    const wrapper = mount(NotificationsCard)
    await flushPromises()
    const button = (name: string) => wrapper.findAll('button').find((entry) => entry.text() === name)
    return {
        wrapper,
        button,
        async click(name: string) {
            await button(name)!.trigger('click')
            await flushPromises()
        },
    }
}

describe('NotificationsCard (DEV-2515)', () => {
    beforeEach(() => {
        toasts.value = []
        for (const mock of Object.values(api)) mock.mockReset().mockResolvedValue({})
        api.waitingForYou.mockResolvedValue({ count: 0, statuses: ['NeedsAnswer'] })
        api.pushKey.mockResolvedValue({ public_key: 'server-key' })
        api.pushDevice.mockResolvedValue({ subscribed: true })
    })

    afterEach(() => {
        toasts.value = []
        vi.unstubAllGlobals()
    })

    it('turns them on with the key of the server and tells it the address of the browser', async () => {
        const { pushManager } = stubBrowser()
        const card = await mountCard()
        expect(card.button('Turn off')).toBeUndefined()

        await card.click('Turn on notifications')

        expect(pushManager.subscribe).toHaveBeenCalledWith({
            userVisibleOnly: true,
            applicationServerKey: 'server-key',
        })
        expect(api.pushSubscribe).toHaveBeenCalledWith({ endpoint: ENDPOINT, keys: KEYS })
        expect(card.wrapper.text()).toContain('On for this device')
    })

    it('sends a test, and turns off here and on the server', async () => {
        const { subscription } = stubBrowser({ permission: 'granted', subscribed: true })
        const card = await mountCard()

        await card.click('Send a test')
        expect(api.pushTest).toHaveBeenCalledWith({ endpoint: ENDPOINT })
        expect(toasts.value.map((toast) => toast.message)).toEqual(['Test notification sent'])

        await card.click('Turn off')
        expect(api.pushUnsubscribe).toHaveBeenCalledWith({ endpoint: ENDPOINT })
        expect(subscription.unsubscribe).toHaveBeenCalled()
        expect(card.button('Turn on notifications')).toBeDefined()
    })

    it('is off when the server no longer knows the browser, also when a test finds that out', async () => {
        stubBrowser({ permission: 'granted', subscribed: true })
        const card = await mountCard()
        api.pushTest.mockRejectedValue(new Error('The push service no longer knows this device'))
        api.pushDevice.mockResolvedValue({ subscribed: false })

        await card.click('Send a test')

        expect(card.wrapper.get('[role="alert"]').text()).toContain('no longer knows this device')
        expect(card.button('Turn on notifications')).toBeDefined()
    })

    it('says that they are blocked after a refusal', async () => {
        stubBrowser({ answer: 'denied' })
        const card = await mountCard()

        await card.click('Turn on notifications')

        expect(card.wrapper.text()).toContain('Notifications are blocked for this site.')
        expect(card.wrapper.findAll('button')).toEqual([])
        expect(api.pushSubscribe).not.toHaveBeenCalled()
    })

    it.each([
        ['an iPhone tab', { userAgent: 'iPhone', maxTouchPoints: 5 }, true, 'Add LoTaR to the Home Screen first.'],
        ['an iPad tab', { userAgent: 'Macintosh', maxTouchPoints: 5 }, true, 'Add LoTaR to the Home Screen first.'],
        ['a Mac without push', { userAgent: 'Macintosh', maxTouchPoints: 0 }, true, 'This browser has no'],
        ['plain http', { userAgent: 'Macintosh', maxTouchPoints: 0 }, false, 'need a secure address'],
    ])('says what is missing on %s', async (_, navigator, secure, text) => {
        vi.stubGlobal('navigator', navigator)
        vi.stubGlobal('isSecureContext', secure)
        const card = await mountCard()
        expect(card.wrapper.text()).toContain(text)
        expect(card.wrapper.findAll('button')).toEqual([])
    })

    it('says that nothing is sent while no status waits', async () => {
        stubBrowser()
        api.waitingForYou.mockResolvedValue({ count: 0, statuses: [] })
        const card = await mountCard()
        expect(card.wrapper.text()).toContain('issue.waiting_states')
    })

    it('shows a failed read and tries again', async () => {
        stubBrowser()
        api.waitingForYou.mockRejectedValueOnce(new Error('No connection'))
        const card = await mountCard()
        expect(card.wrapper.get('[role="alert"]').text()).toContain('No connection')
        expect(card.button('Turn on notifications')).toBeUndefined()

        await card.click('Try again')

        expect(card.wrapper.find('[role="alert"]').exists()).toBe(false)
        expect(card.button('Turn on notifications')).toBeDefined()
    })

    const CHOICES = {
        waiting: 'sound',
        followed: 'silent',
        assigned: 'off',
        job_failed: 'off',
        queue_stalled: 'off',
        failure: 'off',
        automation: 'sound',
        keep_on_screen: false,
    }

    it('shows what this device is told about and saves each change (DEV-2529)', async () => {
        const { notification } = stubBrowser({ permission: 'granted', subscribed: true })
        Object.assign(notification, { prototype: { requireInteraction: false } })
        api.pushDevice.mockResolvedValue({ subscribed: true, options: CHOICES })
        const card = await mountCard()
        const select = (kind: string) => card.wrapper.get(`[data-testid="notifications-${kind}"]`)
        expect((select('waiting').element as HTMLSelectElement).value).toBe('sound')

        await select('assigned').setValue('silent')
        await flushPromises()
        expect(api.pushOptions).toHaveBeenLastCalledWith({
            endpoint: ENDPOINT,
            options: { ...CHOICES, assigned: 'silent' },
        })

        // A choice that couldn't be saved is shown as it was.
        api.pushOptions.mockRejectedValue(new Error('No connection'))
        await select('waiting').setValue('off')
        await flushPromises()
        expect((select('waiting').element as HTMLSelectElement).value).toBe('sound')
        expect(card.wrapper.get('[role="alert"]').text()).toContain('No connection')
    })

    it('offers no choices while off, and no keeping where the browser cannot', async () => {
        stubBrowser()
        api.pushDevice.mockResolvedValue({ subscribed: true, options: CHOICES })
        const card = await mountCard()
        expect(card.wrapper.find('select').exists()).toBe(false)

        await card.click('Turn on notifications')

        expect(card.wrapper.findAll('select')).toHaveLength(7)
        expect(card.wrapper.find('input[type="checkbox"]').exists()).toBe(false)
    })
})
