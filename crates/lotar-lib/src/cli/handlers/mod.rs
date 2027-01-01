use crate::api_types::SimilarTask;
use crate::cli::AddArgs;
use crate::cli::handlers::task::errors::TaskStorageAction;
use crate::cli::project::ProjectResolver;
use crate::cli::validation::CliValidator;
use crate::config::types::ResolvedConfig;
use crate::errors::LoTaRResult;
use crate::output::{LogLevel, OutputFormat, OutputRenderer};
use crate::storage::{identity::NumberScope, manager::Storage, task::Task};
use crate::types::{Priority, TaskStatus};
use crate::utils::project::{generate_project_prefix, resolve_project_input};
use crate::workspace::TasksDirectoryResolver;
use serde_json;
use std::collections::HashSet;

pub mod agent;
pub mod assignee;
pub mod automation;
pub mod changelog;
pub mod clear_field;
pub mod comment;
pub mod completions;
pub mod config;
pub mod duedate;
pub mod effort;
pub mod git;
pub mod priority;
pub mod relationships;
pub mod release;
pub mod scan_handler;
pub(crate) mod selection;
pub mod serve_handler;
pub mod sprint;
pub mod stats;
pub mod status;
pub mod sync;
pub mod task;
pub mod trust;
pub mod usage;
pub mod verify;

// Re-export handlers for easy access
pub use agent::AgentHandler;
pub use automation::AutomationHandler;
pub use completions::CompletionsHandler;
pub use config::ConfigHandler;
pub use git::GitHandler;
pub use release::ReleaseHandler;
pub use scan_handler::ScanHandler;
pub use serve_handler::ServeHandler;
pub use sprint::SprintHandler;
pub use stats::StatsHandler;
pub use sync::SyncHandler;
pub use task::TaskHandler;
// effort handler re-export not strictly needed, used via module path in task

/// The custom field a flag's value names, as `field:<name>`. A bare name must
/// be declared in one of `configs`; the default `*` wildcard alone would let
/// every typo pass (DEV-282). `field:<name>` reaches any custom field.
pub(crate) fn custom_field_key(flag: &str, value: &str, configs: &[&ResolvedConfig]) -> LoTaRResult<String> {
    let key = value.trim();
    if let Some(name) = configs.iter().find_map(|config| crate::utils::custom_fields::declared_name(key, config)) {
        return Ok(format!("field:{name}"));
    }
    let name = if key.is_empty() || key.eq_ignore_ascii_case("field:") { "<name>" } else { key };
    Err(format!("Invalid {flag} '{key}': not a builtin key or declared custom field (use field:{name} for any custom field)").into())
}

pub(crate) fn emit_subcommand_overview(renderer: &OutputRenderer, command_path: &[&str]) {
    let display = command_path.join(" ");
    match collect_subcommand_names(command_path) {
        Some(names) if !names.is_empty() => {
            renderer.emit_notice(format_args!("Available {} subcommands: {}", display, names.join(", ")));
        }
        _ => {
            renderer.emit_notice(format_args!("No subcommands registered for {}.", display));
        }
    }
    renderer.emit_info(format_args!("Run `lotar help {}` for usage details.", display));
}

fn collect_subcommand_names(path: &[&str]) -> Option<Vec<String>> {
    let mut command = crate::cli::base_command();

    for segment in path {
        let next = command.get_subcommands().find(|sub| sub.get_name() == *segment).cloned()?;
        command = next;
    }

    let names: Vec<String> = command.get_subcommands().map(|sub| sub.get_name().to_string()).collect();
    Some(names)
}

/// Trait for command handlers
pub trait CommandHandler {
    type Args;
    type Result;

    fn execute(args: Self::Args, project: Option<&str>, resolver: &TasksDirectoryResolver, renderer: &OutputRenderer) -> Self::Result;
}

/// Handler for adding tasks with the new CLI
pub struct AddHandler;

impl CommandHandler for AddHandler {
    type Args = AddArgs;
    type Result = LoTaRResult<String>;

    fn execute(args: Self::Args, project: Option<&str>, resolver: &TasksDirectoryResolver, renderer: &OutputRenderer) -> Self::Result {
        Self::execute_with_finding(args, project, resolver, renderer).map(|added| added.task_id)
    }
}

/// What `add` did: the ticket it names and, with `--finding`, how the
/// report was handled (DEV-317).
pub struct AddedTask {
    pub task_id: String,
    pub finding: Option<(String, crate::services::finding_service::FindingReport)>,
}

