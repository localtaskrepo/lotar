//! The instance (DEV-1031): the tasks folder a `lotar serve` [hub] runs on,
//! whose `config.yml` and `automation.yml` hold the settings and rules its
//! served folders share. A served folder's config resolves the instance's
//! `config.yml` below its own, and its automation rules merge with the
//! instance's `automation.yml`.
//!
//! The serving process registers itself; the processes it starts (the
//! queue worker, agent jobs, `run` actions) and any shell that sets
//! [`INSTANCE_DIR_ENV`] find it through that variable. A folder no instance
//! serves resolves as before.
//!
//! [hub]: ../../../../docs/help/serve.md
use crate::config::persistence;
use crate::config::types::{ConfigError, GlobalConfig, ServeFolders};
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{OnceLock, RwLock};

/// Names the instance's tasks folder for a process the instance didn't run in.
pub const INSTANCE_DIR_ENV: &str = "LOTAR_INSTANCE_DIR";

static REGISTERED: OnceLock<RwLock<Option<PathBuf>>> = OnceLock::new();
static SERVED: OnceLock<RwLock<HashMap<PathBuf, Vec<PathBuf>>>> = OnceLock::new();

fn registered() -> &'static RwLock<Option<PathBuf>> {
    REGISTERED.get_or_init(|| RwLock::new(None))
}

fn served_cache() -> &'static RwLock<HashMap<PathBuf, Vec<PathBuf>>> {
    SERVED.get_or_init(|| RwLock::new(HashMap::new()))
}

fn canonical(path: &Path) -> PathBuf {
    path.canonicalize().unwrap_or_else(|_| path.to_path_buf())
}

/// Make this process the instance on `root`, serving `folders` (`root` among them).
pub fn register(root: &Path, folders: impl IntoIterator<Item = PathBuf>) {
    let root = canonical(root);
    if let Ok(mut cache) = served_cache().write() {
        cache.insert(root.clone(), folders.into_iter().map(|folder| canonical(&folder)).collect());
    }
    if let Ok(mut guard) = registered().write() {
        *guard = Some(root);
    }
}

/// The instance's tasks folder: the registered one, else [`INSTANCE_DIR_ENV`].
pub fn root() -> Option<PathBuf> {
    if let Some(root) = registered().read().ok().and_then(|guard| guard.clone()) {
        return Some(root);
    }
    let raw = std::env::var_os(INSTANCE_DIR_ENV)?;
    let path = PathBuf::from(raw);
    if path.as_os_str().is_empty() {
        return None;
    }
    let path = std::path::absolute(&path).unwrap_or(path);
    path.is_dir().then(|| canonical(&path))
}

/// The folders `root` serves, itself first; empty when it is no hub.
fn served(root: &Path) -> Vec<PathBuf> {
    if let Some(folders) = served_cache().read().ok().and_then(|cache| cache.get(root).cloned()) {
        return folders;
    }
    let folders: Vec<PathBuf> = served_folders(root).ok().flatten().unwrap_or_default().into_iter().map(|(_, path)| path).collect();
    if let Ok(mut cache) = served_cache().write() {
        cache.insert(root.to_path_buf(), folders.clone());
    }
    folders
}

/// The instance that serves `tasks_dir`, which may be the instance's own folder.
pub fn serving(tasks_dir: &Path) -> Option<PathBuf> {
    let root = root()?;
    let folder = canonical(tasks_dir);
    served(&root).contains(&folder).then_some(root)
}

/// The other folders the instance that serves `tasks_dir` serves, its own
/// first; empty when no instance serves it (DEV-1164).
pub fn other_served(tasks_dir: &Path) -> Vec<PathBuf> {
    let Some(root) = root() else {
        return Vec::new();
    };
    let folder = canonical(tasks_dir);
    let folders = served(&root);
    if !folders.contains(&folder) {
        return Vec::new();
    }
    folders.into_iter().filter(|served| *served != folder).collect()
}

/// Whether `tasks_dir`'s home config ranks below its repository's and
/// instance's config: in every folder an instance serves, its own included.
pub fn home_lowest(tasks_dir: &Path) -> bool {
    serving(tasks_dir).is_some()
}

/// The instance whose config is a layer of `tasks_dir`'s: one that serves it
/// from another folder.
pub fn layer_root(tasks_dir: &Path) -> Option<PathBuf> {
    let root = root()?;
    let folder = canonical(tasks_dir);
    // The instance's own folder first: finding what it serves reads its repos.
    (root != folder && served(&root).contains(&folder)).then_some(root)
}

