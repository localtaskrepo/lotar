//! Single catalog of configuration field metadata (DEV-113).
//!
//! Each entry describes one canonical flat field: where `config set` may
//! write it, which dotted spellings are accepted for it, how `config inspect`
//! labels its source, which validation passes it affects, and which kind of
//! value it takes (DEV-1509): `config set` parses, checks and clears a field
//! through the setter its row names (see [`crate::config::field_kinds`]).
//!
//! Adding a dotted alias here makes it accepted both when loading config
//! files and by `config set`, so new spellings are an explicit, reviewed
//! change rather than a side effect of merging lists.

use crate::config::field_kinds::ValueCheck::{Parse, With};
use crate::config::field_kinds::*;
use std::sync::{LazyLock, OnceLock};

#[derive(Clone, Copy)]
pub struct ConfigFieldMeta {
    /// Canonical flat name (the typed schema key).
    pub flat: &'static str,
    /// Settable through global `config set`.
    pub global: bool,
    /// Settable through project `config set`.
    pub project: bool,
    /// Dotted spellings, applied in this order when loading config files
    /// (a later alias overrides an earlier one for the same field).
    pub aliases: &'static [&'static str],
    /// `config inspect` source label: (dotted label path, label key).
    pub source: Option<(&'static str, &'static str)>,
    /// `config inspect` credits the file that sets the key, also when it sets
    /// the built-in value (DEV-1303), not the file whose value matches.
    pub by_file: bool,
    /// Participates in resolved-config validation, so a global change needs
    /// per-project revalidation.
    pub resolved_relevant: bool,
    /// Changing it can invalidate existing tasks.
    pub task_conflict: bool,
    /// Parses, stores and clears the value for `config set`.
    pub setter: Option<&'static dyn FieldSetter>,
    /// Checks a raw `config set` value before the setter runs.
    pub check: ValueCheck,
}

pub const fn field(flat: &'static str) -> ConfigFieldMeta {
    ConfigFieldMeta {
        flat,
        global: false,
        project: false,
        aliases: &[],
        source: None,
        by_file: false,
        resolved_relevant: false,
        task_conflict: false,
        setter: None,
        check: ValueCheck::None,
    }
}

impl ConfigFieldMeta {
    pub const fn both(mut self) -> Self {
        self.global = true;
        self.project = true;
        self
    }
    pub const fn global(mut self) -> Self {
        self.global = true;
        self
    }
    pub const fn project(mut self) -> Self {
        self.project = true;
        self
    }
    pub const fn aliases(mut self, aliases: &'static [&'static str]) -> Self {
        self.aliases = aliases;
        self
    }
    /// Source label whose label key is the flat name.
    pub const fn source(mut self, path: &'static str) -> Self {
        self.source = Some((path, self.flat));
        self
    }
    pub const fn source_as(mut self, path: &'static str, label_key: &'static str) -> Self {
        self.source = Some((path, label_key));
        self
    }
    pub const fn by_file(mut self) -> Self {
        self.by_file = true;
        self
    }
    pub const fn resolved(mut self) -> Self {
        self.resolved_relevant = true;
        self
    }
    pub const fn task_conflict(mut self) -> Self {
        self.task_conflict = true;
        self
    }
    pub const fn set(mut self, setter: &'static dyn FieldSetter) -> Self {
        self.setter = Some(setter);
        self
    }
    pub const fn check(mut self, check: ValueCheck) -> Self {
        self.check = check;
        self
    }
}

