import { computed, hasInjectionContext, inject, provide, type ComputedRef, type InjectionKey } from 'vue'
import { routerKey, type Router } from 'vue-router'
import { formatFileLocation, parseFileLocation, type FileLocation } from '../utils/fileReferences'

const FILE_PROJECT_KEY: InjectionKey<ComputedRef<string | undefined>> = Symbol('fileProject')

/**
 * The project whose repository the file names in this subtree refer to: a
 * hub serves several repositories, and a ticket's files are in its own
 * (DEV-1019).
 */
export function provideFileProject(project: () => string | null | undefined) {
    provide(
        FILE_PROJECT_KEY,
        computed(() => project() || undefined),
    )
}

/** The project `provideFileProject` set above this component, if any. */
export function useFileProject(): ComputedRef<string | undefined> | null {
    return hasInjectionContext() ? inject(FILE_PROJECT_KEY, null) : null
}

/**
 * The repository file open in the file viewer, kept in the `file` query
 * parameter (`?file=docs/help/serve.md:12-20`) so a reload or a shared link
 * shows it again and Back closes it. `fileProject` names the project whose
 * repository holds it, when that is not the server's own.
 */
export function useFileViewer() {
    const router = hasInjectionContext() ? inject(routerKey, null) : null

    const location = computed<FileLocation | null>(() => {
        const { file: value, fileProject: project } = router?.currentRoute.value.query ?? {}
        if (typeof value !== 'string' || !value.trim()) return null
        const parsed = parseFileLocation(value)
        return typeof project === 'string' && project.trim() ? { ...parsed, project: project.trim() } : parsed
    })

    function fileQuery(next: FileLocation): Record<string, string> {
        const query: Record<string, string> = { file: formatFileLocation(next) }
        if (next.project) query.fileProject = next.project
        return query
    }

    function target(active: Router, next: FileLocation | null) {
        const route = active.currentRoute.value
        const { file: _, fileProject: __, ...query } = route.query
        return {
            path: route.path,
            query: next ? { ...query, ...fileQuery(next) } : query,
            hash: route.hash,
        }
    }

    function fileHref(next: FileLocation): string {
        if (!router) return `?${new URLSearchParams(fileQuery(next)).toString()}`
        return router.resolve(target(router, next)).href
    }

    /** Open a file; `replace` changes the open one without a new history entry. */
    async function openFile(next: FileLocation, options: { replace?: boolean } = {}) {
        if (!router) return
        if (options.replace) await router.replace(target(router, next))
        else await router.push(target(router, next))
    }

    async function closeFile() {
        if (router && location.value) await router.replace(target(router, null))
    }

    return { location, fileHref, openFile, closeFile }
}
