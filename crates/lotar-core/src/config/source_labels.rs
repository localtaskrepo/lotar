use crate::config::env_overrides::capture_env_override_snapshot;
use crate::config::resolution::LayerKeys;
use crate::config::types::{GlobalConfig, ProjectConfig, ResolvedConfig};
use std::collections::{HashMap, HashSet};
use std::sync::LazyLock;

#[derive(Clone, Copy, Debug)]
pub struct ConfigSourceEntry {
    pub path: &'static str,
    pub label_key: &'static str,
    pub inspect_key: &'static str,
}

static CONFIG_SOURCE_ENTRIES: LazyLock<Vec<ConfigSourceEntry>> = LazyLock::new(|| {
    crate::config::fields::CONFIG_FIELDS
        .iter()
        .filter_map(|meta| meta.source.map(|(path, label_key)| ConfigSourceEntry { path, label_key, inspect_key: meta.flat }))
        .collect()
});

/// Fields with a `config inspect` source label, derived from the field catalog.
pub fn config_source_entries() -> &'static [ConfigSourceEntry] {
    &CONFIG_SOURCE_ENTRIES
}

pub fn populate_source_labels<F>(labels: &mut HashMap<String, String>, mut resolver: F)
where
    F: FnMut(&ConfigSourceEntry) -> String,
{
    for entry in config_source_entries() {
        labels.insert(entry.path.to_string(), resolver(entry));
    }
}

fn scope_for_global_value<T>(
    resolved_value: &T,
    home_value: Option<&T>,
    global_value: Option<&T>,
    instance_value: Option<&T>,
    default_value: &T,
    home_lowest: bool,
) -> &'static str
where
    T: PartialEq,
{
    if !home_lowest && home_value.is_some_and(|value| value == resolved_value) {
        return "home";
    }

    if global_value.is_some_and(|value| value == resolved_value && value != default_value) {
        return "global";
    }

    if instance_value.is_some_and(|value| value == resolved_value && value != default_value) {
        return "instance";
    }

    // In a served folder, home ranks below the repository and the instance (DEV-1031).
    if home_lowest && home_value.is_some_and(|value| value == resolved_value) {
        return "home";
    }

    "default"
}

struct GlobalScopeContext<'a> {
    base_config: &'a ResolvedConfig,
    global_cfg: &'a Option<GlobalConfig>,
    home_cfg: &'a Option<GlobalConfig>,
    /// The instance layer of a served folder (DEV-1031).
    instance_cfg: &'a Option<GlobalConfig>,
    home_lowest: bool,
    env_resolved: &'a ResolvedConfig,
    env_applied: &'a HashSet<&'static str>,
    global_port_explicit: bool,
    home_keys: LayerKeys,
    /// Keys the folder's own and the instance's config files set.
    global_keys: LayerKeys,
    instance_keys: LayerKeys,
    /// The folder's path is known: those key sets are read.
    keys_read: bool,
}

impl<'a> GlobalScopeContext<'a> {
    fn new(
        base_config: &'a ResolvedConfig,
        layers: Layers<'a>,
        env_resolved: &'a ResolvedConfig,
        env_applied: &'a HashSet<&'static str>,
        global_port_explicit: bool,
    ) -> Self {
        let Layers { global: global_cfg, home: home_cfg, instance: instance_cfg, home_lowest, tasks_dir } = layers;
        let home_keys = if home_cfg.is_some() { crate::config::resolution::home_layer_keys() } else { LayerKeys::default() };
        let file_keys =
            |root: Option<std::path::PathBuf>| root.map(|root| LayerKeys::from_file(&crate::utils::paths::global_config_path(&root))).unwrap_or_default();
        let global_keys = file_keys(tasks_dir.filter(|_| global_cfg.is_some()).map(std::path::Path::to_path_buf));
        let instance_keys = tasks_dir.filter(|_| instance_cfg.is_some()).map(crate::config::instance::layer_keys).unwrap_or_default();
        Self {
            base_config,
            global_cfg,
            home_cfg,
            instance_cfg,
            home_lowest,
            env_resolved,
            env_applied,
            global_port_explicit,
            home_keys,
            global_keys,
            instance_keys,
            keys_read: tasks_dir.is_some(),
        }
    }

    fn global_label(&self, key: &str) -> &'static str {
        source_label_for_global(self, key)
    }
}

fn project_scope_with_global(
    key: &str,
    resolved_project: &ResolvedConfig,
    has_project_override: bool,
    values_differ: bool,
    context: &GlobalScopeContext<'_>,
) -> String {
    // Env outranks project config (DEV-404).
    if context.env_applied.iter().any(|candidate| *candidate == key) && env_value_matches(resolved_project, context.env_resolved, key) {
        return "env".to_string();
    }
    if has_project_override || values_differ { "project".to_string() } else { context.global_label(key).to_string() }
}

