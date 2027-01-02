//! Project-related utilities: prefix generation, validation and resolution
//! This module provides a consistent way to generate and resolve project
//! prefixes across the entire application.

const FALLBACK_PREFIX: &str = "PROJ";
pub const RESERVED_PREFIX_MESSAGE: &str = "Project prefixes starting with '@' are reserved for internal folders (e.g., @sprints). Choose a different prefix.";

pub fn is_reserved_project_prefix(candidate: &str) -> bool {
    candidate.trim_start().starts_with('@')
}

/// The prefix for a project name, always one a project can have
/// ([`is_valid_project_prefix`](crate::storage::safety::is_valid_project_prefix)):
/// - up to 4 bytes: the name itself (`test` -> `TEST`, `a-b` -> `A-B`)
/// - several words, separated by `-`, `_`, space or dot: their first letters (`my_cool_project` -> `MCP`)
/// - one word: its first 4 characters (`longprojectname` -> `LONG`)
/// - when that has a sign no prefix can have, every sign separates words (`my.x` -> `MX`, `c++` -> `C`, DEV-1832)
/// - no letter or digit at all: `PROJ`
///
/// Leading `.` and `@` markers are dropped (`@sprints` -> `SPRI`). Says
/// nothing about other projects with the same prefix.
pub fn generate_project_prefix(project_name: &str) -> String {
    let source = project_name.trim_start_matches(['.', '@']);
    let name = source.to_uppercase();
    let separators = ['-', '_', ' ', '.'];
    let usual = if source.len() <= 4 {
        name.clone()
    } else if name.contains(separators) {
        first_letters(name.split(separators))
    } else {
        name.chars().take(4).collect()
    };
    if crate::storage::safety::is_valid_project_prefix(&usual) {
        return usual;
    }
    let words: Vec<&str> = name.split(|c: char| !c.is_alphanumeric()).filter(|word| !word.is_empty()).collect();
    match words.as_slice() {
        [] => FALLBACK_PREFIX.to_string(),
        [word] => word.chars().take(4).collect(),
        words => first_letters(words.iter().copied()),
    }
}

fn first_letters<'a>(words: impl Iterator<Item = &'a str>) -> String {
    words.filter_map(|word| word.chars().next()).take(4).collect()
}