impl AddHandler {
    pub fn execute_with_finding(
        mut args: AddArgs,
        project: Option<&str>,
        resolver: &TasksDirectoryResolver,
        renderer: &OutputRenderer,
    ) -> LoTaRResult<AddedTask> {
        use crate::services::finding_service::{AddOptions, FindingService};
        renderer.log_info("add: begin validation and project resolution");
        // Like REST and MCP: no task without a title (DEV-285).
        if args.title.trim().is_empty() {
            return Err("Title cannot be empty.".into());
        }
        args.description = description_from_stdin(args.description)?;
        let finding_key = args.finding.as_deref().map(FindingService::validate_key).transpose()?;
        let bundle = args.bundle.as_deref().map(FindingService::validate_bundle).transpose()?;
        // Create project resolver and validator
        let mut project_resolver = ProjectResolver::new(resolver).map_err(|e| format!("Failed to initialize project resolver: {}", e))?;
        // A broken instance config fails the write, as it does over REST (DEV-1303).
        if let Some(Err(err)) = crate::config::instance::layer_config(&resolver.path) {
            return Err(format!("Invalid instance config: {err}").into());
        }
        let had_configured_default_project = !project_resolver.get_config().default_project.trim().is_empty();

        // Resolve project first (needed for project-specific config)
        // A dry run must not save a detected default project.
        let resolved =
            if args.dry_run && project.is_none() { Ok(project_resolver.preview_default_project()) } else { project_resolver.resolve_project("", project) };
        let effective_project = match resolved {
            Ok(project) => {
                if project.is_empty() {
                    // No default project set, use global config
                    None
                } else {
                    Some(project)
                }
            }
            Err(e) => {
                // Project validation failed - this should be an error, not fallback
                return Err(e);
            }
        };

        // Get appropriate configuration (project-specific or global)
        let mut config = match &effective_project {
            Some(project_name) => project_resolver.get_project_config(project_name).map_err(|e| format!("Failed to get project configuration: {}", e))?,
            None => {
                // Use global config
                project_resolver.get_config().clone()
            }
        };

        let choice = Self::choose_project(project, effective_project.as_deref(), had_configured_default_project, resolver.path.as_path());
        // Before the values, which another folder's project may allow.
        crate::utils::project::check_can_create_in(&choice.prefix, choice.name.as_deref(), &resolver.path)?;
        crate::config::resolution::pin_guarded_defaults(&mut config, &resolver.path, &choice.prefix)
            .map_err(|e| format!("Failed to read the project's defaults: {e}"))?;
        let new_names_join = crate::config::members::new_names_join(&config, &resolver.path, Some(&choice.prefix));
        let validator = CliValidator::new(&config).with_people(&resolver.path, Some(&choice.prefix), None);
        renderer.log_debug("add: arguments validated and normalized");

        // A default the project fills in is not the job's wish for a field it
        // may not set: the service then takes the default itself (DEV-2521).
        let sends = |given: bool, field: &str| given || !crate::utils::job_identity::guards_field(field);
        let sends_status = sends(args.status.is_some(), "status");
        let sends_priority = sends(args.priority.is_some(), "priority");
        let sends_type = sends(args.task_type.is_some(), "type");
        let sends_assignee = sends(args.assignee.is_some(), "assignee");
        let sends_tags = sends(!args.tags.is_empty(), "tags");

        // Process and validate arguments
        let validated_type = match args.task_type {
            Some(task_type) => validator.validate_task_type(&task_type).map_err(|e| format!("Task type validation failed: {}", e))?,
            None => crate::utils::task_intel::default_task_type_for_new(&config),
        };

        // Infer status/priority from branch if not provided via args

        // Priority
        let validated_priority = match args.priority {
            Some(priority) => validator.validate_priority(&priority).map_err(|e| format!("Priority validation failed: {}", e))?,
            None => crate::utils::task_intel::infer_priority_from_branch(&config).unwrap_or_else(|| {
                let is_set = || crate::config::resolution::default_priority_is_set(&resolver.path, effective_project.as_deref());
                Self::get_default_priority(&config, is_set)
            }),
        };

        // Validate assignee if provided
        let validated_assignee = if let Some(ref assignee) = args.assignee {
            let result = if new_names_join { validator.validate_assignee_allow_unknown(assignee) } else { validator.validate_assignee(assignee) };
            Some(result.map_err(|e| format!("Assignee validation failed: {}", e))?)
        } else {
            config.default_assignee.clone().filter(|name| !crate::utils::member::names_nobody(name))
        };

        // Validate reporter if provided
        let explicit_reporter = if let Some(ref reporter) = args.reporter {
            let result = if new_names_join { validator.validate_reporter_allow_unknown(reporter) } else { validator.validate_reporter(reporter) };
            Some(result.map_err(|e| format!("Reporter validation failed: {}", e))?)
        } else {
            None
        };

        // Validate due date if provided
        let validated_due_date = if let Some(ref due_date) = args.due {
            Some(validator.parse_due_date(due_date).map_err(|e| format!("Due date validation failed: {}", e))?)
        } else {
            // No default due date
            None
        };

        // Validate effort if provided
        let validated_effort = if let Some(ref effort) = args.effort {
            Some(validator.validate_effort(effort).map_err(|e| format!("Effort validation failed: {}", e))?)
        } else {
            None
        };

        // Validate tags
        let mut validated_tags = Vec::new();
        let base_tags = if args.tags.is_empty() {
            let mut defaults = config.default_tags.clone();
            if let Some(label) = crate::utils::task_intel::auto_tag_from_path(&config)
                && !defaults.iter().any(|existing| crate::types::eq_letters(existing, &label))
            {
                defaults.push(label);
            }
            defaults
        } else {
            vec![]
        };
        for value in &args.tags {
            validated_tags.extend(validator.validate_tag_list(value).map_err(|e| format!("Tag validation failed for '{}': {}", value, e))?);
        }
        for tag in &base_tags {
            let validated_tag = validator.validate_tag(tag).map_err(|e| format!("Tag validation failed for '{}': {}", tag, e))?;
            validated_tags.push(validated_tag);
        }

        let project_for_storage = choice.prefix.clone();
        let original_project_name = choice.name.clone();
        let project_explanation = format!("project {} from {}", choice.prefix, choice.source);
        if choice.detected && !project_folder_exists(resolver.path.as_path(), &choice.prefix) {
            let verb = if args.dry_run { "would create" } else { "creates" };
            renderer.emit_warning(format_args!(
                "No default project is set, so this {verb} a new project {} (from {}). \
                 Pass --project, or set default.project, to use another.",
                choice.prefix, choice.source
            ));
        }

        // Create the task
        let mut task = Task::new(resolver.path.clone(), args.title, validated_priority);
        renderer.log_debug("add: task object constructed");

        // Status: inferred via branch alias if enabled; otherwise smart default
        task.status = crate::utils::task_intel::infer_status_from_branch(&config).unwrap_or_else(|| Self::get_default_status(&config));

        // Set validated properties
        task.task_type = validated_type;
        // Resolve @me if present so previews and persisted task show actual identity
        task.assignee = validated_assignee
            .and_then(|a| crate::utils::identity::resolve_me_alias_for_project(&a, Some(resolver.path.as_path()), Some(&project_for_storage)));
        task.due_date = validated_due_date;
        task.effort = validated_effort;
        task.description = args.description;
        task.tags = crate::utils::tags::normalize_tags(validated_tags);
        // Stored in the creating write, so `created` rules see them (DEV-494).
        let scope = project.map_or(NumberScope::Prefer(&project_for_storage), |_| NumberScope::Only(&project_for_storage));
        task.relationships = relationships::new_task_relationships(args.relationships, scope, resolver)?;

        // Determine reporter using explicit argument first, then config defaults and identity detection
        task.reporter = if let Some(agent) = crate::utils::job_identity::agent_name() {
            // An agent job files tickets under its own name (DEV-2516).
            let requested = crate::utils::job_identity::Requested { assignee: None, reporter: explicit_reporter.as_deref(), tags: &[], fields: Vec::new() };
            crate::utils::job_identity::check_new(&requested)?;
            Some(agent)
        } else if let Some(reporter) = explicit_reporter {
            crate::utils::identity::resolve_me_alias_for_project(&reporter, Some(resolver.path.as_path()), Some(&project_for_storage))
        } else if config.auto_set_reporter {
            // A configured default.reporter names the reporter, env above
            // project like every setting (owner, DEV-404); the current user
            // only fills in without one.
            let from_config = config
                .default_reporter
                .as_deref()
                .map(str::trim)
                .filter(|raw| !raw.is_empty() && !crate::utils::member::names_nobody(raw))
                .and_then(|raw| crate::utils::identity::resolve_me_alias_for_project(raw, Some(resolver.path.as_path()), Some(&project_for_storage)));
            from_config.or_else(|| crate::utils::identity::resolve_current_user_for_project(Some(resolver.path.as_path()), Some(&project_for_storage)))
        } else {
            None
        };

        // Handle arbitrary fields with validation
        for (key, value) in args.fields {
            // Validate the custom field name and value
            let (validated_key, validated_value) =
                validator.validate_custom_field(&key, &value).map_err(|e| format!("Custom field validation failed for '{}': {}", key, e))?;

            task.custom_fields.insert(validated_key, validated_value);
        }

        #[expect(clippy::drop_non_drop, reason = "marks where the validator's borrow ends before the configuration is used again")]
        drop(validator);

        // Determine storage roots and project identifiers prior to any mutation of the config
        let write_root = resolver.path.clone();

        if original_project_name.is_some() && effective_project.as_deref() != Some(project_for_storage.as_str()) {
            config = project_resolver.get_project_config(&project_for_storage).unwrap_or(config);
        }

        // Pending members are computed with the CLI rules, merged in memory
        // for validation, and staged inside the coordinated creation
        // transaction (DEV-89) so a validation or publish failure can never
        // leave a mutated project config behind.
        let mut pending: Vec<String> = Vec::new();
        if new_names_join {
            let mut seen: HashSet<String> = HashSet::new();

            let mut consider = |value: Option<&String>| {
                if let Some(raw) = value {
                    let trimmed = raw.trim();
                    if trimmed.is_empty() || crate::utils::member::is_builtin_directive(trimmed) {
                        return;
                    }
                    let lower = trimmed.to_ascii_lowercase();
                    if !seen.insert(lower) {
                        return;
                    }
                    if !config.members.iter().any(|existing| existing.eq_ignore_ascii_case(trimmed)) {
                        pending.push(trimmed.to_string());
                    }
                }
            };

            consider(task.reporter.as_ref());
            consider(task.assignee.as_ref());
        }
        if !pending.is_empty() {
            let mut merged = config.members.clone();
            for candidate in pending.iter() {
                if !merged.iter().any(|existing| existing.eq_ignore_ascii_case(candidate)) {
                    merged.push(candidate.clone());
                }
            }
            merged.sort_by_key(|a| a.to_ascii_lowercase());
            config.members = merged;
        }

        let validator = CliValidator::new(&config).with_people(&write_root, Some(&project_for_storage), None);
        validator.ensure_task_membership(&task).map_err(|e| format!("Member validation failed: {}", e))?;

        // Explicit initial status is validated against the final project
        // configuration so creation persists it atomically.
        if let Some(status_arg) = args.status {
            let validated = validator.validate_status(&status_arg).map_err(|e| format!("Status validation failed: {}", e))?;
            task.status = validated;
        }

        let request = crate::api_types::TaskCreate {
            title: task.title.clone(),
            project: Some(project_for_storage.clone()),
            status: sends_status.then(|| task.status.to_string()),
            priority: sends_priority.then(|| task.priority.to_string()),
            task_type: sends_type.then(|| task.task_type.to_string()),
            reporter: task.reporter.clone(),
            assignee: task.assignee.clone().filter(|_| sends_assignee),
            due_date: task.due_date.clone(),
            effort: task.effort.clone(),
            description: task.description.clone(),
            tags: if sends_tags { task.tags.clone() } else { Vec::new() },
            acceptance_criteria: Vec::new(),
            relationships: (!task.relationships.is_empty()).then(|| task.relationships.clone()),
            custom_fields: (!task.custom_fields.is_empty()).then(|| task.custom_fields.clone()),
            sprints: Vec::new(),
            releases: Vec::new(),
        };
        // A new project, or one found by its full name without having it
        // configured, records its human-readable name; any other goes to the
        // running instance, if any (DEV-1171).
        let records_name = |name: &String| crate::utils::project::records_project_name(name, &project_for_storage, &write_root);
        let project_name = original_project_name.clone().filter(records_name);
        let options = AddOptions { finding: finding_key.clone(), bundle, project_name, typed_project: false };

        // Save the task
        // Git-like behavior: if a parent tasks root is adopted, write to that parent (no child .tasks creation)

        // Use resolved project prefix, not the raw project name
        if args.dry_run {
            // Fails where creating the task would: a refusal rule, missing tasks, cycles.
            FindingService::preview_add(&Storage::open_read_only(&write_root), request, options)
                .map_err(TaskStorageAction::Create.map_err(&project_for_storage))?;
            if !task.relationships.is_empty() {
                let storage = Storage::try_open(&write_root).ok_or("Relationship tasks are missing: the tasks directory does not exist")?;
                crate::services::external_tasks::qualify_new_task(&write_root, &project_for_storage, &mut task.relationships);
                crate::storage::moves::spell_as_stored(&write_root, &mut task.relationships);
                let next = crate::storage::operations::StorageOperations::get_current_id(&write_root.join(&project_for_storage)) + 1;
                crate::services::relationships::check_new_task(&storage, &format!("{project_for_storage}-{next}"), &task.relationships)
                    .map_err(TaskStorageAction::Create.map_err(&project_for_storage))?;
            }
            // Preview without saving
            match renderer.format {
                OutputFormat::Json => {
                    let mut obj = serde_json::json!({
                        "status": "preview",
                        "action": "create",
                        "project": project_for_storage,
                        "title": task.title,
                        "type": task.task_type.to_string(),
                        "priority": task.priority.to_string(),
                        "status_value": task.status.to_string(),
                    });
                    if let Some(a) = &task.assignee {
                        obj["assignee"] = serde_json::Value::String(a.clone());
                    }
                    if let Some(d) = &task.due_date {
                        obj["due_date"] = serde_json::Value::String(d.clone());
                    }
                    if let Some(e) = &task.effort {
                        obj["effort"] = serde_json::Value::String(e.clone());
                    }
                    if !task.tags.is_empty() {
                        obj["tags"] = serde_json::json!(task.tags);
                    }
                    if !task.custom_fields.is_empty() {
                        obj["custom_fields"] = serde_json::to_value(&task.custom_fields).unwrap_or(serde_json::Value::Null);
                    }
                    if !task.relationships.is_empty() {
                        obj["relationships"] = serde_json::to_value(&task.relationships).unwrap_or(serde_json::Value::Null);
                    }
                    if args.explain {
                        obj["explain"] = serde_json::Value::String(format!(
                            "{project_explanation}; default status and priority via smart defaults; reporter/assignee per config/defaults"
                        ));
                        obj["project_source"] = serde_json::Value::String(choice.source.clone());
                    }
                    renderer.emit_json(&obj);
                }
                _ => {
                    renderer.emit_info(format_args!(
                        "DRY RUN: Would create task in project {} with title '{}' and priority {}",
                        project_for_storage, task.title, task.priority
                    ));
                    for (kind, ids) in relationships::describe(&task.relationships) {
                        renderer.emit_info(format_args!("  {kind}: {ids}"));
                    }
                    if args.explain {
                        renderer.emit_info(format_args!(
                            "Explanation: {project_explanation}; default status and priority chosen via smart defaults; reporter/assignee per config/defaults."
                        ));
                    }
                }
            }
            return Ok(AddedTask { task_id: format!("{}-PREVIEW", project_for_storage), finding: None });
        }

        // Created only now: opening storage bootstraps the workspace config,
        // which a dry run must not do.
        let global_context = original_project_name.as_deref().or(effective_project.as_deref()).map(|name| name.trim()).filter(|name| !name.is_empty());
        let mut storage = if let Some(context) = global_context {
            // Prefer the human-readable project name for smart default prefix generation
            Storage::new_with_context(&write_root, Some(context))
        } else {
            // Fall back to environment/project detection heuristics when no context is available
            let context = crate::project::detect_project_name();
            Storage::new_with_context(&write_root, context.as_deref())
        };

        renderer.log_info(format_args!("add: writing task to storage project={} original={:?}", project_for_storage, original_project_name));
        let note = |note: &str| renderer.log_info(note);
        let added =
            crate::services::instance_writes::add(&mut storage, request, options, &note).map_err(TaskStorageAction::Create.map_err(&project_for_storage))?;
        if added.created() {
            Self::after_create(renderer, &added.task.id, &added.similar, args.explain.then_some(project_explanation.as_str()));
        }
        Ok(AddedTask { task_id: added.task.id, finding: finding_key.zip(added.finding) })
    }
}

