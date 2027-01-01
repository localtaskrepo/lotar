//! The instance (DEV-1031): the tasks folder a `lotar serve` [hub] runs on,
//! whose `config.yml` and `automation.yml` hold the settings and rules its
//! served folders share. A served folder's config resolves the instance's
//! `config.yml` below its own, and its automation rules merge with the
//! instance's `automation.yml`.
//!
//! The serving process registers itself; the processes it starts (the
//! queue worker, agent jobs, `run` actions) and any shell that sets
//! [`INSTANCE_DIR_ENV`] find it through that variable. Any other process
//! asks the [finder](install_finder): the instance that last recorded
//! serving the folder, running or not (DEV-1304). A folder no instance
//! serves can name one with `instance: <path>` in its own `config.yml`
//! (DEV-1303): it then resolves that instance's `config.yml` the same way,
//! without being served, sharing its rules or sending it writes. Any other
//! folder resolves as before.
//!
//! [hub]: ../../../../docs/help/serve.md
use crate::config::persistence;
use crate::config::types::{ConfigError, GlobalConfig, ServeFolders, TrustedService};
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{OnceLock, RwLock};

/// Names the instance's tasks folder for a process the instance didn't run in.
pub const INSTANCE_DIR_ENV: &str = "LOTAR_INSTANCE_DIR";

static REGISTERED: OnceLock<RwLock<Option<PathBuf>>> = OnceLock::new();
/// Per instance and layer: the folders it serves.
type ServedCache = HashMap<(PathBuf, Option<PathBuf>), Vec<PathBuf>>;
static SERVED: OnceLock<RwLock<ServedCache>> = OnceLock::new();
/// Per folder: the `config.yml` content last read and the instance it names.
/// A folder's config text and the `instance` setting in it, unresolved: the
/// named folder can appear or go while a server runs.
type NamedCache = HashMap<PathBuf, (String, Option<String>)>;
static NAMED: OnceLock<RwLock<NamedCache>> = OnceLock::new();
static REGISTERED_LAYER: OnceLock<RwLock<Option<PathBuf>>> = OnceLock::new();
static FINDER: OnceLock<Finder> = OnceLock::new();

/// What the instance that last served a folder recorded about itself.
pub struct Recorded {
    /// The instance's own tasks folder.
    pub instance: PathBuf,
    /// The instance serving it when it started (see [`start_layer`]), whose
    /// `repos` its `server.serve` names may come from.
    pub layer: Option<PathBuf>,
    /// The folders it serves, its own first, when `--config` had a say in
    /// them ([`start_overridden`]), so no config file tells (DEV-1706).
    pub folders: Option<Vec<PathBuf>>,
}

/// What the instance's start decided about the folders it serves.
struct Start {
    layer: Option<PathBuf>,
    folders: Option<Vec<PathBuf>>,
}

/// Names the instance that last served a tasks folder, from what that
/// instance recorded; `None` when none did.
pub type Finder = fn(&Path) -> Option<Recorded>;

/// Let a process the instance didn't start find a folder's instance without
/// [`INSTANCE_DIR_ENV`] (DEV-1304). The first call wins.
pub fn install_finder(finder: Finder) {
    let _ = FINDER.set(finder);
}

fn registered() -> &'static RwLock<Option<PathBuf>> {
    REGISTERED.get_or_init(|| RwLock::new(None))
}

fn served_cache() -> &'static RwLock<ServedCache> {
    SERVED.get_or_init(|| RwLock::new(HashMap::new()))
}

fn canonical(path: &Path) -> PathBuf {
    path.canonicalize().unwrap_or_else(|_| path.to_path_buf())
}

/// Make this process the instance on `root`, serving `folders` (`root` among them).
pub fn register(root: &Path, folders: impl IntoIterator<Item = PathBuf>) {
    let root = canonical(root);
    let layer = start_layer(&root);
    if let Ok(mut guard) = REGISTERED_LAYER.get_or_init(|| RwLock::new(None)).write() {
        guard.clone_from(&layer);
    }
    if let Ok(mut cache) = served_cache().write() {
        cache.insert((root.clone(), layer), folders.into_iter().map(|folder| canonical(&folder)).collect());
    }
    if let Ok(mut guard) = registered().write() {
        *guard = Some(root);
    }
}