/// Generate a unique project prefix from a project name, ensuring no conflicts
///
/// This function checks for conflicts between:
/// 1. Generated prefixes that match existing project names
/// 2. Project names that match existing prefixes
/// 3. Generated prefixes that match existing prefixes (with different project names)
///
/// Returns an error if a conflict is detected that cannot be resolved.
pub fn generate_unique_project_prefix(project_name: &str, tasks_dir: &std::path::Path) -> Result<String, String> {
    let generated_prefix = generate_project_prefix(project_name);
    crate::storage::safety::validate_project_prefix(&generated_prefix)?;
    crate::utils::store_folders::check_not_store_folder(&generated_prefix, tasks_dir)?;

    // Check if tasks directory exists - if not, no conflicts possible
    if !tasks_dir.exists() {
        return Ok(generated_prefix);
    }

    // Collect all existing projects for conflict checking
    let mut existing_projects = Vec::new();
    let mut existing_prefixes = Vec::new();

    for (dir_name, _dir_path) in crate::utils::store_folders::project_dirs(tasks_dir) {
        existing_prefixes.push(dir_name.clone());

        // Try to read project name from config
        let config_path = crate::utils::paths::project_config_path(tasks_dir, &dir_name);
        if let Some(existing_project_name) = crate::utils::config::read_project_name_from_config(&config_path) {
            existing_projects.push((existing_project_name, dir_name.clone()));
        }
    }

    // Check for conflicts

    // 1. Check if our project name matches an existing prefix
    if existing_prefixes.contains(&project_name.to_uppercase()) {
        return Err(format!(
            "Cannot create project '{}': A project with prefix '{}' already exists. Project names cannot match existing prefixes.",
            project_name,
            project_name.to_uppercase()
        ));
    }

    // 2. Check if our generated prefix matches an existing project name
    for (existing_project_name, existing_prefix) in &existing_projects {
        if crate::types::eq_letters(&generated_prefix, existing_project_name) && !crate::types::eq_letters(existing_project_name, existing_prefix) {
            return Err(format!(
                "Cannot create project '{}' with prefix '{}': This prefix conflicts with existing project name '{}'. Choose a different project name.",
                project_name, generated_prefix, existing_project_name
            ));
        }
    }

    // 3. Check if our generated prefix matches an existing prefix for a different project
    if existing_prefixes.contains(&generated_prefix) {
        let mut conflict: Option<String> = None;

        for (existing_project_name, existing_prefix) in &existing_projects {
            if existing_prefix == &generated_prefix {
                if crate::types::eq_letters(existing_project_name, project_name) {
                    conflict = Some(format!(
                        "Cannot create project '{}' with prefix '{}': This prefix is already in use. Choose a different project name or use explicit --prefix argument.",
                        project_name, generated_prefix
                    ));
                    break;
                }

                if !crate::types::eq_letters(existing_project_name, &generated_prefix) {
                    conflict = Some(format!(
                        "Cannot create project '{}' with prefix '{}': This prefix is already used by project '{}'. Choose a different project name or use explicit --prefix argument.",
                        project_name, generated_prefix, existing_project_name
                    ));
                    break;
                }
                // Placeholder config (project name equals prefix) – allow caller to reuse.
            }
        }

        if let Some(message) = conflict {
            return Err(message);
        }

        return Ok(generated_prefix);
    }

    // No conflicts detected
    Ok(generated_prefix)
}

/// Refuses a name whose generated prefix is the folder of a project with
/// another configured name (`team2` when `TEAM` is `team`, DEV-1927). The
/// error names that project and a free prefix.
pub fn check_generated_prefix_owner(project_name: &str, tasks_dir: &std::path::Path) -> Result<(), String> {
    let prefix = generate_project_prefix(project_name);
    let folders = project_folders(tasks_dir);
    let owner = existing_folder(&folders, &prefix).and_then(|folder| configured_name(tasks_dir, &folder));
    let Some(owner) = owner.filter(|name| !same_ignoring_case(name, project_name)) else {
        return Ok(());
    };
    let mut suffix = 2;
    let free = loop {
        let candidate = format!("{prefix}{suffix}");
        if existing_folder(&folders, &candidate).is_none() && validate_explicit_prefix(&candidate, project_name, tasks_dir).is_ok() {
            break candidate;
        }
        suffix += 1;
    };
    Err(format!(
        "Cannot create project '{project_name}' with prefix '{prefix}': This prefix is already used by project '{owner}'. Choose a different project name or a free prefix, such as --prefix={free}."
    ))
}

