/** The shared worker that holds the event streams of all tabs of one browser (DEV-2024). */
import { createEventStreamHub } from './eventStreamHub'

const connect = createEventStreamHub()
addEventListener('connect', (event) => {
    for (const port of (event as MessageEvent).ports) connect(port)
})
