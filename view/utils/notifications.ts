import type { Router } from 'vue-router'
import { api } from '../api/client'
import type { PushOptions } from '../api/types'

/**
 * Notifications of this browser (DEV-2515), over Web Push: the server sends them, the service worker
 * (view/public/sw.js) shows them. It is registered only once they are turned on.
 *
 * - `insecure`: the page came over plain http, where browsers offer none.
 * - `install`: an iPhone or iPad, which offers them only to an app on the Home Screen.
 * - `blocked`: the person or the browser refused them for this site.
 */
export type NotificationsState = 'insecure' | 'install' | 'unsupported' | 'blocked' | 'off' | 'on'

/** Where notifications can't be turned on, why; null where they can. */
function hindrance(): NotificationsState | null {
    if (!window.isSecureContext) return 'insecure'
    if (!('serviceWorker' in navigator) || !('PushManager' in window) || !('Notification' in window)) {
        // An iPad calls itself a Mac, but no Mac has a touch screen.
        const appleTouch = /iPhone|iPad/.test(navigator.userAgent) || navigator.maxTouchPoints > 1
        return appleTouch && /iPhone|iPad|Macintosh/.test(navigator.userAgent) ? 'install' : 'unsupported'
    }
    return Notification.permission === 'denied' ? 'blocked' : null
}

async function subscription(): Promise<PushSubscription | null> {
    const registration = await navigator.serviceWorker.getRegistration('/')
    return (await registration?.pushManager.getSubscription()) ?? null
}

export async function readNotificationsState(): Promise<NotificationsState> {
    const hindered = hindrance()
    if (hindered) return hindered
    const current = await subscription()
    if (!current) return 'off'
    return (await api.pushDevice(current.endpoint)).subscribed ? 'on' : 'off'
}

/** Call it from a click: browsers ask for the permission only then. */
export async function turnOnNotifications(): Promise<NotificationsState> {
    if ((await Notification.requestPermission()) !== 'granted') return hindrance() ?? 'off'
    const { public_key } = await api.pushKey()
    await navigator.serviceWorker.register('/sw.js')
    const { pushManager } = await navigator.serviceWorker.ready
    // One left from before may belong to a key the server no longer has.
    await (await pushManager.getSubscription())?.unsubscribe()
    const { endpoint, keys } = (
        await pushManager.subscribe({ userVisibleOnly: true, applicationServerKey: public_key })
    ).toJSON()
    if (!endpoint || !keys?.p256dh || !keys.auth) throw new Error('The browser gave no address to notify')
    await api.pushSubscribe({ endpoint, keys: { p256dh: keys.p256dh, auth: keys.auth } })
    return 'on'
}

export async function turnOffNotifications(): Promise<NotificationsState> {
    const current = await subscription()
    if (current) {
        await api.pushUnsubscribe({ endpoint: current.endpoint })
        await current.unsubscribe()
    }
    return 'off'
}

/** What this browser is told about (DEV-2529); null while notifications are off. */
export async function readNotificationOptions(): Promise<PushOptions | null> {
    const current = await subscription()
    if (!current) return null
    const device = await api.pushDevice(current.endpoint)
    return device.subscribed ? device.options : null
}

export async function saveNotificationOptions(options: PushOptions): Promise<void> {
    const current = await subscription()
    if (!current) throw new Error('Notifications are off in this browser')
    await api.pushOptions({ endpoint: current.endpoint, options })
}

export async function sendTestNotification(): Promise<void> {
    const current = await subscription()
    if (!current) throw new Error('Notifications are off in this browser')
    await api.pushTest({ endpoint: current.endpoint })
}

/** A tapped notification opens its page in the window that is already open: the service worker sends it here. */
export function followNotifications(router: Router) {
    if (!('serviceWorker' in navigator)) return
    navigator.serviceWorker.addEventListener('message', (event: MessageEvent<unknown>) => {
        const message = event.data
        if (!message || typeof message !== 'object' || !('type' in message) || !('url' in message)) return
        if (message.type === 'lotar:open' && typeof message.url === 'string') void router.push(message.url)
    })
}