/// Validate an explicit prefix provided by the user
///
/// Checks for conflicts between:
/// 1. Explicit prefix matching existing project names  
/// 2. Explicit prefix matching existing prefixes (with different project names)
pub fn validate_explicit_prefix(explicit_prefix: &str, project_name: &str, tasks_dir: &std::path::Path) -> Result<(), String> {
    if is_reserved_project_prefix(explicit_prefix) {
        return Err(RESERVED_PREFIX_MESSAGE.to_string());
    }
    crate::storage::safety::validate_project_prefix(explicit_prefix)?;
    crate::utils::store_folders::check_not_store_folder(explicit_prefix, tasks_dir)?;

    // Check if tasks directory exists - if not, no conflicts possible
    if !tasks_dir.exists() {
        return Ok(());
    }

    // Collect all existing projects for conflict checking
    let mut existing_projects = Vec::new();
    let mut existing_prefixes = Vec::new();

    for (dir_name, _dir_path) in crate::utils::store_folders::project_dirs(tasks_dir) {
        existing_prefixes.push(dir_name.clone());

        // Try to read project name from config
        let config_path = crate::utils::paths::project_config_path(tasks_dir, &dir_name);
        if let Some(existing_project_name) = crate::utils::config::read_project_name_from_config(&config_path) {
            existing_projects.push((existing_project_name, dir_name.clone()));
        }
    }

    // Check for conflicts

    // 1. Check if our explicit prefix matches an existing project name (case insensitive)
    for (existing_project_name, _) in &existing_projects {
        if crate::types::eq_letters(explicit_prefix, existing_project_name) {
            return Err(format!(
                "Cannot use prefix '{}': This prefix conflicts with existing project name '{}'. Choose a different prefix.",
                explicit_prefix, existing_project_name
            ));
        }
    }

    // 2. Check if our explicit prefix matches an existing prefix for a different project (case insensitive)
    for (existing_project_name, existing_prefix) in &existing_projects {
        if explicit_prefix.eq_ignore_ascii_case(existing_prefix) && project_name != existing_project_name {
            return Err(format!(
                "Cannot use prefix '{}': This prefix is already used by project '{}'. Choose a different prefix.",
                explicit_prefix, existing_project_name
            ));
        }
    }

    // No conflicts detected
    Ok(())
}

/// The folder in `tasks_dir` of the project with this prefix, typed in any case.
pub fn project_folder(prefix: &str, tasks_dir: &std::path::Path) -> Option<String> {
    existing_folder(&project_folders(tasks_dir), prefix)
}

/// The folder in `tasks_dir` of the project `input` names: by its prefix, else by its configured name. For both the
/// exact spelling wins over another letter case (DEV-2153).
pub fn find_project(input: &str, tasks_dir: &std::path::Path) -> Option<String> {
    find_project_in(input, tasks_dir, &project_folders(tasks_dir))
}

/// The prefixes of the projects that task IDs in this workspace can name: those
/// in `tasks_dir` and in the sibling workspaces task lookup reads too.
pub fn workspace_prefixes(tasks_dir: &std::path::Path) -> Vec<String> {
    let mut prefixes: Vec<String> =
        crate::storage::locator::StorageLocator::candidate_task_roots(tasks_dir).iter().flat_map(|root| project_folders(root)).collect();
    prefixes.retain(|name| crate::storage::safety::is_valid_project_prefix(name));
    prefixes.sort();
    prefixes.dedup();
    prefixes
}

fn project_folders(tasks_dir: &std::path::Path) -> Vec<String> {
    crate::utils::store_folders::project_dirs(tasks_dir).into_iter().map(|(name, _)| name).collect()
}

/// Folder names are compared by listing the directory, never with
/// `exists()`: on macOS and Windows `DEMO` also "exists" as `demo`, which
/// gave one task two IDs (DEV-269). A name that differs only in case
/// resolves to the existing folder's spelling on every platform.
fn existing_folder(folders: &[String], candidate: &str) -> Option<String> {
    folders.iter().find(|name| name.as_str() == candidate).or_else(|| folders.iter().find(|name| same_ignoring_case(name, candidate))).cloned()
}

fn same_ignoring_case(a: &str, b: &str) -> bool {
    a.to_lowercase() == b.to_lowercase()
}

fn find_project_in(input: &str, tasks_dir: &std::path::Path, folders: &[String]) -> Option<String> {
    // Inputs containing path separators or traversal sequences are never
    // treated as direct prefixes; they can only match via project-name
    // resolution or prefix generation.
    if crate::storage::safety::is_valid_project_prefix(input)
        && let Some(folder) = existing_folder(folders, input)
    {
        return Some(folder);
    }
    let named: Vec<(&String, String)> = folders.iter().filter_map(|folder| Some((folder, configured_name(tasks_dir, folder)?))).collect();
    let exact = named.iter().find(|(_, name)| name == input);
    exact.or_else(|| named.iter().find(|(_, name)| same_ignoring_case(name, input))).map(|(folder, _)| (*folder).clone())
}

