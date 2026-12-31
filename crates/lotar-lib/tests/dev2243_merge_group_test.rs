//! DEV-2243: merges that wait while one of their repository checks on this
//! machine share its run. Each still lands in its own job, as its own commit.
#![cfg(unix)]

use crate::common::TestFixtures;
use crate::common::git::git;
use lotar::api_types::{AgentJobCreateRequest, TaskCreate, TaskUpdate};
use lotar::services::agent_active_jobs;
use lotar::services::agent_job_service::{AgentJobService, AgentOrchestratorMode};
use lotar::services::agent_queue_service::{AgentQueueEntry, AgentQueueService};
use lotar::services::task_service::TaskService;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// Notes each run with the files it saw; fails where a file is named `bad`
/// or `*.bad.txt`, and prints the latter.
const CHECK: &str = r#"ls *.txt | tr "\n" " " >> "$(git rev-parse --git-common-dir)/runs"; echo >> "$(git rev-parse --git-common-dir)/runs"; ! ls | grep "[.]bad[.]txt" && test ! -f bad.txt"#;

/// A repository with a ticket per file, each with its commit on its own
/// branch and worktree, and a merge agent that only notes that it ran.
struct Repo {
    fixtures: TestFixtures,
    outside: tempfile::TempDir,
}

impl Repo {
    /// Jobs of two repositories in one process need different ticket IDs, so
    /// each test has its own `project`. `merge` is added to `agent.merge`.
    fn new(project: &str, merge: &str, tickets: &[(&str, &str)]) -> Self {
        crate::common::require_git();
        AgentJobService::set_orchestrator_mode(AgentOrchestratorMode::Server);
        let fixtures = TestFixtures::new();
        let outside = tempfile::tempdir().expect("tempdir");
        let root = fixtures.get_temp_path().to_path_buf();
        git(&root, &["init", "-q"]);
        for (key, value) in [("user.name", "Agent Tests"), ("user.email", "agent-tests@example.com"), ("commit.gpgsign", "false")] {
            git(&root, &["config", key, value]);
        }
        fs::write(root.join("README.md"), "test repo\n").expect("write");
        git(&root, &["add", "README.md"]);
        git(&root, &["commit", "-qm", "Initial commit"]);
        let agent = outside.path().join("agent.sh");
        fs::write(&agent, format!("#!/bin/sh\necho ran >> \"{}\"\n", outside.path().join("agent-ran").display())).expect("write agent");
        fs::set_permissions(&agent, fs::Permissions::from_mode(0o755)).expect("chmod");
        fs::write(
            fixtures.tasks_root.join("config.yml"),
            format!(
                "default:\n  project: {project}\nissue:\n  states: [Todo, Merging, Done]\n  priorities: [Low]\n  types: [Feature]\nagent:\n  worktree:\n    enabled: true\n    dir: '{}'\n  merge:\n    checks: ['{CHECK}']\n{merge}agents:\n  merge:\n    runner: command\n    command: '{}'\n",
                outside.path().join("worktrees").display(),
                agent.display()
            ),
        )
        .expect("write config");
        let repo = Repo { fixtures, outside };
        for (file, content) in tickets {
            let mut storage = repo.fixtures.create_storage();
            let title = format!("Add {file}");
            let create =
                TaskCreate { title: title.clone(), project: Some(project.to_string()), reporter: Some("Agent Tests".to_string()), ..Default::default() };
            let ticket = TaskService::create(&mut storage, create).expect("create task").id;
            let worktree = repo.worktree(&ticket);
            git(&root, &["worktree", "add", "-q", "-b", &format!("agent/{ticket}"), &worktree.to_string_lossy()]);
            commit(&worktree, file, content, &format!("{ticket} {title}"));
        }
        repo
    }

    fn root(&self) -> &Path {
        self.fixtures.get_temp_path()
    }

    fn worktree(&self, ticket: &str) -> PathBuf {
        self.outside.path().join(ticket)
    }

    /// The ticket's merge waits in the queue, whose worker is off in tests.
    fn queue(&self, tickets: &[&str]) {
        for ticket in tickets {
            assert!(AgentQueueService::enqueue(&self.fixtures.tasks_root, request(ticket)).expect("enqueue"));
        }
    }