/// The instance's tasks folder: the registered one, else [`INSTANCE_DIR_ENV`].
pub fn root() -> Option<PathBuf> {
    if let Some(root) = registered_root() {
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

/// The [`start_layer`] of the instance this process [registered](register),
/// for its record: a shell rebuilds its served folders with it (DEV-1304).
pub fn registered_layer() -> Option<PathBuf> {
    REGISTERED_LAYER.get()?.read().ok()?.clone()
}

/// The instance a hub starting on `primary` is served by, from [`root`]
/// alone (never a record): its `repos` count for the hub's `server.serve`.
pub fn start_layer(primary: &Path) -> Option<PathBuf> {
    let root = root()?;
    let folder = canonical(primary);
    (root != folder && served(&root, &own_start(&root, &folder)).contains(&folder)).then_some(root)
}

/// The instance a folder's lookup starts at, with the layer its
/// `server.serve` names resolve with: [`root`] and its own layer, else the
/// instance and layer from the record the finder holds for `tasks_dir`
/// itself (DEV-1314: the instance's own record can name another instance
/// since). Either must still serve it to count.
fn root_for(tasks_dir: &Path) -> Option<(PathBuf, Start)> {
    if let Some(root) = root() {
        let start = own_start(&root, tasks_dir);
        return Some((root, start));
    }
    let found = FINDER.get()?(tasks_dir)?;
    let root = found.instance.is_dir().then(|| canonical(&found.instance))?;
    let folders = match record_of(&root, &root) {
        Some(own) => own.folders,
        None => found.folders,
    };
    Some((root, Start { layer: existing(found.layer), folders }))
}

/// The record the finder holds for `folder`, when it names `root`.
fn record_of(root: &Path, folder: &Path) -> Option<Recorded> {
    FINDER.get()?(folder).filter(|found| canonical(&found.instance) == root)
}

fn existing(path: Option<PathBuf>) -> Option<PathBuf> {
    path.filter(|path| path.is_dir()).map(|path| canonical(&path))
}

fn registered_root() -> Option<PathBuf> {
    registered().read().ok()?.clone()
}

/// How `root` started. The layer: this process's, its [`start_layer`] here,
/// else the one its own record names. The folders: from its own record, the
/// latest, else the one for `tasks_dir` (another server can hold its own).
fn own_start(root: &Path, tasks_dir: &Path) -> Start {
    if registered_root().as_deref() == Some(root) {
        return Start { layer: registered_layer(), folders: None };
    }
    let (recorded, folders) = match record_of(root, root) {
        Some(own) => (own.layer, own.folders),
        None => (None, record_of(root, tasks_dir).and_then(|found| found.folders)),
    };
    Start { layer: start_layer(root).or_else(|| existing(recorded)), folders }
}

/// Whether `--config` has a say in the folders a server started by this
/// process serves: other processes can't resolve them from the config files.
pub fn start_overridden() -> bool {
    crate::config::resolution::active_cli_layer().is_some_and(|(_, keys)| keys.has("server_serve") || keys.has("repos"))
}

fn cli_config() -> Option<GlobalConfig> {
    crate::config::resolution::active_cli_layer().map(|(config, _)| config)
}

/// The folders `root` serves, itself first: those its `start` recorded, else
/// its `server.serve` names resolved with the start's layer; empty when it is
/// no hub.
fn served(root: &Path, start: &Start) -> Vec<PathBuf> {
    if let Some(folders) = &start.folders {
        // A server on its own folder alone is no hub.
        return if folders.len() > 1 { folders.clone() } else { Vec::new() };
    }
    let key = (root.to_path_buf(), start.layer.clone());
    if let Some(folders) = served_cache().read().ok().and_then(|cache| cache.get(&key).cloned()) {
        return folders;
    }
    let folders: Vec<PathBuf> = folders_with(root, start.layer.as_deref(), None).ok().flatten().unwrap_or_default().into_iter().map(|(_, path)| path).collect();
    if let Ok(mut cache) = served_cache().write() {
        cache.insert(key, folders.clone());
    }
    folders
}

/// The instance that serves `tasks_dir`, which may be the instance's own folder.
pub fn serving(tasks_dir: &Path) -> Option<PathBuf> {
    let (root, start) = root_for(tasks_dir)?;
    let folder = canonical(tasks_dir);
    served(&root, &start).contains(&folder).then_some(root)
}

/// The other folders the instance that serves `tasks_dir` serves, its own
/// first; empty when no instance serves it (DEV-1164).
pub fn other_served(tasks_dir: &Path) -> Vec<PathBuf> {
    let Some((root, start)) = root_for(tasks_dir) else {
        return Vec::new();
    };
    let folder = canonical(tasks_dir);
    let folders = served(&root, &start);
    if !folders.contains(&folder) {
        return Vec::new();
    }
    folders.into_iter().filter(|served| *served != folder).collect()
}

/// Whether `tasks_dir`'s home config ranks below its repository's and
/// instance's config: in every folder an instance serves, its own included,
/// and in a folder that names one.
pub fn home_lowest(tasks_dir: &Path) -> bool {
    serving(tasks_dir).is_some() || layer_root(tasks_dir).is_some()
}

/// The instance that serves `tasks_dir` from another folder.
pub fn hub_layer_root(tasks_dir: &Path) -> Option<PathBuf> {
    let (root, start) = root_for(tasks_dir)?;
    let folder = canonical(tasks_dir);
    // The instance's own folder first: finding what it serves reads its repos.
    (root != folder && served(&root, &start).contains(&folder)).then_some(root)
}

/// The instance whose config is a layer of `tasks_dir`'s: one that serves it
/// from another folder, else the one its own `instance` setting names.
pub fn layer_root(tasks_dir: &Path) -> Option<PathBuf> {
    hub_layer_root(tasks_dir).or_else(|| named(tasks_dir))
}

/// The tasks folder `tasks_dir`'s own `config.yml` names with `instance`
/// (DEV-1303); `None` without the setting, when it names `tasks_dir` itself
/// or a path with no folder ([`named_setting`] tells those apart).
pub fn named(tasks_dir: &Path) -> Option<PathBuf> {
    let content = std::fs::read_to_string(crate::utils::paths::global_config_path(tasks_dir)).ok()?;
    let folder = canonical(tasks_dir);
    let cache = NAMED.get_or_init(|| RwLock::new(HashMap::new()));
    let cached = cache.read().ok().and_then(|cache| cache.get(&folder).filter(|(text, _)| *text == content).map(|(_, raw)| raw.clone()));
    let raw = match cached {
        Some(raw) => raw,
        None => {
            let raw = raw_setting(&content);
            if let Ok(mut cache) = cache.write() {
                cache.insert(folder.clone(), (content, raw.clone()));
            }
            raw
        }
    };
    resolve_setting(&folder, &raw?).ok()
}

/// The raw `instance` setting of `tasks_dir`'s own `config.yml`, and the
/// tasks folder it names or why it names none.
pub fn named_setting(tasks_dir: &Path) -> Option<(String, Result<PathBuf, String>)> {
    let content = std::fs::read_to_string(crate::utils::paths::global_config_path(tasks_dir)).ok()?;
    let raw = raw_setting(&content)?;
    let found = resolve_setting(&canonical(tasks_dir), &raw);
    Some((raw, found))
}

fn raw_setting(content: &str) -> Option<String> {
    let value = crate::utils::yaml::from_str::<serde_yaml_ng::Value>(content).ok()?;
    let raw = value.get("instance")?.as_str()?.trim().to_string();
    (!raw.is_empty()).then_some(raw)
}

fn resolve_setting(folder: &Path, raw: &str) -> Result<PathBuf, String> {
    named_tasks_dir(folder, raw).and_then(|root| if root == folder { Err("it names this folder itself".to_string()) } else { Ok(root) })
}

/// The tasks folder `raw` names: `~/` is home, a relative path starts at the
/// repository holding `folder`; a repository's `.tasks` or the folder itself.
fn named_tasks_dir(folder: &Path, raw: &str) -> Result<PathBuf, String> {
    let path = match raw.strip_prefix("~/") {
        Some(rest) => dirs::home_dir().ok_or("home directory not found")?.join(rest),
        None => PathBuf::from(raw),
    };
    let path = if path.is_relative() { folder.parent().unwrap_or(folder).join(path) } else { path };
    let nested = path.join(".tasks");
    if nested.is_dir() {
        return Ok(canonical(&nested));
    }
    if path.is_dir() {
        return Ok(canonical(&path));
    }
    Err(format!("no tasks folder at {}", path.display()))
}

/// Settings that describe the instance's own repository and server: its
/// merge checks and push, its port, address and served folders. A folder
/// that only names the instance doesn't take them (DEV-1348).
/// The core ones here; a registered section adds its own (DEV-1506).
const OWN_SETTINGS: &[&str] = &["server_port", "server_public_url", "server_serve"];

fn own_settings() -> impl Iterator<Item = &'static str> {
    OWN_SETTINGS.iter().chain(crate::config::section::section_list(|section| section.own_settings())).copied()
}

/// The instance layer of `tasks_dir`'s config, `None` when it has none;
/// without the [`OWN_SETTINGS`] when the folder only names the instance.
pub fn layer_config(tasks_dir: &Path) -> Option<Result<GlobalConfig, ConfigError>> {
    let root = layer_root(tasks_dir)?;
    match persistence::load_global_config(Some(&root)) {
        Err(ConfigError::FileNotFound(_)) => None,
        Ok(config) if hub_layer_root(tasks_dir).is_none() => {
            let defaults = GlobalConfig::default();
            let mut agent_section = config.agent_section.clone();
            agent_section.reset_fields(crate::config::section::section_list(|section| section.own_settings()));
            Some(Ok(GlobalConfig {
                agent_section,
                server_port: defaults.server_port,
                server_public_url: defaults.server_public_url,
                server_serve: defaults.server_serve,
                ..config
            }))
        }
        loaded => Some(loaded),
    }
}

/// Whether the dotted [`INSTANCE_SETTINGS`] key is one of the [`OWN_SETTINGS`],
/// which a folder that only names the instance doesn't take from it (DEV-1349).
pub fn is_own_setting(key: &str) -> bool {
    let flat = key.replace('.', "_");
    own_settings().any(|setting| setting == flat)
}

/// The keys the instance layer of `tasks_dir`'s config sets, matching [`layer_config`].
pub fn layer_keys(tasks_dir: &Path) -> crate::config::resolution::LayerKeys {
    let Some(root) = layer_root(tasks_dir) else {
        return crate::config::resolution::LayerKeys::default();
    };
    let keys = crate::config::resolution::LayerKeys::from_file(&crate::utils::paths::global_config_path(&root));
    if hub_layer_root(tasks_dir).is_some() { keys } else { own_settings().fold(keys, |keys, field| keys.without(field)) }
}

/// The folders a hub on `primary` serves, by registered name (`.` for
/// `primary`, first), canonical; `None` when `server.serve` selects none.
/// `--config`'s `server.serve` wins over the server folder's, which wins over
/// the home one. It names repos the home config, the [`start_layer`], the
/// server folder's config and `--config` register; the hub records its start
/// layer, so a shell checking the hub later resolves the same names
/// (DEV-1304), and the folders themselves when `--config` had a say.
pub fn served_folders(primary: &Path) -> Result<Option<Vec<(String, PathBuf)>>, String> {
    folders_with(primary, start_layer(primary).as_deref(), cli_config())
}

fn folders_with(primary: &Path, layer: Option<&Path>, cli: Option<GlobalConfig>) -> Result<Option<Vec<(String, PathBuf)>>, String> {
    let home = persistence::load_home_config().unwrap_or_default();
    let local = match persistence::load_global_config(Some(primary)) {
        Ok(config) => config,
        Err(ConfigError::FileNotFound(_)) => GlobalConfig::default(),
        Err(err) => return Err(format!("Cannot load config at {}: {err}", primary.display())),
    };
    let selected = cli.as_ref().and_then(|config| config.server_serve.clone());
    let mut names = match selected.or(local.server_serve).or(home.server_serve) {
        None => return Ok(None),
        Some(ServeFolders::Names(names)) => names,
        // A named instance's repos are its own to serve (DEV-1303).
        Some(ServeFolders::All(_)) => repo_entries(primary, layer, cli.clone()).into_keys().collect(),
    };
    if names.is_empty() {
        return Ok(None);
    }
    names.sort();
    names.dedup();
    let primary = primary.canonicalize().map_err(|err| format!("{}: {err}", primary.display()))?;
    // Names and paths come from the same registry, without a named instance's repos (DEV-1303).
    let entries = repo_entries(&primary, layer, cli);
    let mut folders = vec![(".".to_string(), primary.clone())];
    for name in names {
        let path = entry_tasks_dir(&entries, &name)?;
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
/// the hub and the server. A registered section adds its own (agent
/// profiles, merges, queue limits, gates; DEV-1506).
pub const INSTANCE_SETTINGS: &[&str] = &["server.serve", "server.port", "server.public_url"];

/// The services a folder trusts, and where its config says so.
pub struct TrustedServices {
    pub services: BTreeMap<String, TrustedService>,
    /// The tasks folder whose `config.yml` sets them; `None` for the home config.
    pub root: Option<PathBuf>,
    /// The layer to credit, as `config show --explain` names it.
    pub source: &'static str,
}

/// `server.trusted_services` for writes to `tasks_dir` (DEV-2528): of the
/// instance that serves it, whatever the served folder's own config says;
/// else the folder's own, else of the instance it names; else the home one.
pub fn trusted_services(tasks_dir: &Path) -> Option<TrustedServices> {
    let hub = hub_layer_root(tasks_dir);
    let roots = match &hub {
        Some(root) => vec![("instance", root.clone())],
        None => std::iter::once(("global", tasks_dir.to_path_buf())).chain(named(tasks_dir).map(|root| ("instance", root))).collect(),
    };
    for (source, root) in roots {
        if let Some(services) = persistence::load_global_config(Some(&root)).ok().and_then(|config| config.server_trusted_services) {
            return Some(TrustedServices { services, root: Some(root), source });
        }
    }
    let services = persistence::load_home_config().ok()?.server_trusted_services?;
    Some(TrustedServices { services, root: None, source: "home" })
}

/// The [`INSTANCE_SETTINGS`] and the section's a config file's YAML sets, nested or dotted.
pub fn instance_settings_in(content: &str) -> Vec<&'static str> {
    let Ok(value) = crate::utils::yaml::from_str::<serde_yaml_ng::Value>(content) else {
        return Vec::new();
    };
    let section = crate::config::section::section_list(|section| section.instance_settings());
    INSTANCE_SETTINGS.iter().chain(section).copied().filter(|setting| sets(&value, setting)).collect()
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

/// The registry of `local_root` with `instance`'s registrations between
/// home's and its own, and those of `--config` (`cli`) on top.
fn repo_entries(local_root: &Path, instance: Option<&Path>, cli: Option<GlobalConfig>) -> BTreeMap<String, RepoEntry> {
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
    if let Some(instance) = instance
        && let Ok(config) = persistence::load_global_config(Some(instance))
    {
        add(config, instance);
    }
    if let Ok(config) = persistence::load_global_config(Some(local_root)) {
        add(config, local_root);
    }
    if let Some(cli) = cli {
        // A hub's `--config` paths start at its own repository, also for a folder it serves.
        add(cli, registered_root().as_deref().unwrap_or(local_root));
    }
    repos
}

/// A tasks folder in a linked git worktree, whose repo registry is its main
/// checkout's (DEV-1728): an instance serves that one, not the worktree.
struct Worktree {
    top: PathBuf,
    main_top: PathBuf,
    /// The same tasks folder in the main checkout.
    main_tasks: PathBuf,
}

impl Worktree {
    /// `None` when the main checkout has no such tasks folder.
    fn of(tasks_dir: &Path) -> Option<Self> {
        let (top, main_top) = crate::workspace::linked_worktree(tasks_dir)?;
        let main_tasks = main_top.join(canonical(tasks_dir).strip_prefix(&top).ok()?);
        main_tasks.is_dir().then_some(Self { top, main_top, main_tasks })
    }

    /// `entry` as registered in the main checkout, `None` when another
    /// repository's config registers it.
    fn in_main(&self, entry: &RepoEntry) -> Option<RepoEntry> {
        let base = self.main_top.join(canonical(&entry.base).strip_prefix(&self.top).ok()?);
        Some(RepoEntry { raw: entry.raw.clone(), base })
    }

    /// The worktree's own copy of a tasks folder in the main checkout.
    fn own_copy(&self, tasks_dir: &Path) -> Option<PathBuf> {
        let copy = self.top.join(canonical(tasks_dir).strip_prefix(&self.main_top).ok()?);
        copy.is_dir().then_some(copy)
    }
}

/// The instance whose `repos` count in `tasks_dir`: its [`layer_root`], and
/// in a linked worktree before a named one the instance serving the main
/// checkout, which may be the main checkout itself.
pub fn registry_root(tasks_dir: &Path) -> Option<PathBuf> {
    registry_root_in(tasks_dir, Worktree::of(tasks_dir).as_ref())
}

fn registry_root_in(tasks_dir: &Path, worktree: Option<&Worktree>) -> Option<PathBuf> {
    let main = worktree.map(|worktree| worktree.main_tasks.as_path());
    hub_layer_root(tasks_dir).or_else(|| serving(main?)).or_else(|| named(tasks_dir)).or_else(|| named(main?))
}

/// Registered repos for the tasks folder `local_root`: the home config's,
/// then its [instance's](registry_root), then the workspace's own, then
/// `--config`'s; a later one wins for the same name.
pub fn repos(local_root: &Path) -> BTreeMap<String, String> {
    repo_entries(local_root, registry_root(local_root).as_deref(), cli_config()).into_iter().map(|(name, entry)| (name, entry.raw)).collect()
}

/// The tasks folder of registered repo `name`. A relative path starts at
/// the repository whose config registers it (the home config's at the
/// repository that holds `local_root`). In a linked worktree it starts at the
/// main checkout when it leads nowhere from the worktree, and a folder of the
/// main checkout stands for the worktree's own copy.
pub fn repo_tasks_dir(local_root: &Path, name: &str) -> Result<PathBuf, String> {
    let worktree = Worktree::of(local_root);
    let entries = repo_entries(local_root, registry_root_in(local_root, worktree.as_ref()).as_deref(), cli_config());
    let found = entry_tasks_dir(&entries, name);
    let Some(worktree) = worktree else {
        return found;
    };
    let path = found.or_else(|reason| {
        let entry = entries.get(name).and_then(|entry| worktree.in_main(entry));
        entry.and_then(|entry| entry.tasks_dir(name).ok()).ok_or(reason)
    })?;
    Ok(worktree.own_copy(&path).unwrap_or(path))
}

/// Where `name` is registered to be, also when nothing is there: a missing
/// repo registered as its folder and as that folder's `.tasks` is one path.
/// `None` when it isn't registered.
pub fn registered_path(local_root: &Path, name: &str) -> Option<PathBuf> {
    let entries = repo_entries(local_root, registry_root(local_root).as_deref(), cli_config());
    let entry = entries.get(name)?;
    let mut path = crate::utils::paths::without_dots(&RepoEntry { raw: entry.raw.clone(), base: canonical(&entry.base) }.path().ok()?);
    if path.ends_with(".tasks") {
        path.pop();
    }
    Some(path)
}

fn entry_tasks_dir(entries: &BTreeMap<String, RepoEntry>, name: &str) -> Result<PathBuf, String> {
    entries.get(name).ok_or_else(|| format!("repo '{name}' is not registered in the repos setting"))?.tasks_dir(name)
}

impl RepoEntry {
    fn path(&self) -> Result<PathBuf, String> {
        Ok(match self.raw.strip_prefix("~/") {
            Some(rest) => dirs::home_dir().ok_or("home directory not found")?.join(rest),
            None => self.base.join(&self.raw),
        })
    }

    fn tasks_dir(&self, name: &str) -> Result<PathBuf, String> {
        let path = self.path()?;
        let nested = path.join(".tasks");
        if nested.is_dir() {
            return Ok(nested);
        }
        if path.is_dir() {
            return Ok(path);
        }
        Err(format!("repo '{name}' has no tasks folder at {}", path.display()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An instance on `<temp>/hub/.tasks` serving `<temp>/app/.tasks`.
    fn setup(hub_config: &str, app_config: &str) -> (tempfile::TempDir, PathBuf, PathBuf) {
        let temp = tempfile::tempdir().unwrap();
        // SAFETY: nextest runs each test in its own process.
        unsafe {
            std::env::set_var("LOTAR_IGNORE_HOME_CONFIG", "1");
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

    type Records = Vec<(PathBuf, PathBuf, Option<PathBuf>)>;
    static RECORDS: RwLock<Records> = RwLock::new(Vec::new());

    fn recorded(tasks_dir: &Path) -> Option<Recorded> {
        let folder = canonical(tasks_dir);
        let records = RECORDS.read().unwrap();
        let (_, instance, layer) = records.iter().find(|(served, _, _)| *served == folder)?;
        Some(Recorded { instance: instance.clone(), layer: layer.clone(), folders: None })
    }

    /// Record that `hub`, started with `layer`, serves `served`; forget what
    /// this process worked out before, as a new shell would.
    fn record(served: &Path, hub: &Path, layer: Option<&Path>) {
        let mut records = RECORDS.write().unwrap();
        records.retain(|(folder, _, _)| *folder != canonical(served));
        records.push((canonical(served), canonical(hub), layer.map(canonical)));
        served_cache().write().unwrap().clear();
    }

    /// Review of DEV-1304: an outer hub registers `app` and serves `inner`;
    /// `inner` serves `app` without registering it. It starts only with the
    /// outer hub named in `LOTAR_INSTANCE_DIR` (as 0.16.13), never from a
    /// record alone, and records that layer, so a shell in `app` finds `inner`
    /// from the same registry, while the outer hub still registers `app`.
    #[test]
    fn a_hub_started_with_an_explicit_instance_is_found_with_its_registry() {
        let (temp, outer, app) = setup("", "");
        // SAFETY: nextest runs each test in its own process.
        unsafe { std::env::remove_var(INSTANCE_DIR_ENV) };
        install_finder(recorded);
        let outer_config = "server:\n  serve: [inner]\nrepos:\n  app: ../app\n  inner: ../inner\n";
        std::fs::write(outer.join("config.yml"), outer_config).unwrap();
        let inner = temp.path().join("inner/.tasks");
        std::fs::create_dir_all(&inner).unwrap();
        std::fs::write(inner.join("config.yml"), "server:\n  serve: [app]\n").unwrap();

        record(&inner, &outer, None);
        assert_eq!(layer_root(&inner), Some(canonical(&outer)), "a shell in inner finds the hub that served it");
        let refused = served_folders(&inner).expect_err("starting inner from the record alone");
        assert!(refused.contains("repo 'app' is not registered"), "{refused}");

        // SAFETY: nextest runs each test in its own process.
        unsafe { std::env::set_var(INSTANCE_DIR_ENV, &outer) };
        assert_eq!(start_layer(&inner), Some(canonical(&outer)));
        let folders = served_folders(&inner).expect("starting inner with the instance named").expect("a hub");
        assert!(folders.iter().any(|(_, path)| *path == canonical(&app)), "{folders:?}");
        // SAFETY: as above.
        unsafe { std::env::remove_var(INSTANCE_DIR_ENV) };

        record(&inner, &inner, Some(&outer));
        record(&app, &inner, Some(&outer));
        assert_eq!(serving(&app), Some(canonical(&inner)), "a shell in app, with inner's recorded layer");
        assert_eq!(layer_root(&app), Some(canonical(&inner)));

        std::fs::write(outer.join("config.yml"), "server:\n  serve: [inner]\nrepos:\n  inner: ../inner\n").unwrap();
        record(&app, &inner, Some(&outer));
        assert_eq!(serving(&app), None, "the current registry decides");

        std::fs::write(inner.join("config.yml"), "server:\n  serve: [app]\nrepos:\n  app: ../app\n").unwrap();
        record(&app, &inner, None);
        assert_eq!(serving(&app), Some(canonical(&inner)), "registered in inner itself");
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
        let other = temp.path().join("other/.tasks");
        std::fs::create_dir_all(&other).unwrap();
        std::fs::write(other.join("config.yml"), "default:\n  reporter: other-person\n").unwrap();
        let resolved = crate::config::resolution::load_and_merge_configs(Some(&other)).unwrap();
        assert_eq!(resolved.default_reporter.as_deref(), Some("home-person"), "outside the instance, home stays above the repository");
    }

    /// DEV-1303: a folder no hub serves names its instance with `instance`.
    #[test]
    fn a_folder_that_names_an_instance_resolves_it_below_its_own_and_above_home() {
        let (temp, hub, app) =
            setup("default:\n  assignee: hub-person\n  tags: [shared]\nagents:\n  hub-cmd:\n    runner: command\n    command: \"true\"\n", "");
        let other = temp.path().join("other/.tasks");
        std::fs::create_dir_all(&other).unwrap();
        std::fs::write(other.join("config.yml"), "instance: ../hub\ndefault:\n  reporter: other-person\n").unwrap();
        let home = temp.path().join("home");
        std::fs::create_dir_all(&home).unwrap();
        std::fs::write(home.join(".lotar"), "default:\n  assignee: home-person\n  reporter: home-person\n  priority: Low\n").unwrap();
        // SAFETY: nextest runs each test in its own process.
        unsafe {
            std::env::set_var("HOME", &home);
            std::env::set_var("LOTAR_IGNORE_HOME_CONFIG", "0");
            std::env::remove_var("LOTAR_TEST_MODE");
            std::env::remove_var("RUST_TEST_THREADS");
            std::env::remove_var(INSTANCE_DIR_ENV);
        }
        let hub = hub.canonicalize().unwrap();
        assert_eq!(named(&other), Some(hub.clone()));
        assert_eq!(layer_root(&other), Some(hub.clone()));
        assert_eq!(serving(&other), None, "naming an instance doesn't make the folder served");
        assert!(other_served(&other).is_empty());
        assert!(home_lowest(&other));
        let resolved = crate::config::resolution::load_and_merge_configs(Some(&other)).unwrap();
        assert_eq!(resolved.default_assignee.as_deref(), Some("hub-person"), "the instance over home");
        assert_eq!(resolved.default_reporter.as_deref(), Some("other-person"), "the folder over home");
        assert_eq!(resolved.default_tags, ["shared"]);
        assert_eq!(layer_root(&app), None, "without LOTAR_INSTANCE_DIR the served folder has no hub");
    }

    #[test]
    fn the_hub_that_serves_a_folder_wins_over_its_instance_setting() {
        let (temp, hub, app) = setup("", "");
        let elsewhere = temp.path().join("elsewhere/.tasks");
        std::fs::create_dir_all(&elsewhere).unwrap();
        std::fs::write(app.join("config.yml"), "instance: ../elsewhere\n").unwrap();
        assert_eq!(layer_root(&app), Some(hub.canonicalize().unwrap()));
    }

    #[test]
    fn an_instance_setting_without_a_folder_adds_no_layer() {
        let (temp, _hub, _app) = setup("", "");
        let other = temp.path().join("other/.tasks");
        std::fs::create_dir_all(&other).unwrap();
        std::fs::write(other.join("config.yml"), "instance: ../missing\n").unwrap();
        assert_eq!(named(&other), None);
        assert!(!home_lowest(&other));
        let (raw, found) = named_setting(&other).unwrap();
        assert_eq!(raw, "../missing");
        assert!(found.unwrap_err().contains("no tasks folder"));
        std::fs::write(other.join("config.yml"), "instance: .tasks\n").unwrap();
        assert_eq!(named(&other), None, "a folder can't be its own instance");
        assert!(named_setting(&other).unwrap().1.is_err());
    }

    #[test]
    fn serve_all_on_a_folder_that_names_an_instance_leaves_out_the_instances_repos() {
        let (temp, _hub, _app) = setup("", "");
        let other = temp.path().join("other/.tasks");
        std::fs::create_dir_all(&other).unwrap();
        std::fs::write(other.join("config.yml"), "instance: ../hub\nserver:\n  serve: all\n").unwrap();
        // SAFETY: nextest runs each test in its own process.
        unsafe { std::env::remove_var(INSTANCE_DIR_ENV) };
        assert!(repos(&other).contains_key("app"), "the instance's repos are known");
        assert_eq!(served_folders(&other).unwrap(), None, "none of the instance's repos are served");
    }

    #[test]
    fn a_folder_that_names_an_instance_serves_repos_from_home_and_its_own_config_not_the_instances() {
        let (temp, _hub, _app) = setup("  lib: ../hub-lib\n", "");
        let home = temp.path().join("home");
        for folder in ["home", "hub-lib/.tasks", "home-lib/.tasks", "other/.tasks"] {
            std::fs::create_dir_all(temp.path().join(folder)).unwrap();
        }
        let home_lib = temp.path().join("home-lib/.tasks").canonicalize().unwrap();
        std::fs::write(home.join(concat!(".lo", "tar")), format!("repos:\n  lib: {}\n", home_lib.display())).unwrap();
        // SAFETY: nextest runs each test in its own process.
        unsafe {
            std::env::set_var("HOME", &home);
            std::env::set_var("LOTAR_IGNORE_HOME_CONFIG", "0");
            std::env::remove_var("LOTAR_TEST_MODE");
            std::env::remove_var("RUST_TEST_THREADS");
            std::env::remove_var(INSTANCE_DIR_ENV);
        }
        let other = temp.path().join("other/.tasks");
        let hub_lib = temp.path().join("hub-lib/.tasks").canonicalize().unwrap();
        for serve in ["all", "[lib]"] {
            std::fs::write(other.join("config.yml"), format!("instance: ../hub\nserver:\n  serve: {serve}\n")).unwrap();
            let linked = repo_tasks_dir(&other, "lib").map(|path| path.canonicalize().unwrap());
            assert_eq!(linked, Ok(hub_lib.clone()), "the instance's repo for links");
            let folders = served_folders(&other).unwrap().unwrap();
            let lib = folders.iter().find(|(name, _)| name == "lib").map(|(_, path)| path);
            assert_eq!(lib, Some(&home_lib), "serve: {serve} serves home's lib, not the instance's");
        }
    }

    #[test]
    fn an_instance_folder_that_appears_later_becomes_the_layer_without_a_restart() {
        let (temp, _hub, _app) = setup("", "");
        let other = temp.path().join("other/.tasks");
        std::fs::create_dir_all(&other).unwrap();
        std::fs::write(other.join("config.yml"), "instance: ../late\n").unwrap();
        assert_eq!(layer_root(&other), None, "no folder yet");
        let resolved = crate::config::resolution::load_and_merge_configs(Some(&other)).unwrap();
        assert_ne!(resolved.default_tags, ["late"]);
        let late = temp.path().join("late/.tasks");
        std::fs::create_dir_all(&late).unwrap();
        std::fs::write(late.join("config.yml"), "default:\n  tags: [late]\n").unwrap();
        assert_eq!(layer_root(&other), Some(late.canonicalize().unwrap()), "the same process sees the new folder");
        let resolved = crate::config::resolution::load_and_merge_configs(Some(&other)).unwrap();
        assert_eq!(resolved.default_tags, ["late"]);
        std::fs::remove_dir_all(temp.path().join("late")).unwrap();
        assert_eq!(layer_root(&other), None, "and its removal");
    }

    #[test]
    fn instance_settings_are_found_nested_or_dotted() {
        let found = instance_settings_in("server:\n  serve: [app]\nserver.public_url: https://hub.example\ndefault:\n  reporter: me\n");
        assert_eq!(found, ["server.serve", "server.public_url"]);
        assert!(instance_settings_in("not: [yaml").is_empty());
    }
}