/// Smart resolver that accepts either a project name or prefix and returns the appropriate prefix
/// for storage operations. This allows users to use either format in --project parameters.
/// The name of a folder that a setting keeps its files in stays that name, so a create refuses it
/// ([`check_not_store_folder`](crate::utils::store_folders::check_not_store_folder)) instead of
/// starting a project with a similar prefix.
pub fn resolve_project_input(input: &str, tasks_dir: &std::path::Path) -> String {
    let folders = project_folders(tasks_dir);
    if let Some(folder) = find_project_in(input, tasks_dir, &folders) {
        return folder;
    }
    if let Some(folder) = crate::utils::store_folders::refused_folder(input, tasks_dir) {
        return folder;
    }

    // Otherwise the prefix generated from the name. When that folder belongs
    // to a project with a different configured name (Alpha vs Alphabet both
    // give ALPH), pick the next free prefix instead of merging the two
    // projects (DEV-269). A project named after its prefix (AUTH) has a
    // different name too (DEV-1694); one without a name takes any. A prefix
    // that is another project's name is not free either: it would take that
    // name over (DEV-2153).
    let generated_prefix = generate_project_prefix(input);
    let mut candidate = generated_prefix.clone();
    let mut suffix = 2;
    loop {
        match existing_folder(&folders, &candidate) {
            Some(folder) if configured_name(tasks_dir, &folder).is_none_or(|name| same_ignoring_case(&name, input)) => return folder,
            None if find_project_in(&candidate, tasks_dir, &folders).is_none()
                && crate::utils::store_folders::refused_folder(&candidate, tasks_dir).is_none() =>
            {
                return candidate;
            }
            _ => {}
        }
        candidate = format!("{generated_prefix}{suffix}");
        suffix += 1;
    }
}

/// [`resolve_project_input`] for a command that only reads: the project `input` names, here or in a workspace
/// nested next to this one, whose tickets listings hold too. A name without a project is an error (DEV-1825).
pub fn existing_project(input: &str, tasks_dir: &std::path::Path) -> Result<String, String> {
    let nested = crate::storage::locator::StorageLocator::candidate_task_roots(tasks_dir);
    let roots: Vec<&std::path::Path> = std::iter::once(tasks_dir).chain(nested.iter().map(std::path::PathBuf::as_path)).collect();
    let input = input.trim();
    roots.iter().find_map(|root| project_in(input, root)).ok_or_else(|| unknown_project(input, &roots))
}

/// The project that has `input` as its prefix or configured name, here or in a workspace nested next to this one.
pub fn find_project_here_or_nested(input: &str, tasks_dir: &std::path::Path) -> Option<String> {
    find_project(input, tasks_dir)
        .or_else(|| crate::storage::locator::StorageLocator::candidate_task_roots(tasks_dir).iter().find_map(|root| find_project(input, root)))
}

/// The existing project folder [`resolve_project_input`] gives for `input`.
pub fn project_in(input: &str, tasks_dir: &std::path::Path) -> Option<String> {
    Some(resolve_project_input(input, tasks_dir)).filter(|prefix| project_folders(tasks_dir).contains(prefix))
}

/// The error for a name that none of the projects in `roots` has.
pub fn unknown_project(input: &str, roots: &[&std::path::Path]) -> String {
    let projects: std::collections::BTreeSet<String> = roots.iter().flat_map(|root| crate::config::persistence::existing_projects(root)).collect();
    if projects.is_empty() {
        return format!("Project '{input}' not found. There are no projects yet.");
    }
    format!("Project '{input}' not found. Existing projects: {}.", projects.into_iter().collect::<Vec<_>>().join(", "))
}

