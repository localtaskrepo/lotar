import { describe, expect, it } from 'vitest'
import { ref } from 'vue'
import type { ConfigInspectResult, GlobalConfigRaw, ProjectConfigRaw, ResolvedConfigDTO } from '../api/types'
import { useConfigForm, type ConfigFormState } from '../composables/useConfigForm'
import { configSections } from '../utils/configSections'
import { registerAgentsFeature } from './agentsFeature'

registerAgentsFeature()

// DEV-1511: every Config page field, populated from a config, built back into
// a payload and validated. The sections own these rules; this pins them.

function resolved(overrides: Partial<ResolvedConfigDTO> = {}): ResolvedConfigDTO {
    return {
        review_reviewers: [],
        server_port: 8080,
        default_project: 'TEST',
        attachments_dir: '@attachments',
        attachments_max_upload_mb: 10,
        sync_reports_dir: '@reports',
        sync_write_reports: true,
        default_assignee: 'alice',
        default_reporter: 'bob',
        default_tags: ['ops'],
        default_priority: 'Medium',
        default_status: 'Todo',
        issue_states: ['Todo', 'Doing', 'Done'],
        issue_types: ['Feature', 'Bug'],
        issue_priorities: ['Low', 'Medium', 'High'],
        issue_done_states: null,
        effective_done_states: ['Done'],
        done_states_mode: 'inferred',
        task_calendar_day: '2026-12-20',
        tags: ['frontend', 'backend'],
        custom_fields: ['*'],
        auto_set_reporter: true,
        auto_reciprocal_relationships: false,
        auto_link_mentions: true,
        auto_assign_on_status: false,
        auto_codeowners_assign: true,
        auto_tags_from_path: false,
        auto_branch_infer_type: true,
        auto_branch_infer_status: false,
        auto_branch_infer_priority: true,
        auto_identity: false,
        auto_identity_git: true,
        scan_signal_words: ['TODO', 'FIXME'],
        scan_ticket_patterns: ['[A-Z]+-\\d+'],
        scan_enable_ticket_words: true,
        scan_enable_mentions: false,
        scan_strip_attributes: true,
        branch_type_aliases: { feat: 'Feature', fix: 'Bug' },
        branch_status_aliases: { wip: 'Doing' },
        branch_priority_aliases: {},
        tag_properties: { frontend: { color: '#ff0000' }, backend: { color: 'blue', description: 'Server' } },
        custom_field_properties: { release: { type: 'version' }, area: { type: 'text' } },
        ui_custom_fields_from: 'config',
        members: ['alice', 'bob'],
        strict_members: true,
        auto_populate_members: false,
        agent_context_enabled: true,
        agent_context_extension: '.context',
        agent_logs_dir: '@logs',
        agent_instructions: { file: 'docs/agent.md' },
        agent_worktree: {
            enabled: true,
            dir: '../wt',
            branch_prefix: 'agent/',
            max_parallel_jobs: 3,
            cleanup_on_done: true,
            cleanup_on_failure: false,
            cleanup_on_cancel: true,
            cleanup_delete_branches: false,
            cleanup_ignored_files: false,
            cleanup_paths: ['target'],
        },
        sprint_defaults: { length: '2w', overdue_after: '1d', capacity_points: 20, capacity_hours: 80 },
        sprint_notifications: { enabled: false },
        ...overrides,
    }
}

const globalRaw = {
    web_ui_path: '/srv/ui',
    ui_theme: 'classic:ocean',
    ui_name: 'Acme',
    ui_logo: 'assets/logo.svg',
    ui_logo_dark: 'assets/logo-dark.svg',
    ui_icon: 'assets/icon.png',
    ui_theme_file: 'assets/theme.css',
    issue_done_states: ['Done'],
} as unknown as GlobalConfigRaw

const projectRaw: ProjectConfigRaw = {
    project_name: 'Test project',
    attachments_dir: 'files',
    attachments_max_upload_mb: 5,
    default_priority: 'High',
    default_status: 'Doing',
    issue_done_states: ['Done'],
    tags: [],
    custom_fields: ['area'],
    ui_custom_fields_from: 'scanned',
    members: ['carol'],
    strict_members: false,
    review_reviewers: ['dave'],
    auto_set_reporter: false,
    auto_codeowners_assign: true,
    scan_enable_mentions: true,
    sync_reports_dir: 'reports',
    sync_write_reports: false,
    agent_context_enabled: false,
    agent_context_extension: '.ctx',
    agent_logs_dir: 'logs',
    agent_instructions: 'Be brief.',
    agent_worktree: { enabled: true, dir: 'wt', branch_prefix: 'bot/', max_parallel_jobs: 1, cleanup_paths: ['dist'] },
    scan_signal_words: ['HACK'],
    branch_priority_aliases: { hot: 'High' },
    tag_properties: { ops: { color: '#00ff00' } },
    custom_field_properties: { build: { type: 'version' } },
}

function inspect(project: string): ConfigInspectResult {
    const global = resolved()
    return {
        effective: project ? resolved({ ...(projectRaw as Partial<ResolvedConfigDTO>) }) : global,
        global_effective: global,
        global_raw: globalRaw,
        auth_profiles: {},
        project_raw: project ? projectRaw : null,
        has_global_file: true,
        version: 'c1',
        project_exists: !!project,
        sources: {},
    }
}

function load(project: string, data = inspect(project)) {
    const config = useConfigForm({
        project: ref(project),
        projects: ref([{ prefix: 'TEST', name: 'Test' }]),
        inspectData: ref(data),
    })
    config.populateForm(data)
    config.baseline.value = config.snapshotForm()
    return config
}