/// Core's catalog. Order is the order of the global settable-field listing.
/// Fields with neither scope are load-only (aliases) or inspect-only.
const CORE_FIELDS: &[ConfigFieldMeta] = &[
    field("project_name")
        .project()
        .aliases(&["config.project_name", "project.id", "project.name"])
        .set(&Setter::new(raw_text).project(Unset::Never, Some, Slot::Plain(|p| &mut p.project_name)))
        .check(With(check_name_length)),
    field("review_reviewers")
        .project()
        .aliases(&["review.reviewers"])
        .source("review.reviewers")
        .set(&Setter::new(reviewers).project(Unset::Blank, Some, Slot::Top(|p| &mut p.review_reviewers)))
        .check(With(check_reviewers)),
    field("server_port")
        .global()
        .aliases(&["server.port"])
        .source("server.port")
        .set(&Setter::global_only(port, |g| &mut g.server_port))
        .check(With(check_port)),
    field("server_public_url")
        .global()
        .aliases(&["server.public_url"])
        .source("server.public_url")
        .set(&Setter::global_only(public_url, |g| &mut g.server_public_url))
        .check(Parse),
    field("server_serve").global().aliases(&["server.serve"]).set(&Setter::global_only(serve_folders, |g| &mut g.server_serve)).check(Parse),
    field("server_trusted_services").aliases(&["server.trusted_services"]).by_file(),
    field("default_project")
        .global()
        .aliases(&["default.project"])
        .source("default.project")
        .set(&Setter::global_only(project_prefix, |g| &mut g.default_project))
        .check(With(check_project_prefix)),
    field("default_assignee")
        .both()
        .aliases(&["default.assignee"])
        .source("default.assignee")
        .set(&Setter::new(raw_optional_text).global(|g| &mut g.default_assignee).project(Unset::Never, same, Slot::Top(|p| &mut p.default_assignee)))
        .check(With(check_name_length)),
    field("default_reporter")
        .both()
        .aliases(&["default.reporter"])
        .source("default.reporter")
        .set(&Setter::new(raw_optional_text).global(|g| &mut g.default_reporter).project(Unset::Never, same, Slot::Top(|p| &mut p.default_reporter)))
        .check(With(check_name_length)),
    field("default_tags")
        .both()
        .aliases(&["default.tags"])
        .source("default.tags")
        .resolved()
        .set(&list(|g| &mut g.default_tags, |p| &mut p.default_tags))
        .check(With(check_values_within::<50>)),
    field("members")
        .both()
        .aliases(&["default.members", "members"])
        .source("members")
        .resolved()
        .set(&list(|g| &mut g.members, |p| &mut p.members))
        .check(With(check_members)),
    field("strict_members")
        .both()
        .aliases(&["default.strict_members"])
        .source("default.strict_members")
        .resolved()
        .set(&flag(|g| &mut g.strict_members, |p| &mut p.strict_members))
        .check(With(check_bool_unless_blank)),
    field("auto_populate_members")
        .both()
        .aliases(&["auto.populate_members"])
        .source("auto.populate_members")
        .set(&flag(|g| &mut g.auto_populate_members, |p| &mut p.auto_populate_members))
        .check(With(check_bool_unless_blank)),
    field("default_priority")
        .both()
        .aliases(&["default.priority"])
        .source("default.priority")
        .resolved()
        .set(&Setter::new(priority).global(|g| &mut g.default_priority).project(Unset::Blank, Some, Slot::Top(|p| &mut p.default_priority)))
        .check(With(check_priority)),
    field("default_status")
        .both()
        .aliases(&["default.status"])
        .source("default.status")
        .resolved()
        .set(&Setter::new(optional_status).global(|g| &mut g.default_status).project(Unset::Never, same, Slot::Top(|p| &mut p.default_status)))
        .check(Parse),
    field("tags")
        .both()
        .aliases(&["taxonomy.tags", "issue.tags"])
        .source_as("issue.tags", "issue_tags")
        .resolved()
        .set(&Setter::new(string_list).global(|g| &mut g.tags).project(Unset::Never, Some, Slot::Top(|p| &mut p.tags)))
        .check(With(check_values_within::<50>)),
    field("tag_properties")
        .both()
        .aliases(&["issue.tag_properties"])
        .source("issue.tag_properties")
        .set(&Setter::new(tag_properties).global(|g| &mut g.tag_properties).project(Unset::Never, non_empty, Slot::Top(|p| &mut p.tag_properties)))
        .check(Parse),
    field("custom_fields")
        .both()
        .aliases(&["custom.fields"])
        .source("custom.fields")
        .set(&Setter::new(custom_field_names).global(|g| &mut g.custom_fields).project(Unset::Never, Some, Slot::Top(|p| &mut p.custom_fields)))
        .check(With(check_values_within::<50>)),
    field("custom_field_properties")
        .both()
        .aliases(&["custom.field_properties"])
        .source("custom.field_properties")
        .set(&Setter::new(custom_field_properties).global(|g| &mut g.custom_field_properties).project(
            Unset::Never,
            non_empty,
            Slot::Top(|p| &mut p.custom_field_properties),
        ))
        .check(Parse),
    field("ui_custom_fields_from")
        .both()
        .aliases(&["ui.custom_fields_from"])
        .source("ui.custom_fields_from")
        .set(&Setter::new(custom_fields_from).global(|g| &mut g.ui_custom_fields_from).project(
            Unset::BlankOrInherit,
            Some,
            Slot::Top(|p| &mut p.ui_custom_fields_from),
        ))
        .check(With(check_custom_fields_from)),
    field("notifications_waiting_filter")
        .both()
        .aliases(&["notifications.waiting_filter"])
        .source("notifications.waiting_filter")
        .set(&Setter::new(optional_text).global(|g| &mut g.notifications_waiting_filter).project(
            Unset::Blank,
            same,
            Slot::Top(|p| &mut p.notifications_waiting_filter),
        ))
        .check(Parse),
    field("issue_states")
        .both()
        .aliases(&["issue.states"])
        .source("issue.states")
        .resolved()
        .task_conflict()
        .set(&token_list(statuses, |g| &mut g.issue_states, |p| &mut p.issue_states))
        .check(Parse),
    field("issue_done_states")
        .both()
        .aliases(&["issue.done_states"])
        .source("issue.done_states")
        .resolved()
        .set(&Setter::new(done_states).global(|g| &mut g.issue_done_states).project(Unset::Never, same, Slot::Top(|p| &mut p.issue_done_states)))
        .check(Parse),
    field("issue_waiting_states")
        .both()
        .aliases(&["issue.waiting_states"])
        .source("issue.waiting_states")
        .resolved()
        .set(&Setter::new(status_list).global(|g| &mut g.issue_waiting_states).project(Unset::Never, same, Slot::Top(|p| &mut p.issue_waiting_states)))
        .check(Parse),
    field("issue_blocked_states")
        .both()
        .aliases(&["issue.blocked_states"])
        .source("issue.blocked_states")
        .resolved()
        .set(&Setter::new(status_list).global(|g| &mut g.issue_blocked_states).project(Unset::Never, same, Slot::Top(|p| &mut p.issue_blocked_states)))
        .check(Parse),
    field("issue_work_states")
        .both()
        .aliases(&["issue.work_states"])
        .source("issue.work_states")
        .resolved()
        .set(&Setter::new(status_list).global(|g| &mut g.issue_work_states).project(Unset::Never, same, Slot::Top(|p| &mut p.issue_work_states)))
        .check(Parse),
    field("issue_merging_states")
        .both()
        .aliases(&["issue.merging_states"])
        .source("issue.merging_states")
        .resolved()
        .set(&Setter::new(status_list).global(|g| &mut g.issue_merging_states).project(Unset::Never, same, Slot::Top(|p| &mut p.issue_merging_states)))
        .check(Parse),
    field("issue_review_states")
        .both()
        .aliases(&["issue.review_states"])
        .source("issue.review_states")
        .resolved()
        .set(&Setter::new(status_list).global(|g| &mut g.issue_review_states).project(Unset::Never, same, Slot::Top(|p| &mut p.issue_review_states)))
        .check(Parse),
    field("issue_wont_do_states")
        .both()
        .aliases(&["issue.wont_do_states"])
        .source("issue.wont_do_states")
        .resolved()
        .set(&Setter::new(status_list).global(|g| &mut g.issue_wont_do_states).project(Unset::Never, same, Slot::Top(|p| &mut p.issue_wont_do_states)))
        .check(Parse),
    field("issue_types")
        .both()
        .aliases(&["issue.types"])
        .source("issue.types")
        .resolved()
        .task_conflict()
        .set(&token_list(types, |g| &mut g.issue_types, |p| &mut p.issue_types))
        .check(Parse),
    field("issue_bug_types")
        .both()
        .aliases(&["issue.bug_types"])
        .source("issue.bug_types")
        .resolved()
        .set(&Setter::new(bug_types).global(|g| &mut g.issue_bug_types).project(Unset::Never, same, Slot::Top(|p| &mut p.issue_bug_types)))
        .check(Parse),
    field("review_states")
        .both()
        .aliases(&["review.states"])
        .source("review.states")
        .resolved()
        .set(&Setter::new(status_list).global(|g| &mut g.review_states).project(Unset::Never, same, Slot::Top(|p| &mut p.review_states)))
        .check(Parse),
    field("issue_priorities")
        .both()
        .aliases(&["issue.priorities"])
        .source("issue.priorities")
        .resolved()
        .task_conflict()
        .set(&token_list(priorities, |g| &mut g.issue_priorities, |p| &mut p.issue_priorities))
        .check(Parse),
    field("auto_set_reporter")
        .both()
        .aliases(&["auto.set_reporter"])
        .source("auto.set_reporter")
        .set(&flag(|g| &mut g.auto_set_reporter, |p| &mut p.auto_set_reporter))
        .check(With(check_bool_unless_blank)),
    field("auto_reciprocal_relationships")
        .both()
        .aliases(&["auto.reciprocal_relationships"])
        .source("auto.reciprocal_relationships")
        .set(&flag(|g| &mut g.auto_reciprocal_relationships, |p| &mut p.auto_reciprocal_relationships))
        .check(With(check_bool_unless_blank)),
    field("auto_link_mentions")
        .both()
        .aliases(&["auto.link_mentions"])
        .source("auto.link_mentions")
        .set(&flag(|g| &mut g.auto_link_mentions, |p| &mut p.auto_link_mentions))
        .check(With(check_bool_unless_blank)),
    field("auto_assign_on_status")
        .both()
        .aliases(&["auto.assign_on_status"])
        .source("auto.assign_on_status")
        .set(&flag(|g| &mut g.auto_assign_on_status, |p| &mut p.auto_assign_on_status))
        .check(With(check_bool_unless_blank)),
    field("auto_codeowners_assign")
        .both()
        .aliases(&["auto.codeowners_assign"])
        .source("auto.codeowners_assign")
        .set(&flag(|g| &mut g.auto_codeowners_assign, |p| &mut p.auto_codeowners_assign))
        .check(With(check_bool_unless_blank)),
    field("auto_tags_from_path")
        .both()
        .aliases(&["auto.tags_from_path"])
        .source("auto.tags_from_path")
        .set(&flag(|g| &mut g.auto_tags_from_path, |p| &mut p.auto_tags_from_path))
        .check(With(check_bool_unless_blank)),
    field("auto_branch_infer_type")
        .both()
        .aliases(&["auto.branch_infer_type"])
        .source("auto.branch_infer_type")
        .set(&flag(|g| &mut g.auto_branch_infer_type, |p| &mut p.auto_branch_infer_type))
        .check(With(check_bool_unless_blank)),
    field("auto_branch_infer_status")
        .both()
        .aliases(&["auto.branch_infer_status"])
        .source("auto.branch_infer_status")
        .set(&flag(|g| &mut g.auto_branch_infer_status, |p| &mut p.auto_branch_infer_status))
        .check(With(check_bool_unless_blank)),
    field("auto_branch_infer_priority")
        .both()
        .aliases(&["auto.branch_infer_priority"])
        .source("auto.branch_infer_priority")
        .set(&flag(|g| &mut g.auto_branch_infer_priority, |p| &mut p.auto_branch_infer_priority))
        .check(With(check_bool_unless_blank)),
    field("auto_identity")
        .both()
        .aliases(&["auto.identity"])
        .source("auto.identity")
        .set(&flag(|g| &mut g.auto_identity, |p| &mut p.auto_identity))
        .check(With(check_bool_unless_blank)),
    field("auto_identity_git")
        .both()
        .aliases(&["auto.identity_git"])
        .source("auto.identity_git")
        .set(&flag(|g| &mut g.auto_identity_git, |p| &mut p.auto_identity_git))
        .check(With(check_bool_unless_blank)),
    field("scan_signal_words")
        .both()
        .aliases(&["scan.signal_words"])
        .source("scan.signal_words")
        .set(&list(|g| &mut g.scan_signal_words, |p| &mut p.scan_signal_words))
        .check(With(check_values_within::<100>)),
    field("scan_ticket_patterns")
        .both()
        .aliases(&["scan.ticket_patterns"])
        .source("scan.ticket_patterns")
        .set(&Setter::new(csv_optional).global(|g| &mut g.scan_ticket_patterns).project(Unset::Never, same, Slot::Top(|p| &mut p.scan_ticket_patterns)))
        .check(With(check_values_within::<100>)),
    field("scan_enable_ticket_words")
        .both()
        .aliases(&["scan.enable_ticket_words"])
        .source("scan.enable_ticket_words")
        .set(&flag(|g| &mut g.scan_enable_ticket_words, |p| &mut p.scan_enable_ticket_words))
        .check(With(check_bool_unless_blank)),
    field("scan_enable_mentions")
        .both()
        .aliases(&["scan.enable_mentions"])
        .source("scan.enable_mentions")
        .set(&flag(|g| &mut g.scan_enable_mentions, |p| &mut p.scan_enable_mentions))
        .check(With(check_bool_unless_blank)),
    field("scan_strip_attributes")
        .both()
        .aliases(&["scan.strip_attributes"])
        .source("scan.strip_attributes")
        .set(&flag(|g| &mut g.scan_strip_attributes, |p| &mut p.scan_strip_attributes))
        .check(With(check_bool_unless_blank)),
    field("branch_type_aliases")
        .both()
        .aliases(&["branch.type_aliases"])
        .source("branch.type_aliases")
        .resolved()
        .set(&alias_map(type_aliases, |g| &mut g.branch_type_aliases, |p| &mut p.branch_type_aliases))
        .check(Parse),
    field("branch_status_aliases")
        .both()
        .aliases(&["branch.status_aliases"])
        .source("branch.status_aliases")
        .resolved()
        .set(&alias_map(status_aliases, |g| &mut g.branch_status_aliases, |p| &mut p.branch_status_aliases))
        .check(Parse),
    field("branch_priority_aliases")
        .both()
        .aliases(&["branch.priority_aliases"])
        .source("branch.priority_aliases")
        .resolved()
        .set(&alias_map(priority_aliases, |g| &mut g.branch_priority_aliases, |p| &mut p.branch_priority_aliases))
        .check(Parse),
    field("attachments_dir")
        .both()
        .aliases(&["attachments.dir"])
        .source("attachments.dir")
        .set(&Setter::new(dir_text).global(|g| &mut g.attachments_dir).project(Unset::Blank, Some, Slot::Top(|p| &mut p.attachments_dir)))
        .check(With(check_dir_within::<512>)),
    field("attachments_max_upload_mb")
        .both()
        .aliases(&["attachments.max_upload_mb"])
        .source("attachments.max_upload_mb")
        .set(&Setter::new(upload_limit_mb).global(|g| &mut g.attachments_max_upload_mb).project(
            Unset::Blank,
            Some,
            Slot::Top(|p| &mut p.attachments_max_upload_mb),
        ))
        .check(Parse),
    field("sync_reports_dir")
        .both()
        .aliases(&["sync.reports_dir"])
        .source("sync.reports_dir")
        .set(&Setter::new(dir_text).global(|g| &mut g.sync_reports_dir).project(Unset::Blank, Some, Slot::Top(|p| &mut p.sync_reports_dir)))
        .check(With(check_dir_within::<200>)),
    field("sync_write_reports")
        .both()
        .aliases(&["sync.write_reports"])
        .source("sync.write_reports")
        .set(&flag(|g| &mut g.sync_write_reports, |p| &mut p.sync_write_reports))
        .check(With(check_bool)),
    field("remotes")
        .both()
        .aliases(&["sync.remotes"])
        .source("remotes")
        .by_file()
        .set(&Setter::new(remotes).global(|g| &mut g.remotes).project(Unset::Never, Some, Slot::Plain(|p| &mut p.remotes)).not_clearable())
        .check(Parse),
    field("auth_profiles").aliases(&["sync.auth_profiles"]),
    field("sprints_defaults_capacity_points")
        .global()
        .source("sprints.defaults.capacity_points")
        .set(&Setter::global_only(capacity_points, |g| &mut g.sprints.defaults.capacity_points))
        .check(With(check_sprint_capacity)),
    field("sprints_defaults_capacity_hours")
        .global()
        .source("sprints.defaults.capacity_hours")
        .set(&Setter::global_only(capacity_hours, |g| &mut g.sprints.defaults.capacity_hours))
        .check(With(check_sprint_capacity)),
    field("sprints_defaults_length")
        .global()
        .source("sprints.defaults.length")
        .set(&Setter::global_only(sprint_length, |g| &mut g.sprints.defaults.length))
        .check(Parse),
    field("sprints_defaults_overdue_after")
        .global()
        .source("sprints.defaults.overdue_after")
        .set(&Setter::global_only(sprint_overdue_after, |g| &mut g.sprints.defaults.overdue_after))
        .check(Parse),
    field("sprints_notifications_enabled")
        .global()
        .source("sprints.notifications.enabled")
        .set(&global_flag(|g| &mut g.sprints.notifications.enabled))
        .check(With(check_bool_unless_blank)),
    field("web_ui_path").global().set(&Setter::global_only(trimmed_optional_text, |g| &mut g.web_ui_path)),
    field("instance").global().set(&global_text(|g| &mut g.instance)),
    field("repos").global().set(&Setter::global_only(repos, |g| &mut g.repos)).check(Parse),
    field("ui_theme").global().aliases(&["ui.theme"]).source("ui.theme").by_file().set(&branding(|g| &mut g.ui_theme)).check(Parse),
    field("ui_name").global().aliases(&["ui.name"]).source("ui.name").by_file().set(&branding(|g| &mut g.ui_name)).check(Parse),
    field("ui_logo").global().aliases(&["ui.logo"]).source("ui.logo").by_file().set(&branding(|g| &mut g.ui_logo)).check(Parse),
    field("ui_logo_dark").global().aliases(&["ui.logo_dark"]).source("ui.logo_dark").by_file().set(&branding(|g| &mut g.ui_logo_dark)).check(Parse),
    field("ui_icon").global().aliases(&["ui.icon"]).source("ui.icon").by_file().set(&branding(|g| &mut g.ui_icon)).check(Parse),
    field("ui_theme_file")
        .global()
        .aliases(&["ui.theme_file"])
        .source("ui.theme_file")
        .by_file()
        .set(&Setter::global_only(theme_file, |g| &mut g.ui_theme_file))
        .check(Parse),
];

