use std::cell::RefCell;
use std::collections::HashMap;
use std::path::Path;
use std::sync::{OnceLock, RwLock};

use super::identity_detectors as detectors_mod;
pub use detectors_mod::{DetectContext, IdentityDetection, IdentitySource};

// Detection cache keyed by configuration contents/layers + project + Git metadata.
// A single cache backs both resolve_current_user and resolve_current_user_explain
// so the two APIs can never disagree.
static IDENTITY_CACHE: OnceLock<RwLock<HashMap<String, Option<IdentityDetection>>>> = OnceLock::new();

fn identity_cache() -> &'static RwLock<HashMap<String, Option<IdentityDetection>>> {
    IDENTITY_CACHE.get_or_init(|| RwLock::new(HashMap::new()))
}

fn cache_key(tasks_root: Option<&Path>, project: Option<&str>) -> String {
    let config = crate::config::resolution::config_cache_signature(tasks_root, project);

    // Include git config and HEAD mtimes so the key changes on updates/branch switches
    let start = tasks_root.and_then(crate::workspace::code_dir).or_else(|| std::env::current_dir().ok());
    let git_stamp = if let Some(start) = start
        && let Some(repo_root) = crate::utils::git::find_repo_root(&start)
    {
        git_cache_fingerprint(&repo_root.join(".git"))
    } else {
        String::new()
    };

    format!("{}|PROJECT={:?}|GIT={}", config, project, git_stamp)
}

pub(crate) fn git_cache_fingerprint(git_entry: &Path) -> String {
    let Some((git_dir, common_dir)) = super::git::metadata_dirs(git_entry) else {
        return String::new();
    };
    let mtime_of = |path: &Path| std::fs::metadata(path).and_then(|metadata| metadata.modified()).ok();
    let config_modified = mtime_of(&common_dir.join("config"));
    let head_modified = mtime_of(&git_dir.join("HEAD"));
    // Include target paths as well as stable timestamps: routing can change
    // without a timestamp change, and file age must not churn cache keys.
    format!("{:?}", (git_dir, common_dir, config_modified, head_modified))
}

/// Resolve current user identity used for reporter/assignee detection.
/// Delegates to the shared detector chain (see `identity_detectors`), so the
/// answer is always consistent with `resolve_current_user_explain`.
pub fn resolve_current_user(tasks_root: Option<&Path>) -> Option<String> {
    resolve_current_user_for_project(tasks_root, None)
}

/// Resolve with explain - returns detection details instead of just the string.
pub fn resolve_current_user_explain(tasks_root: Option<&Path>) -> Option<IdentityDetection> {
    resolve_current_user_explain_for_project(tasks_root, None)
}

/// Select an explicit project or the configured default, accepting names or prefixes.
/// This lookup never initializes configuration or a project.
pub fn effective_project(tasks_root: Option<&Path>, project: Option<&str>) -> Option<String> {
    let selected = project.map(str::trim).filter(|p| !p.is_empty()).map(str::to_owned).or_else(|| {
        let base = crate::config::resolution::load_and_merge_configs(tasks_root).ok()?;
        let project = base.default_project.trim();
        (!project.is_empty()).then(|| project.to_string())
    })?;
    let root = tasks_root.map(Path::to_path_buf).unwrap_or_else(|| crate::utils::paths::tasks_root_from(Path::new(".")));
    Some(crate::utils::project::resolve_project_input(&selected, &root))
}

/// Resolve identity in an explicit project, or the configured default when omitted.
pub fn resolve_current_user_for_project(tasks_root: Option<&Path>, project: Option<&str>) -> Option<String> {
    resolve_current_user_explain_for_project(tasks_root, project).map(|d| d.user)
}

thread_local! {
    static CALLER: RefCell<Option<String>> = const { RefCell::new(None) };
}

/// While alive, this thread's current user is `actor`: the REST server
/// handles a request whose `X-Lotar-Actor` names the CLI or MCP process that
/// sent it (DEV-1030), so its history, comments and events carry that author.
pub struct CallerGuard {
    previous: Option<String>,
}

impl Drop for CallerGuard {
    fn drop(&mut self) {
        let previous = self.previous.take();
        CALLER.with(|caller| caller.replace(previous));
    }
}