function edit(form: ConfigFormState, global: boolean) {
    Object.assign(form, {
        serverPort: ' 9090 ',
        defaultProject: 'NEW',
        attachmentsDir: 'att',
        attachmentsMaxUploadMb: '-1',
        projectName: 'Renamed',
        defaultReporter: ' carol ',
        defaultAssignee: '',
        defaultTagsStoredEmpty: false,
        defaultTags: [' ops ', '', 'ui'],
        defaultPriority: 'Low',
        defaultStatus: '',
        issueStates: ['Todo', 'Done'],
        issueTypes: ['Bug'],
        issuePriorities: ['Low', 'High'],
        issueDoneStates: global ? null : ['Todo'],
        tagsMode: global ? 'none' : 'inherit',
        tags: [],
        customFieldsMode: 'list',
        customFields: ['area', 'team'],
        uiCustomFieldsFrom: global ? '' : 'both',
        members: ['erin'],
        strictMembers: global ? 'false' : 'inherit',
        autoPopulateMembers: 'true',
        reviewReviewers: ['frank'],
        autoSetReporter: global ? 'false' : 'inherit',
        autoReciprocalRelationships: 'true',
        autoLinkMentions: 'false',
        autoAssignOnStatus: 'true',
        autoCodeownersAssign: global ? 'false' : 'inherit',
        autoTagsFromPath: 'true',
        autoBranchInferType: 'false',
        autoBranchInferStatus: 'true',
        autoBranchInferPriority: 'false',
        autoIdentity: 'true',
        autoIdentityGit: 'false',
        scanSignalWordsStoredEmpty: false,
        scanSignalWords: [],
        scanTicketPatternsStoredEmpty: false,
        scanTicketPatterns: ['#\\d+'],
        scanEnableTicketWords: 'false',
        scanEnableMentions: global ? 'true' : 'inherit',
        scanStripAttributes: 'false',
        branchTypeAliasesStoredEmpty: false,
        branchTypeAliases: [{ key: 'Feat', value: 'Feature' }],
        branchStatusAliasesStoredEmpty: false,
        branchStatusAliases: [],
        branchPriorityAliasesStoredEmpty: false,
        branchPriorityAliases: [{ key: 'urgent', value: 'High' }],
        tagColors: [{ tag: 'ops', color: 'red' }],
        versionFields: ['release', 'build'],
        syncReportsDir: global ? 'rep' : '',
        syncWriteReports: global ? 'false' : 'inherit',
        agentContextEnabled: global ? 'false' : 'inherit',
        agentContextExtension: '.md',
        agentLogsDir: '',
        agentInstructionsMode: global ? 'inline' : 'file',
        agentInstructions: 'Hello',
        agentInstructionsFile: 'AGENTS.md',
        agentWorktreeEnabled: global ? 'false' : 'inherit',
        agentWorktreeDir: 'w',
        agentWorktreeBranchPrefix: 'job/',
        agentWorktreeMaxParallelJobs: '',
        agentWorktreeCleanupOnDone: 'false',
        agentWorktreeCleanupOnFailure: 'true',
        agentWorktreeCleanupOnCancel: 'inherit',
        agentWorktreeCleanupDeleteBranches: 'true',
        agentWorktreeCleanupIgnoredFiles: 'true',
        agentWorktreeCleanupPaths: [],
        queueProviderJobs: '4',
        queueProviderUsed: '',
        queueReserveHours: '12',
        queueFailures: '5',
        queueFailureWindow: '20',
        queueFailureHold: '90',
        queueSwap: '70',
        queueFreeMemory: '25',
        queueLoad: '6',
        queueSettle: '60',
        queueDiskFree: '40',
        queueDiskClean: '80',
        queueDiskIdle: '3',
        queueMemoryEnabled: 'false',
        queuePlanner: [
            { provider: 'claude', eligible: 'tag:spare', tag: 'go', assign: '', reserve: '', window: '', kept: '{}' },
        ],
        sprintLength: '3w',
        sprintOverdueAfter: '12h',
        sprintCapacityPoints: '30',
        sprintCapacityHours: '',
        sprintNotificationsEnabled: 'true',
        webUiPath: '',
        uiTheme: 'contrast',
        uiName: 'Beta',
        uiLogo: 'a.svg',
        uiLogoDark: '',
        uiIcon: 'i.png',
        uiThemeFile: '',
    } satisfies ConfigFormState)
}

