use super::*;
use crate::services::agent_active_jobs::unregister;

const VARS: [&str; 7] =
    [IDENTITY_VAR, "LOTAR_AGENT_JOB_ID", "LOTAR_TICKET_ID", "LOTAR_AUTOMATION_EVENT", "LOTAR_TASKS_DIR", "T3CODE_THREAD_ID", "LOTAR_DEFAULT_REPORTER"];

struct Workspace {
    dir: tempfile::TempDir,
    tasks: PathBuf,
}

/// A tasks folder of project TP; `limits` is the config's `agent.job_limits`.
fn workspace(limits: &str) -> Workspace {
    let dir = tempfile::tempdir().unwrap();
    let tasks = dir.path().join("repo/.tasks");
    std::fs::create_dir_all(&tasks).unwrap();
    std::fs::write(tasks.join("config.yml"), format!("default:\n  project: TP\nagent:\n  job_limits: {limits}\n")).unwrap();
    // SAFETY: nextest runs each test in its own process.
    unsafe {
        std::env::set_var("LOTAR_AGENT_QUEUE_DIR", dir.path().join("queue"));
        std::env::set_var("LOTAR_IGNORE_HOME_CONFIG", "1");
        VARS.iter().for_each(|var| std::env::remove_var(var));
    }
    Workspace { dir, tasks }
}

fn set(var: &str, value: impl AsRef<std::ffi::OsStr>) {
    // SAFETY: nextest runs each test in its own process.
    unsafe { std::env::set_var(var, value) };
}

fn start<'a>(ws: &'a Workspace, job: &'a str, worktree: Option<&'a Path>) -> Start<'a> {
    Start { job, ticket: "TP-1", tasks_dir: &ws.tasks, agent: Some("bot"), profile: Some("fix"), worktree }
}

fn token(file: &Path) -> String {
    read::<JobFile>(file).unwrap().token
}

fn git(dir: &Path, args: &[&str]) {
    let out = std::process::Command::new("git")
        .current_dir(dir)
        .args(["-c", "user.name=T", "-c", "user.email=t@example.com", "-c", "commit.gpgsign=false"])
        .args(args)
        .output()
        .unwrap();
    assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
}

/// A Git worktree of the workspace's repository.
fn worktree(ws: &Workspace, name: &str) -> PathBuf {
    let repo = ws.dir.path().join("repo");
    if !repo.join(".git").exists() {
        git(&repo, &["init", "-q"]);
        git(&repo, &["commit", "-q", "--allow-empty", "--no-verify", "-m", "first"]);
    }
    let path = ws.dir.path().join(name);
    git(&repo, &["worktree", "add", "-q", "-b", name, &path.to_string_lossy()]);
    path
}

#[test]
fn a_token_names_its_job_until_the_job_ends() {
    let ws = workspace("{ enabled: true, tags: [ready] }");
    let file = issue(&start(&ws, "job-1", None)).unwrap();
    let token = token(&file);
    let job = verify(&token, &ws.tasks);
    assert!(job.verified && !job.ended);
    assert_eq!((job.job.as_str(), job.ticket.as_str(), job.agent.as_str()), ("job-1", "TP-1", "bot"));
    assert_eq!(job.limits.unwrap().tags, ["ready"]);

    unregister(&ws.tasks, "job-1");
    let job = verify(&token, &ws.tasks);
    assert!(job.ended && !job.verified && job.limits.is_some(), "{job:?}");
    assert!(!file.exists() && !record_path("job-1").unwrap().exists());
}

#[test]
fn a_wrong_secret_names_nobody() {
    let ws = workspace("{ enabled: true }");
    let token = token(&issue(&start(&ws, "job-1", None)).unwrap());
    issue(&Start { ticket: "TP-2", ..start(&ws, "job-2", None) }).unwrap();
    let secret = token.rsplit_once('.').unwrap().1;
    for wrong in ["job-1", "job-1.", "job-1.00", &format!("job-2.{secret}"), "", "../job-1.x", &format!("../identities/job-1.{secret}")] {
        let job = verify(wrong, &ws.tasks);
        assert!(job.ended && !job.verified && job.agent.is_empty(), "{wrong}: {job:?}");
    }
}

#[test]
fn a_secret_tells_its_ticket() {
    for ticket in ["TP-1", "ÄÖ-12"] {
        assert_eq!(ticket_in(&job_secret(ticket).unwrap()), ticket);
    }
    let random = secret().unwrap();
    for none in ["", "00", &random, &format!("{random}zz"), &format!("{random}ff"), &format!("{random}é")] {
        assert_eq!(ticket_in(none), "", "{none}");
    }
}