/// The config files a value can come from below env and CLI.
#[derive(Clone, Copy)]
pub struct Layers<'a> {
    pub global: &'a Option<GlobalConfig>,
    pub home: &'a Option<GlobalConfig>,
    /// The instance's config, for a folder an instance serves (DEV-1031).
    pub instance: &'a Option<GlobalConfig>,
    /// Home ranks below the repository and the instance: the folder is served.
    pub home_lowest: bool,
    /// The tasks folder, to credit the agent gates to the file that sets them
    /// (DEV-1303); without it, they are credited by value.
    pub tasks_dir: Option<&'a std::path::Path>,
}

pub fn build_global_source_labels(resolved: &ResolvedConfig, global_cfg: &Option<GlobalConfig>, home_cfg: &Option<GlobalConfig>) -> HashMap<String, String> {
    build_global_source_labels_with_port(resolved, Layers { global: global_cfg, home: home_cfg, instance: &None, home_lowest: false, tasks_dir: None }, false)
}

/// Like [`build_global_source_labels`], with the global config FILE's
/// explicit `server.port` presence supplied by the caller so an explicit
/// request for the built-in default port is credited to `global` instead of
/// being mislabeled `default` (which would contradict fallback eligibility).
pub fn build_global_source_labels_with_port(resolved: &ResolvedConfig, layers: Layers<'_>, global_port_explicit: bool) -> HashMap<String, String> {
    let snapshot = capture_env_override_snapshot();
    let env_resolved = &snapshot.resolved;
    let env_applied = snapshot.applied_keys();
    let context = GlobalScopeContext::new(resolved, layers, env_resolved, env_applied, global_port_explicit);
    let mut labels = HashMap::new();
    populate_source_labels(&mut labels, |entry| context.global_label(entry.label_key).to_string());
    // Profiles merge by name: each is credited to the file that defines it (DEV-1303).
    for name in resolved.agent_profiles_written.keys() {
        labels.insert(format!("agents.{name}"), agent_profile_label(name, layers).to_string());
    }
    insert_model_labels(&mut labels, resolved, layers);
    labels
}