impl AddHandler {
    /// What `add` says once the task exists: tickets with a similar title, and with `--explain` why the project.
    fn after_create(renderer: &OutputRenderer, task_id: &str, similar: &[SimilarTask], explanation: Option<&str>) {
        renderer.log_info(format_args!("add: created id={}", task_id));
        if !similar.is_empty() {
            let named: Vec<String> = similar.iter().map(|similar| format!("{} \"{}\"", similar.id, similar.title)).collect();
            renderer.emit_warning(format_args!(
                "Open tickets with a similar title: {}. If {task_id} is the same problem, add to that ticket and delete this one (lotar task delete {task_id}).",
                named.join(", ")
            ));
        }
        if let Some(explanation) = explanation {
            renderer.emit_info(format_args!("Explanation: {explanation}."));
        }
    }
}

/// `-D -` and `--append -` read the text from stdin, like `comment -F -` (DEV-842):
/// trailing newlines are trimmed, any other value is kept as given. Read
/// before anything is written, so a failed read changes nothing.
pub(crate) fn description_from_stdin(description: Option<String>) -> LoTaRResult<Option<String>> {
    use std::io::Read;
    if description.as_deref() != Some("-") {
        return Ok(description);
    }
    let mut buffer = String::new();
    std::io::stdin().read_to_string(&mut buffer).map_err(|e| format!("Failed to read the description from stdin (-): {e}"))?;
    Ok(Some(buffer.trim_end_matches(['\n', '\r']).to_string()))
}

