import { computed, onUnmounted, ref, useId, watch, type Ref } from 'vue'
import { stringify as stringifyYaml } from 'yaml'
import { api } from '../../api/client'
import type { SyncRemoteConfig } from '../../api/types'
import { showToast } from '../../components/toast'
import { errorMessage } from '../../utils/errors'
import {
    buildRemoteConfig,
    formatMapping,
    formatMappingErrors,
    parseMappingInput,
    remoteDefFromForm,
    validateMapping,
    type RemoteFormState,
} from '../../utils/syncRemotes'
import type { SyncScope } from '../useSyncRuns'
import { scopeLabelFor, type SyncRemoteEntry, type SyncScopeConfig } from './useSyncScopeConfig'

type RemoteDialogMode = 'add' | 'edit'

/** State and actions of the Sync page's "Add remote" / "Edit remote" dialog. */
export function useSyncRemoteDialog(scope: Ref<SyncScope>, config: SyncScopeConfig) {
    const { scopedInspect, scopeLoading, scopeValid, loadScopeConfig } = config

    let alive = true
    onUnmounted(() => {
        alive = false
    })

    const remoteDialogOpen = ref(false)
    const remoteDialogMode = ref<RemoteDialogMode>('add')
    const remoteDialogSubmitting = ref(false)
    const remoteDialogValidating = ref(false)
    const remoteDialogDeleting = ref(false)
    const remoteDialogValidationStatus = ref<'idle' | 'ok' | 'warn'>('idle')
    const remoteDialogValidationMessage = ref<string | null>(null)
    const remoteFormError = ref<string | null>(null)
    const remoteFormOriginalName = ref<string | null>(null)
    const remoteForm = ref<RemoteFormState>({
        name: '',
        provider: 'jira',
        project: '',
        repo: '',
        filter: '',
        auth_profile: '',
        mapping: '',
        push_tags: [],
    })

    /** Bumped on every dialog open/close so late async results cannot leak across sessions. */
    let remoteDialogGen = 0
    /** Whether the dialog session a request started in is still the open one. */
    const isCurrent = (gen: number) => alive && gen === remoteDialogGen && remoteDialogOpen.value
    /** Config scope the dialog will write to; captured when the dialog opens or an explicit target is chosen. */
    const dialogTargetScope = ref<SyncScope>('')
    /** Inherited remotes require an explicit override/edit-in-global choice before fields unlock. */
    const dialogNeedsTargetChoice = ref(false)
    const dialogRemoteInherited = ref(false)
    /** Serialized remote definition at dialog open, used to detect concurrent edits (no server CAS exists). */
    const dialogBaseDefYaml = ref<string | null>(null)
    /**
     * Scope the edited definition actually lives in ('' global / project prefix).
     * When the dialog target differs from this scope the save is an override/add
     * in the target map, not a version-checked replacement.
     */
    const dialogDefOriginScope = ref<SyncScope>('')

    const filterHelpOpen = ref(false)

    const authProfileOptions = computed(() => {
        const profiles = scopedInspect.value?.auth_profiles ?? {}
        const provider = remoteForm.value.provider
        return Object.entries(profiles)
            .filter(([, profile]) => !profile.provider || profile.provider === provider)
            .map(([name]) => name)
            .sort((a, b) => a.localeCompare(b))
    })

    const authProfilePlaceholder = computed(() =>
        remoteForm.value.provider === 'github' ? 'github.default' : 'jira.default',
    )

    const filterHelpText = computed(() =>
        remoteForm.value.provider === 'github'
            ? 'GitHub filter uses issues search syntax (example: is:issue label:bug state:open).'
            : 'Jira filter uses JQL (example: project = DEMO AND status != Done).',
    )

    const remoteDialogValidationClass = computed(() => {
        if (remoteDialogValidationStatus.value === 'ok') return 'validation-status--ok'
        if (remoteDialogValidationStatus.value === 'warn') return 'validation-status--warn'
        return 'validation-status--muted'
    })

    watch(
        () => remoteForm.value.provider,
        () => {
            if (remoteForm.value.auth_profile && !authProfileOptions.value.includes(remoteForm.value.auth_profile)) {
                remoteForm.value.auth_profile = ''
            }
            filterHelpOpen.value = false
        },
    )

    watch(
        remoteForm,
        () => {
            remoteDialogValidationStatus.value = 'idle'
            remoteDialogValidationMessage.value = null
        },
        { deep: true },
    )

    const remoteDialogTitle = computed(() => (remoteDialogMode.value === 'add' ? 'Add remote' : 'Edit remote'))

    /** Stable ids binding the dialog's accessible name/description to its heading and target banner. */
    const remoteDialogHeadingId = useId()
    const remoteDialogTargetId = useId()

    /** Saving is paused while the scope config is (re)loading, e.g. during a project switch. */
    const editorBlocked = computed(() => scopeLoading.value)
    /** A dialog targeting the current scope is blocked while that scope's data is not validated. */
    const dialogTargetInvalid = computed(() => dialogTargetScope.value === scope.value && !scopeValid.value)

    const dialogTargetLabel = computed(() => scopeLabelFor(dialogTargetScope.value))

    const dialogTargetBanner = computed(() => {
        if (dialogNeedsTargetChoice.value) {
            return 'Inherited from Global — choose where changes apply before editing.'
        }
        if (remoteDialogMode.value === 'add') return `Adds the remote to ${dialogTargetLabel.value} config.`
        if (dialogRemoteInherited.value && dialogTargetScope.value) {
            return `Saves a project override in ${dialogTargetLabel.value} config (inherited definition stays in Global).`
        }
        return `Saves the remote in ${dialogTargetLabel.value} config.`
    })

    function resetRemoteForm() {
        remoteForm.value = {
            name: '',
            provider: 'jira',
            project: '',
            repo: '',
            filter: '',
            auth_profile: '',
            mapping: '',
            push_tags: [],
        }
        filterHelpOpen.value = false
        remoteDialogValidationStatus.value = 'idle'
        remoteDialogValidationMessage.value = null
    }

    function resetRemoteDialogFlags() {
        remoteDialogSubmitting.value = false
        remoteDialogValidating.value = false
        remoteDialogDeleting.value = false
    }

    function openAddRemoteDialog() {
        if (!scopeValid.value) return
        remoteDialogGen += 1
        remoteDialogMode.value = 'add'
        remoteFormOriginalName.value = null
        remoteFormError.value = null
        resetRemoteForm()
        resetRemoteDialogFlags()
        dialogTargetScope.value = scope.value
        dialogNeedsTargetChoice.value = false
        dialogRemoteInherited.value = false
        dialogBaseDefYaml.value = null
        dialogDefOriginScope.value = scope.value
        remoteDialogOpen.value = true
    }

    function openEditRemoteDialog(entry: SyncRemoteEntry) {
        if (!scopeValid.value) return
        remoteDialogGen += 1
        remoteDialogMode.value = 'edit'
        remoteFormOriginalName.value = entry.name
        remoteFormError.value = null
        filterHelpOpen.value = false
        remoteDialogValidationStatus.value = 'idle'
        remoteDialogValidationMessage.value = null
        resetRemoteDialogFlags()
        remoteForm.value = {
            name: entry.name,
            provider: entry.remote.provider,
            project: entry.remote.project ?? '',
            repo: entry.remote.repo ?? '',
            filter: entry.remote.filter ?? '',
            auth_profile: entry.remote.auth_profile ?? '',
            mapping: formatMapping(entry.remote.mapping),
            push_tags: entry.remote.push_tags ?? [],
        }
        dialogBaseDefYaml.value = stringifyYaml(remoteDefFromForm(entry.remote)).trim()
        const inherited = Boolean(scope.value) && entry.origin === 'global'
        dialogDefOriginScope.value = inherited ? '' : scope.value
        dialogRemoteInherited.value = inherited
        dialogNeedsTargetChoice.value = inherited
        dialogTargetScope.value = inherited ? '' : scope.value
        remoteDialogOpen.value = true
    }

    function chooseDialogTarget(target: 'override-project' | 'inherit-global') {
        dialogTargetScope.value = target === 'override-project' ? scope.value : ''
        dialogNeedsTargetChoice.value = false
        remoteFormError.value = null
        remoteDialogValidationStatus.value = 'idle'
        remoteDialogValidationMessage.value = null
    }

    function closeRemoteDialog() {
        if (remoteDialogSubmitting.value || remoteDialogDeleting.value) return
        remoteDialogGen += 1
        remoteDialogOpen.value = false
        dialogNeedsTargetChoice.value = false
    }

    const mappingRows = computed(() => {
        const lines = remoteForm.value.mapping.split('\n').length
        return Math.min(Math.max(lines + 2, 8), 18)
    })

    const mappingErrors = computed(() => {
        const parsed = parseMappingInput(remoteForm.value.mapping)
        if (parsed === null) return ['Mapping must be valid YAML.']
        return validateMapping(parsed)
    })

    const mappingErrorPreview = computed(() => mappingErrors.value.slice(0, 3))

    /**
     * Fresh inspect of the CAPTURED target scope right before writing; merges the
     * single-remote delta into the latest server state. The write sends the
     * version, so a change after this fetch refuses it (DEV-2271); unrelated
     * concurrent edits are preserved, and same-name changes are detected and
     * surfaced instead of silently overwritten.
     */
    async function fetchFreshTargetRemotes(
        targetScope: SyncScope,
    ): Promise<{ remotes: Record<string, SyncRemoteConfig>; version: string }> {
        const fresh = await api.inspectConfig(targetScope || undefined)
        const raw = targetScope ? fresh.project_raw : fresh.global_raw
        return { remotes: raw?.remotes ?? {}, version: fresh.version }
    }

    async function submitRemoteDialog() {
        if (remoteDialogSubmitting.value || remoteDialogValidating.value || remoteDialogDeleting.value) return
        if (dialogNeedsTargetChoice.value || dialogTargetInvalid.value) return
        remoteFormError.value = null

        const name = remoteForm.value.name.trim()
        if (!name) {
            remoteFormError.value = 'Remote name is required.'
            return
        }

        const { config, errors } = buildRemoteConfig(remoteForm.value)
        if (!config || errors.length) {
            remoteFormError.value = formatMappingErrors(errors)
            return
        }

        const gen = remoteDialogGen
        const target = dialogTargetScope.value
        const originalName = remoteFormOriginalName.value
        const baseDefYaml = dialogBaseDefYaml.value

        remoteDialogSubmitting.value = true
        try {
            const { remotes: freshRemotes, version } = await fetchFreshTargetRemotes(target)
            if (!isCurrent(gen)) return

            // Adding, renaming, or overriding in a different scope is an add in the
            // target map: the name must be free there. Only a replacement in the
            // definition's own scope is version-checked against the open snapshot.
            const defOrigin = remoteDialogMode.value === 'edit' ? dialogDefOriginScope.value : target
            const isAddInTarget = remoteDialogMode.value === 'add' || defOrigin !== target
            if ((isAddInTarget || (originalName && originalName !== name)) && freshRemotes[name]) {
                remoteFormError.value = `Remote '${name}' already exists in ${scopeLabelFor(target)} config.`
                return
            }

            if (remoteDialogMode.value === 'edit' && originalName && !isAddInTarget) {
                const freshDefYaml = freshRemotes[originalName]
                    ? stringifyYaml(remoteDefFromForm(freshRemotes[originalName])).trim()
                    : null
                if (freshDefYaml !== baseDefYaml) {
                    remoteFormError.value =
                        freshDefYaml === null
                            ? `Remote '${originalName}' no longer exists in ${scopeLabelFor(target)} config; close and reopen.`
                            : `Remote '${originalName}' changed in ${scopeLabelFor(target)} config since this dialog opened; close and reopen to merge.`
                    return
                }
            }

            const renamed = remoteDialogMode.value === 'edit' && originalName && originalName !== name
            const merged: Record<string, SyncRemoteConfig> = Object.fromEntries(
                Object.entries(freshRemotes).filter(([remote]) => !renamed || remote !== originalName),
            )
            merged[name] = config

            const remotesPayload = Object.keys(merged).length ? stringifyYaml(merged).trim() : ''
            const response = await api.setConfig({
                values: { remotes: remotesPayload },
                ...(target ? { project: target } : { global: true }),
                expected_version: version,
            })
            if (!isCurrent(gen)) return
            if (response.errors.length) {
                remoteFormError.value = response.errors.join(' ')
                return
            }
            remoteDialogOpen.value = false
            remoteDialogGen += 1
            await loadScopeConfig()
            showToast(response.warnings.length ? 'Remote saved with warnings' : 'Remote saved')
        } catch (err: unknown) {
            if (isCurrent(gen)) {
                remoteFormError.value = errorMessage(err) || 'Failed to save remote'
            }
        } finally {
            // Reset for the current session, or when the dialog already closed so a
            // stuck busy flag cannot leak into a later session.
            if (gen === remoteDialogGen || !remoteDialogOpen.value) {
                remoteDialogSubmitting.value = false
            }
        }
    }

    async function deleteRemoteDialog() {
        if (remoteDialogSubmitting.value || remoteDialogValidating.value || remoteDialogDeleting.value) return
        if (remoteDialogMode.value !== 'edit' || dialogNeedsTargetChoice.value || dialogTargetInvalid.value) return
        if (dialogTargetScope.value !== dialogDefOriginScope.value) return
        remoteFormError.value = null

        const gen = remoteDialogGen
        const target = dialogTargetScope.value
        const originalName = remoteFormOriginalName.value
        if (!originalName) return
        const baseDefYaml = dialogBaseDefYaml.value

        remoteDialogDeleting.value = true
        try {
            const { remotes: freshRemotes, version } = await fetchFreshTargetRemotes(target)
            if (!isCurrent(gen)) return

            const freshDefYaml = freshRemotes[originalName]
                ? stringifyYaml(remoteDefFromForm(freshRemotes[originalName])).trim()
                : null
            if (freshDefYaml === null) {
                remoteFormError.value = `Remote '${originalName}' was already removed from ${scopeLabelFor(target)} config.`
                return
            }
            if (freshDefYaml !== baseDefYaml) {
                remoteFormError.value = `Remote '${originalName}' changed in ${scopeLabelFor(target)} config since this dialog opened; close and reopen.`
                return
            }

            const merged: Record<string, SyncRemoteConfig> = Object.fromEntries(
                Object.entries(freshRemotes).filter(([remote]) => remote !== originalName),
            )
            const remotesPayload = Object.keys(merged).length ? stringifyYaml(merged).trim() : ''
            const response = await api.setConfig({
                values: { remotes: remotesPayload },
                ...(target ? { project: target } : { global: true }),
                expected_version: version,
            })
            if (!isCurrent(gen)) return
            if (response.errors.length) {
                remoteFormError.value = response.errors.join(' ')
                return
            }
            remoteDialogOpen.value = false
            remoteDialogGen += 1
            await loadScopeConfig()
            showToast('Remote removed')
        } catch (err: unknown) {
            if (isCurrent(gen)) {
                remoteFormError.value = errorMessage(err) || 'Failed to remove remote'
            }
        } finally {
            // Reset for the current session, or when the dialog already closed so a
            // stuck busy flag cannot leak into a later session.
            if (gen === remoteDialogGen || !remoteDialogOpen.value) {
                remoteDialogDeleting.value = false
            }
        }
    }

    async function validateRemoteDialog() {
        if (remoteDialogValidating.value || remoteDialogSubmitting.value || remoteDialogDeleting.value) return
        if (dialogNeedsTargetChoice.value || dialogTargetInvalid.value) return
        remoteFormError.value = null
        remoteDialogValidationStatus.value = 'idle'
        remoteDialogValidationMessage.value = null

        const { config, errors } = buildRemoteConfig(remoteForm.value)
        if (!config || errors.length) {
            remoteFormError.value = formatMappingErrors(errors)
            return
        }

        const gen = remoteDialogGen
        remoteDialogValidating.value = true
        try {
            const payload = {
                remote: remoteForm.value.name.trim() || undefined,
                project: dialogTargetScope.value || undefined,
                auth_profile: remoteForm.value.auth_profile.trim() || undefined,
                remote_config: config,
            }
            const result = await api.syncValidate(payload)
            if (!isCurrent(gen)) return
            const warningCount = result.warnings?.length ?? 0
            remoteDialogValidationStatus.value = warningCount ? 'warn' : 'ok'
            remoteDialogValidationMessage.value = warningCount
                ? `Validated with ${warningCount} warning${warningCount === 1 ? '' : 's'}`
                : 'Validated'
        } catch (err: unknown) {
            if (isCurrent(gen)) {
                remoteFormError.value = errorMessage(err) || 'Validation failed'
                remoteDialogValidationStatus.value = 'idle'
                remoteDialogValidationMessage.value = null
            }
        } finally {
            // Reset for the current session, or when the dialog already closed so a
            // stuck busy flag cannot leak into a later session.
            if (gen === remoteDialogGen || !remoteDialogOpen.value) {
                remoteDialogValidating.value = false
            }
        }
    }

    return {
        remoteDialogOpen,
        remoteDialogMode,
        remoteDialogSubmitting,
        remoteDialogValidating,
        remoteDialogDeleting,
        remoteDialogValidationMessage,
        remoteFormError,
        remoteForm,
        dialogTargetScope,
        dialogNeedsTargetChoice,
        dialogDefOriginScope,
        filterHelpOpen,
        authProfileOptions,
        authProfilePlaceholder,
        filterHelpText,
        remoteDialogValidationClass,
        remoteDialogTitle,
        remoteDialogHeadingId,
        remoteDialogTargetId,
        editorBlocked,
        dialogTargetInvalid,
        dialogTargetLabel,
        dialogTargetBanner,
        openAddRemoteDialog,
        openEditRemoteDialog,
        chooseDialogTarget,
        closeRemoteDialog,
        mappingRows,
        mappingErrorPreview,
        submitRemoteDialog,
        deleteRemoteDialog,
        validateRemoteDialog,
    }
}

export type SyncRemoteDialogState = ReturnType<typeof useSyncRemoteDialog>