/// The catalog: core's fields with the registered section's (DEV-1506), each
/// group of these after the core field it names.
pub fn config_fields() -> &'static [ConfigFieldMeta] {
    static ALL: OnceLock<Vec<ConfigFieldMeta>> = OnceLock::new();
    let Some(section) = crate::config::section::section() else {
        return CORE_FIELDS;
    };
    ALL.get_or_init(|| {
        let groups = section.fields();
        let mut all = Vec::new();
        for meta in CORE_FIELDS {
            all.push(*meta);
            for (_, rows) in groups.iter().filter(|(after, _)| *after == meta.flat) {
                all.extend_from_slice(rows);
            }
        }
        all
    })
}

/// The settable flat names of a catalog in one scope.
fn settable(fields: &[ConfigFieldMeta], is_global: bool) -> Vec<&'static str> {
    fields.iter().filter(|meta| if is_global { meta.global } else { meta.project }).map(|meta| meta.flat).collect()
}

/// Canonical flat names settable through `config set` in the given scope.
pub fn settable_fields(is_global: bool) -> &'static [&'static str] {
    static CORE: LazyLock<[Vec<&'static str>; 2]> = LazyLock::new(|| [settable(CORE_FIELDS, false), settable(CORE_FIELDS, true)]);
    static ALL: OnceLock<[Vec<&'static str>; 2]> = OnceLock::new();
    let lists = if crate::config::section::section().is_some() {
        ALL.get_or_init(|| [settable(config_fields(), false), settable(config_fields(), true)])
    } else {
        &CORE
    };
    &lists[usize::from(is_global)]
}

/// Every (dotted alias, flat field) pair, in config-file application order.
pub fn alias_paths() -> impl Iterator<Item = (&'static str, &'static str)> {
    config_fields().iter().flat_map(|meta| meta.aliases.iter().map(move |alias| (*alias, meta.flat)))
}

/// Flat field a dotted alias maps to, if any.
pub fn flat_for_alias(alias: &str) -> Option<&'static str> {
    alias_paths().find(|(dotted, _)| *dotted == alias).map(|(_, flat)| flat)
}

pub(crate) fn lookup(flat: &str) -> Option<&'static ConfigFieldMeta> {
    config_fields().iter().find(|meta| meta.flat == flat)
}

