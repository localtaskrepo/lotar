import { describe, expect, it } from 'vitest'
import {
    buildRemoteConfig,
    formatMappingErrors,
    parseMappingInput,
    remoteDefFromForm,
    remoteProviderLabel,
    validateMapping,
    type RemoteFormState,
} from '../utils/syncRemotes'

const form = (overrides: Partial<RemoteFormState> = {}): RemoteFormState => ({
    name: 'jira-main',
    provider: 'jira',
    project: ' ATLS ',
    repo: '',
    filter: '',
    auth_profile: '',
    mapping: '',
    push_tags: [],
    ...overrides,
})

describe('syncRemotes', () => {
    it('parses YAML mappings and rejects non-mappings', () => {
        expect(parseMappingInput('  ')).toEqual({})
        expect(parseMappingInput('status: state')).toEqual({ status: 'state' })
        expect(parseMappingInput('- a\n- b')).toBeNull()
        expect(parseMappingInput('a: [')).toBeNull()
    })

    it('reports each kind of mapping problem', () => {
        expect(validateMapping({ status: 'state' })).toEqual([])
        expect(
            validateMapping({
                status: { field: 'state', colour: 'x' },
                tags: { add: [1] },
                priority: { values: { High: 2 } },
                due: { when_empty: 'drop' },
            }),
        ).toEqual([
            "Mapping for status has unsupported key 'colour'.",
            'Mapping for tags add must be a list of strings.',
            'Mapping for priority values must map strings to strings.',
            "Mapping for due when_empty must be 'skip' or 'clear'.",
        ])
        expect(formatMappingErrors(['a', 'b', 'c', 'd', 'e'])).toBe('a b c (2 more)')
    })

    it('builds a trimmed remote config or explains what is missing', () => {
        expect(buildRemoteConfig(form()).config).toEqual({
            provider: 'jira',
            project: 'ATLS',
            repo: null,
            filter: null,
            auth_profile: null,
            mapping: {},
        })
        expect(buildRemoteConfig(form({ provider: 'github' })).errors).toEqual(['GitHub repository is required.'])
        expect(buildRemoteConfig(form({ mapping: 'a: [' })).errors).toEqual(['Mapping must be valid YAML.'])
        expect(remoteProviderLabel({ provider: 'github', repo: ' ' } as never)).toBe('GitHub')
    })

    // A save from the Sync page must not drop push_tags: the next push would publish every task (DEV-182).
    it('keeps push_tags through a save and in comparisons', () => {
        expect(
            buildRemoteConfig(form({ provider: 'github', repo: 'org/repo', push_tags: ['public'] })).config?.push_tags,
        ).toEqual(['public'])
        const remote = { provider: 'github', repo: 'org/repo' } as const
        expect(remoteDefFromForm({ ...remote, push_tags: ['public'] })).not.toEqual(remoteDefFromForm(remote))
    })
})