#[test]
fn a_job_taken_over_gets_a_new_secret() {
    let ws = workspace("{ enabled: true }");
    let id = "job-20261231T234830.856Z-1";
    let former = token(&issue(&start(&ws, id, None)).unwrap());
    let next = token(&issue(&start(&ws, id, None)).unwrap());
    assert!(verify(&former, &ws.tasks).ended);
    let job = verify(&next, &ws.tasks);
    assert!(job.verified && job.job == id);
}

#[test]
fn the_end_of_a_job_leaves_the_file_of_the_tickets_next_one() {
    let ws = workspace("{ enabled: true }");
    issue(&start(&ws, "job-1", None)).unwrap();
    let file = issue(&start(&ws, "job-2", None)).unwrap();
    revoke("job-1");
    assert!(verify(&token(&file), &ws.tasks).verified);
}

#[cfg(unix)]
#[test]
fn only_this_user_reads_the_secret_and_lotar_keeps_its_hash() {
    use std::os::unix::fs::PermissionsExt;
    let ws = workspace("{ enabled: true }");
    let file = issue(&start(&ws, "job-1", None)).unwrap();
    let record = record_path("job-1").unwrap();
    for path in [&file, &record] {
        assert_eq!(std::fs::metadata(path).unwrap().permissions().mode() & 0o777, 0o600, "{}", path.display());
    }
    let token = token(&file);
    assert!(!std::fs::read_to_string(record).unwrap().contains(token.rsplit_once('.').unwrap().1));
}

#[test]
fn a_command_finds_its_jobs_file_by_the_variable() {
    let ws = workspace("{ enabled: true }");
    assert_eq!(from_process(&ws.tasks), None, "no job");
    let file = issue(&start(&ws, "job-1", None)).unwrap();
    set(IDENTITY_VAR, &file);
    set("LOTAR_AGENT_JOB_ID", "job-1");
    set("LOTAR_DEFAULT_REPORTER", "someone");
    assert!(from_process(&ws.tasks).is_some_and(|job| job.verified && job.agent == "bot"));
    assert_eq!(credentials(&ws.tasks).unwrap().token, token(&file));

    // A test's own folder isn't the job's concern.
    let other = ws.dir.path().join("other/.tasks");
    std::fs::create_dir_all(&other).unwrap();
    assert_eq!(from_process(&other), None);
    assert_eq!(credentials(&other), None);

    // Neither is what a rule runs.
    set("LOTAR_AUTOMATION_EVENT", "job_start");
    assert_eq!(from_process(&ws.tasks), None);
    // SAFETY: as in `set`.
    unsafe { std::env::remove_var("LOTAR_AUTOMATION_EVENT") };

    revoke("job-1");
    assert!(from_process(&ws.tasks).is_some_and(|job| job.ended && job.job == "job-1"));
    assert_eq!(credentials(&ws.tasks), None);
}

#[cfg(unix)]
#[test]
fn an_agent_that_cannot_read_the_record_keeps_its_name_unverified() {
    use std::os::unix::fs::PermissionsExt;
    let ws = workspace("{ enabled: true }");
    let file = issue(&start(&ws, "job-1", None)).unwrap();
    set(IDENTITY_VAR, &file);
    std::fs::set_permissions(record_path("job-1").unwrap(), std::fs::Permissions::from_mode(0o000)).unwrap();
    let job = from_process(&ws.tasks).unwrap();
    assert!(!job.verified && !job.ended && job.agent == "bot" && job.limits.is_some(), "{job:?}");
}

#[test]
fn a_t3_thread_finds_its_identity_in_the_worktree() {
    let ws = workspace("{ enabled: true }");
    let tree = worktree(&ws, "tree");
    let file = issue(&start(&ws, "job-1", Some(&tree))).unwrap();
    assert_eq!(file.file_name().unwrap(), WORKTREE_FILE);
    assert!(!file.starts_with(&tree) && !file.starts_with(tree.canonicalize().unwrap()), "not among the work: {}", file.display());
    std::fs::create_dir_all(tree.join("src")).unwrap();
    std::env::set_current_dir(tree.join("src")).unwrap();
    assert_eq!(from_process(&ws.tasks), None, "a person's shell in the worktree");
    set("T3CODE_THREAD_ID", "thread-1");
    assert!(from_process(&ws.tasks).is_some_and(|job| job.verified && job.job == "job-1"));
    // Another worktree of the repository has none.
    std::env::set_current_dir(worktree(&ws, "next")).unwrap();
    assert_eq!(from_process(&ws.tasks), None);
}