/// The value at a dotted YAML `path` in a serialized config (DEV-1510): the
/// field the path names, a key inside a field (`agent.worktree.dir`), else
/// the nested path itself (`sprints.defaults.length`). Null is absent.
pub(crate) fn value_at<'a>(config: &'a serde_yaml_ng::Value, path: &str) -> Option<&'a serde_yaml_ng::Value> {
    let walk = |level: &'a serde_yaml_ng::Value, rest: &str| rest.split('.').try_fold(level, |level, key| level.get(key));
    let named = flat_for_alias(path).or_else(|| lookup(path).map(|meta| meta.flat)).and_then(|flat| config.get(flat));
    let found = named.or_else(|| {
        path.match_indices('.')
            .rev()
            .find_map(|(dot, _)| flat_for_alias(&path[..dot]).and_then(|flat| config.get(flat)).map(|field| walk(field, &path[dot + 1..])))
            .unwrap_or_else(|| walk(config, path))
    });
    found.filter(|value| !value.is_null())
}

impl ConfigFieldMeta {
    /// This field's value in a serialized config: its flat key, else its
    /// source path. Null is absent.
    pub(crate) fn value_in<'a>(&self, config: &'a serde_yaml_ng::Value) -> Option<&'a serde_yaml_ng::Value> {
        match config.get(self.flat) {
            Some(value) => Some(value).filter(|value| !value.is_null()),
            None => self.source.and_then(|(path, _)| value_at(config, path)),
        }
    }
}

