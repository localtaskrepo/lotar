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
    let start = tasks_root.and_then(|r| r.parent().map(|p| p.to_path_buf())).or_else(|| std::env::current_dir().ok());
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

/// Act as `actor` on this thread until the guard drops; blank leaves the user as detected.
pub fn act_as_caller(actor: Option<&str>) -> CallerGuard {
    let actor = actor.map(str::trim).filter(|actor| !actor.is_empty()).map(str::to_string);
    let previous = CALLER.with(|caller| {
        let previous = caller.borrow().clone();
        if actor.is_some() {
            caller.replace(actor);
        }
        previous
    });
    CallerGuard { previous }
}

/// The variables an agent job's processes carry (DEV-320, DEV-525, DEV-531):
/// its id, its ticket and, in an automation `run` command, the event; a `t3`
/// job's agent only its T3 Code thread (DEV-1356).
pub const JOB_VARS: [&str; 4] = ["LOTAR_AGENT_JOB_ID", "LOTAR_TICKET_ID", "LOTAR_AUTOMATION_EVENT", "T3CODE_THREAD_ID"];

thread_local! {
    static CALLER_JOB: RefCell<Option<HashMap<String, String>>> = const { RefCell::new(None) };
}

/// While alive, this thread reads the agent-job variables of the process
/// that sent the request, not its own: a write the CLI or MCP sends to the
/// running instance stays part of its job's lifecycle (DEV-1030).
pub struct CallerJobGuard {
    previous: Option<HashMap<String, String>>,
}

impl Drop for CallerJobGuard {
    fn drop(&mut self) {
        let previous = self.previous.take();
        CALLER_JOB.with(|job| job.replace(previous));
    }
}

/// Read [`JOB_VARS`] from `vars` on this thread until the guard drops; a
/// variable `vars` leaves out is unset.
pub fn act_in_caller_job(vars: HashMap<String, String>) -> CallerJobGuard {
    CallerJobGuard { previous: CALLER_JOB.with(|job| job.replace(Some(vars))) }
}

/// One of [`JOB_VARS`], trimmed and not empty: the caller's while
/// [`act_in_caller_job`] holds, else this process's environment.
pub fn job_var(name: &str) -> Option<String> {
    let value = CALLER_JOB.with(|job| job.borrow().as_ref().map(|vars| vars.get(name).cloned())).unwrap_or_else(|| std::env::var(name).ok());
    value.map(|value| value.trim().to_string()).filter(|value| !value.is_empty())
}

/// Explain identity using the same effective project and cache as ordinary resolution.
pub fn resolve_current_user_explain_for_project(tasks_root: Option<&Path>, project: Option<&str>) -> Option<IdentityDetection> {
    if let Some(user) = CALLER.with(|caller| caller.borrow().clone()) {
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

/// Resolve "@me" alias to the actual current user if present, otherwise
/// return the input unchanged. Returns None if resolving @me fails.
pub fn resolve_me_alias(input: &str, tasks_root: Option<&Path>) -> Option<String> {
    resolve_me_alias_for_project(input, tasks_root, None)
}

/// Expand @me in the same project scope as the task or query using it.
pub fn resolve_me_alias_for_project(input: &str, tasks_root: Option<&Path>, project: Option<&str>) -> Option<String> {
    if input == "@me" { resolve_current_user_for_project(tasks_root, project) } else { Some(input.to_string()) }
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
    fn a_caller_job_replaces_the_process_job_until_its_guard_drops() {
        let outside = super::job_var("LOTAR_AGENT_JOB_ID");
        {
            let _job = super::act_in_caller_job(std::collections::HashMap::from([("LOTAR_AGENT_JOB_ID".to_string(), " job-1 ".to_string())]));
            assert_eq!(super::job_var("LOTAR_AGENT_JOB_ID").as_deref(), Some("job-1"));
            assert_eq!(super::job_var("LOTAR_TICKET_ID"), None, "a variable the caller left out is unset");
            {
                let _none = super::act_in_caller_job(std::collections::HashMap::new());
                assert_eq!(super::job_var("LOTAR_AGENT_JOB_ID"), None);
            }
            assert_eq!(super::job_var("LOTAR_AGENT_JOB_ID").as_deref(), Some("job-1"));
        }
        assert_eq!(super::job_var("LOTAR_AGENT_JOB_ID"), outside);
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