/// Refuses a create in the project `prefix` when `tasks_dir` holds other projects but not this one: the command was
/// likely meant for another tasks folder (DEV-2513). A folder without projects takes any, its first. `name` is the
/// project as the user typed it.
pub fn check_can_create_in(prefix: &str, name: Option<&str>, tasks_dir: &std::path::Path) -> Result<(), String> {
    crate::utils::store_folders::check_not_store_folder(prefix, tasks_dir)?;
    if project_folder(prefix, tasks_dir).is_some() || crate::config::persistence::existing_projects(tasks_dir).is_empty() {
        return Ok(());
    }
    let name = name.map(str::trim).filter(|name| !name.is_empty()).unwrap_or(prefix);
    let unknown = unknown_project(name, &[tasks_dir]);
    Err(format!("{unknown} Check the tasks folder ({}), or create the project first with '{}'.", tasks_dir.display(), init_command(name, prefix)))
}

/// The command that creates the project `name` with this prefix, named only when it isn't the usual one: that may be
/// another project's (DEV-1694).
pub fn init_command(name: &str, prefix: &str) -> String {
    let prefix = if prefix == generate_project_prefix(name) { String::new() } else { format!(" --prefix {prefix}") };
    let quote = if name.contains(char::is_whitespace) { "\"" } else { "" };
    format!("lotar config init --project {quote}{name}{quote}{prefix}")
}

fn configured_name(tasks_dir: &std::path::Path, folder: &str) -> Option<String> {
    crate::utils::config::read_project_name_from_config(&crate::utils::paths::project_config_path(tasks_dir, folder))
}

/// Whether a create in `prefix` must record `name` for the project to be found
/// by it again: `name` leads there only through its generated prefix, and
/// the project has no configured name yet.
pub fn needs_project_name(name: &str, prefix: &str, tasks_dir: &std::path::Path) -> bool {
    !name.trim().is_empty()
        && !crate::types::eq_letters(name, prefix)
        && configured_name(tasks_dir, prefix).is_none()
        && resolve_project_input(name, tasks_dir) == prefix
}

/// Whether a create in `prefix` records `name`, as the user typed it, in the
/// project's config: the create starts the project, or [`needs_project_name`].
pub fn records_project_name(name: &str, prefix: &str, tasks_dir: &std::path::Path) -> bool {
    project_folder(prefix, tasks_dir).is_none() || needs_project_name(name, prefix, tasks_dir)
}

/// Format a human-friendly project label given a prefix and optional display name.
///
/// Rules mirror the web helpers:
/// - When a display name is present, show "{name} ({PREFIX})"
/// - When display name is absent but prefix exists, show the prefix alone
/// - When both are missing, fall back to the word "Project"
pub fn format_project_label(prefix: &str, display_name: Option<&str>) -> String {
    let trimmed_prefix = prefix.trim();
    let trimmed_name = display_name.unwrap_or("").trim();

    if !trimmed_name.is_empty() {
        if trimmed_prefix.is_empty() {
            trimmed_name.to_string()
        } else if crate::types::eq_letters(trimmed_name, trimmed_prefix) {
            trimmed_prefix.to_string()
        } else {
            format!("{} ({})", trimmed_name, trimmed_prefix)
        }
    } else if !trimmed_prefix.is_empty() {
        trimmed_prefix.to_string()
    } else {
        "Project".to_string()
    }
}

/// Attempt to load the display name for a project from its configuration file.
/// Returns `None` when no config is present or the name is blank.
pub fn project_display_name_from_config(tasks_dir: &std::path::Path, project_prefix: &str) -> Option<String> {
    let config_path = crate::utils::paths::project_config_path(tasks_dir, project_prefix);

    let explicit_name = crate::utils::config::read_project_name_from_config(&config_path);

    if let Some(name) = explicit_name {
        let trimmed = name.trim();
        if !trimmed.is_empty() {
            return Some(trimmed.to_string());
        }
    }

    crate::config::persistence::load_project_config_from_dir(project_prefix, tasks_dir)
        .ok()
        .map(|cfg| cfg.project_name.trim().to_string())
        .filter(|name| !name.is_empty() && !crate::types::eq_letters(name, project_prefix))
}
