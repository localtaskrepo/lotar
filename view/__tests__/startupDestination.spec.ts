import { beforeEach, describe, expect, it } from 'vitest'
import { navTabs } from '../composables/useNavTabs'
import { resetFeatures } from '../features/registry'
import {
    getStartupRedirectPath,
    STARTUP_DESTINATION_OPTIONS,
    storeLastVisitedStartupRoute,
    storeStartupDestination,
} from '../utils/preferences'
import { registerAgentsFeature } from './agentsFeature'

/** Where opening `/` lands. */
const startPage = () => getStartupRedirectPath('/') ?? '/'

describe('startup destination', () => {
    beforeEach(() => {
        localStorage.clear()
        resetFeatures()
        storeStartupDestination('remember')
    })

    it('remembers every main navigation page, also one a feature adds', () => {
        registerAgentsFeature()
        const paths = navTabs.value.map((tab) => tab.path)
        expect(paths).toEqual(expect.arrayContaining(['/', '/releases', '/agents']))
        for (const path of paths) {
            storeLastVisitedStartupRoute(path)
            expect(startPage(), path).toBe(path)
        }
    })

    it.each(['/task/DEV-1', '/preferences', '/unknown', '/agents'])(
        'keeps the last page after a visit to %s',
        (path) => {
            storeLastVisitedStartupRoute('/releases')
            storeLastVisitedStartupRoute(path)
            expect(startPage()).toBe('/releases')
        },
    )

    it('opens Tasks when the remembered page is gone', () => {
        registerAgentsFeature()
        storeLastVisitedStartupRoute('/agents')
        expect(startPage()).toBe('/agents')
        resetFeatures()
        expect(startPage()).toBe('/')
    })

    it('keeps the fixed choices', () => {
        const pages = STARTUP_DESTINATION_OPTIONS.filter(({ value }) => value !== 'remember').map(({ value }) => {
            storeStartupDestination(value)
            return startPage()
        })
        expect(pages).toEqual(['/', '/sprints', '/boards', '/calendar', '/insights', '/config'])
    })
})
