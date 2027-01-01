import { mount, type VueWrapper } from '@vue/test-utils'
import { afterEach, describe, expect, it, vi } from 'vitest'

// DEV-2555: where the GitHub and Jira references of a ticket link to, from the
// project's remotes and the auth profile the sync uses for each.

vi.mock('../api/client', () => ({ api: {} }))
vi.mock('../components/toast', () => ({ showToast: vi.fn(), dismissToast: vi.fn() }))

import type { ConfigInspectResult, SyncAuthProfile, SyncRemoteConfig } from '../api/types'
import TaskPanelReferencesTab from '../components/task-panel/TaskPanelReferencesTab.vue'

type Remotes = Record<string, SyncRemoteConfig>
type Profiles = Record<string, SyncAuthProfile>

let wrapper: VueWrapper | undefined

afterEach(() => wrapper?.unmount())

function linkOf(
    reference: { github?: string; jira?: string },
    remotes: Remotes,
    profiles: Profiles,
): string | undefined {
    const nothing = () => {}
    wrapper = mount(TaskPanelReferencesTab, {
        props: {
            mode: 'edit',
            task: { id: 'A-1', references: [reference] },
            projectConfig: { effective: { remotes }, auth_profiles: profiles } as unknown as ConfigInspectResult,
            hoveredReferenceCode: null,
            hoveredReferenceStyle: {},
            hoveredReferenceLoading: false,
            hoveredReferenceError: null,
            hoveredReferenceSnippet: null,
            hoveredReferenceCanExpand: false,
            hoveredReferenceCanExpandBefore: false,
            hoveredReferenceCanExpandAfter: false,
            onReferenceEnter: nothing,
            onReferenceLeave: nothing,
            onReferencePreviewEnter: nothing,
            onReferencePreviewLeave: nothing,
            expandReferenceSnippet: nothing,
            isReferenceLineHighlighted: () => false,
            setReferencePreviewElement: nothing,
            referenceResponse: () => nothing,
        },
    })
    const entry = wrapper.find('.task-panel__reference-text')
    expect(entry.text()).toBe(reference.github ?? reference.jira)
    return entry.attributes('href')
}

const github = (repo: string, auth_profile?: string): SyncRemoteConfig => ({ provider: 'github', repo, auth_profile })
const jira = (project: string, auth_profile?: string): SyncRemoteConfig => ({ provider: 'jira', project, auth_profile })

describe('GitHub reference links', () => {
    const linkWith = (api_url?: string) =>
        linkOf({ github: 'acme/app#7' }, { gh: github('Acme/App', 'work') }, { work: { api_url } })

    it.each([
        ['https://git.example.com/api/v3', 'https://git.example.com/acme/app/issues/7'],
        ['https://git.example.com/api/v3/', 'https://git.example.com/acme/app/issues/7'],
        ['http://git.example.com:8080/api/v3', 'http://git.example.com:8080/acme/app/issues/7'],
        ['https://api.octocorp.ghe.com', 'https://octocorp.ghe.com/acme/app/issues/7'],
        ['https://api.github.com', 'https://github.com/acme/app/issues/7'],
        ['https://api.github.com/', 'https://github.com/acme/app/issues/7'],
        [undefined, 'https://github.com/acme/app/issues/7'],
    ])('api_url %s links to %s', (apiUrl, link) => {
        expect(linkWith(apiUrl)).toBe(link)
    })

    it.each([
        'git.example.com/api/v3',
        'https://proxy.example.com/github',
        'https://git.example.com',
        'ftp://x/api/v3',
        '',
    ])('api_url "%s" gives no web address, so no link', (apiUrl) => {
        expect(linkWith(apiUrl)).toBeUndefined()
    })

    it('uses the profile of the remote with the reference’s repository', () => {
        const remotes = { a: github('acme/open', 'public'), b: github('acme/app', 'work') }
        const profiles = { public: {}, work: { api_url: 'https://git.example.com/api/v3' } }
        expect(linkOf({ github: 'acme/app#7' }, remotes, profiles)).toBe('https://git.example.com/acme/app/issues/7')
        wrapper?.unmount()
        expect(linkOf({ github: 'acme/open#7' }, remotes, profiles)).toBe('https://github.com/acme/open/issues/7')
    })

    it('never takes the profile of another remote or one the remote does not name', () => {
        const profiles = { work: { api_url: 'https://git.example.com/api/v3' } }
        expect(linkOf({ github: '#7' }, { gh: github('acme/app') }, profiles)).toBe(
            'https://github.com/acme/app/issues/7',
        )
    })

    it('links a repository without a remote where all GitHub remotes sync, and nowhere when they differ', () => {
        const work = { api_url: 'https://git.example.com/api/v3' }
        const two = { a: github('acme/a', 'one'), b: github('acme/b', 'two') }
        const reference = { github: 'acme/other#7' }
        expect(linkOf(reference, two, { one: work, two: work })).toBe('https://git.example.com/acme/other/issues/7')
        wrapper?.unmount()
        expect(linkOf(reference, two, { one: work, two: {} })).toBeUndefined()
        wrapper?.unmount()
        expect(linkOf(reference, {}, { one: work })).toBe('https://github.com/acme/other/issues/7')
    })

    it('has no link when the profile is for Jira', () => {
        const profiles = { work: { provider: 'jira' as const, api_url: 'https://jira.example.com' } }
        expect(linkOf({ github: 'acme/app#7' }, { gh: github('acme/app', 'work') }, profiles)).toBeUndefined()
    })
})

describe('Jira reference links', () => {
    const remotes = { jira: jira('ENG', 'work') }

    it.each<[string, SyncAuthProfile]>([
        ['base_url', { base_url: 'https://acme.atlassian.net/' }],
        ['base_url before api_url', { base_url: 'https://acme.atlassian.net', api_url: 'https://api.example.com' }],
        ['api_url with /rest/api', { api_url: 'https://acme.atlassian.net/rest/api/3' }],
        ['api_url without /rest/api', { api_url: 'https://acme.atlassian.net/' }],
    ])('links with %s', (_name, work) => {
        expect(linkOf({ jira: 'ENG-12' }, remotes, { work })).toBe('https://acme.atlassian.net/browse/ENG-12')
    })

    it('has no link without a matching profile or an address', () => {
        const other = { base_url: 'https://other.example.com' }
        expect(linkOf({ jira: 'ENG-12' }, remotes, { other })).toBeUndefined()
        wrapper?.unmount()
        expect(linkOf({ jira: 'ENG-12' }, remotes, { work: {} })).toBeUndefined()
    })

    it('takes the only Jira profile when the remote names none', () => {
        const profiles = {
            gh: { provider: 'github' as const },
            work: { provider: 'jira' as const, base_url: 'https://acme.atlassian.net' },
        }
        expect(linkOf({ jira: 'ENG-12' }, { jira: jira('ENG') }, profiles)).toBe(
            'https://acme.atlassian.net/browse/ENG-12',
        )
    })
})
