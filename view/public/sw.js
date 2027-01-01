// The service worker of the LoTaR app (DEV-2515): it shows the server's notifications and opens what they are about.
// It answers no requests and caches nothing, so the pages always come from the server.

self.addEventListener('install', () => self.skipWaiting())
self.addEventListener('activate', (event) => event.waitUntil(self.clients.claim()))

self.addEventListener('push', (event) => {
    event.waitUntil(show(event.data ? event.data.json() : {}))
})

// The tag is new each time: Chromium on macOS replaces a notification of the same tag without showing it again. The
// older ones about the same page close here instead.
async function show({ title = 'LoTaR', body = '', url = '/', silent = false, keep = false }) {
    const older = (await self.registration.getNotifications()).filter((shown) => shown.data?.url === url)
    await self.registration.showNotification(title, {
        body,
        data: { url },
        tag: `${url}#${Date.now()}`,
        // What this device chose for this kind of event (DEV-2529).
        silent,
        requireInteraction: keep,
        icon: '/icons/icon-192.png',
        badge: '/icons/badge.png',
    })
    for (const shown of older) shown.close()
}

self.addEventListener('notificationclick', (event) => {
    event.notification.close()
    event.waitUntil(open(event.notification.data?.url ?? '/'))
})

// An open window goes there by itself (view/utils/notifications.ts), so nothing is loaded again.
async function open(url) {
    const windows = await self.clients.matchAll({ type: 'window' })
    const target = windows.find((client) => client.focused) ?? windows[0]
    if (!target) return self.clients.openWindow(url)
    const focused = await target.focus()
    focused.postMessage({ type: 'lotar:open', url })
}
