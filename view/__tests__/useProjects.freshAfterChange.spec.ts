import { afterEach, describe, expect, it, vi } from 'vitest'
import { effectScope } from 'vue'
import { api } from '../api/client'
import { createUseProjects, forgetRecentProjects, notifyProjectsChanged } from '../composables/useProjects'

function listBody(prefixes: string[]) {
    return JSON.stringify({
        data: {
            total: prefixes.length,
            limit: 500,
            offset: 0,
            projects: prefixes.map((prefix) => ({ name: prefix, prefix })),
        },
    })
}

afterEach(() => {
    vi.restoreAllMocks()
    forgetRecentProjects()
})

describe('project list after a change (DEV-1359 review)', () => {
    it('asks again when the projects change while an older list request is still open', async () => {
        let answerOld: (body: string) => void = () => {}
        const fetchSpy = vi
            .spyOn(globalThis, 'fetch')
            .mockImplementationOnce(
                () =>
                    new Promise<Response>((resolve) => {
                        answerOld = (body) => resolve(new Response(body))
                    }),
            )
            .mockImplementation(() => Promise.resolve(new Response(listBody(['APP', 'NEW']))))

        const scope = effectScope()
        const selector = scope.run(() => createUseProjects(api))!
        const loading = selector.refresh()
        await Promise.resolve()
        expect(fetchSpy).toHaveBeenCalledTimes(1)

        // The project is created while the first list request is still open.
        const changed = notifyProjectsChanged()
        answerOld(listBody(['APP']))
        await Promise.all([loading, changed])

        expect(fetchSpy).toHaveBeenCalledTimes(2)
        expect(selector.projects.value.map((project) => project.prefix)).toEqual(['APP', 'NEW'])

        const later = scope.run(() => createUseProjects(api))!
        await later.refresh()
        expect(later.projects.value.map((project) => project.prefix)).toEqual(['APP', 'NEW'])
        scope.stop()
    })

    it('does not keep a list asked for before a change for the next consumer', async () => {
        let answerOld: (body: string) => void = () => {}
        const fetchSpy = vi
            .spyOn(globalThis, 'fetch')
            .mockImplementationOnce(
                () =>
                    new Promise<Response>((resolve) => {
                        answerOld = (body) => resolve(new Response(body))
                    }),
            )
            .mockImplementation(() => Promise.resolve(new Response(listBody(['APP', 'NEW']))))

        const scope = effectScope()
        const first = scope.run(() => createUseProjects(api))!
        const loading = first.refresh()
        await Promise.resolve()
        forgetRecentProjects()
        answerOld(listBody(['APP']))
        await loading

        const next = scope.run(() => createUseProjects(api))!
        await next.refresh()
        expect(fetchSpy).toHaveBeenCalledTimes(2)
        expect(next.projects.value.map((project) => project.prefix)).toEqual(['APP', 'NEW'])
        scope.stop()
    })
})