/// `created`, `state` and `id` of a finding report on the JSON of a created task.
fn add_finding_fields(response: &mut serde_json::Value, finding: Option<&(String, crate::services::finding_service::FindingReport)>) {
    if let Some((key, outcome)) = finding {
        response["created"] = serde_json::json!(outcome.created);
        response["state"] = serde_json::json!(outcome.state);
        response["id"] = serde_json::json!(outcome.id);
        response["message"] = serde_json::json!(outcome.describe(key));
    }
}

/// The project `add` writes to, and why (DEV-311).
struct ProjectChoice {
    prefix: String,
    /// The human-readable name, used when the project is new.
    name: Option<String>,
    source: String,
    /// Picked from the checkout (manifest, repository or folder name).
    detected: bool,
}

fn project_folder_exists(tasks_dir: &std::path::Path, prefix: &str) -> bool {
    crate::utils::store_folders::project_dirs(tasks_dir).iter().any(|(name, _)| name.eq_ignore_ascii_case(prefix))
}

impl AddHandler {
    /// `--project` first, then the configured default (`default.project`,
    /// or `LOTAR_PROJECT`), then an existing project, and only then a name
    /// detected from the checkout. A manifest name never overrides a
    /// configured default (DEV-311).
    fn choose_project(explicit: Option<&str>, resolved: Option<&str>, configured_default: bool, tasks_dir: &std::path::Path) -> ProjectChoice {
        if let Some(explicit) = explicit {
            return ProjectChoice {
                prefix: resolve_project_input(explicit, tasks_dir),
                name: Some(explicit.to_string()),
                source: "--project".to_string(),
                detected: false,
            };
        }
        if configured_default && let Some(value) = resolved {
            let in_cli = crate::config::resolution::active_cli_project_name().is_some();
            let env_var = ["LOTAR_PROJECT", "LOTAR_DEFAULT_PROJECT"].into_iter().find(|var| std::env::var(var).is_ok_and(|v| !v.trim().is_empty()));
            let override_name = crate::config::resolution::override_project_name_for(value, tasks_dir);
            // `--config` and the environment may hold a project name; the configured
            // default is a prefix, kept as written unless it names an
            // existing project (`default.project: HOMEWS` stays HOMEWS).
            let value = override_name.as_deref().unwrap_or(value);
            let mapped = resolve_project_input(value, tasks_dir);
            let prefix = if in_cli || env_var.is_some() || project_folder_exists(tasks_dir, &mapped) { mapped } else { value.to_string() };
            let source = match env_var {
                _ if in_cli => "--config default.project".to_string(),
                Some(var) => format!("the {var} environment variable"),
                None => "default.project in the configuration".to_string(),
            };
            return ProjectChoice { name: (prefix != value).then(|| value.to_string()), prefix, source, detected: false };
        }
        if let Some(value) = resolved
            && project_folder_exists(tasks_dir, value)
        {
            return ProjectChoice {
                prefix: value.to_string(),
                name: None,
                source: "the existing project (no default.project is set)".to_string(),
                detected: false,
            };
        }
        let (name, from) = crate::project::detect_project_name_with_source().unwrap_or_else(|| ("default".to_string(), "the built-in fallback".to_string()));
        ProjectChoice { prefix: resolved.map(str::to_string).unwrap_or_else(|| generate_project_prefix(&name)), name: Some(name), source: from, detected: true }
    }