pub fn is_resolved_relevant(flat: &str) -> bool {
    lookup(flat).is_some_and(|meta| meta.resolved_relevant)
}

pub fn is_task_conflict_field(flat: &str) -> bool {
    lookup(flat).is_some_and(|meta| meta.task_conflict)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::{BTreeSet, HashMap};

    // Literal catalogs as they stood before DEV-113. The derived views must
    // keep accepting and rejecting exactly these names.
    const LEGACY_GLOBAL: &[&str] = &[
        "server_port",
        "server_public_url",
        "server_serve",
        "default_project",
        "default_assignee",
        "default_reporter",
        "default_tags",
        "members",
        "strict_members",
        "auto_populate_members",
        "default_priority",
        "default_status",
        "tags",
        "tag_properties",
        "custom_fields",
        "custom_field_properties",
        "ui_custom_fields_from",
        "notifications_waiting_filter",
        "issue_states",
        "issue_done_states",
        "issue_waiting_states",
        "issue_blocked_states",
        "issue_work_states",
        "issue_merging_states",
        "issue_review_states",
        "issue_wont_do_states",
        "issue_types",
        "issue_bug_types",
        "review_states",
        "issue_priorities",
        "auto_set_reporter",
        "auto_reciprocal_relationships",
        "auto_link_mentions",
        "auto_assign_on_status",
        "auto_codeowners_assign",
        "auto_tags_from_path",
        "auto_branch_infer_type",
        "auto_branch_infer_status",
        "auto_branch_infer_priority",
        "auto_identity",
        "auto_identity_git",
        "scan_signal_words",
        "scan_ticket_patterns",
        "scan_enable_ticket_words",
        "scan_enable_mentions",
        "scan_strip_attributes",
        "branch_type_aliases",
        "branch_status_aliases",
        "branch_priority_aliases",
        "attachments_dir",
        "attachments_max_upload_mb",
        "sync_reports_dir",
        "sync_write_reports",
        "remotes",
        "sprints_defaults_capacity_points",
        "sprints_defaults_capacity_hours",
        "sprints_defaults_length",
        "sprints_defaults_overdue_after",
        "sprints_notifications_enabled",
        "web_ui_path",
        "instance",
        "repos",
        "ui_theme",
        "ui_name",
        "ui_logo",
        "ui_logo_dark",
        "ui_icon",
        "ui_theme_file",
    ];

    const LEGACY_PROJECT: &[&str] = &[
        "project_name",
        "review_reviewers",
        "default_assignee",
        "default_reporter",
        "default_tags",
        "members",
        "strict_members",
        "auto_populate_members",
        "default_priority",
        "default_status",
        "issue_states",
        "issue_done_states",
        "issue_waiting_states",
        "issue_blocked_states",
        "issue_work_states",
        "issue_merging_states",
        "issue_review_states",
        "issue_wont_do_states",
        "issue_types",
        "issue_bug_types",
        "review_states",
        "issue_priorities",
        "tags",
        "tag_properties",
        "custom_fields",
        "custom_field_properties",
        "ui_custom_fields_from",
        "notifications_waiting_filter",
        "auto_set_reporter",
        "auto_reciprocal_relationships",
        "auto_link_mentions",
        "auto_assign_on_status",
        "auto_codeowners_assign",
        "auto_tags_from_path",
        "auto_branch_infer_type",
        "auto_branch_infer_status",
        "auto_branch_infer_priority",
        "auto_identity",
        "auto_identity_git",
        "scan_signal_words",
        "scan_ticket_patterns",
        "scan_enable_ticket_words",
        "scan_enable_mentions",
        "scan_strip_attributes",
        "branch_type_aliases",
        "branch_status_aliases",
        "branch_priority_aliases",
        "attachments_dir",
        "attachments_max_upload_mb",
        "sync_reports_dir",
        "sync_write_reports",
        "remotes",
    ];

    const LEGACY_CONFIG_PATHS: &[(&str, &str)] = &[
        ("config.project_name", "project_name"),
        ("project.id", "project_name"),
        ("project.name", "project_name"),
        ("server.port", "server_port"),
        ("server.public_url", "server_public_url"),
        ("server.serve", "server_serve"),
        ("server.trusted_services", "server_trusted_services"),
        ("default.project", "default_project"),
        ("default.assignee", "default_assignee"),
        ("default.reporter", "default_reporter"),
        ("default.tags", "default_tags"),
        ("default.members", "members"),
        ("members", "members"),
        ("review.reviewers", "review_reviewers"),
        ("default.strict_members", "strict_members"),
        ("default.priority", "default_priority"),
        ("default.status", "default_status"),
        ("taxonomy.tags", "tags"),
        ("issue.tags", "tags"),
        ("issue.states", "issue_states"),
        ("issue.done_states", "issue_done_states"),
        ("issue.waiting_states", "issue_waiting_states"),
        ("issue.blocked_states", "issue_blocked_states"),
        ("issue.work_states", "issue_work_states"),
        ("issue.merging_states", "issue_merging_states"),
        ("issue.review_states", "issue_review_states"),
        ("issue.wont_do_states", "issue_wont_do_states"),
        ("issue.types", "issue_types"),
        ("issue.bug_types", "issue_bug_types"),
        ("review.states", "review_states"),
        ("issue.priorities", "issue_priorities"),
        ("custom.fields", "custom_fields"),
        ("custom.field_properties", "custom_field_properties"),
        ("ui.custom_fields_from", "ui_custom_fields_from"),
        ("notifications.waiting_filter", "notifications_waiting_filter"),
        ("scan.signal_words", "scan_signal_words"),
        ("scan.ticket_patterns", "scan_ticket_patterns"),
        ("scan.enable_ticket_words", "scan_enable_ticket_words"),
        ("scan.enable_mentions", "scan_enable_mentions"),
        ("scan.strip_attributes", "scan_strip_attributes"),
        ("auto.identity", "auto_identity"),
        ("auto.identity_git", "auto_identity_git"),
        ("auto.populate_members", "auto_populate_members"),
        ("auto.set_reporter", "auto_set_reporter"),
        ("auto.reciprocal_relationships", "auto_reciprocal_relationships"),
        ("auto.link_mentions", "auto_link_mentions"),
        ("auto.assign_on_status", "auto_assign_on_status"),
        ("auto.codeowners_assign", "auto_codeowners_assign"),
        ("auto.tags_from_path", "auto_tags_from_path"),
        ("auto.branch_infer_type", "auto_branch_infer_type"),
        ("auto.branch_infer_status", "auto_branch_infer_status"),
        ("auto.branch_infer_priority", "auto_branch_infer_priority"),
        ("branch.type_aliases", "branch_type_aliases"),
        ("branch.status_aliases", "branch_status_aliases"),
        ("issue.tag_properties", "tag_properties"),
        ("branch.priority_aliases", "branch_priority_aliases"),
        ("attachments.dir", "attachments_dir"),
        ("attachments.max_upload_mb", "attachments_max_upload_mb"),
        ("sync.reports_dir", "sync_reports_dir"),
        ("sync.write_reports", "sync_write_reports"),
        ("sync.remotes", "remotes"),
        ("sync.auth_profiles", "auth_profiles"),
        ("ui.theme", "ui_theme"),
        ("ui.name", "ui_name"),
        ("ui.logo", "ui_logo"),
        ("ui.logo_dark", "ui_logo_dark"),
        ("ui.icon", "ui_icon"),
        ("ui.theme_file", "ui_theme_file"),
    ];

    // (label path, label key, inspect key)
    const LEGACY_SOURCE_ENTRIES: &[(&str, &str, &str)] = &[
        ("server.port", "server_port", "server_port"),
        ("server.public_url", "server_public_url", "server_public_url"),
        ("default.project", "default_project", "default_project"),
        ("default.assignee", "default_assignee", "default_assignee"),
        ("default.reporter", "default_reporter", "default_reporter"),
        ("default.tags", "default_tags", "default_tags"),
        ("members", "members", "members"),
        ("review.reviewers", "review_reviewers", "review_reviewers"),
        ("default.strict_members", "strict_members", "strict_members"),
        ("default.priority", "default_priority", "default_priority"),
        ("default.status", "default_status", "default_status"),
        ("issue.states", "issue_states", "issue_states"),
        ("issue.done_states", "issue_done_states", "issue_done_states"),
        ("issue.waiting_states", "issue_waiting_states", "issue_waiting_states"),
        ("issue.blocked_states", "issue_blocked_states", "issue_blocked_states"),
        ("issue.work_states", "issue_work_states", "issue_work_states"),
        ("issue.merging_states", "issue_merging_states", "issue_merging_states"),
        ("issue.review_states", "issue_review_states", "issue_review_states"),
        ("issue.wont_do_states", "issue_wont_do_states", "issue_wont_do_states"),
        ("issue.types", "issue_types", "issue_types"),
        ("issue.bug_types", "issue_bug_types", "issue_bug_types"),
        ("review.states", "review_states", "review_states"),
        ("issue.priorities", "issue_priorities", "issue_priorities"),
        ("issue.tags", "issue_tags", "tags"),
        ("issue.tag_properties", "tag_properties", "tag_properties"),
        ("custom.fields", "custom_fields", "custom_fields"),
        ("custom.field_properties", "custom_field_properties", "custom_field_properties"),
        ("ui.custom_fields_from", "ui_custom_fields_from", "ui_custom_fields_from"),
        ("notifications.waiting_filter", "notifications_waiting_filter", "notifications_waiting_filter"),
        ("scan.signal_words", "scan_signal_words", "scan_signal_words"),
        ("scan.ticket_patterns", "scan_ticket_patterns", "scan_ticket_patterns"),
        ("scan.enable_ticket_words", "scan_enable_ticket_words", "scan_enable_ticket_words"),
        ("scan.enable_mentions", "scan_enable_mentions", "scan_enable_mentions"),
        ("scan.strip_attributes", "scan_strip_attributes", "scan_strip_attributes"),
        ("auto.populate_members", "auto_populate_members", "auto_populate_members"),
        ("auto.set_reporter", "auto_set_reporter", "auto_set_reporter"),
        ("auto.reciprocal_relationships", "auto_reciprocal_relationships", "auto_reciprocal_relationships"),
        ("auto.link_mentions", "auto_link_mentions", "auto_link_mentions"),
        ("auto.assign_on_status", "auto_assign_on_status", "auto_assign_on_status"),
        ("auto.codeowners_assign", "auto_codeowners_assign", "auto_codeowners_assign"),
        ("auto.tags_from_path", "auto_tags_from_path", "auto_tags_from_path"),
        ("auto.branch_infer_type", "auto_branch_infer_type", "auto_branch_infer_type"),
        ("auto.branch_infer_status", "auto_branch_infer_status", "auto_branch_infer_status"),
        ("auto.branch_infer_priority", "auto_branch_infer_priority", "auto_branch_infer_priority"),
        ("auto.identity", "auto_identity", "auto_identity"),
        ("auto.identity_git", "auto_identity_git", "auto_identity_git"),
        ("attachments.dir", "attachments_dir", "attachments_dir"),
        ("attachments.max_upload_mb", "attachments_max_upload_mb", "attachments_max_upload_mb"),
        ("sync.reports_dir", "sync_reports_dir", "sync_reports_dir"),
        ("sync.write_reports", "sync_write_reports", "sync_write_reports"),
        ("sprints.defaults.capacity_points", "sprints_defaults_capacity_points", "sprints_defaults_capacity_points"),
        ("sprints.defaults.capacity_hours", "sprints_defaults_capacity_hours", "sprints_defaults_capacity_hours"),
        ("sprints.defaults.length", "sprints_defaults_length", "sprints_defaults_length"),
        ("sprints.defaults.overdue_after", "sprints_defaults_overdue_after", "sprints_defaults_overdue_after"),
        ("sprints.notifications.enabled", "sprints_notifications_enabled", "sprints_notifications_enabled"),
        ("branch.type_aliases", "branch_type_aliases", "branch_type_aliases"),
        ("branch.status_aliases", "branch_status_aliases", "branch_status_aliases"),
        ("branch.priority_aliases", "branch_priority_aliases", "branch_priority_aliases"),
        ("remotes", "remotes", "remotes"),
        ("ui.theme", "ui_theme", "ui_theme"),
        ("ui.name", "ui_name", "ui_name"),
        ("ui.logo", "ui_logo", "ui_logo"),
        ("ui.logo_dark", "ui_logo_dark", "ui_logo_dark"),
        ("ui.icon", "ui_icon", "ui_icon"),
        ("ui.theme_file", "ui_theme_file", "ui_theme_file"),
    ];

    fn set<'a>(items: impl IntoIterator<Item = &'a str>) -> BTreeSet<&'a str> {
        items.into_iter().collect()
    }

    #[test]
    fn global_settable_fields_match_legacy_list_in_order() {
        assert_eq!(settable_fields(true), LEGACY_GLOBAL);
    }

    #[test]
    fn project_settable_fields_match_legacy_list() {
        let derived = settable_fields(false);
        assert_eq!(derived.len(), LEGACY_PROJECT.len(), "no duplicates or extras");
        assert_eq!(set(derived.iter().copied()), set(LEGACY_PROJECT.iter().copied()));
    }

    #[test]
    fn alias_paths_match_legacy_table_with_per_field_order() {
        let derived: Vec<_> = alias_paths().collect();
        let mut expected: Vec<_> = LEGACY_CONFIG_PATHS.to_vec();
        let mut actual = derived.clone();
        expected.sort();
        actual.sort();
        assert_eq!(actual, expected);
        // Later aliases override earlier ones for the same field while
        // loading, so the relative order within a field must be preserved.
        let order = |pairs: &[(&'static str, &'static str)]| {
            let mut by_field: HashMap<&str, Vec<&str>> = HashMap::new();
            for (alias, flat) in pairs {
                by_field.entry(flat).or_default().push(alias);
            }
            by_field
        };
        assert_eq!(order(&derived), order(LEGACY_CONFIG_PATHS));
    }

    #[test]
    fn source_entries_match_legacy_table() {
        let derived: BTreeSet<(&str, &str, &str)> =
            config_fields().iter().filter_map(|meta| meta.source.map(|(path, label)| (path, label, meta.flat))).collect();
        let expected: BTreeSet<_> = LEGACY_SOURCE_ENTRIES.iter().copied().collect();
        assert_eq!(derived, expected);
    }

    #[test]
    fn validation_flags_match_legacy_sets() {
        let resolved: BTreeSet<_> = config_fields().iter().filter(|meta| meta.resolved_relevant).map(|meta| meta.flat).collect();
        assert_eq!(
            resolved,
            set([
                "issue_states",
                "issue_done_states",
                "issue_waiting_states",
                "issue_blocked_states",
                "issue_work_states",
                "issue_merging_states",
                "issue_review_states",
                "issue_wont_do_states",
                "issue_types",
                "issue_bug_types",
                "review_states",
                "issue_priorities",
                "tags",
                "default_tags",
                "default_priority",
                "default_status",
                "members",
                "strict_members",
                "branch_type_aliases",
                "branch_status_aliases",
                "branch_priority_aliases",
            ])
        );
        let conflicts: BTreeSet<_> = config_fields().iter().filter(|meta| meta.task_conflict).map(|meta| meta.flat).collect();
        assert_eq!(conflicts, set(["issue_states", "issue_types", "issue_priorities"]));
    }

    #[test]
    fn config_set_accepts_catalog_names_only_in_their_scopes() {
        use crate::config::operations::{canonicalize_field_name, is_global_only_field_name};
        for meta in config_fields() {
            for (is_global, allowed) in [(true, meta.global), (false, meta.project)] {
                for name in std::iter::once(meta.flat).chain(meta.aliases.iter().copied()) {
                    let result = canonicalize_field_name(name, is_global);
                    if allowed {
                        assert_eq!(result.ok().as_deref(), Some(meta.flat), "{name} global={is_global}");
                    } else {
                        assert!(result.is_err(), "{name} must be rejected for global={is_global}");
                    }
                }
            }
            let global_only = meta.global && !meta.project;
            assert_eq!(is_global_only_field_name(meta.flat).is_some(), global_only, "{} global-only promotion", meta.flat);
            // Inspect label paths are display names, not accepted spellings,
            // unless they are also listed as aliases.
            if let Some((path, _)) = meta.source
                && path != meta.flat
                && !meta.aliases.contains(&path)
            {
                assert!(canonicalize_field_name(path, true).is_err(), "{path}");
                assert!(canonicalize_field_name(path, false).is_err(), "{path}");
            }
        }
    }

    #[test]
    fn catalog_invariants_hold() {
        let mut flats = BTreeSet::new();
        let mut aliases = BTreeSet::new();
        let mut paths = BTreeSet::new();
        for meta in config_fields() {
            assert!(flats.insert(meta.flat), "duplicate field {}", meta.flat);
            for alias in meta.aliases {
                assert!(aliases.insert(*alias), "alias {alias} maps to two fields");
            }
            if let Some((path, _)) = meta.source {
                assert!(paths.insert(path), "duplicate source path {path}");
                assert!(!path.contains('-'), "{path}: `config show` prints it, and a config file spells keys with underscores");
            }
            // Task-conflict fields are always revalidated.
            assert!(!meta.task_conflict || meta.resolved_relevant);
            // Every field is reachable somehow.
            assert!(meta.global || meta.project || !meta.aliases.is_empty() || meta.source.is_some(), "{} has no role", meta.flat);
        }
    }

    /// A field's setter writes exactly the scopes its row makes settable.
    #[test]
    fn setters_match_the_settable_scopes() {
        use crate::config::types::{GlobalConfig, ProjectConfig};
        for meta in config_fields() {
            let Some(setter) = meta.setter else {
                assert!(!meta.global && !meta.project, "{} is settable but has no setter", meta.flat);
                continue;
            };
            let global = setter.set_global(&mut GlobalConfig::default(), meta.flat, "").is_some();
            let project = setter.set_project(&mut ProjectConfig::new("PRJ".into()), meta.flat, "").is_some();
            assert_eq!((global, project), (meta.global, meta.project), "{}: setter scopes differ from the row", meta.flat);
        }
    }
}