#[test]
fn another_thread_in_the_worktree_is_not_the_job() {
    let ws = workspace("{ enabled: true }");
    set("HARNESSMUX_HOME", ws.dir.path().join("mux"));
    let mut session = harnessmux::SessionRecord::new("lotar-TP-1-fix", "t3", ws.dir.path(), harnessmux::Profile::default()).unwrap();
    session.agent_session = Some("thread-1".to_string());
    crate::services::agent_runner::registry().save(&session).unwrap();
    let running = serde_json::json!({
        "job_id": "job-1", "ticket_id": "TP-1", "runner": "t3", "owner_pid": std::process::id(), "child_pid": 0,
        "started_at": "2026-12-01T00:00:00Z", "session_id": session.name,
    });
    crate::services::agent_active_jobs::register(&ws.tasks, &serde_json::from_value(running).unwrap());

    let tree = worktree(&ws, "tree");
    issue(&start(&ws, "job-1", Some(&tree))).unwrap();
    std::env::set_current_dir(&tree).unwrap();
    set("T3CODE_THREAD_ID", "thread-2");
    assert_eq!(from_process(&ws.tasks), None);
    set("T3CODE_THREAD_ID", "thread-1");
    assert!(from_process(&ws.tasks).is_some_and(|job| job.verified));

    // A thread in the main checkout finds the file by its running job.
    issue(&start(&ws, "job-1", None)).unwrap();
    std::env::set_current_dir(ws.dir.path().join("repo")).unwrap();
    assert!(from_process(&ws.tasks).is_some_and(|job| job.verified));
    set("T3CODE_THREAD_ID", "thread-2");
    assert_eq!(from_process(&ws.tasks), None);
}

#[test]
fn a_program_without_a_name_writes_under_its_profile_only_with_limits() {
    for (limits, name) in [("{ enabled: true }", "fix"), ("{ enabled: false }", "")] {
        let ws = workspace(limits);
        let file = issue(&Start { agent: None, ..start(&ws, "job-1", None) }).unwrap();
        assert_eq!(verify(&token(&file), &ws.tasks).agent, name, "{limits}");
    }
}

#[test]
fn a_profile_gets_what_the_config_allows_it() {
    use crate::utils::job_identity::JobPermission::{Agents, Tickets};
    let ws = workspace("{ enabled: true, allow: { triage: [tickets, agents] } }");
    let allowed = |profile| {
        let file = issue(&Start { profile: Some(profile), ..start(&ws, "job-1", None) }).unwrap();
        verify(&token(&file), &ws.tasks).limits.unwrap().allow.into_iter().collect::<Vec<_>>()
    };
    assert_eq!(allowed("triage"), [Tickets, Agents]);
    assert_eq!(allowed("fix"), []);
}

#[test]
fn a_persons_key_is_this_users_and_stays() {
    let _ws = workspace("{ enabled: true }");
    let key = person_key().unwrap();
    assert_eq!(person_key().as_deref(), Some(key.as_str()));
    assert!(is_person_key(&key) && !is_person_key("") && !is_person_key(&"0".repeat(64)));
}

/// What lotar notes of a job's filed tickets goes with the job, and a job
/// that can't prove itself has none.
#[test]
fn the_note_of_filed_tickets_ends_with_the_job() {
    let ws = workspace("{ enabled: true }");
    let file = issue(&start(&ws, "job-1.2", None)).unwrap();
    let job = verify(&token(&file), &ws.tasks);
    let folder = job.filed.clone().unwrap();
    assert!(folder.ends_with("job-1.2.filed"), "{}", folder.display());
    {
        let _job = act_as(Some(job));
        job_identity::record_filed(&ws.tasks, "TP-7", &crate::storage::task::Task::default());
    }
    assert_eq!(std::fs::read_dir(&folder).unwrap().count(), 1);
    issue(&Start { ticket: "TP-7", ..start(&ws, "job-2", None) }).unwrap();
    assert_eq!(std::fs::read_dir(&folder).unwrap().count(), 2, "the start of a job on it is noted");
    unregister(&ws.tasks, "job-1.2");
    assert!(!folder.exists());
    assert_eq!(caller(read::<JobFile>(&issue(&start(&ws, "job-1.2", None)).unwrap()).unwrap().who, false).filed, None);
}