    // Internal helper: create a warn logger that auto-silences during tests or when LOTAR_TEST_SILENT=1
    fn warn_logger() -> OutputRenderer {
        let test_silent = cfg!(test) || crate::env::test_silent() || crate::env::test_mode();
        let level = if test_silent { LogLevel::Off } else { LogLevel::Warn };
        OutputRenderer::new(OutputFormat::Text, level)
    }

    /// Render what `add` did: the created task, or with `--finding` the
    /// existing ticket that already reports it (DEV-317).
    pub fn render_add_result(added: &AddedTask, cli_project: Option<&str>, resolver: &TasksDirectoryResolver, renderer: &OutputRenderer) {
        let Some((key, outcome)) = added.finding.as_ref().filter(|(_, o)| !o.created) else {
            Self::render_add_success(&added.task_id, added.finding.as_ref(), cli_project, resolver, renderer);
            return;
        };
        let message = outcome.describe(key);
        match renderer.format {
            OutputFormat::Json => {
                let task = Storage::try_open(&resolver.path)
                    .and_then(|storage| crate::services::task_service::TaskService::get(&storage, &outcome.id, None).ok())
                    .and_then(|dto| serde_json::to_value(dto).ok())
                    .unwrap_or(serde_json::Value::Null);
                renderer.emit_json(&serde_json::json!({
                    "status": "success",
                    "created": outcome.created,
                    "state": outcome.state,
                    "id": outcome.id,
                    "task_id": outcome.id,
                    "message": message,
                    "task": task,
                }));
            }
            _ => renderer.emit_success(format_args!("{message}")),
        }
    }