/// The instance layer of `tasks_dir`'s config, `None` when it has none.
pub fn layer_config(tasks_dir: &Path) -> Option<Result<GlobalConfig, ConfigError>> {
    let root = layer_root(tasks_dir)?;
    match persistence::load_global_config(Some(&root)) {
        Err(ConfigError::FileNotFound(_)) => None,
        loaded => Some(loaded),
    }
}

/// The folders a hub on `primary` serves, by registered name (`.` for
/// `primary`, first), canonical; `None` when `server.serve` selects none.
/// The server folder's `server.serve` wins over the home one.
pub fn served_folders(primary: &Path) -> Result<Option<Vec<(String, PathBuf)>>, String> {
    let home = persistence::load_home_config().unwrap_or_default();
    let local = match persistence::load_global_config(Some(primary)) {
        Ok(config) => config,
        Err(ConfigError::FileNotFound(_)) => GlobalConfig::default(),
        Err(err) => return Err(format!("Cannot load config at {}: {err}", primary.display())),
    };
    let mut names = match local.server_serve.or(home.server_serve) {
        None => return Ok(None),
        Some(ServeFolders::Names(names)) => names,
        Some(ServeFolders::All(_)) => repos(primary).into_keys().collect(),
    };
    if names.is_empty() {
        return Ok(None);
    }
    names.sort();
    names.dedup();
    let primary = primary.canonicalize().map_err(|err| format!("{}: {err}", primary.display()))?;
    let mut folders = vec![(".".to_string(), primary.clone())];
    for name in names {
        let path = repo_tasks_dir(&primary, &name)?;
        let path = path.canonicalize().map_err(|err| format!("repo '{name}' at {}: {err}", path.display()))?;
        if !folders.iter().any(|(_, folder)| *folder == path) {
            folders.push((name, path));
        }
    }
    // Existing monorepo task roots participate in ownership as well.
    for index in 0..folders.len() {
        let (repo, root) = folders[index].clone();
        for (position, path) in crate::storage::locator::StorageLocator::candidate_task_roots(&root).into_iter().enumerate() {
            if !folders.iter().any(|(_, folder)| *folder == path) {
                folders.push((format!("{repo}/{position}"), path));
            }
        }
    }
    Ok(Some(folders))
}

/// Settings that belong in the instance's `config.yml`, not the home config:
/// the hub, the server, agent profiles, merges, queue limits, gates and job
/// history. `agent.hosts` stay in the home config (DEV-901).
pub const INSTANCE_SETTINGS: &[&str] = &[
    "server.serve",
    "server.port",
    "server.public_url",
    "agents",
    "agent.merge",
    "agent.worktree.max_parallel_jobs",
    "agent.provider_gate",
    "agent.memory_gate",
    "agent.disk_gate",
    "agent.job_history",
];

/// The [`INSTANCE_SETTINGS`] a config file's YAML sets, nested or dotted.
pub fn instance_settings_in(content: &str) -> Vec<&'static str> {
    let Ok(value) = serde_yaml_ng::from_str::<serde_yaml_ng::Value>(content) else {
        return Vec::new();
    };
    INSTANCE_SETTINGS.iter().copied().filter(|setting| sets(&value, setting)).collect()
}

fn sets(value: &serde_yaml_ng::Value, path: &str) -> bool {
    let Some(map) = value.as_mapping() else {
        return false;
    };
    if map.contains_key(path) {
        return true;
    }
    let segments: Vec<&str> = path.split('.').collect();
    (1..segments.len()).any(|split| map.get(segments[..split].join(".").as_str()).is_some_and(|child| sets(child, &segments[split..].join("."))))
}

/// One `repos` entry and the tasks folder whose repository its relative path starts at.
struct RepoEntry {
    raw: String,
    base: PathBuf,
}

fn repo_entries(local_root: &Path) -> BTreeMap<String, RepoEntry> {
    let base = |root: &Path| root.parent().unwrap_or(root).to_path_buf();
    let mut repos = BTreeMap::new();
    let mut add = |config: GlobalConfig, root: &Path| {
        for (name, raw) in config.repos {
            repos.insert(name, RepoEntry { raw, base: base(root) });
        }
    };
    if let Ok(home) = persistence::load_home_config() {
        add(home, local_root);
    }
    if let Some(instance) = layer_root(local_root)
        && let Ok(config) = persistence::load_global_config(Some(&instance))
    {
        add(config, &instance);
    }
    if let Ok(config) = persistence::load_global_config(Some(local_root)) {
        add(config, local_root);
    }
    repos
}