/// Act as `actor` on this thread until the guard drops; blank, or a word for no one, leaves the user as detected.
pub fn act_as_caller(actor: Option<&str>) -> CallerGuard {
    let actor = actor.map(str::trim).filter(|actor| !actor.is_empty() && !super::member::names_nobody(actor)).map(str::to_string);
    let previous = CALLER.with(|caller| {
        let previous = caller.borrow().clone();
        if actor.is_some() {
            caller.replace(actor);
        }
        previous
    });
    CallerGuard { previous }
}

/// Explain identity using the same effective project and cache as ordinary resolution.
pub fn resolve_current_user_explain_for_project(tasks_root: Option<&Path>, project: Option<&str>) -> Option<IdentityDetection> {
    if let Some(user) = CALLER.with(|caller| caller.borrow().clone()) {
        if let Some(job) = super::job_identity::job().filter(|job| job.agent == user) {
            let details = Some(format!("job {} on {}", job.job, job.ticket));
            return Some(IdentityDetection { user, source: IdentitySource::AgentJob, confidence: 100, details });
        }
        return Some(IdentityDetection { user, source: IdentitySource::Caller, confidence: 100, details: None });
    }
    let project = effective_project(tasks_root, project);
    let key = cache_key(tasks_root, project.as_deref());
    if let Ok(guard) = identity_cache().read()
        && let Some(cached) = guard.get(&key)
    {
        return cached.clone();
    }

    let ctx = DetectContext { tasks_root, project: project.as_deref() };
    let found = detectors_mod::detect_identity(&ctx);
    if let Ok(mut guard) = identity_cache().write() {
        if guard.len() >= 256 {
            guard.clear();
        }
        guard.insert(key, found.clone());
    }
    found
}

/// Why `@me` is refused where someone named it and no identity is found.
pub const UNRESOLVED_ME: &str = "Could not resolve @me: no identity configured (default_reporter, git user.name, or USER env)";

/// Resolve "@me" alias (in any letter case) to the actual current user if present, otherwise
/// return the input unchanged. Returns None if resolving @me fails.
pub fn resolve_me_alias(input: &str, tasks_root: Option<&Path>) -> Option<String> {
    resolve_me_alias_for_project(input, tasks_root, None)
}

/// Expand @me in the same project scope as the task or query using it.
pub fn resolve_me_alias_for_project(input: &str, tasks_root: Option<&Path>, project: Option<&str>) -> Option<String> {
    if super::member::is_builtin_directive(input) { resolve_current_user_for_project(tasks_root, project) } else { Some(input.to_string()) }
}

/// Invalidate cached identity (clear all entries; conservative and safe)
pub fn invalidate_identity_cache(_tasks_root: Option<&Path>) {
    if let Ok(mut guard) = identity_cache().write() {
        guard.clear();
    }
}

/// Invalidate explain cache (kept for API compatibility; same cache)
pub fn invalidate_identity_explain_cache() {
    invalidate_identity_cache(None);
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_caller_is_the_current_user_until_its_guard_drops() {
        let temp = tempfile::tempdir().unwrap();
        let tasks = temp.path().join(".tasks");
        std::fs::create_dir_all(&tasks).unwrap();
        let detected = super::resolve_current_user(Some(&tasks));
        {
            let _caller = super::act_as_caller(Some("cli-author"));
            assert_eq!(super::resolve_current_user(Some(&tasks)).as_deref(), Some("cli-author"));
            {
                let _blank = super::act_as_caller(Some("  "));
                assert_eq!(super::resolve_current_user(Some(&tasks)).as_deref(), Some("cli-author"), "a blank caller keeps the outer one");
            }
        }
        assert_eq!(super::resolve_current_user(Some(&tasks)), detected);
    }

    #[test]
    fn identity_cache_key_tracks_git_toggle_even_with_preserved_file_metadata() {
        let temp = tempfile::tempdir().unwrap();
        let tasks = temp.path().join("workspace/.tasks");
        std::fs::create_dir_all(&tasks).unwrap();
        let path = tasks.join("config.yml");
        std::fs::write(&path, "auto.identity_git: true \n").unwrap();
        let stamp = std::fs::metadata(&path).unwrap().modified().unwrap();
        let before = super::cache_key(Some(&tasks), Some("TEST"));
        assert!(before == super::cache_key(Some(&tasks), Some("TEST")), "unchanged configuration must keep a stable cache key");
        std::fs::write(&path, "auto.identity_git: false\n").unwrap();
        std::fs::File::options().write(true).open(&path).unwrap().set_modified(stamp).unwrap();
        assert!(before != super::cache_key(Some(&tasks), Some("TEST")), "identity cache key ignored a configuration change");
    }
}