    /// Render the output for a successfully created task
    fn render_add_success(
        task_id: &str,
        finding: Option<&(String, crate::services::finding_service::FindingReport)>,
        cli_project: Option<&str>,
        resolver: &TasksDirectoryResolver,
        renderer: &OutputRenderer,
    ) {
        // Fetch the created task to show details (read-only operation)
        // Use the same root selection as write path: prefer local .tasks if resolver adopted a parent
        let read_root = resolver.path.clone();

        if let Some(storage) = Storage::try_open(&read_root) {
            let project_prefix = cli_project.map(|name| resolve_project_input(name, resolver.path.as_path())).unwrap_or_else(|| {
                // Canonical project prefix from the ID's final numeric
                // suffix (e.g., "TTF-1" -> "TTF", "ABC-OPS-12" -> "ABC-OPS")
                crate::storage::TaskId::parse(task_id).map(|parsed| parsed.project).unwrap_or_else(|_| crate::project::get_effective_project_name(resolver))
            });

            if let Some(task) = storage.get(task_id, &project_prefix) {
                match renderer.format {
                    OutputFormat::Json => {
                        // The same task object `show` and `list` return, tags,
                        // effort and custom fields included (DEV-283).
                        let task_json = crate::services::task_service::TaskService::get(&storage, task_id, None)
                            .ok()
                            .and_then(|dto| serde_json::to_value(dto).ok())
                            .unwrap_or_else(|| {
                                serde_json::json!({
                                    "id": task_id,
                                    "title": task.title,
                                    "status": task.status.to_string(),
                                    "priority": task.priority.to_string(),
                                    "task_type": task.task_type.to_string(),
                                    "reporter": task.reporter,
                                    "assignee": task.assignee,
                                    "due_date": task.due_date,
                                    "description": task.description,
                                    "created": task.created,
                                    "modified": task.modified
                                })
                            });
                        let mut response = serde_json::json!({
                            "status": "success",
                            "message": format!("Created task: {}", task_id),
                            "task_id": task_id,
                            "task": task_json,
                        });
                        add_finding_fields(&mut response, finding);
                        renderer.emit_json(&response);
                    }
                    _ => {
                        renderer.emit_success(format_args!("Created task: {}", task_id));
                        let config = crate::services::task_service::TaskService::resolve_config_for_project(read_root.as_path(), &project_prefix);
                        if let Some(url) = config.task_url(task_id) {
                            renderer.emit_raw_stdout(format_args!("  Link: {}", url));
                        }
                        renderer.emit_raw_stdout(format_args!("  Title: {}", task.title));
                        renderer.emit_raw_stdout(format_args!("  Status: {}", task.status));
                        renderer.emit_raw_stdout(format_args!("  Priority: {}", task.priority));
                        renderer.emit_raw_stdout(format_args!("  Type: {}", task.task_type));
                        if let Some(reporter) = &task.reporter {
                            renderer.emit_raw_stdout(format_args!("  Reporter: {}", reporter));
                        }
                        if let Some(assignee) = &task.assignee {
                            renderer.emit_raw_stdout(format_args!("  Assignee: {}", assignee));
                        }
                        if let Some(due_date) = &task.due_date {
                            renderer.emit_raw_stdout(format_args!("  Due date: {}", due_date));
                        }
                        if let Some(description) = &task.description
                            && !description.is_empty()
                        {
                            renderer.emit_raw_stdout(format_args!("  Description: {}", description));
                        }
                        if let Some((key, outcome)) = finding {
                            renderer.emit_raw_stdout(format_args!("  {}", outcome.describe(key)));
                        }
                    }
                }
            } else {
                // Fallback to simple message if we can't fetch task details
                match renderer.format {
                    OutputFormat::Json => {
                        let mut response = serde_json::json!({
                            "status": "success",
                            "message": format!("Created task: {}", task_id),
                            "task_id": task_id
                        });
                        add_finding_fields(&mut response, finding);
                        renderer.emit_json(&response);
                    }
                    _ => {
                        renderer.emit_success(format_args!("Created task: {}", task_id));
                    }
                }
            }
        } else {
            // Fallback if storage can't be opened
            match renderer.format {
                OutputFormat::Json => {
                    let mut response = serde_json::json!({
                        "status": "success",
                        "message": format!("Created task: {}", task_id),
                        "task_id": task_id
                    });
                    add_finding_fields(&mut response, finding);
                    renderer.emit_json(&response);
                }
                _ => {
                    renderer.emit_success(format_args!("Created task: {}", task_id));
                }
            }
        }
    }