/// Registered repos for the tasks folder `local_root`: the home config's,
/// then its instance's, then the workspace's own; a later one wins for the
/// same name.
pub fn repos(local_root: &Path) -> BTreeMap<String, String> {
    repo_entries(local_root).into_iter().map(|(name, entry)| (name, entry.raw)).collect()
}

/// The tasks folder of registered repo `name`. A relative path starts at
/// the repository whose config registers it (the home config's at the
/// repository that holds `local_root`).
pub fn repo_tasks_dir(local_root: &Path, name: &str) -> Result<PathBuf, String> {
    let entries = repo_entries(local_root);
    let entry = entries.get(name).ok_or_else(|| format!("repo '{name}' is not registered in the repos setting"))?;
    let path = match entry.raw.strip_prefix("~/") {
        Some(rest) => dirs::home_dir().ok_or("home directory not found")?.join(rest),
        None => PathBuf::from(&entry.raw),
    };
    let path = if path.is_relative() { entry.base.join(path) } else { path };
    let nested = path.join(".tasks");
    if nested.is_dir() {
        return Ok(nested);
    }
    if path.is_dir() {
        return Ok(path);
    }
    Err(format!("repo '{name}' has no tasks folder at {}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::trust::{TRUST_ALL_ENV, TRUST_FILE_ENV, TrustService};

    /// An instance on `<temp>/hub/.tasks` serving `<temp>/app/.tasks`.
    fn setup(hub_config: &str, app_config: &str) -> (tempfile::TempDir, PathBuf, PathBuf) {
        let temp = tempfile::tempdir().unwrap();
        // SAFETY: nextest runs each test in its own process.
        unsafe {
            std::env::set_var("LOTAR_IGNORE_HOME_CONFIG", "1");
            std::env::remove_var(TRUST_ALL_ENV);
            std::env::set_var(TRUST_FILE_ENV, temp.path().join("trust.yml"));
        }
        let hub = temp.path().join("hub/.tasks");
        let app = temp.path().join("app/.tasks");
        std::fs::create_dir_all(&hub).unwrap();
        std::fs::create_dir_all(&app).unwrap();
        std::fs::write(hub.join("config.yml"), format!("server:\n  serve: [app]\nrepos:\n  app: ../app\n{hub_config}")).unwrap();
        std::fs::write(app.join("config.yml"), app_config).unwrap();
        // SAFETY: as above.
        unsafe { std::env::set_var(INSTANCE_DIR_ENV, &hub) };
        (temp, hub, app)
    }

    #[test]
    fn a_served_folder_has_the_instance_as_a_layer_and_the_instance_has_none() {
        let (temp, hub, app) = setup("", "");
        let hub = hub.canonicalize().unwrap();
        assert_eq!(layer_root(&app), Some(hub.clone()));
        assert_eq!(serving(&app), Some(hub.clone()));
        assert_eq!(layer_root(&hub), None);
        assert_eq!(serving(&hub), Some(hub));
        let other = temp.path().join("other/.tasks");
        std::fs::create_dir_all(&other).unwrap();
        assert_eq!(serving(&other), None);
    }

    #[test]
    fn other_served_names_the_instances_other_folders() {
        let (temp, hub, app) = setup("", "");
        let (hub, app) = (hub.canonicalize().unwrap(), app.canonicalize().unwrap());
        assert_eq!(other_served(&app), std::slice::from_ref(&hub), "from a served folder, the instance's own");
        assert_eq!(other_served(&hub), std::slice::from_ref(&app), "from the instance's own, the folders it serves");
        let other = temp.path().join("other/.tasks");
        std::fs::create_dir_all(&other).unwrap();
        assert!(other_served(&other).is_empty(), "a folder the instance doesn't serve");
        register(&hub, [hub.clone()]);
        assert!(other_served(&hub).is_empty(), "an instance that serves only its own folder");
    }

    #[test]
    fn without_an_instance_nothing_changes() {
        let (_temp, _hub, app) = setup("", "");
        // SAFETY: nextest runs each test in its own process.
        unsafe { std::env::remove_var(INSTANCE_DIR_ENV) };
        assert_eq!(root(), None);
        assert_eq!(layer_root(&app), None);
    }

    #[test]
    fn relative_repo_paths_start_at_the_repository_that_registers_them() {
        let (temp, _hub, app) = setup("  lib: ../lib\n", "repos:\n  tools: ../tools\n");
        std::fs::create_dir_all(temp.path().join("lib/.tasks")).unwrap();
        std::fs::create_dir_all(temp.path().join("tools/.tasks")).unwrap();
        let names: Vec<_> = repos(&app).into_keys().collect();
        assert_eq!(names, ["app", "lib", "tools"], "the instance's repos and the folder's own");
        let found = |name: &str| repo_tasks_dir(&app, name).unwrap().canonicalize().unwrap();
        assert_eq!(found("lib"), temp.path().join("lib/.tasks").canonicalize().unwrap());
        assert_eq!(found("tools"), temp.path().join("tools/.tasks").canonicalize().unwrap());
    }

    #[test]
    fn the_instance_config_sits_below_the_folder_config() {
        let (_temp, _hub, app) = setup(
            "default:\n  assignee: hub-person\n  tags: [shared]\n  priority: High\nagent:\n  hosts:\n    spare:\n      ssh: spare\n      t3_environment: spare\n",
            "default:\n  assignee: app-person\n  priority: Medium\n",
        );
        let resolved = crate::config::resolution::load_and_merge_configs(Some(&app)).unwrap();
        assert_eq!(resolved.default_assignee.as_deref(), Some("app-person"));
        assert_eq!(resolved.default_tags, ["shared"], "a value the folder doesn't set comes from the instance");
        assert_eq!(resolved.default_priority.as_str(), "Medium", "an explicit default value still wins over the instance");
        assert!(resolved.agent_hosts.is_empty(), "agent hosts stay the user's to set");
    }

    #[test]
    fn in_a_served_folder_home_ranks_below_the_instance() {
        let (temp, hub, app) = setup("default:\n  assignee: hub-person\n", "default:\n  reporter: app-person\n");
        let home = temp.path().join("home");
        std::fs::create_dir_all(&home).unwrap();
        std::fs::write(
            home.join(".lotar"),
            "default:\n  assignee: home-person\n  reporter: home-person\n  tags: [mine]\nagent:\n  hosts:\n    spare:\n      ssh: spare\n      t3_environment: spare\n",
        )
        .unwrap();
        // SAFETY: nextest runs each test in its own process.
        unsafe {
            std::env::set_var("HOME", &home);
            std::env::set_var("LOTAR_IGNORE_HOME_CONFIG", "0");
            std::env::remove_var("LOTAR_TEST_MODE");
            std::env::remove_var("RUST_TEST_THREADS");
        }
        assert!(home_lowest(&app) && home_lowest(&hub));
        let resolved = crate::config::resolution::load_and_merge_configs(Some(&app)).unwrap();
        assert_eq!(resolved.default_assignee.as_deref(), Some("hub-person"), "the instance over home");
        assert_eq!(resolved.default_reporter.as_deref(), Some("app-person"), "the repository over home");
        assert_eq!(resolved.default_tags, ["mine"], "home fills what neither sets");
        assert!(resolved.agent_hosts.contains_key("spare"), "hosts still come from home");
        let other = temp.path().join("other/.tasks");
        std::fs::create_dir_all(&other).unwrap();
        std::fs::write(other.join("config.yml"), "default:\n  reporter: other-person\n").unwrap();
        let resolved = crate::config::resolution::load_and_merge_configs(Some(&other)).unwrap();
        assert_eq!(resolved.default_reporter.as_deref(), Some("home-person"), "outside the instance, home stays above the repository");
    }

    #[test]
    fn instance_settings_are_found_nested_or_dotted() {
        let found = instance_settings_in(
            "server:\n  serve: [app]\nagent.merge:\n  push: true\nagent:\n  worktree:\n    max_parallel_jobs: 2\n    enabled: true\n  hosts: {}\ndefault:\n  reporter: me\n",
        );
        assert_eq!(found, ["server.serve", "agent.merge", "agent.worktree.max_parallel_jobs"]);
        assert!(instance_settings_in("not: [yaml").is_empty());
    }

    #[test]
    fn commands_need_the_instance_trusted_too() {
        let (_temp, hub, app) = setup("", "");
        std::fs::write(hub.join("automation.yml"), "automation:\n  rules: []\n").unwrap();
        std::fs::write(app.join("automation.yml"), "automation:\n  rules: []\n").unwrap();
        assert!(TrustService::trust(&app).unwrap());
        assert!(!TrustService::allows_commands(&app), "the instance is not trusted yet");
        assert!(TrustService::untrusted_message(&app, "a run").contains(&hub.canonicalize().unwrap().display().to_string()));
        assert!(TrustService::trust(&hub).unwrap());
        assert!(TrustService::allows_commands(&app));
    }
}