/// The global-scope file that defines the profile `name`.
fn agent_profile_label(name: &str, layers: Layers<'_>) -> &'static str {
    defining_layer(layers, |cfg| cfg.agents.contains_key(name))
}

/// `agent.models.<name>`: the file that defines the name, or `env
/// LOTAR_MODEL_<NAME>` when that variable overrides it (DEV-1368). Global
/// and project scope label them alike: the names are global only.
fn insert_model_labels(labels: &mut HashMap<String, String>, resolved: &ResolvedConfig, layers: Layers<'_>) {
    for name in resolved.agent_models.keys() {
        let label = match crate::config::types::model_env_override(name) {
            Some((var, _)) => format!("env {var}"),
            None => defining_layer(layers, |cfg| cfg.agent_models.contains_key(name)).to_string(),
        };
        labels.insert(format!("agent.models.{name}"), label);
    }
}

/// The file that defines a by-name entry `defines` looks for.
fn defining_layer(layers: Layers<'_>, defines: impl Fn(&GlobalConfig) -> bool) -> &'static str {
    let defines = |cfg: &Option<GlobalConfig>| cfg.as_ref().is_some_and(&defines);
    if !layers.home_lowest && defines(layers.home) {
        "home"
    } else if defines(layers.global) {
        "global"
    } else if defines(layers.instance) {
        "instance"
    } else if defines(layers.home) {
        "home"
    } else {
        "default"
    }
}

pub fn build_project_source_labels(
    resolved_project: &ResolvedConfig,
    base_config: &ResolvedConfig,
    project_cfg: Option<&ProjectConfig>,
    global_cfg: &Option<GlobalConfig>,
    home_cfg: &Option<GlobalConfig>,
) -> HashMap<String, String> {
    build_project_source_labels_with_port(
        resolved_project,
        base_config,
        project_cfg,
        Layers { global: global_cfg, home: home_cfg, instance: &None, home_lowest: false, tasks_dir: None },
        false,
    )
}

/// Like [`build_project_source_labels`], with global-file `server.port`
/// presence supplied by the caller (see
/// [`build_global_source_labels_with_port`]).
pub fn build_project_source_labels_with_port(
    resolved_project: &ResolvedConfig,
    base_config: &ResolvedConfig,
    project_cfg: Option<&ProjectConfig>,
    layers: Layers<'_>,
    global_port_explicit: bool,
) -> HashMap<String, String> {
    let snapshot = capture_env_override_snapshot();
    let env_resolved = &snapshot.resolved;
    let env_applied = snapshot.applied_keys();
    let context = GlobalScopeContext::new(base_config, layers, env_resolved, env_applied, global_port_explicit);
    let mut labels = HashMap::new();
    populate_source_labels(&mut labels, |entry| source_label_for_project(entry.label_key, resolved_project, project_cfg, &context));
    // A project profile replaces a global one of the same name (DEV-1369).
    for name in resolved_project.agent_profiles_written.keys() {
        let in_project = project_cfg.and_then(|cfg| cfg.agents.as_ref()).is_some_and(|agents| agents.contains_key(name));
        let label = if in_project { "project" } else { agent_profile_label(name, layers) };
        labels.insert(format!("agents.{name}"), label.to_string());
    }
    insert_model_labels(&mut labels, resolved_project, layers);
    labels
}

pub fn collapse_label_to_scope(label: &str) -> &'static str {
    match label {
        "project" => "project",
        "global" | "instance" | "home" | "env" | "cli" => "global",
        _ => "built_in",
    }
}

fn source_label_for_global(context: &GlobalScopeContext<'_>, key: &str) -> &'static str {
    let resolved = context.base_config;
    let env_resolved = context.env_resolved;
    let env_applied = context.env_applied;
    // server_port: the winning layer gets the credit. The `--config`
    // override layer outranks env, so it is attributed before the env check;
    // the lower tiers keep the standard value matching, which attributes
    // correctly now that the resolved value itself honors layer presence.
    if key == "server_port"
        && let Some(port) = crate::config::resolution::active_cli_port_override()
        && port == resolved.server_port
    {
        return "cli";
    }

    let env_matches_key = env_applied.iter().any(|candidate| *candidate == key);
    if env_matches_key && env_value_matches(resolved, env_resolved, key) {
        return "env";
    }

    let defaults = GlobalConfig::default();
    // A key the home file doesn't set holds its default there: no credit (DEV-907).
    let home_field = config_source_entries().iter().find(|entry| entry.label_key == key).map_or(key, |entry| entry.inspect_key);
    let home = context.home_cfg.as_ref().filter(|_| context.home_keys.has(home_field));
    let global = context.global_cfg.as_ref();
    let instance = context.instance_cfg.as_ref();

    macro_rules! scope_field {
        ($field:ident) => {
            scope_for_global_value(
                &resolved.$field,
                home.map(|cfg| &cfg.$field),
                global.map(|cfg| &cfg.$field),
                instance.map(|cfg| &cfg.$field),
                &defaults.$field,
                context.home_lowest,
            )
        };
        ($field:ident $(.$rest:ident)+) => {
            scope_for_global_value(
                &resolved.$field $(.$rest)+,
                home.map(|cfg| &cfg.$field $(.$rest)+),
                global.map(|cfg| &cfg.$field $(.$rest)+),
                instance.map(|cfg| &cfg.$field $(.$rest)+),
                &defaults.$field $(.$rest)+,
                context.home_lowest,
            )
        };
    }

    match key {
        // server_port attributes by layer presence, never by value: an
        // explicit request for the built-in default number must credit the
        // requesting layer, and a default-valued parsed field from a file
        // that does not set the key must not steal credit.
        "server_port" => {
            if context.home_lowest {
                if context.global_port_explicit {
                    return "global";
                }
                if instance.is_some_and(|cfg| cfg.server_port == resolved.server_port) && resolved.server_port != defaults.server_port {
                    return "instance";
                }
            }
            if let Some(home_port) = crate::config::persistence::home_config_server_port().ok().flatten()
                && home_port == resolved.server_port
            {
                return "home";
            }
            if context.global_port_explicit {
                return "global";
            }
            if home.is_some_and(|cfg| cfg.server_port == resolved.server_port) && resolved.server_port != defaults.server_port {
                return "home";
            }
            if global.is_some_and(|cfg| cfg.server_port == resolved.server_port) && resolved.server_port != defaults.server_port {
                return "global";
            }
            "default"
        }
        "default_project" => scope_field!(default_project),
        "default_assignee" => scope_field!(default_assignee),
        "default_reporter" => scope_field!(default_reporter),
        "default_tags" => scope_field!(default_tags),
        "members" => scope_field!(members),
        "strict_members" => scope_field!(strict_members),
        "auto_populate_members" => scope_field!(auto_populate_members),
        "default_priority" => scope_field!(default_priority),
        "default_status" => scope_field!(default_status),
        "issue_states" => scope_field!(issue_states.values),
        "issue_done_states" => scope_field!(issue_done_states),
        "issue_types" => scope_field!(issue_types.values),
        "issue_priorities" => scope_field!(issue_priorities.values),
        "issue_tags" => scope_field!(tags.values),
        "custom_fields" => scope_field!(custom_fields.values),
        "scan_signal_words" => scope_field!(scan_signal_words),
        "scan_ticket_patterns" => scope_field!(scan_ticket_patterns),
        "scan_enable_ticket_words" => scope_field!(scan_enable_ticket_words),
        "scan_enable_mentions" => scope_field!(scan_enable_mentions),
        "scan_strip_attributes" => scope_field!(scan_strip_attributes),
        "auto_set_reporter" => scope_field!(auto_set_reporter),
        "auto_reciprocal_relationships" => scope_field!(auto_reciprocal_relationships),
        "auto_link_mentions" => scope_field!(auto_link_mentions),
        "auto_assign_on_status" => scope_field!(auto_assign_on_status),
        "auto_codeowners_assign" => scope_field!(auto_codeowners_assign),
        "auto_tags_from_path" => scope_field!(auto_tags_from_path),
        "auto_branch_infer_type" => scope_field!(auto_branch_infer_type),
        "auto_branch_infer_status" => scope_field!(auto_branch_infer_status),
        "auto_branch_infer_priority" => scope_field!(auto_branch_infer_priority),
        "auto_identity" => scope_field!(auto_identity),
        "auto_identity_git" => scope_field!(auto_identity_git),
        "attachments_dir" => scope_field!(attachments_dir),
        "attachments_max_upload_mb" => scope_field!(attachments_max_upload_mb),
        "agent_context_enabled" => scope_field!(agent_context_enabled),
        "agent_context_extension" => scope_field!(agent_context_extension),
        "sync_reports_dir" => scope_field!(sync_reports_dir),
        "sync_write_reports" => scope_field!(sync_write_reports),
        "agent_instructions" => scope_field!(agent_instructions),
        "agent_worktree_enabled" => scope_field!(agent_worktree.enabled),
        "agent_worktree_dir" => scope_field!(agent_worktree.dir),
        "agent_worktree_build_root" => scope_field!(agent_worktree.build_root),
        "agent_worktree_branch_prefix" => scope_field!(agent_worktree.branch_prefix),
        "agent_worktree_max_parallel_jobs" => scope_field!(agent_worktree.max_parallel_jobs),
        "agent_worktree_cleanup_on_done" => scope_field!(agent_worktree.cleanup_on_done),
        "agent_worktree_cleanup_on_failure" => scope_field!(agent_worktree.cleanup_on_failure),
        "agent_worktree_cleanup_on_cancel" => scope_field!(agent_worktree.cleanup_on_cancel),
        "agent_worktree_cleanup_delete_branches" => scope_field!(agent_worktree.cleanup_delete_branches),
        "agent_worktree_cleanup_ignored_files" => scope_field!(agent_worktree.cleanup_ignored_files),
        "agent_worktree_cleanup_paths" => scope_field!(agent_worktree.cleanup_paths),
        "agent_worktree_waiting_run" => scope_field!(agent_worktree.waiting_run),
        "agent_memory_gate" => scope_by_presence(context, key).unwrap_or_else(|| scope_field!(agent_memory_gate)),
        "agent_disk_gate" => scope_by_presence(context, key).unwrap_or_else(|| scope_field!(agent_disk_gate)),
        "agent_stall" => scope_by_presence(context, key).unwrap_or_else(|| scope_field!(agent_stall)),
        "agent_provider_gate" => scope_by_presence(context, key).unwrap_or_else(|| scope_field!(agent_provider_gate)),
        "agent_provider_health" => scope_by_presence(context, key).unwrap_or_else(|| scope_field!(agent_provider_health)),
        "agent_anomaly" => scope_by_presence(context, key).unwrap_or_else(|| scope_field!(agent_anomaly)),
        "agent_planner" => scope_by_presence(context, key).unwrap_or_else(|| scope_field!(agent_planner)),
        "agent_job_history" => scope_by_presence(context, key).unwrap_or_else(|| scope_field!(agent_job_history)),
        "sprints_defaults_capacity_points" => scope_for_global_value(
            &resolved.sprint_defaults.capacity_points,
            home.map(|cfg| &cfg.sprints.defaults.capacity_points),
            global.map(|cfg| &cfg.sprints.defaults.capacity_points),
            instance.map(|cfg| &cfg.sprints.defaults.capacity_points),
            &defaults.sprints.defaults.capacity_points,
            context.home_lowest,
        ),
        "sprints_defaults_capacity_hours" => scope_for_global_value(
            &resolved.sprint_defaults.capacity_hours,
            home.map(|cfg| &cfg.sprints.defaults.capacity_hours),
            global.map(|cfg| &cfg.sprints.defaults.capacity_hours),
            instance.map(|cfg| &cfg.sprints.defaults.capacity_hours),
            &defaults.sprints.defaults.capacity_hours,
            context.home_lowest,
        ),
        "sprints_defaults_length" => scope_for_global_value(
            &resolved.sprint_defaults.length,
            home.map(|cfg| &cfg.sprints.defaults.length),
            global.map(|cfg| &cfg.sprints.defaults.length),
            instance.map(|cfg| &cfg.sprints.defaults.length),
            &defaults.sprints.defaults.length,
            context.home_lowest,
        ),
        "sprints_defaults_overdue_after" => scope_for_global_value(
            &resolved.sprint_defaults.overdue_after,
            home.map(|cfg| &cfg.sprints.defaults.overdue_after),
            global.map(|cfg| &cfg.sprints.defaults.overdue_after),
            instance.map(|cfg| &cfg.sprints.defaults.overdue_after),
            &defaults.sprints.defaults.overdue_after,
            context.home_lowest,
        ),
        "sprints_notifications_enabled" => scope_for_global_value(
            &resolved.sprint_notifications.enabled,
            home.map(|cfg| &cfg.sprints.notifications.enabled),
            global.map(|cfg| &cfg.sprints.notifications.enabled),
            instance.map(|cfg| &cfg.sprints.notifications.enabled),
            &defaults.sprints.notifications.enabled,
            context.home_lowest,
        ),
        "branch_type_aliases" => scope_field!(branch_type_aliases),
        "branch_status_aliases" => scope_field!(branch_status_aliases),
        "tag_properties" => scope_field!(tag_properties),
        "custom_field_properties" => scope_field!(custom_field_properties),
        "ui_custom_fields_from" => scope_field!(ui_custom_fields_from),
        "branch_priority_aliases" => scope_field!(branch_priority_aliases),
        _ => "default",
    }
}

/// The file that sets `key`, in resolution order: an explicit built-in value
/// is still that file's (DEV-1303). `None` without the folder's path.
fn scope_by_presence(context: &GlobalScopeContext<'_>, key: &str) -> Option<&'static str> {
    if !context.keys_read {
        return None;
    }
    let home = context.home_cfg.is_some() && context.home_keys.has(key);
    let label = if !context.home_lowest && home {
        "home"
    } else if context.global_keys.has(key) {
        "global"
    } else if context.instance_keys.has(key) {
        "instance"
    } else if home {
        "home"
    } else {
        "default"
    };
    Some(label)
}

fn env_value_matches(resolved: &ResolvedConfig, env_resolved: &ResolvedConfig, key: &str) -> bool {
    macro_rules! env_equal {
        ($field:ident) => {
            env_resolved.$field == resolved.$field
        };
        ($field:ident $(.$rest:ident)+) => {
            env_resolved.$field $(.$rest)+ == resolved.$field $(.$rest)+
        };
    }

    match key {
        "server_port" => env_equal!(server_port),
        "default_project" => env_equal!(default_project),
        "default_assignee" => env_equal!(default_assignee),
        "default_reporter" => env_equal!(default_reporter),
        "default_tags" => env_equal!(default_tags),
        "members" => env_equal!(members),
        "strict_members" => env_equal!(strict_members),
        "auto_populate_members" => env_equal!(auto_populate_members),
        "default_priority" => env_equal!(default_priority),
        "default_status" => env_equal!(default_status),
        "issue_states" => env_equal!(issue_states.values),
        "issue_done_states" => env_equal!(issue_done_states),
        "issue_types" => env_equal!(issue_types.values),
        "issue_priorities" => env_equal!(issue_priorities.values),
        "issue_tags" => env_equal!(tags.values),
        "custom_fields" => env_equal!(custom_fields.values),
        "scan_signal_words" => env_equal!(scan_signal_words),
        "scan_ticket_patterns" => env_equal!(scan_ticket_patterns),
        "scan_enable_ticket_words" => env_equal!(scan_enable_ticket_words),
        "scan_enable_mentions" => env_equal!(scan_enable_mentions),
        "scan_strip_attributes" => env_equal!(scan_strip_attributes),
        "auto_set_reporter" => env_equal!(auto_set_reporter),
        "auto_reciprocal_relationships" => env_equal!(auto_reciprocal_relationships),
        "auto_link_mentions" => env_equal!(auto_link_mentions),
        "auto_assign_on_status" => env_equal!(auto_assign_on_status),
        "auto_codeowners_assign" => env_equal!(auto_codeowners_assign),
        "auto_tags_from_path" => env_equal!(auto_tags_from_path),
        "auto_branch_infer_type" => env_equal!(auto_branch_infer_type),
        "auto_branch_infer_status" => env_equal!(auto_branch_infer_status),
        "auto_branch_infer_priority" => env_equal!(auto_branch_infer_priority),
        "auto_identity" => env_equal!(auto_identity),
        "auto_identity_git" => env_equal!(auto_identity_git),
        "attachments_dir" => env_equal!(attachments_dir),
        "attachments_max_upload_mb" => env_equal!(attachments_max_upload_mb),
        "agent_context_enabled" => env_equal!(agent_context_enabled),
        "agent_context_extension" => env_equal!(agent_context_extension),
        "sync_reports_dir" => env_equal!(sync_reports_dir),
        "sync_write_reports" => env_equal!(sync_write_reports),
        "agent_instructions" => env_equal!(agent_instructions),
        "agent_worktree_enabled" => env_equal!(agent_worktree.enabled),
        "agent_worktree_dir" => env_equal!(agent_worktree.dir),
        "agent_worktree_build_root" => env_equal!(agent_worktree.build_root),
        "agent_worktree_branch_prefix" => env_equal!(agent_worktree.branch_prefix),
        "agent_worktree_max_parallel_jobs" => env_equal!(agent_worktree.max_parallel_jobs),
        "agent_worktree_cleanup_on_done" => env_equal!(agent_worktree.cleanup_on_done),
        "agent_worktree_cleanup_on_failure" => env_equal!(agent_worktree.cleanup_on_failure),
        "agent_worktree_cleanup_on_cancel" => env_equal!(agent_worktree.cleanup_on_cancel),
        "agent_worktree_cleanup_delete_branches" => env_equal!(agent_worktree.cleanup_delete_branches),
        "agent_worktree_cleanup_ignored_files" => env_equal!(agent_worktree.cleanup_ignored_files),
        "agent_worktree_cleanup_paths" => env_equal!(agent_worktree.cleanup_paths),
        "agent_worktree_waiting_run" => env_equal!(agent_worktree.waiting_run),
        "branch_type_aliases" => env_equal!(branch_type_aliases),
        "branch_status_aliases" => env_equal!(branch_status_aliases),
        "branch_priority_aliases" => env_equal!(branch_priority_aliases),
        "sprints_defaults_capacity_points" => {
            env_equal!(sprint_defaults.capacity_points)
        }
        "sprints_defaults_capacity_hours" => {
            env_equal!(sprint_defaults.capacity_hours)
        }
        "sprints_defaults_length" => env_equal!(sprint_defaults.length),
        "sprints_defaults_overdue_after" => env_equal!(sprint_defaults.overdue_after),
        "sprints_notifications_enabled" => env_equal!(sprint_notifications.enabled),
        _ => false,
    }
}

fn source_label_for_project(key: &str, resolved_project: &ResolvedConfig, project_cfg: Option<&ProjectConfig>, context: &GlobalScopeContext<'_>) -> String {
    let base_config = context.base_config;

    macro_rules! project_scope {
        ($key_literal:literal, $has_override:expr, $diff:expr) => {
            project_scope_with_global($key_literal, resolved_project, $has_override, $diff, context)
        };
    }

    match key {
        "default_project" => "project".to_string(),
        "review_reviewers" => {
            if project_cfg.is_some_and(|cfg| cfg.review_reviewers.is_some()) {
                "project".to_string()
            } else {
                "default".to_string()
            }
        }
        "default_assignee" => {
            let has_override = project_cfg.and_then(|pc| pc.default_assignee.as_ref()).is_some();
            let diff = resolved_project.default_assignee != base_config.default_assignee;
            project_scope!("default_assignee", has_override, diff)
        }
        "default_reporter" => {
            let has_override = project_cfg.and_then(|pc| pc.default_reporter.as_ref()).is_some();
            let diff = resolved_project.default_reporter != base_config.default_reporter;
            project_scope!("default_reporter", has_override, diff)
        }
        "default_priority" => {
            let has_override = project_cfg.and_then(|pc| pc.default_priority.as_ref()).is_some();
            let diff = resolved_project.default_priority != base_config.default_priority;
            project_scope!("default_priority", has_override, diff)
        }
        "default_status" => {
            let has_override = project_cfg.and_then(|pc| pc.default_status.as_ref()).is_some();
            let diff = resolved_project.default_status != base_config.default_status;
            project_scope!("default_status", has_override, diff)
        }
        "default_tags" => {
            let has_override = project_cfg.and_then(|pc| pc.default_tags.as_ref()).is_some();
            let diff = resolved_project.default_tags != base_config.default_tags;
            project_scope!("default_tags", has_override, diff)
        }
        "members" => {
            let has_override = project_cfg.and_then(|pc| pc.members.as_ref()).is_some();
            let diff = resolved_project.members != base_config.members;
            project_scope!("members", has_override, diff)
        }
        "strict_members" => {
            let has_override = project_cfg.and_then(|pc| pc.strict_members).is_some();
            let diff = resolved_project.strict_members != base_config.strict_members;
            project_scope!("strict_members", has_override, diff)
        }
        "auto_populate_members" => {
            let has_override = project_cfg.and_then(|pc| pc.auto_populate_members).is_some();
            let diff = resolved_project.auto_populate_members != base_config.auto_populate_members;
            project_scope!("auto_populate_members", has_override, diff)
        }
        "custom_fields" => {
            let has_override =
                project_cfg.and_then(|pc| pc.custom_fields.as_ref()).map(|fields| fields.values == resolved_project.custom_fields.values).unwrap_or(false);
            let diff = resolved_project.custom_fields.values != base_config.custom_fields.values;
            project_scope!("custom_fields", has_override, diff)
        }
        "issue_states" => {
            let has_override = project_cfg.and_then(|pc| pc.issue_states.as_ref()).is_some();
            let diff = resolved_project.issue_states.values != base_config.issue_states.values;
            project_scope!("issue_states", has_override, diff)
        }
        "issue_done_states" => {
            let has_override = project_cfg.and_then(|pc| pc.issue_done_states.as_ref()).is_some();
            let diff = resolved_project.issue_done_states != base_config.issue_done_states;
            project_scope!("issue_done_states", has_override, diff)
        }
        "issue_types" => {
            let has_override = project_cfg.and_then(|pc| pc.issue_types.as_ref()).is_some();
            let diff = resolved_project.issue_types.values != base_config.issue_types.values;
            project_scope!("issue_types", has_override, diff)
        }
        "issue_priorities" => {
            let has_override = project_cfg.and_then(|pc| pc.issue_priorities.as_ref()).is_some();
            let diff = resolved_project.issue_priorities.values != base_config.issue_priorities.values;
            project_scope!("issue_priorities", has_override, diff)
        }
        "issue_tags" => {
            let has_override = project_cfg.and_then(|pc| pc.tags.as_ref()).map(|tags| tags.values == resolved_project.tags.values).unwrap_or(false);
            let diff = resolved_project.tags.values != base_config.tags.values;
            project_scope!("issue_tags", has_override, diff)
        }
        "scan_signal_words" => {
            let has_override = project_cfg.and_then(|pc| pc.scan_signal_words.as_ref()).is_some();
            let diff = resolved_project.scan_signal_words != base_config.scan_signal_words;
            project_scope!("scan_signal_words", has_override, diff)
        }
        "scan_ticket_patterns" => {
            let has_override = project_cfg.and_then(|pc| pc.scan_ticket_patterns.as_ref()).is_some();
            let diff = resolved_project.scan_ticket_patterns != base_config.scan_ticket_patterns;
            project_scope!("scan_ticket_patterns", has_override, diff)
        }
        "scan_enable_ticket_words" => {
            let has_override = project_cfg.and_then(|pc| pc.scan_enable_ticket_words).is_some();
            let diff = resolved_project.scan_enable_ticket_words != base_config.scan_enable_ticket_words;
            project_scope!("scan_enable_ticket_words", has_override, diff)
        }
        "scan_enable_mentions" => {
            let has_override = project_cfg.and_then(|pc| pc.scan_enable_mentions).is_some();
            let diff = resolved_project.scan_enable_mentions != base_config.scan_enable_mentions;
            project_scope!("scan_enable_mentions", has_override, diff)
        }
        "scan_strip_attributes" => {
            let has_override = project_cfg.and_then(|pc| pc.scan_strip_attributes).is_some();
            let diff = resolved_project.scan_strip_attributes != base_config.scan_strip_attributes;
            project_scope!("scan_strip_attributes", has_override, diff)
        }
        "auto_set_reporter" => {
            let has_override = project_cfg.and_then(|pc| pc.auto_set_reporter).is_some();
            let diff = resolved_project.auto_set_reporter != base_config.auto_set_reporter;
            project_scope!("auto_set_reporter", has_override, diff)
        }
        "auto_reciprocal_relationships" => {
            let has_override = project_cfg.and_then(|pc| pc.auto_reciprocal_relationships).is_some();
            let diff = resolved_project.auto_reciprocal_relationships != base_config.auto_reciprocal_relationships;
            project_scope!("auto_reciprocal_relationships", has_override, diff)
        }
        "auto_link_mentions" => {
            let has_override = project_cfg.and_then(|pc| pc.auto_link_mentions).is_some();
            let diff = resolved_project.auto_link_mentions != base_config.auto_link_mentions;
            project_scope!("auto_link_mentions", has_override, diff)
        }
        "auto_assign_on_status" => {
            let has_override = project_cfg.and_then(|pc| pc.auto_assign_on_status).is_some();
            let diff = resolved_project.auto_assign_on_status != base_config.auto_assign_on_status;
            project_scope!("auto_assign_on_status", has_override, diff)
        }
        "auto_codeowners_assign"
        | "auto_tags_from_path"
        | "auto_branch_infer_type"
        | "auto_branch_infer_status"
        | "auto_branch_infer_priority"
        | "auto_identity"
        | "auto_identity_git"
        | "sprints_defaults_capacity_points"
        | "sprints_defaults_capacity_hours"
        | "sprints_defaults_length"
        | "sprints_defaults_overdue_after"
        | "sprints_notifications_enabled" => context.global_label(key).to_string(),
        "branch_type_aliases" => {
            let has_override = project_cfg.and_then(|pc| pc.branch_type_aliases.as_ref()).is_some();
            let diff = resolved_project.branch_type_aliases != base_config.branch_type_aliases;
            project_scope!("branch_type_aliases", has_override, diff)
        }
        "tag_properties" => {
            let has_override = project_cfg.and_then(|pc| pc.tag_properties.as_ref()).is_some();
            let diff = resolved_project.tag_properties != base_config.tag_properties;
            project_scope!("tag_properties", has_override, diff)
        }
        "custom_field_properties" => {
            let has_override = project_cfg.and_then(|pc| pc.custom_field_properties.as_ref()).is_some();
            let diff = resolved_project.custom_field_properties != base_config.custom_field_properties;
            project_scope!("custom_field_properties", has_override, diff)
        }
        "ui_custom_fields_from" => {
            let has_override = project_cfg.and_then(|pc| pc.ui_custom_fields_from).is_some();
            let diff = resolved_project.ui_custom_fields_from != base_config.ui_custom_fields_from;
            project_scope!("ui_custom_fields_from", has_override, diff)
        }
        "branch_status_aliases" => {
            let has_override = project_cfg.and_then(|pc| pc.branch_status_aliases.as_ref()).is_some();
            let diff = resolved_project.branch_status_aliases != base_config.branch_status_aliases;
            project_scope!("branch_status_aliases", has_override, diff)
        }
        "branch_priority_aliases" => {
            let has_override = project_cfg.and_then(|pc| pc.branch_priority_aliases.as_ref()).is_some();
            let diff = resolved_project.branch_priority_aliases != base_config.branch_priority_aliases;
            project_scope!("branch_priority_aliases", has_override, diff)
        }
        "attachments_dir" => {
            let has_override = project_cfg.and_then(|pc| pc.attachments_dir.as_ref()).is_some();
            let diff = resolved_project.attachments_dir != base_config.attachments_dir;
            project_scope!("attachments_dir", has_override, diff)
        }
        "attachments_max_upload_mb" => {
            let has_override = project_cfg.and_then(|pc| pc.attachments_max_upload_mb).is_some();
            let diff = resolved_project.attachments_max_upload_mb != base_config.attachments_max_upload_mb;
            project_scope!("attachments_max_upload_mb", has_override, diff)
        }
        "agent_context_enabled" => {
            let has_override = project_cfg.and_then(|pc| pc.agent_context_enabled).is_some();
            let diff = resolved_project.agent_context_enabled != base_config.agent_context_enabled;
            project_scope!("agent_context_enabled", has_override, diff)
        }
        "agent_context_extension" => {
            let has_override = project_cfg.and_then(|pc| pc.agent_context_extension.as_ref()).is_some();
            let diff = resolved_project.agent_context_extension != base_config.agent_context_extension;
            project_scope!("agent_context_extension", has_override, diff)
        }
        "sync_reports_dir" => {
            let has_override = project_cfg.and_then(|pc| pc.sync_reports_dir.as_ref()).is_some();
            let diff = resolved_project.sync_reports_dir != base_config.sync_reports_dir;
            project_scope!("sync_reports_dir", has_override, diff)
        }
        "sync_write_reports" => {
            let has_override = project_cfg.and_then(|pc| pc.sync_write_reports).is_some();
            let diff = resolved_project.sync_write_reports != base_config.sync_write_reports;
            project_scope!("sync_write_reports", has_override, diff)
        }
        "agent_instructions" => {
            let has_override = project_cfg.and_then(|pc| pc.agent_instructions.as_ref()).is_some();
            let diff = resolved_project.agent_instructions != base_config.agent_instructions;
            project_scope!("agent_instructions", has_override, diff)
        }
        "agent_worktree_enabled"
        | "agent_worktree_dir"
        | "agent_worktree_build_root"
        | "agent_worktree_branch_prefix"
        | "agent_worktree_max_parallel_jobs"
        | "agent_worktree_cleanup_on_done"
        | "agent_worktree_cleanup_on_failure"
        | "agent_worktree_cleanup_on_cancel"
        | "agent_worktree_cleanup_delete_branches"
        | "agent_worktree_cleanup_ignored_files"
        | "agent_worktree_cleanup_paths"
        | "agent_worktree_waiting_run" => {
            let has_override = project_cfg.and_then(|pc| pc.agent_worktree.as_ref()).is_some();
            let diff = resolved_project.agent_worktree != base_config.agent_worktree;
            project_scope!("agent_worktree", has_override, diff)
        }
        "server_port" => context.global_label(key).to_string(),
        _ => context.global_label(key).to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::collections::HashMap;

    #[test]
    fn global_labels_read_home_layer_keys_once_per_build() {
        use crate::config::resolution::HOME_LAYER_KEY_READS;
        let resolved = ResolvedConfig::from_global(GlobalConfig::default());
        let home = Some(GlobalConfig::default());
        HOME_LAYER_KEY_READS.with(|reads| reads.set(0));
        let labels =
            build_global_source_labels_with_port(&resolved, Layers { global: &None, home: &home, instance: &None, home_lowest: false, tasks_dir: None }, false);
        assert!(labels.len() > 1, "labels for several fields: {labels:?}");
        assert_eq!(HOME_LAYER_KEY_READS.with(std::cell::Cell::get), 1);
    }

    #[test]
    fn populate_source_labels_invokes_resolver_for_each_entry() {
        let seen = RefCell::new(Vec::new());
        let mut labels = HashMap::new();

        populate_source_labels(&mut labels, |entry| {
            seen.borrow_mut().push(entry.inspect_key);
            format!("src:{}", entry.label_key)
        });

        assert_eq!(labels.len(), config_source_entries().len());
        for entry in config_source_entries() {
            let expected = format!("src:{}", entry.label_key);
            assert_eq!(labels.get(entry.path), Some(&expected));
        }

        assert_eq!(seen.into_inner().len(), config_source_entries().len());
    }

    #[test]
    fn collapse_label_to_scope_maps_labels() {
        assert_eq!(collapse_label_to_scope("project"), "project");
        assert_eq!(collapse_label_to_scope("global"), "global");
        assert_eq!(collapse_label_to_scope("home"), "global");
        assert_eq!(collapse_label_to_scope("env"), "global");
        assert_eq!(collapse_label_to_scope("cli"), "global");
        assert_eq!(collapse_label_to_scope("default"), "built_in");
        assert_eq!(collapse_label_to_scope("anything_else"), "built_in");
    }
}