describe('config form fields (DEV-1511)', () => {
    it('populates every field in global scope', () => {
        expect(load('').form).toMatchInlineSnapshot(`
          {
            "agentContextEnabled": "true",
            "agentContextExtension": ".context",
            "agentInstructions": "",
            "agentInstructionsFile": "docs/agent.md",
            "agentInstructionsMode": "file",
            "agentLogsDir": "@logs",
            "agentWorktreeBranchPrefix": "agent/",
            "agentWorktreeCleanupDeleteBranches": "false",
            "agentWorktreeCleanupIgnoredFiles": "false",
            "agentWorktreeCleanupOnCancel": "true",
            "agentWorktreeCleanupOnDone": "true",
            "agentWorktreeCleanupOnFailure": "false",
            "agentWorktreeCleanupPaths": [
              "target",
            ],
            "agentWorktreeDir": "../wt",
            "agentWorktreeEnabled": "true",
            "agentWorktreeMaxParallelJobs": "3",
            "attachmentsDir": "@attachments",
            "attachmentsMaxUploadMb": "10",
            "autoAssignOnStatus": "false",
            "autoBranchInferPriority": "true",
            "autoBranchInferStatus": "false",
            "autoBranchInferType": "true",
            "autoCodeownersAssign": "true",
            "autoIdentity": "false",
            "autoIdentityGit": "true",
            "autoLinkMentions": "true",
            "autoPopulateMembers": "false",
            "autoReciprocalRelationships": "false",
            "autoSetReporter": "true",
            "autoTagsFromPath": "false",
            "branchPriorityAliases": [],
            "branchPriorityAliasesStoredEmpty": false,
            "branchStatusAliases": [
              {
                "key": "wip",
                "value": "Doing",
              },
            ],
            "branchStatusAliasesStoredEmpty": false,
            "branchTypeAliases": [
              {
                "key": "feat",
                "value": "Feature",
              },
              {
                "key": "fix",
                "value": "Bug",
              },
            ],
            "branchTypeAliasesStoredEmpty": false,
            "customFields": [],
            "customFieldsMode": "any",
            "defaultAssignee": "alice",
            "defaultPriority": "Medium",
            "defaultProject": "TEST",
            "defaultReporter": "bob",
            "defaultStatus": "Todo",
            "defaultTags": [
              "ops",
            ],
            "defaultTagsStoredEmpty": false,
            "issueDoneStates": [
              "Done",
            ],
            "issuePriorities": [
              "Low",
              "Medium",
              "High",
            ],
            "issueStates": [
              "Todo",
              "Doing",
              "Done",
            ],
            "issueTypes": [
              "Feature",
              "Bug",
            ],
            "members": [
              "alice",
              "bob",
            ],
            "projectName": "",
            "queueDiskClean": "0",
            "queueDiskFree": "60",
            "queueDiskIdle": "6",
            "queueFailureHold": "60",
            "queueFailureWindow": "30",
            "queueFailures": "3",
            "queueFreeMemory": "30",
            "queueLoad": "4",
            "queueMemoryEnabled": "inherit",
            "queuePlanner": [],
            "queueProviderJobs": "3",
            "queueProviderUsed": "90",
            "queueReserveHours": "0",
            "queueSettle": "120",
            "queueSwap": "85",
            "reviewReviewers": [],
            "scanEnableMentions": "false",
            "scanEnableTicketWords": "true",
            "scanSignalWords": [
              "TODO",
              "FIXME",
            ],
            "scanSignalWordsStoredEmpty": false,
            "scanStripAttributes": "true",
            "scanTicketPatterns": [
              "[A-Z]+-\\d+",
            ],
            "scanTicketPatternsStoredEmpty": false,
            "serverPort": "8080",
            "sprintCapacityHours": "80",
            "sprintCapacityPoints": "20",
            "sprintLength": "2w",
            "sprintNotificationsEnabled": "false",
            "sprintOverdueAfter": "1d",
            "strictMembers": "true",
            "syncReportsDir": "@reports",
            "syncWriteReports": "true",
            "tagColors": [
              {
                "color": "blue",
                "tag": "backend",
              },
              {
                "color": "#ff0000",
                "tag": "frontend",
              },
            ],
            "tags": [
              "frontend",
              "backend",
            ],
            "tagsMode": "list",
            "uiCustomFieldsFrom": "config",
            "uiIcon": "assets/icon.png",
            "uiLogo": "assets/logo.svg",
            "uiLogoDark": "assets/logo-dark.svg",
            "uiName": "Acme",
            "uiTheme": "classic:ocean",
            "uiThemeFile": "assets/theme.css",
            "versionFields": [
              "release",
            ],
            "webUiPath": "/srv/ui",
          }
        `)
    })

    it('populates every field in project scope', () => {
        expect(load('TEST').form).toMatchInlineSnapshot(`
          {
            "agentContextEnabled": "false",
            "agentContextExtension": ".ctx",
            "agentInstructions": "Be brief.",
            "agentInstructionsFile": "",
            "agentInstructionsMode": "inline",
            "agentLogsDir": "logs",
            "agentWorktreeBranchPrefix": "bot/",
            "agentWorktreeCleanupDeleteBranches": "inherit",
            "agentWorktreeCleanupIgnoredFiles": "inherit",
            "agentWorktreeCleanupOnCancel": "inherit",
            "agentWorktreeCleanupOnDone": "inherit",
            "agentWorktreeCleanupOnFailure": "inherit",
            "agentWorktreeCleanupPaths": [
              "dist",
            ],
            "agentWorktreeDir": "wt",
            "agentWorktreeEnabled": "true",
            "agentWorktreeMaxParallelJobs": "1",
            "attachmentsDir": "files",
            "attachmentsMaxUploadMb": "5",
            "autoAssignOnStatus": "inherit",
            "autoBranchInferPriority": "inherit",
            "autoBranchInferStatus": "inherit",
            "autoBranchInferType": "inherit",
            "autoCodeownersAssign": "true",
            "autoIdentity": "inherit",
            "autoIdentityGit": "inherit",
            "autoLinkMentions": "inherit",
            "autoPopulateMembers": "inherit",
            "autoReciprocalRelationships": "inherit",
            "autoSetReporter": "false",
            "autoTagsFromPath": "inherit",
            "branchPriorityAliases": [
              {
                "key": "hot",
                "value": "High",
              },
            ],
            "branchPriorityAliasesStoredEmpty": false,
            "branchStatusAliases": [],
            "branchStatusAliasesStoredEmpty": false,
            "branchTypeAliases": [],
            "branchTypeAliasesStoredEmpty": false,
            "customFields": [
              "area",
            ],
            "customFieldsMode": "list",
            "defaultAssignee": "",
            "defaultPriority": "High",
            "defaultProject": "TEST",
            "defaultReporter": "",
            "defaultStatus": "Doing",
            "defaultTags": [],
            "defaultTagsStoredEmpty": false,
            "issueDoneStates": [
              "Done",
            ],
            "issuePriorities": [
              "Low",
              "Medium",
              "High",
            ],
            "issueStates": [
              "Todo",
              "Doing",
              "Done",
            ],
            "issueTypes": [
              "Feature",
              "Bug",
            ],
            "members": [
              "carol",
            ],
            "projectName": "Test project",
            "queueDiskClean": "0",
            "queueDiskFree": "60",
            "queueDiskIdle": "6",
            "queueFailureHold": "60",
            "queueFailureWindow": "30",
            "queueFailures": "3",
            "queueFreeMemory": "30",
            "queueLoad": "4",
            "queueMemoryEnabled": "inherit",
            "queuePlanner": [],
            "queueProviderJobs": "3",
            "queueProviderUsed": "90",
            "queueReserveHours": "0",
            "queueSettle": "120",
            "queueSwap": "85",
            "reviewReviewers": [
              "dave",
            ],
            "scanEnableMentions": "true",
            "scanEnableTicketWords": "inherit",
            "scanSignalWords": [
              "HACK",
            ],
            "scanSignalWordsStoredEmpty": false,
            "scanStripAttributes": "inherit",
            "scanTicketPatterns": [],
            "scanTicketPatternsStoredEmpty": false,
            "serverPort": "8080",
            "sprintCapacityHours": "80",
            "sprintCapacityPoints": "20",
            "sprintLength": "2w",
            "sprintNotificationsEnabled": "false",
            "sprintOverdueAfter": "1d",
            "strictMembers": "false",
            "syncReportsDir": "reports",
            "syncWriteReports": "false",
            "tagColors": [
              {
                "color": "#00ff00",
                "tag": "ops",
              },
            ],
            "tags": [],
            "tagsMode": "none",
            "uiCustomFieldsFrom": "scanned",
            "uiIcon": "assets/icon.png",
            "uiLogo": "assets/logo.svg",
            "uiLogoDark": "assets/logo-dark.svg",
            "uiName": "Acme",
            "uiTheme": "classic:ocean",
            "uiThemeFile": "assets/theme.css",
            "versionFields": [
              "build",
            ],
            "webUiPath": "/srv/ui",
          }
        `)
    })

    it('builds nothing from an unchanged form', () => {
        expect(load('').buildPayload()).toEqual({})
        expect(load('TEST').buildPayload()).toEqual({})
    })

    it('builds every changed field in global scope', () => {
        const config = load('')
        edit(config.form, true)
        expect(config.buildPayload()).toMatchInlineSnapshot(`
          {
            "agent_context_enabled": "false",
            "agent_context_extension": ".md",
            "agent_disk_gate_clean_below_gb": "80",
            "agent_disk_gate_idle_hours": "3",
            "agent_disk_gate_min_free_gb": "40",
            "agent_instructions": "Hello",
            "agent_logs_dir": "",
            "agent_memory_gate_enabled": "false",
            "agent_memory_gate_max_load_per_core": "6",
            "agent_memory_gate_max_swap_percent": "70",
            "agent_memory_gate_settle_seconds": "60",
            "agent_memory_gate_warn_min_free_percent": "25",
            "agent_planner": "{"claude":{"eligible":"tag:spare","start":{"tag":"go"}}}",
            "agent_provider_gate_max_parallel_jobs": "4",
            "agent_provider_gate_max_used_percent": "",
            "agent_provider_gate_reserve_window_hours": "12",
            "agent_provider_health_failures": "5",
            "agent_provider_health_hold": "90",
            "agent_provider_health_window": "20",
            "agent_worktree_branch_prefix": "job/",
            "agent_worktree_cleanup_delete_branches": "true",
            "agent_worktree_cleanup_ignored_files": "true",
            "agent_worktree_cleanup_on_done": "false",
            "agent_worktree_cleanup_on_failure": "true",
            "agent_worktree_cleanup_paths": "",
            "agent_worktree_dir": "w",
            "agent_worktree_enabled": "false",
            "agent_worktree_max_parallel_jobs": "",
            "attachments_dir": "att",
            "attachments_max_upload_mb": "-1",
            "auto_assign_on_status": "true",
            "auto_branch_infer_priority": "false",
            "auto_branch_infer_status": "true",
            "auto_branch_infer_type": "false",
            "auto_codeowners_assign": "false",
            "auto_identity": "true",
            "auto_identity_git": "false",
            "auto_link_mentions": "false",
            "auto_populate_members": "true",
            "auto_reciprocal_relationships": "true",
            "auto_set_reporter": "false",
            "auto_tags_from_path": "true",
            "branch_priority_aliases": "{"urgent":"High"}",
            "branch_status_aliases": "{}",
            "branch_type_aliases": "{"feat":"Feature"}",
            "custom_field_properties": "{"area":{"type":"text"},"build":{"type":"version"},"release":{"type":"version"}}",
            "custom_fields": [
              "area",
              "team",
            ],
            "default_assignee": "",
            "default_priority": "Low",
            "default_project": "NEW",
            "default_reporter": "carol",
            "default_status": "",
            "default_tags": [
              "ops",
              "ui",
            ],
            "issue_done_states": "",
            "issue_priorities": [
              "Low",
              "High",
            ],
            "issue_states": [
              "Todo",
              "Done",
            ],
            "issue_types": [
              "Bug",
            ],
            "members": [
              "erin",
            ],
            "scan_enable_mentions": "true",
            "scan_enable_ticket_words": "false",
            "scan_signal_words": "",
            "scan_strip_attributes": "false",
            "scan_ticket_patterns": [
              "#\\d+",
            ],
            "server_port": "9090",
            "sprints_defaults_capacity_hours": "",
            "sprints_defaults_capacity_points": "30",
            "sprints_defaults_length": "3w",
            "sprints_defaults_overdue_after": "12h",
            "sprints_notifications_enabled": "true",
            "strict_members": "false",
            "sync_reports_dir": "rep",
            "sync_write_reports": "false",
            "tag_properties": "{"backend":{"description":"Server"},"ops":{"color":"red"}}",
            "tags": "[]",
            "ui_icon": "i.png",
            "ui_logo": "a.svg",
            "ui_logo_dark": "",
            "ui_name": "Beta",
            "ui_theme": "contrast",
            "ui_theme_file": "",
            "web_ui_path": "",
          }
        `)
    })

    it('builds every changed field in project scope', () => {
        const config = load('TEST')
        edit(config.form, false)
        expect(config.buildPayload()).toMatchInlineSnapshot(`
          {
            "agent_context_enabled": "",
            "agent_context_extension": ".md",
            "agent_instructions_file": "AGENTS.md",
            "agent_logs_dir": "",
            "agent_worktree_branch_prefix": "job/",
            "agent_worktree_cleanup_delete_branches": "true",
            "agent_worktree_cleanup_ignored_files": "true",
            "agent_worktree_cleanup_on_done": "false",
            "agent_worktree_cleanup_on_failure": "true",
            "agent_worktree_cleanup_paths": "",
            "agent_worktree_dir": "w",
            "agent_worktree_enabled": "",
            "agent_worktree_max_parallel_jobs": "",
            "attachments_dir": "att",
            "attachments_max_upload_mb": "-1",
            "auto_assign_on_status": "true",
            "auto_branch_infer_priority": "false",
            "auto_branch_infer_status": "true",
            "auto_branch_infer_type": "false",
            "auto_codeowners_assign": "",
            "auto_identity": "true",
            "auto_identity_git": "false",
            "auto_link_mentions": "false",
            "auto_populate_members": "true",
            "auto_reciprocal_relationships": "true",
            "auto_set_reporter": "",
            "auto_tags_from_path": "true",
            "branch_priority_aliases": "{"urgent":"High"}",
            "branch_type_aliases": "{"feat":"Feature"}",
            "custom_field_properties": "{"build":{"type":"version"},"release":{"type":"version"}}",
            "custom_fields": [
              "area",
              "team",
            ],
            "default_priority": "Low",
            "default_reporter": "carol",
            "default_status": "",
            "default_tags": [
              "ops",
              "ui",
            ],
            "issue_done_states": [
              "Todo",
            ],
            "issue_priorities": [
              "Low",
              "High",
            ],
            "issue_states": [
              "Todo",
              "Done",
            ],
            "issue_types": [
              "Bug",
            ],
            "members": [
              "erin",
            ],
            "project_name": "Renamed",
            "review_reviewers": [
              "frank",
            ],
            "scan_enable_mentions": "",
            "scan_enable_ticket_words": "false",
            "scan_signal_words": "",
            "scan_strip_attributes": "false",
            "scan_ticket_patterns": [
              "#\\d+",
            ],
            "strict_members": "",
            "sync_reports_dir": "",
            "sync_write_reports": "",
            "tag_properties": "{"ops":{"color":"red"}}",
            "tags": "",
            "ui_custom_fields_from": "both",
          }
        `)
    })

    // DEV-2333: an inherited value isn't loaded as the project's own, so entering the same one is a change.
    it('stores inherited defaults and aliases a project enters itself, and clears them again', () => {
        const config = load('TEST')
        const empty = {
            defaultReporter: '',
            defaultAssignee: '',
            defaultTags: [],
            branchTypeAliases: [],
            branchStatusAliases: [],
        }
        expect(config.form).toMatchObject(empty)
        expect(config.buildPayload()).toEqual({})
        Object.assign(config.form, {
            defaultReporter: 'bob',
            defaultAssignee: 'alice',
            defaultTags: ['ops'],
            branchTypeAliases: [
                { key: 'feat', value: 'Feature' },
                { key: 'fix', value: 'Bug' },
            ],
            branchStatusAliases: [{ key: 'wip', value: 'Doing' }],
        })
        expect(config.buildPayload()).toEqual({
            default_reporter: 'bob',
            default_assignee: 'alice',
            default_tags: ['ops'],
            branch_type_aliases: '{"feat":"Feature","fix":"Bug"}',
            branch_status_aliases: '{"wip":"Doing"}',
        })
        config.baseline.value = config.snapshotForm()
        Object.assign(config.form, empty)
        expect(config.buildPayload()).toEqual({
            default_reporter: '',
            default_assignee: '',
            default_tags: '',
            branch_type_aliases: '',
            branch_status_aliases: '',
        })
    })

    // DEV-2340: the same for the scan lists and the attachment settings.
    it('stores inherited scan lists and attachment settings a project enters itself, and clears them again', () => {
        const data = inspect('TEST')
        data.project_raw = { project_name: 'Test project' }
        data.effective = data.global_effective
        const config = load('TEST', data)
        const empty = { scanSignalWords: [], scanTicketPatterns: [], attachmentsDir: '', attachmentsMaxUploadMb: '' }
        expect(config.form).toMatchObject(empty)
        expect(config.buildPayload()).toEqual({})
        const { scan_signal_words, scan_ticket_patterns, attachments_dir, attachments_max_upload_mb } = data.effective
        Object.assign(config.form, {
            scanSignalWords: [...scan_signal_words],
            scanTicketPatterns: [...(scan_ticket_patterns ?? [])],
            attachmentsDir: attachments_dir,
            attachmentsMaxUploadMb: String(attachments_max_upload_mb),
        })
        expect(config.buildPayload()).toEqual({
            scan_signal_words: ['TODO', 'FIXME'],
            scan_ticket_patterns: ['[A-Z]+-\\d+'],
            attachments_dir: '@attachments',
            attachments_max_upload_mb: '10',
        })
        config.baseline.value = config.snapshotForm()
        Object.assign(config.form, empty)
        expect(config.buildPayload()).toEqual({
            scan_signal_words: '',
            scan_ticket_patterns: '',
            attachments_dir: '',
            attachments_max_upload_mb: '',
        })
    })

    // DEV-2342: a stored empty list means none until it is cleared; editing it and back changes nothing.
    it('keeps a stored empty list until it is set back to inherit', () => {
        const data = inspect('TEST')
        data.project_raw = { project_name: 'Test project', default_tags: [], branch_status_aliases: {} }
        const config = load('TEST', data)
        config.form.defaultTags = ['ui']
        config.addAliasEntry('branchStatusAliases')
        expect(config.buildPayload()).toEqual({ default_tags: ['ui'] })
        config.form.defaultTags = []
        config.removeAliasEntry('branchStatusAliases', 0)
        expect(config.isDirty.value).toBe(false)
        config.form.defaultTagsStoredEmpty = false
        config.clearAliasField('branchStatusAliases')
        expect(config.isDirty.value).toBe(true)
        expect(config.buildPayload()).toEqual({ default_tags: '', branch_status_aliases: '' })
    })

    it('restores the payload to nothing when edits are undone', () => {
        for (const project of ['', 'TEST']) {
            const config = load(project)
            edit(config.form, project === '')
            config.applySnapshot(config.baseline.value as ConfigFormState)
            expect(config.buildPayload()).toEqual({})
        }
    })

    it('accepts the loaded config', () => {
        for (const project of ['', 'TEST']) {
            const config = load(project)
            config.validateAll()
            expect(Object.entries(config.errors).filter(([, v]) => v)).toEqual([])
        }
    })

    const cases: Array<[string, string, Partial<ConfigFormState>, string]> = [
        ['', 'server_port', { serverPort: ' ' }, 'Server port is required.'],
        ['', 'server_port', { serverPort: '80' }, 'Enter a port between 1024 and 65535.'],
        ['', 'ui_theme', { uiTheme: 'nope' }, 'Pick one of the listed themes.'],
        ['', 'ui_theme_file', { uiThemeFile: 'theme.txt' }, 'Use a .css file.'],
        [
            '',
            'ui_theme_file',
            { uiThemeFile: '/abs/theme.css' },
            'Use a path relative to the repository, e.g. assets/logo.svg.',
        ],
        ['', 'ui_name', { uiName: 'x'.repeat(41) }, 'Keep the name to 40 characters or fewer.'],
        ['', 'ui_logo', { uiLogo: '../logo.svg' }, 'The image must be inside the repository.'],
        [
            '',
            'ui_logo_dark',
            { uiLogoDark: '~/logo.svg' },
            'Use a path relative to the repository, e.g. assets/logo.svg.',
        ],
        ['', 'ui_icon', { uiIcon: 'icon.txt' }, 'Use an image file (SVG, PNG, JPEG, WebP, GIF, ICO or AVIF).'],
        ['', 'attachments_dir', { attachmentsDir: '' }, 'Attachments folder is required.'],
        [
            '',
            'attachments_dir',
            { attachmentsDir: 'x'.repeat(513) },
            'Keep the attachments folder under 512 characters.',
        ],
        ['', 'attachments_max_upload_mb', { attachmentsMaxUploadMb: '' }, 'Max upload size is required.'],
        ['', 'attachments_max_upload_mb', { attachmentsMaxUploadMb: '1.5' }, 'Enter an integer (MiB).'],
        [
            '',
            'attachments_max_upload_mb',
            { attachmentsMaxUploadMb: '-2' },
            'Use -1 (unlimited), 0 (disabled), or a positive integer.',
        ],
        ...['a b', '_AB', 'A'.repeat(65), 'É'.repeat(33)].map(
            (defaultProject): [string, string, Partial<ConfigFormState>, string] => [
                '',
                'default_project',
                { defaultProject },
                'Use letters, digits, hyphens and underscores, starting with a letter or digit, up to 64 bytes.',
            ],
        ),
        ['TEST', 'project_name', { projectName: ' ' }, 'Project name cannot be empty.'],
        ['TEST', 'project_name', { projectName: 'x'.repeat(101) }, 'Project name must be under 100 characters.'],
        ['', 'default_reporter', { defaultReporter: 'x'.repeat(101) }, 'Keep names under 100 characters.'],
        ['', 'default_assignee', { defaultAssignee: 'x'.repeat(101) }, 'Keep names under 100 characters.'],
        ['', 'default_tags', { defaultTags: ['x'.repeat(51)] }, `"${'x'.repeat(51)}" is too long (max 50 characters).`],
        ['', 'tags', { tagsMode: 'list', tags: [' '] }, 'Add at least one tag, or choose another option.'],
        [
            '',
            'custom_fields',
            { customFieldsMode: 'list', customFields: [] },
            'Add at least one custom field, or choose another option.',
        ],
        [
            '',
            'custom_fields',
            { customFieldsMode: 'list', customFields: ['y'.repeat(51)] },
            `"${'y'.repeat(51)}" is too long (max 50 characters).`,
        ],
        ['', 'members', { members: ['m'.repeat(101)] }, `"${'m'.repeat(101)}" is too long (max 100 characters).`],
        [
            'TEST',
            'review_reviewers',
            { reviewReviewers: ['r'.repeat(101)] },
            `"${'r'.repeat(101)}" is too long (max 100 characters).`,
        ],
        ['', 'sync_reports_dir', { syncReportsDir: '' }, 'Reports folder is required.'],
        ['', 'sync_reports_dir', { syncReportsDir: 's'.repeat(513) }, 'Keep the reports folder under 512 characters.'],
        ['', 'agent_context_extension', { agentContextExtension: '' }, 'Context file extension is required.'],
        ['', 'agent_worktree_branch_prefix', { agentWorktreeBranchPrefix: ' ' }, 'Branch prefix is required.'],
        [
            '',
            'agent_instructions',
            { agentInstructionsMode: 'inline', agentInstructions: ' ' },
            'Enter the instructions text, or choose another source.',
        ],
        [
            '',
            'agent_instructions',
            { agentInstructionsMode: 'file', agentInstructionsFile: '' },
            'Enter the instructions file path, or choose another source.',
        ],
        [
            '',
            'sprints_defaults_length',
            { sprintLength: '2 months' },
            'Use a whole number of days or weeks, e.g. 14d or 2w.',
        ],
        ['', 'sprints_defaults_length', { sprintLength: '0d' }, 'The length must be longer than zero.'],
        ['', 'sprints_defaults_length', { sprintLength: '3651d' }, 'Keep it to ten years (3650 days) or less.'],
        [
            '',
            'sprints_defaults_overdue_after',
            { sprintOverdueAfter: '1m' },
            'Use a whole number of hours, days or weeks, e.g. 12h, 1d or 2w.',
        ],
        [
            '',
            'agent_worktree_max_parallel_jobs',
            { agentWorktreeMaxParallelJobs: '-1' },
            'Enter a whole number (0 pauses new jobs), or leave it empty for no limit.',
        ],
        [
            '',
            'sprints_defaults_capacity_points',
            { sprintCapacityPoints: '1.5' },
            'Enter a whole number of 0 or more, or leave it empty.',
        ],
        [
            '',
            'sprints_defaults_capacity_hours',
            { sprintCapacityHours: 'x' },
            'Enter a whole number of 0 or more, or leave it empty.',
        ],
        [
            '',
            'scan_signal_words',
            { scanSignalWords: ['w'.repeat(51)] },
            `"${'w'.repeat(51)}" is too long (max 50 characters).`,
        ],
        ['', 'scan_signal_words', { scanSignalWords: ['todo', 'TODO'] }, '"TODO" appears more than once.'],
        [
            '',
            'scan_ticket_patterns',
            { scanTicketPatterns: ['p'.repeat(201)] },
            `"${'p'.repeat(201)}" is too long (max 200 characters).`,
        ],
        ['', 'scan_ticket_patterns', { scanTicketPatterns: ['a', 'a'] }, '"a" appears more than once.'],
        ['', 'default_priority', { defaultPriority: 'Urgent' }, 'Select a priority from the configured list.'],
        [
            'TEST',
            'default_priority',
            { defaultPriority: 'Urgent', issuePriorities: [] },
            'Select a priority from the configured list.',
        ],
        ['', 'default_status', { defaultStatus: 'Gone' }, 'Select a status from the configured workflow.'],
        ['', 'issue_states', { issueStates: [] }, 'At least one status is required.'],
        ['', 'issue_states', { issueStates: ['Todo', 'todo'] }, '"todo" appears more than once.'],
        ['', 'issue_states', { issueStates: ['s'.repeat(51)] }, `"${'s'.repeat(51)}" is too long (max 50 characters).`],
        ['', 'issue_types', { issueTypes: [' '] }, 'Provide at least one issue type.'],
        ['', 'issue_types', { issueTypes: ['Bug', 'bug'] }, '"bug" appears more than once.'],
        ['', 'issue_types', { issueTypes: ['t'.repeat(51)] }, `"${'t'.repeat(51)}" is too long (max 50 characters).`],
        ['', 'issue_priorities', { issuePriorities: [] }, 'Provide at least one priority.'],
        ['', 'issue_priorities', { issuePriorities: ['Low', 'LOW'] }, '"LOW" appears more than once.'],
        [
            '',
            'issue_priorities',
            { issuePriorities: ['p'.repeat(51)] },
            `"${'p'.repeat(51)}" is too long (max 50 characters).`,
        ],
        [
            '',
            'issue_done_states',
            { issueDoneStates: [' '] },
            'Choose at least one done state, or switch back to automatic/inherit.',
        ],
        ['', 'issue_done_states', { issueDoneStates: ['Done', 'done'] }, '"done" appears more than once.'],
        [
            '',
            'issue_done_states',
            { issueDoneStates: ['Done'], issueStates: [] },
            'Define statuses before choosing done states.',
        ],
        ['', 'issue_done_states', { issueDoneStates: ['Closed'] }, '"Closed" is not a configured status.'],
        [
            '',
            'branch_type_aliases',
            { branchTypeAliases: [{ key: '', value: 'Bug' }] },
            'Add an alias token for the branch type.',
        ],
        [
            '',
            'branch_status_aliases',
            { branchStatusAliases: [{ key: 'wip', value: '' }] },
            'Provide a target value for alias "wip".',
        ],
        [
            '',
            'branch_priority_aliases',
            { branchPriorityAliases: [{ key: 'k'.repeat(51), value: 'High' }] },
            `Alias token "${'k'.repeat(51)}" is too long (max 50 characters).`,
        ],
        [
            '',
            'branch_priority_aliases',
            { branchPriorityAliases: [{ key: 'hot', value: 'v'.repeat(101) }] },
            `Alias value "${'v'.repeat(101)}" is too long (max 100 characters).`,
        ],
        [
            '',
            'branch_type_aliases',
            {
                branchTypeAliases: [
                    { key: 'Fix', value: 'Bug' },
                    { key: 'fix', value: 'Bug' },
                ],
            },
            'Alias token "fix" is duplicated.',
        ],
        ['', 'tag_properties', { tagColors: [{ tag: '', color: 'red' }] }, 'Name the tag for each colour.'],
        ['', 'tag_properties', { tagColors: [{ tag: '*', color: 'red' }] }, 'Pick a tag name, not *.'],
        [
            '',
            'tag_properties',
            { tagColors: [{ tag: 'a', color: 'nocolour' }] },
            '"nocolour" is not a colour: use #rrggbb or a colour name.',
        ],
        [
            '',
            'tag_properties',
            {
                tagColors: [
                    { tag: 'a', color: 'red' },
                    { tag: 'A', color: 'blue' },
                ],
            },
            '"A" has more than one colour.',
        ],
        ['', 'custom_field_properties', { versionFields: ['*'] }, 'Name a field, not *.'],
        ['', 'custom_field_properties', { versionFields: ['v', 'V'] }, '"V" is listed twice.'],
        [
            '',
            'agent_provider_gate_max_parallel_jobs',
            { queueProviderJobs: 'x' },
            'Enter a whole number, 0 or more, or leave it empty for the default (3).',
        ],
        [
            '',
            'agent_provider_gate_max_used_percent',
            { queueProviderUsed: '101' },
            'Enter a whole number from 0 to 100, or leave it empty for the default (90).',
        ],
        [
            '',
            'agent_provider_gate_reserve_window_hours',
            { queueReserveHours: '-1' },
            'Enter a whole number, 0 or more, or leave it empty for the default (0).',
        ],
        [
            '',
            'agent_provider_health_failures',
            { queueFailures: '1.5' },
            'Enter a whole number, 0 or more, or leave it empty for the default (3).',
        ],
        [
            '',
            'agent_provider_health_window',
            { queueFailureWindow: '30m' },
            'Enter a whole number, 0 or more, or leave it empty for the default (30).',
        ],
        [
            '',
            'agent_provider_health_hold',
            { queueFailureHold: '1h' },
            'Enter a whole number, 0 or more, or leave it empty for the default (60).',
        ],
        [
            '',
            'agent_memory_gate_max_swap_percent',
            { queueSwap: '300' },
            'Enter a whole number from 0 to 100, or leave it empty for the default (85).',
        ],
        [
            '',
            'agent_memory_gate_warn_min_free_percent',
            { queueFreeMemory: '101' },
            'Enter a whole number from 0 to 100, or leave it empty for the default (30).',
        ],
        [
            '',
            'agent_memory_gate_max_load_per_core',
            { queueLoad: '256' },
            'Enter a whole number from 0 to 255, or leave it empty for the default (4).',
        ],
        [
            '',
            'agent_memory_gate_settle_seconds',
            { queueSettle: '2m' },
            'Enter a whole number, 0 or more, or leave it empty for the default (120).',
        ],
        [
            '',
            'agent_disk_gate_min_free_gb',
            { queueDiskFree: '60 GB' },
            'Enter a whole number, 0 or more, or leave it empty for the default (60).',
        ],
        [
            '',
            'agent_disk_gate_clean_below_gb',
            { queueDiskClean: '-5' },
            'Enter a whole number, 0 or more, or leave it empty for the default (0).',
        ],
        [
            '',
            'agent_disk_gate_idle_hours',
            { queueDiskIdle: 'x' },
            'Enter a whole number, 0 or more, or leave it empty for the default (6).',
        ],
        [
            '',
            'agent_planner',
            {
                queuePlanner: [
                    { provider: '', eligible: 'tag:spare', tag: 'go', assign: '', reserve: '', window: '', kept: '{}' },
                ],
            },
            'Choose a provider.',
        ],
        [
            '',
            'agent_planner',
            {
                queuePlanner: [
                    {
                        provider: 'claude',
                        eligible: 'tag:spare',
                        tag: 'go',
                        assign: '',
                        reserve: '',
                        window: '',
                        kept: '{}',
                    },
                    {
                        provider: 'claude',
                        eligible: 'tag:spare',
                        tag: 'go',
                        assign: '',
                        reserve: '',
                        window: '',
                        kept: '{}',
                    },
                ],
            },
            '"claude" already has an entry.',
        ],
        [
            '',
            'agent_planner',
            {
                queuePlanner: [
                    { provider: 'claude', eligible: '', tag: 'go', assign: '', reserve: '', window: '', kept: '{}' },
                ],
            },
            'Enter a search for the tickets it may start.',
        ],
        [
            '',
            'agent_planner',
            {
                queuePlanner: [
                    {
                        provider: 'claude',
                        eligible: 'tag:spare',
                        tag: '',
                        assign: '',
                        reserve: '',
                        window: '',
                        kept: '{}',
                    },
                ],
            },
            'Enter a tag, someone to assign, or both.',
        ],
        [
            '',
            'agent_planner',
            {
                queuePlanner: [
                    {
                        provider: 'claude',
                        eligible: 'tag:spare',
                        tag: 'go',
                        assign: '',
                        reserve: '100',
                        window: '',
                        kept: '{}',
                    },
                ],
            },
            'Enter a number from 0 to under 100.',
        ],
    ]

    it.each(cases)('%s scope: %s rejects %o', (project, key, values, message) => {
        const config = load(project)
        Object.assign(config.form, values)
        config.validateField(key)
        expect(config.errors[key]).toBe(message)
        config.clearErrors()
        expect(config.validateAll()).toBe(false)
        expect(config.errors[key]).toBe(message)
    })

    it('has a message case for every validated key', () => {
        const covered = new Set(cases.map(([, key]) => key))
        const validated = configSections.value.flatMap((section) => section.errorKeys)
        expect(validated.filter((key) => !covered.has(key))).toEqual([])
    })

    it('puts every form field in exactly one section', () => {
        const fields = configSections.value.flatMap((section) => section.fields)
        expect(new Set(fields).size).toBe(fields.length)
        expect(new Set<string>(fields)).toEqual(new Set(Object.keys(load('').form)))
    })
})