    /// Run the ticket's merge job to its end; its status.
    fn merge(&self, ticket: &str) -> String {
        let id = self.start(ticket);
        self.wait(ticket, &id)
    }

    fn start(&self, ticket: &str) -> String {
        let _ = AgentQueueService::remove(&self.fixtures.tasks_root, ticket);
        AgentJobService::start_job_with_tasks_dir(request(ticket), &self.fixtures.tasks_root).expect("start merge job").id
    }

    /// The status the merge job `id` ends with.
    fn wait(&self, ticket: &str, id: &str) -> String {
        let deadline = Instant::now() + Duration::from_secs(60);
        loop {
            let status = AgentJobService::get_job(id).map(|job| job.status).unwrap_or_default();
            if matches!(status.as_str(), "completed" | "failed" | "cancelled" | "paused") && AgentJobService::job_settled(id) {
                return status;
            }
            assert!(Instant::now() < deadline, "the merge job of {ticket} didn't end: {status}");
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    /// Start the merge of `ticket`, up to its wait before a check runs again.
    fn start_until_waiting(&self, ticket: &str) -> String {
        let id = self.start(ticket);
        let deadline = Instant::now() + Duration::from_secs(30);
        while !AgentJobService::events_for(&id).iter().any(|event| event.message.as_deref().is_some_and(|text| text.contains("Waiting up to"))) {
            assert!(Instant::now() < deadline, "the merge of {ticket} never waited");
            std::thread::sleep(Duration::from_millis(50));
        }
        id
    }

    /// The files each run of the checks saw.
    fn runs(&self) -> Vec<String> {
        let runs = fs::read_to_string(self.root().join(".git/runs")).unwrap_or_default();
        runs.lines().map(|run| run.trim().to_string()).collect()
    }

    fn agent_ran(&self) -> bool {
        self.outside.path().join("agent-ran").exists()
    }

    /// Main's commits since the first, oldest first.
    fn landed(&self) -> Vec<String> {
        git(self.root(), &["log", "--reverse", "--format=%s"]).lines().skip(1).map(str::to_string).collect()
    }

    fn comment(&self, ticket: &str) -> lotar::types::TaskComment {
        TaskService::get(&self.fixtures.create_storage(), ticket, None).expect("ticket").comments.pop().expect("a comment")
    }

    fn checked(&self, ticket: &str) -> bool {
        AgentJobService::merge_checked_in_group(&self.fixtures.tasks_root, ticket)
    }
}

fn request(ticket: &str) -> AgentJobCreateRequest {
    AgentJobCreateRequest { ticket_id: ticket.to_string(), prompt: "Merge the ticket".to_string(), agent: Some("merge".to_string()), ..Default::default() }
}

fn commit(worktree: &Path, file: &str, content: &str, message: &str) {
    fs::write(worktree.join(file), content).expect("write");
    git(worktree, &["add", file]);
    git(worktree, &["commit", "-qm", message]);
}

#[test]
fn waiting_merges_land_one_by_one_after_one_run() {
    let repo = Repo::new("GRA", "", &[("a.txt", "a\n"), ("b.txt", "b\n"), ("c.txt", "c\n")]);
    repo.queue(&["GRA-2", "GRA-3"]);

    assert_eq!(repo.merge("GRA-1"), "completed");
    assert_eq!(repo.landed(), ["GRA-1 Add a.txt"], "the others land in their own jobs");
    assert_eq!(git(repo.worktree("GRA-2"), &["status", "--porcelain"]), "");
    assert_eq!((repo.checked("GRA-2"), repo.checked("GRA-3")), (true, false), "main is where the group had GRA-2, not yet GRA-3");
    assert_eq!(repo.merge("GRA-2"), "completed");
    assert!(repo.checked("GRA-3"));
    assert_eq!(repo.merge("GRA-3"), "completed");

    assert_eq!(repo.runs(), ["a.txt b.txt c.txt"]);
    assert_eq!(repo.landed(), ["GRA-1 Add a.txt", "GRA-2 Add b.txt", "GRA-3 Add c.txt"]);
    assert!(!repo.agent_ran());
    for (ticket, others) in [("GRA-1", "GRA-2, GRA-3"), ("GRA-2", "GRA-1, GRA-3"), ("GRA-3", "GRA-1, GRA-2")] {
        let comment = repo.comment(ticket);
        assert!(comment.text.starts_with("Merged without an agent"), "{}", comment.text);
        let check = &comment.report.as_ref().expect("report").checks[0];
        assert_eq!(check.result, "passed");
        assert!(check.reason.as_deref().is_some_and(|reason| reason.starts_with(&format!("one run with {others} on `"))), "{check:?}");
    }
}

#[test]
fn a_failed_group_is_halved_and_only_the_failing_ticket_goes_back() {
    let repo = Repo::new("GRB", "", &[("a.txt", "a\n"), ("b.txt", "b\n"), ("c.txt", "c\n"), ("bad.txt", "bad\n")]);
    repo.queue(&["GRB-2", "GRB-3", "GRB-4"]);

    for ticket in ["GRB-1", "GRB-2", "GRB-3"] {
        assert_eq!(repo.merge(ticket), "completed");
        assert!(!repo.agent_ran(), "{ticket} landed without its agent");
    }
    repo.merge("GRB-4");

    assert!(repo.agent_ran(), "the failing ticket goes to its agent");
    assert_eq!(repo.landed(), ["GRB-1 Add a.txt", "GRB-2 Add b.txt", "GRB-3 Add c.txt"]);
    // A failed check reruns once.
    let (all, half) = ("a.txt b.txt bad.txt c.txt", "a.txt b.txt");
    assert_eq!(repo.runs(), [all, all, half, "a.txt b.txt c.txt", all, all], "GRB-3 doesn't run with GRB-4 again: one of them fails");
}

/// DEV-2302: the output names the files of two of the four tickets.
#[test]
fn tickets_a_failed_group_names_leave_it_after_one_run() {
    let repo = Repo::new("GRN", "", &[("a.txt", "a\n"), ("b.bad.txt", "b\n"), ("c.txt", "c\n"), ("d.bad.txt", "d\n")]);
    repo.queue(&["GRN-2", "GRN-3", "GRN-4"]);

    assert_eq!(repo.merge("GRN-1"), "completed");
    assert_eq!(repo.runs(), ["a.txt b.bad.txt c.txt d.bad.txt", "a.txt c.txt"], "no rerun, and one run for the rest");
    assert_eq!((repo.checked("GRN-2"), repo.checked("GRN-3"), repo.checked("GRN-4")), (false, true, false));
    let text = repo.comment("GRN-1").text;
    assert!(text.contains("GRN-2 (`b.bad.txt`), GRN-4 (`d.bad.txt`); the rest is checked next"), "{text}");
    assert_eq!(repo.merge("GRN-3"), "completed");
    assert!(!repo.agent_ran(), "a named ticket stays queued until its own checks fail");

    repo.merge("GRN-2");
    assert!(repo.agent_ran());
    assert_eq!(repo.runs()[2..], ["a.txt b.bad.txt c.txt", "a.txt b.bad.txt c.txt"], "GRN-2 checks alone, with its rerun");
    assert_eq!(repo.landed(), ["GRN-1 Add a.txt", "GRN-3 Add c.txt"]);
}

#[test]
fn a_named_ticket_joins_a_group_again_once_its_branch_changed() {
    let repo = Repo::new("GRO", "", &[("a.txt", "a\n"), ("b.bad.txt", "b\n"), ("c.txt", "c\n"), ("d.txt", "d\n")]);
    repo.queue(&["GRO-2"]);
    assert_eq!(repo.merge("GRO-1"), "completed");
    repo.queue(&["GRO-4"]);
    assert_eq!(repo.merge("GRO-3"), "completed");
    assert_eq!(repo.runs(), ["a.txt b.bad.txt", "a.txt", "a.txt c.txt d.txt"], "GRO-2 stays out");

    git(repo.worktree("GRO-2"), &["mv", "b.bad.txt", "b.txt"]);
    git(repo.worktree("GRO-2"), &["commit", "-qm", "GRO-2 Fix"]);
    commit(repo.root(), "main.txt", "main\n", "other work");
    assert_eq!(repo.merge("GRO-4"), "completed");
    assert!(repo.checked("GRO-2"), "{:?}", repo.runs());
    assert_eq!(repo.runs()[3..], ["a.txt b.txt c.txt d.txt main.txt"]);
}

#[test]
fn a_merge_its_own_group_names_goes_on_alone() {
    let repo = Repo::new("GRL", "", &[("a.bad.txt", "a\n"), ("b.txt", "b\n"), ("c.txt", "c\n")]);
    repo.queue(&["GRL-2", "GRL-3"]);

    repo.merge("GRL-1");
    assert!(repo.agent_ran());
    assert_eq!(repo.runs(), ["a.bad.txt b.txt c.txt", "a.bad.txt", "a.bad.txt"]);
    let comments = TaskService::get(&repo.fixtures.create_storage(), "GRL-1", None).expect("ticket").comments;
    assert!(comments.iter().any(|comment| comment.text.contains("GRL-1 (`a.bad.txt`); this merge goes on alone")), "{comments:?}");
    let queued: Vec<String> = AgentQueueService::list_pending(&repo.fixtures.tasks_root).expect("queue").into_iter().map(|entry| entry.ticket_id).collect();
    assert_eq!(queued, ["GRL-2", "GRL-3"]);
    assert_eq!(repo.merge("GRL-2"), "completed");
    assert_eq!(repo.runs()[3..], ["b.txt c.txt"]);
}

/// Files of all tickets say nothing: the check reruns, then the group halves.
#[test]
fn a_group_whose_tickets_are_all_named_is_halved() {
    let repo = Repo::new("GRM", "", &[("a.bad.txt", "a\n"), ("b.bad.txt", "b\n")]);
    repo.queue(&["GRM-2"]);

    repo.merge("GRM-1");
    let (all, alone) = ("a.bad.txt b.bad.txt", "a.bad.txt");
    assert_eq!(repo.runs(), [all, all, alone, alone]);
}

#[test]
fn a_ticket_that_conflicts_stays_out_of_the_group() {
    let repo = Repo::new("GRC", "", &[("a.txt", "a\n"), ("a.txt", "other\n"), ("c.txt", "c\n")]);
    repo.queue(&["GRC-2", "GRC-3"]);

    assert_eq!(repo.merge("GRC-1"), "completed");
    assert!(repo.comment("GRC-1").text.contains("GRC-2 would conflict"), "{}", repo.comment("GRC-1").text);
    assert_eq!((repo.checked("GRC-2"), repo.checked("GRC-3")), (false, true));
    assert_eq!(repo.merge("GRC-3"), "completed");
    assert_eq!(repo.runs(), ["a.txt c.txt"]);
}

#[test]
fn a_branch_or_main_that_changed_after_the_run_is_checked_again() {
    let repo = Repo::new("GRD", "", &[("a.txt", "a\n"), ("b.txt", "b\n"), ("c.txt", "c\n")]);
    repo.queue(&["GRD-2", "GRD-3"]);
    assert_eq!(repo.merge("GRD-1"), "completed");

    commit(&repo.worktree("GRD-2"), "more.txt", "more\n", "GRD-2 Add more");
    assert!(!repo.checked("GRD-2"));
    let _ = AgentQueueService::remove(&repo.fixtures.tasks_root, "GRD-3");
    assert_eq!(repo.merge("GRD-2"), "completed");
    commit(repo.root(), "main.txt", "main\n", "other work");
    assert!(!repo.checked("GRD-3"));
    assert_eq!(repo.merge("GRD-3"), "completed");

    assert_eq!(repo.runs(), ["a.txt b.txt c.txt", "a.txt b.txt more.txt", "a.txt b.txt c.txt main.txt more.txt"]);
}

#[test]
fn a_group_size_of_1_checks_each_ticket_by_itself() {
    let repo = Repo::new("GRE", "    group_size: 1\n", &[("a.txt", "a\n"), ("b.txt", "b\n")]);
    repo.queue(&["GRE-2"]);

    assert_eq!(repo.merge("GRE-1"), "completed");
    assert_eq!(repo.merge("GRE-2"), "completed");
    assert_eq!(repo.runs(), ["a.txt", "a.txt b.txt"]);
}

#[test]
fn a_ticket_whose_own_merge_would_not_start_or_would_hand_off_joins_no_group() {
    let repo = Repo::new(
        "GRF",
        "",
        &[("a.txt", "a\n"), ("dirty.txt", "b\n"), ("later.txt", "c\n"), ("blocked.txt", "d\n"), ("elsewhere.txt", "e\n"), ("f.txt", "f\n")],
    );
    let tasks_dir = &repo.fixtures.tasks_root;
    fs::write(repo.worktree("GRF-2").join("dirty.txt"), "not committed\n").expect("write");
    let mut later = AgentQueueEntry::retry_of(&request("GRF-3"), None, None);
    later.not_before = Some("2099-01-01T00:00:00Z".to_string());
    AgentQueueService::requeue_first(tasks_dir, &later).expect("queue");
    let mut storage = repo.fixtures.create_storage();
    let blocked = TaskUpdate { tags: Some(vec!["review-blocked".to_string()]), ..Default::default() };
    TaskService::update(&mut storage, "GRF-4", blocked).expect("tag");
    let other = repo.outside.path().join("other");
    fs::create_dir(&other).expect("other repository");
    git(&other, &["init", "-q"]);
    for (key, value) in [("user.name", "Agent Tests"), ("user.email", "agent-tests@example.com"), ("commit.gpgsign", "false")] {
        git(&other, &["config", key, value]);
    }
    commit(&other, "README.md", "other\n", "Initial commit");
    let main = git(&other, &["symbolic-ref", "--short", "HEAD"]);
    git(&other, &["checkout", "-q", "-b", "agent/GRF-5"]);
    commit(&other, "work.txt", "work\n", "GRF-5 Work here too");
    git(&other, &["checkout", "-q", &main]);
    TaskService::add_comment_with_context(&mut storage, "GRF-5", &format!("Also in `{}`", other.display()), Default::default()).expect("comment");
    repo.queue(&["GRF-2", "GRF-4", "GRF-5", "GRF-6"]);

    assert_eq!(repo.merge("GRF-1"), "completed");
    assert_eq!(repo.runs(), ["a.txt f.txt"]);
}

/// The process of a merge exits while the group's commit is checked out: the
/// retry finds the branch in that worktree, not a second one.
#[test]
fn a_merge_cut_off_while_it_checked_a_group_goes_on_in_its_worktree() {
    let repo = Repo::new("GRG", "", &[("a.txt", "a\n")]);
    let worktree = repo.worktree("GRG-1");
    let git_dir = git(&worktree, &["rev-parse", "--absolute-git-dir"]);
    fs::write(Path::new(&git_dir).join("lotar-merge-group"), "agent/GRG-1").expect("write marker");
    git(&worktree, &["checkout", "-q", "--detach", "HEAD^"]);

    assert_eq!(repo.merge("GRG-1"), "completed");
    assert_eq!(repo.landed(), ["GRG-1 Add a.txt"]);
    let text = repo.comment("GRG-1").text;
    assert!(text.contains("Checked `agent/GRG-1` out again") && !text.contains("in the new worktree"), "{text}");
}

/// The group's lockfile differs from the ticket's: its checks run with the
/// group's dependencies.
#[test]
fn a_group_with_another_lockfile_installs_before_its_checks() {
    let install = r#"    install: 'echo "install $(ls *.json 2>/dev/null)" >> "$(git rev-parse --git-common-dir)/runs"'"#;
    let repo = Repo::new("GRH", &format!("{install}\n"), &[("a.txt", "a\n"), ("package-lock.json", "{}\n")]);
    repo.queue(&["GRH-2"]);

    assert_eq!(repo.merge("GRH-1"), "completed");
    assert_eq!(repo.runs(), ["install package-lock.json", "a.txt"]);
}

#[test]
fn the_record_goes_with_the_merge() {
    let repo = Repo::new("GRI", "", &[("a.txt", "a\n"), ("b.txt", "b\n")]);
    repo.queue(&["GRI-2"]);
    let record = |ticket| agent_active_jobs::merge_group_check(&repo.fixtures.tasks_root, ticket);

    assert_eq!(repo.merge("GRI-1"), "completed");
    assert_eq!((record("GRI-1"), record("GRI-2").map(|record| record.tickets)), (None, Some(vec!["GRI-1".to_string(), "GRI-2".to_string()])));
    assert_eq!(repo.merge("GRI-2"), "completed");
    assert_eq!(record("GRI-2"), None);
}

/// The checks fail until the file `up` exists, and print `error`.
fn fail_checks(repo: &Repo, error: &str) -> PathBuf {
    let up = repo.outside.path().join("up");
    let config = repo.fixtures.tasks_root.join("config.yml");
    let text = fs::read_to_string(&config).expect("config");
    let needs = format!("test -e {} || {{ echo \"{error}\"; exit 1; }}", up.display());
    assert!(text.contains("test ! -f bad.txt"));
    fs::write(&config, text.replace("test ! -f bad.txt", &needs)).expect("write config");
    up
}

/// The checks need a network until the file `up` exists, and it is down.
/// Their output names a ticket's file, which doesn't count then (DEV-2302).
fn cut_network(repo: &Repo) -> PathBuf {
    let up = fail_checks(repo, "b.txt: Could not resolve host: files.example");
    git(repo.root(), &["remote", "add", "origin", "git://127.0.0.1:1/gone"]);
    up
}

/// DEV-2286: a group's run that fails without a network says nothing about
/// its tickets: it runs again, whole.
#[test]
fn a_group_checked_without_a_network_runs_again_whole() {
    let repo = Repo::new("GRJ", "", &[("a.txt", "a\n"), ("b.txt", "b\n"), ("c.txt", "c\n")]);
    repo.queue(&["GRJ-2", "GRJ-3"]);
    let up = cut_network(&repo);

    let id = repo.start_until_waiting("GRJ-1");
    fs::write(up, "").expect("write up");
    git(repo.root(), &["remote", "set-url", "origin", &repo.root().to_string_lossy()]);
    assert_eq!(repo.wait("GRJ-1", &id), "completed");

    let all = "a.txt b.txt c.txt";
    assert_eq!(repo.runs(), [all, all, all]);
    assert!(!repo.agent_ran() && repo.checked("GRJ-2"));
}

/// DEV-2286: nor does it when the wait reaches its limit: the merge hands
/// off without trying a smaller group.
#[test]
fn a_group_whose_network_stays_down_is_not_halved() {
    let _limit = crate::common::env_mutex::EnvVarGuard::set("LOTAR_MERGE_NETWORK_WAIT", "1s");
    let repo = Repo::new("GRK", "", &[("a.txt", "a\n"), ("b.txt", "b\n"), ("c.txt", "c\n")]);
    repo.queue(&["GRK-2", "GRK-3"]);
    cut_network(&repo);

    repo.merge("GRK-1");

    let all = "a.txt b.txt c.txt";
    assert_eq!(repo.runs(), [all, all]);
    assert!(repo.agent_ran());
    assert_eq!(agent_active_jobs::failed_merge_groups(&repo.fixtures.tasks_root), Vec::<agent_active_jobs::FailedMergeGroup>::new());
}

/// DEV-2312: a group's run that fails on an overloaded machine runs again,
/// whole, once the load has fallen, also when its output names a ticket's file.
#[test]
fn a_group_checked_on_an_overloaded_machine_runs_again_whole() {
    let high = crate::common::env_mutex::EnvVarGuard::set("LOTAR_MEMORY_READING", "load=44/14");
    let repo = Repo::new("GRP", "", &[("a.txt", "a\n"), ("b.txt", "b\n"), ("c.txt", "c\n")]);
    repo.queue(&["GRP-2", "GRP-3"]);
    let up = fail_checks(&repo, "b.txt: test ran into its limit");

    let id = repo.start_until_waiting("GRP-1");
    fs::write(up, "").expect("write up");
    drop(high);
    assert_eq!(repo.wait("GRP-1", &id), "completed");

    let all = "a.txt b.txt c.txt";
    assert_eq!(repo.runs(), [all, all, all]);
    assert!(!repo.agent_ran() && repo.checked("GRP-2"));
}

/// DEV-2312: at the wait's limit the merge hands off without trying a
/// smaller group, and the group doesn't count as failed.
#[test]
fn a_group_on_a_machine_that_stays_overloaded_is_not_halved() {
    use crate::common::env_mutex::EnvVarGuard;
    let _env = (EnvVarGuard::set("LOTAR_MEMORY_READING", "load=44/14"), EnvVarGuard::set("LOTAR_MERGE_LOAD_WAIT", "1s"));
    let repo = Repo::new("GRQ", "", &[("a.txt", "a\n"), ("b.txt", "b\n"), ("c.txt", "c\n")]);
    repo.queue(&["GRQ-2", "GRQ-3"]);
    fail_checks(&repo, "b.txt: test ran into its limit");

    repo.merge("GRQ-1");

    let all = "a.txt b.txt c.txt";
    assert_eq!(repo.runs(), [all, all]);
    assert!(repo.agent_ran());
    assert_eq!(agent_active_jobs::failed_merge_groups(&repo.fixtures.tasks_root), Vec::<agent_active_jobs::FailedMergeGroup>::new());
}

/// DEV-2509: the queue's listing asks for each queued merge whether its
/// group's run still counts. On the live server that was a git process or
/// more per merge and request, seconds on a loaded Mac.
#[test]
fn listing_queued_merges_starts_no_git_for_each() {
    let files: Vec<(String, String)> = (1..=6).map(|at| (format!("{at}.txt"), format!("{at}\n"))).collect();
    let files: Vec<(&str, &str)> = files.iter().map(|(file, content)| (file.as_str(), content.as_str())).collect();
    let repo = Repo::new("GRP", "", &files);
    repo.queue(&["GRP-2", "GRP-3", "GRP-4", "GRP-5", "GRP-6"]);
    assert_eq!(repo.merge("GRP-1"), "completed");

    let starts = repo.outside.path().join("git-starts");
    let bin = repo.outside.path().join("bin");
    fs::create_dir(&bin).expect("bin");
    let path = std::env::var("PATH").expect("PATH");
    let real = std::env::split_paths(&path).map(|dir| dir.join("git")).find(|git| git.is_file()).expect("git on PATH");
    fs::write(bin.join("git"), format!("#!/bin/sh\necho \"$*\" >> \"{}\"\nexec \"{}\" \"$@\"\n", starts.display(), real.display())).expect("write git");
    fs::set_permissions(bin.join("git"), fs::Permissions::from_mode(0o755)).expect("chmod");
    let _path = crate::common::env_mutex::EnvVarGuard::set("PATH", &format!("{}:{path}", bin.display()));
    let list = || {
        fs::write(&starts, "").expect("reset");
        assert_eq!(AgentQueueService::overview(&repo.fixtures.tasks_root).expect("overview").pending.len(), 5);
        fs::read_to_string(&starts).expect("starts").lines().map(str::to_string).collect::<Vec<_>>()
    };

    list();
    assert_eq!(list(), Vec::<String>::new(), "nothing changed since the last listing");
    // With other work on main no group counts, so the listing asks for each.
    commit(repo.root(), "main.txt", "main\n", "other work");
    list();
    commit(repo.root(), "main.txt", "more\n", "more work");
    let after_main_moved = list();
    assert!(after_main_moved.len() <= 1, "5 queued merges: {after_main_moved:?}");
    assert_eq!(list(), Vec::<String>::new());
    assert!(!repo.checked("GRP-2"));

    // Main as the group had it, but for ticket files; then a branch moves.
    git(repo.root(), &["reset", "-q", "--hard", "HEAD~2"]);
    commit(repo.root(), ".tasks/note.txt", "note\n", "ticket files");
    git(repo.root(), &["pack-refs", "--all"]);
    assert_eq!((repo.checked("GRP-2"), repo.checked("GRP-3")), (true, false));
    commit(&repo.worktree("GRP-2"), "more.txt", "more\n", "GRP-2 Add more");
    assert!(!repo.checked("GRP-2"));
}