    /// The priority of a ticket added without one, with a warning when
    /// `default.priority` is set but isn't in the project's list. `is_set`
    /// tells a configured value from the built-in one.
    fn get_default_priority(config: &ResolvedConfig, is_set: impl FnOnce() -> bool) -> Priority {
        let Some(priority) = config.effective_default_priority() else { Self::exit_on_empty_list("priority") };
        if !priority.eq_ignore_case(config.default_priority.as_str()) && is_set() {
            Self::warn_logger().log_warn(format_args!(
                "Warning: default.priority '{}' is not in project priority list [{}]. Using first configured value.",
                config.default_priority,
                Self::joined(&config.issue_priorities.values)
            ));
        }
        priority
    }

    /// The status of a ticket added without one, with a warning when
    /// `default.status` is set but isn't in the project's list.
    fn get_default_status(config: &ResolvedConfig) -> TaskStatus {
        let Some(status) = config.effective_default_status() else { Self::exit_on_empty_list("status") };
        if let Some(configured) = config.default_status.as_ref().filter(|configured| !status.eq_ignore_case(configured.as_str())) {
            Self::warn_logger().log_warn(format_args!(
                "Warning: default.status '{configured}' is not in configured status list [{}]. Using smart fallback.",
                Self::joined(&config.issue_states.values)
            ));
        }
        status
    }

    fn joined<T: ToString>(values: &[T]) -> String {
        values.iter().map(ToString::to_string).collect::<Vec<_>>().join(", ")
    }

    fn exit_on_empty_list(field: &str) -> ! {
        OutputRenderer::new(OutputFormat::Text, LogLevel::Error)
            .log_error(format_args!("Project configuration error: {field} list is empty. Please configure at least one {field} value."));
        std::process::exit(1);
    }
}

pub mod test_support {
    use super::*;
    use crate::config::types::ResolvedConfig;
    use crate::types::{Priority, TaskStatus};

    /// Expose default priority selection for integration tests
    pub fn default_priority(config: &ResolvedConfig) -> Priority {
        AddHandler::get_default_priority(config, || true)
    }

    /// Expose default status selection for integration tests
    pub fn default_status(config: &ResolvedConfig) -> TaskStatus {
        AddHandler::get_default_status(config)
    }
}
