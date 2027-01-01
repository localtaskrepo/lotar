import { createApp } from 'vue'
import { createRouter, createWebHistory } from 'vue-router'
import App from './App.vue'
import { scrollBehavior } from './utils/routerScroll'
// DEV-274: only the default route ships in the entry chunk; every other page
// (and what only it uses, such as chart.js) loads on first visit.
import { NOT_FOUND_ROUTE, startFeatures } from './features/boot'
import TasksList from './pages/TasksList.vue'
import './styles.css'
import './themes.css'
import { installStaleChunkReload } from './utils/chunkLoad'
import { followNotifications } from './utils/notifications'
import { getStartupRedirectPath, storeLastVisitedStartupRoute } from './utils/preferences'
import { initializeThemeFromStorage } from './utils/theme'

if (typeof window !== 'undefined') {
    initializeThemeFromStorage()
    installStaleChunkReload()
}

const router = createRouter({
    history: createWebHistory(),
    // oxlint-disable-next-line typescript/no-deprecated -- vue-router 5 replaces it with the experimental useScrollRestoration(); keep the stable option until that API is stable.
    scrollBehavior,
    routes: [
        { path: '/', component: TasksList },
        { path: '/sprints', component: () => import('./pages/SprintsList.vue') },
        { path: '/releases', component: () => import('./pages/ReleasesList.vue') },
        { path: '/boards', component: () => import('./pages/Board.vue') },
        { path: '/calendar', component: () => import('./pages/Calendar.vue') },
        { path: '/insights', component: () => import('./pages/ProjectInsights.vue') },
        { path: '/dependencies', component: () => import('./pages/Dependencies.vue') },
        { path: '/automations', component: () => import('./pages/AutomationView.vue') },
        { path: '/sync', component: () => import('./pages/SyncHub.vue') },
        { path: '/scan', component: () => import('./pages/ScanView.vue') },
        { path: '/task/:id', component: () => import('./pages/TaskDetails.vue') },
        { path: '/config', component: () => import('./pages/ConfigView.vue') },
        { path: '/preferences', component: () => import('./pages/Preferences.vue') },
        {
            path: '/sprints/backlog',
            redirect: (to) => ({ path: '/sprints', hash: '#backlog', query: to.query }),
        },
        { path: '/:pathMatch(.*)*', name: NOT_FOUND_ROUTE, component: () => import('./pages/NotFound.vue') },
    ],
})

let startupRouteHandled = false
router.beforeEach((to, from, next) => {
    if (!startupRouteHandled) {
        startupRouteHandled = true
        // Only a plain `/` goes to the startup destination: a query names what to
        // open on Tasks (a task, a search, filters, a project; DEV-2018).
        if (to.path === '/' && Object.keys(to.query).length === 0) {
            const redirect = getStartupRedirectPath(to.path)
            if (redirect) {
                next(redirect)
                return
            }
        }
    }
    next()
})

router.afterEach((to) => {
    storeLastVisitedStartupRoute(to.path)
})

followNotifications(router)
void startFeatures(router).then(() => createApp(App).use(router).mount('#app'))
