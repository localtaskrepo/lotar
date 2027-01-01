//! DEV-605: a merge job of a repository with `agent.merge` merges without an
//! agent when the branch rebases cleanly and the checks pass, and starts the
//! merge agent, with a hand-off in its prompt, only for what needs judgment.
#![cfg(unix)]

use crate::common::TestFixtures;
use crate::common::git::git;
use lotar::api_types::{AgentJobCreateRequest, TaskCreate, TaskUpdate};
use lotar::config::AgentConfigExt;
use lotar::services::agent_active_jobs;
use lotar::services::agent_job_service::{AgentJobService, AgentOrchestratorMode};
use lotar::services::agent_queue_service::{AgentQueueEntry, AgentQueueService};
use lotar::services::task_service::TaskService;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

const TICKET: &str = "MRG-1";
const BRANCH: &str = "agent/MRG-1";

/// A repository whose main checkout holds `.tasks`, with a bare `origin`,
/// the ticket's branch checked out in a fix worktree, and a merge (and fix)
/// agent that writes its prompt to `prompt` when it runs.
struct Repo {
    fixtures: TestFixtures,
    /// Holds the worktrees, the remote and the agent outside the checkout.
    outside: tempfile::TempDir,
    main: String,
    /// `<project>-1`; `MRG-1` except in a second repository.
    ticket: String,
}

impl Repo {
    fn new(merge_config: &str) -> Self {
        Self::of_project("MRG", merge_config)
    }

    /// [`Self::new`] with a project of its own: jobs of two repositories in
    /// one process need different ticket IDs.
    fn of_project(project: &str, merge_config: &str) -> Self {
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
        let main = git(&root, &["symbolic-ref", "--short", "HEAD"]);
        let remote = outside.path().join("origin.git");
        git(outside.path(), &["init", "-q", "--bare", &remote.to_string_lossy()]);
        git(&root, &["remote", "add", "origin", &remote.to_string_lossy()]);
        git(&root, &["push", "-q", "-u", "origin", &main]);

        let agent = outside.path().join("merge-agent.sh");
        fs::write(&agent, format!("#!/bin/sh\ncat \"$LOTAR_AGENT_PROMPT_FILE\" > \"{}\"\n", outside.path().join("prompt").display())).expect("write agent");
        fs::set_permissions(&agent, fs::Permissions::from_mode(0o755)).expect("chmod");
        fs::write(
            fixtures.tasks_root.join("config.yml"),
            format!(
                "default:\n  project: {project}\nissue:\n  states: [Todo, Merging, Done]\n  priorities: [Low]\n  types: [Feature]\nagent:\n  worktree:\n    enabled: true\n    dir: '{}'\n{merge_config}agents:\n  merge:\n    runner: command\n    command: '{agent}'\n  fix:\n    runner: command\n    command: '{agent}'\n",
                outside.path().join("worktrees").display(),
                agent = agent.display()
            ),
        )
        .expect("write config");
        let mut storage = fixtures.create_storage();
        let task = TaskService::create(
            &mut storage,
            TaskCreate { title: "Merge me".to_string(), project: Some(project.to_string()), reporter: Some("Agent Tests".to_string()), ..Default::default() },
        )
        .expect("create task");
        let branch = format!("agent/{}", task.id);
        let repo = Repo { fixtures, outside, main, ticket: task.id };
        git(repo.root(), &["branch", &branch]);
        git(repo.root(), &["worktree", "add", "-q", &repo.fix_worktree().to_string_lossy(), &branch]);
        repo
    }

    fn root(&self) -> PathBuf {
        self.fixtures.get_temp_path().to_path_buf()
    }

    fn fix_worktree(&self) -> PathBuf {
        self.outside.path().join("fix")
    }

    fn remote(&self) -> PathBuf {
        self.outside.path().join("origin.git")
    }

    /// The fix's commit on the ticket's branch.
    fn commit_fix(&self, file: &str, content: &str) {
        fs::write(self.fix_worktree().join(file), content).expect("write fix");
        git(self.fix_worktree(), &["add", file]);
        git(self.fix_worktree(), &["commit", "-qm", &format!("{} Merge me", self.ticket)]);
    }

    /// Main moves on while the ticket waits for its merge.
    fn commit_main(&self, file: &str, content: &str) {
        fs::write(self.root().join(file), content).expect("write main");
        git(self.root(), &["add", file]);
        git(self.root(), &["commit", "-qm", &format!("other work on {file}")]);
    }

    /// Commit and push `file` of the tasks folder on main, with `subject`.
    fn commit_tasks_file(&self, file: &str, content: &str, subject: &str) {
        let path = self.fixtures.tasks_root.join(file);
        fs::create_dir_all(path.parent().expect("parent")).expect("mkdir");
        fs::write(&path, content).expect("write tasks file");
        git(self.root(), &["add", "-f", &path.to_string_lossy()]);
        git(self.root(), &["commit", "-qm", subject]);
        git(self.root(), &["push", "-q"]);
    }

    /// Run the ticket's merge job to its end; its status and the merge
    /// agent's prompt, when the agent ran.
    fn merge(&self) -> (String, Option<String>) {
        let (_, status, prompt) = self.merge_job();
        (status, prompt)
    }

    /// [`Self::merge`], with the job's progress lines first.
    fn merge_job(&self) -> (Vec<String>, String, Option<String>) {
        self.job_of("merge")
    }

    /// Run a job of `profile` on the ticket to its end; its progress lines,
    /// status and the agent's prompt, when the agent ran.
    fn job_of(&self, profile: &str) -> (Vec<String>, String, Option<String>) {
        let id = self.start(profile);
        self.wait(&id)
    }

    /// Start a job of `profile` on the ticket; its ID.
    fn start(&self, profile: &str) -> String {
        AgentJobService::start_job_with_tasks_dir(
            AgentJobCreateRequest {
                ticket_id: self.ticket.clone(),
                prompt: "Merge the ticket".to_string(),
                agent: Some(profile.to_string()),
                ..Default::default()
            },
            &self.fixtures.tasks_root,
        )
        .expect("start merge job")
        .id
    }

    /// Wait for job `id` to end: [`Self::job_of`]'s result.
    fn wait(&self, id: &str) -> (Vec<String>, String, Option<String>) {
        let deadline = Instant::now() + Duration::from_secs(60);
        loop {
            let status = AgentJobService::get_job(id).map(|job| job.status).unwrap_or_default();
            // The end rules and cleanup run after the status is set; the job settles after them.
            if matches!(status.as_str(), "completed" | "failed" | "cancelled" | "paused") && AgentJobService::job_settled(id) {
                return (progress_of(id), status, fs::read_to_string(self.outside.path().join("prompt")).ok());
            }
            assert!(Instant::now() < deadline, "the merge job didn't end: {}", state_of(id));
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    fn comments(&self) -> Vec<lotar::types::TaskComment> {
        TaskService::get(&self.fixtures.create_storage(), &self.ticket, None).expect("ticket").comments
    }

    fn on_main(&self, file: &str) -> bool {
        Command::new("git").args(["cat-file", "-e", &format!("HEAD:{file}")]).current_dir(self.root()).status().expect("git").success()
    }

    fn remote_head(&self) -> String {
        git(self.remote(), &["rev-parse", &self.main])
    }
}

/// The progress lines of job `id` so far.
fn progress_of(id: &str) -> Vec<String> {
    AgentJobService::events_for(id).into_iter().filter(|event| event.kind == "agent_job_progress").filter_map(|event| event.message).collect()
}

/// What job `id` is doing, for a failure message: its status, what it waits
/// for before it starts, and its progress lines.
fn state_of(id: &str) -> String {
    let waits = AgentJobService::waiting_reason(id).map(|reason| format!(", {reason}")).unwrap_or_default();
    format!("{}{waits}; its progress:\n{}", status_of(id), progress_of(id).join("\n"))
}

const CHECKS: &str = "  merge:\n    checks: ['test -f feature.txt']\n    push: true\n";

#[test]
fn a_clean_branch_lands_and_pushes_without_an_agent() {
    let repo = Repo::new(CHECKS);
    repo.commit_fix("feature.txt", "feature\n");
    repo.commit_main("other.txt", "other\n");
    git(repo.root(), &["push", "-q"]);

    let (status, prompt) = repo.merge();

    assert_eq!(status, "completed");
    assert_eq!(prompt, None, "no agent started");
    assert!(repo.on_main("feature.txt") && repo.on_main("other.txt"), "the fix is rebased onto main and landed");
    assert_eq!(repo.remote_head(), git(repo.root(), &["rev-parse", "HEAD"]), "main is pushed");
    assert_eq!(git(repo.root(), &["status", "--porcelain", "--", "README.md", "feature.txt"]), "");
    let comments = repo.comments();
    let merged = comments.iter().find(|comment| comment.text.starts_with("Merged without an agent")).expect("the outcome comment");
    let report = merged.report.as_ref().expect("a report");
    assert_eq!(report.checks.iter().map(|check| (check.command.as_str(), check.result.as_str())).collect::<Vec<_>>(), vec![("test -f feature.txt", "passed")]);
    assert!(report.commits.iter().any(|commit| commit.what.as_deref() == Some("MRG-1 Merge me")), "{report:?}");
    assert!(merged.text.contains("Pushed"), "{}", merged.text);
}

/// Give the ticket's branch an old copy of main's tip: main then amends
/// ticket files into that commit, as lotar's merge does.
fn amend_main_under_the_branch(repo: &Repo) {
    fs::write(repo.root().join("other.txt"), "other\n").expect("write main");
    git(repo.root(), &["add", "-f", "other.txt", ".tasks/MRG"]);
    git(repo.root(), &["commit", "-qm", "other work"]);
    git(repo.fix_worktree(), &["reset", "-q", "--hard", &repo.main]);
    let mut storage = repo.fixtures.create_storage();
    TaskService::add_comment_with_context(&mut storage, TICKET, "Progress", Default::default()).expect("comment");
    git(repo.root(), &["add", "-f", ".tasks/MRG"]);
    git(repo.root(), &["commit", "-q", "--amend", "--no-edit"]);
}

/// DEV-1749: main's tip was amended with ticket files after the branch was
/// made from it. Only the ticket's own commit is rebased, so the ticket
/// files don't conflict and no agent is needed.
#[test]
fn only_the_work_after_an_old_copy_of_mains_tip_lands() {
    let repo = Repo::new(CHECKS);
    amend_main_under_the_branch(&repo);
    repo.commit_fix("feature.txt", "feature\n");
    git(repo.root(), &["push", "-q"]);
    let main = git(repo.root(), &["rev-parse", "HEAD"]);

    let (progress, status, prompt) = repo.merge_job();

    assert_eq!(status, "completed", "{progress:?}");
    assert_eq!(prompt, None, "no agent started: {progress:?}");
    assert_eq!(git(repo.root(), &["rev-parse", "HEAD^"]), main, "one commit landed");
    assert_eq!(git(repo.root(), &["show", "--format=", "--name-only", "HEAD", "--", ".", ":(exclude).tasks"]), "feature.txt");
}

/// DEV-1749: a branch that holds only the old copy brought nothing, so the
/// ticket isn't done (DEV-680).
#[test]
fn a_branch_with_only_an_old_copy_of_mains_tip_built_nothing() {
    let repo = Repo::new(CHECKS);
    amend_main_under_the_branch(&repo);

    let (_, status, prompt) = repo.merge_job();

    assert_eq!(status, "failed");
    assert_eq!(prompt, None, "no agent started");
    let summary = AgentJobService::list_jobs_in(&repo.fixtures.tasks_root).into_iter().find_map(|job| job.summary).unwrap_or_default();
    assert!(summary.contains("nothing was built"), "{summary}");
}

/// DEV-784: the checks run under the machine's check lock and tell the
/// repository's scripts in them that it is held, so they don't wait for it.
#[test]
fn the_checks_tell_their_scripts_that_the_check_lock_is_held() {
    let repo = Repo::new("  merge:\n    checks: ['test \"$LOTAR_CHECK_LOCK_HELD\" = 1']\n");
    repo.commit_fix("feature.txt", "feature\n");

    let (status, prompt) = repo.merge();

    assert_eq!(status, "completed");
    assert_eq!(prompt, None, "the check passed, so no agent started");
    assert!(repo.on_main("feature.txt"));
}

#[test]
fn a_check_that_passed_on_the_unchanged_commit_is_skipped() {
    let repo = Repo::new("  merge:\n    checks: ['exit 1']\n");
    repo.commit_fix("feature.txt", "feature\n");
    let head = git(repo.fix_worktree(), &["rev-parse", "HEAD"]);
    let mut storage = repo.fixtures.create_storage();
    let report = lotar::types::CommentReport {
        commits: vec![lotar::types::ReportCommit { hash: head[..8].to_string(), ..Default::default() }],
        checks: vec![lotar::types::ReportCheck { command: "exit 1".to_string(), result: "passed".to_string(), ..Default::default() }],
        ..Default::default()
    };
    let context = lotar::services::task_service::CommentContext { report: Some(report), ..Default::default() };
    TaskService::add_comment_with_context(&mut storage, TICKET, "Fixed", context).expect("fix comment");

    let (status, prompt) = repo.merge();

    assert_eq!(status, "completed");
    assert_eq!(prompt, None);
    let comments = repo.comments();
    let check = &comments.last().and_then(|comment| comment.report.as_ref()).expect("report").checks[0];
    assert_eq!(check.result, "not_run");
    assert!(check.reason.as_deref().is_some_and(|reason| reason.starts_with("skipped")), "{check:?}");
}

#[test]
fn a_branch_landed_already_has_nothing_to_merge() {
    let repo = Repo::new(CHECKS);
    repo.commit_fix("feature.txt", "feature\n");
    git(repo.root(), &["merge", "-q", "--ff-only", BRANCH]);
    git(repo.root(), &["push", "-q"]);

    let (status, prompt) = repo.merge();

    assert_eq!(status, "completed");
    assert_eq!(prompt, None);
    assert!(repo.comments().iter().any(|comment| comment.text.starts_with("Nothing to merge")));
}

/// DEV-680: the fix job committed nothing anywhere (DEV-657), so main holds
/// no commit named after the ticket. The merge fails, which sends the
/// ticket back to the fix step instead of Done.
#[test]
fn a_ticket_nothing_was_built_for_is_not_done() {
    let repo = Repo::new(CHECKS);

    let (status, prompt) = repo.merge();

    assert_eq!(status, "failed");
    assert_eq!(prompt, None, "no agent started");
    let summary = AgentJobService::list_jobs_in(&repo.fixtures.tasks_root).into_iter().find_map(|job| job.summary).unwrap_or_default();
    assert!(summary.contains("nothing was built"), "{summary}");
}

/// DEV-2341: a commit on main that holds only the ticket's uploads is named
/// after the ticket, but nothing was built with it.
#[test]
fn a_ticket_with_only_its_uploads_on_main_is_not_done() {
    let repo = Repo::new(CHECKS);
    repo.commit_tasks_file("@attachments/shot.png", "png\n", "MRG-1 Ticket uploads");

    let (status, prompt) = repo.merge();

    assert_eq!(status, "failed");
    assert_eq!(prompt, None, "no agent started");
    let summary = AgentJobService::list_jobs_in(&repo.fixtures.tasks_root).into_iter().find_map(|job| job.summary).unwrap_or_default();
    assert!(summary.contains("nothing was built"), "{summary}");
}

/// DEV-2341: some tickets land only a file in the tasks folder, such as its
/// config. That is work, also with uploads committed after it.
#[test]
fn a_ticket_that_landed_only_a_tasks_folder_config_has_nothing_to_merge() {
    let repo = Repo::new(CHECKS);
    let config = fs::read_to_string(repo.fixtures.tasks_root.join("config.yml")).expect("read config");
    repo.commit_tasks_file("config.yml", &config, "MRG-1 Merge me");
    repo.commit_tasks_file("@attachments/shot.png", "png\n", "MRG-1 Ticket uploads");

    let (status, prompt) = repo.merge();

    assert_eq!(status, "completed");
    assert_eq!(prompt, None, "no agent started");
    assert!(repo.comments().iter().any(|comment| comment.text.starts_with("Nothing to merge")));
}

/// DEV-886: the merge failed so, and its `job_failed` retry assigned `@fix`
/// while the ticket stays in `Merging`. The fix job runs its agent instead
/// of lotar's merge, and doesn't fail with the merge's verdict.
#[test]
fn a_fix_job_on_a_merging_ticket_runs_its_agent() {
    let repo = Repo::new(CHECKS);
    let mut storage = repo.fixtures.create_storage();
    TaskService::update_with_context(
        &mut storage,
        TICKET,
        TaskUpdate { status: Some("Merging".to_string()), ..Default::default() },
        lotar::services::task_service::TaskUpdateContext::automation_disabled(),
    )
    .expect("set Merging");

    let (progress, status, prompt) = repo.job_of("fix");

    assert!(prompt.is_some(), "the fix agent ran");
    assert!(!progress.iter().any(|line| line.starts_with("Nothing to merge")), "{progress:?}");
    assert_eq!(status, "completed");
}

/// DEV-896: DEV-832's fix job, on a ticket a failed merge left in `Merging`,
/// ran as a merge job and landed the branch, and the fix's end rule then sent
/// work already on main to review. Now the fix job leaves the branch for the
/// merge, and the merge job that lands it ends the ticket Done, also when it
/// runs while the ticket is in another status.
#[test]
fn only_the_merge_job_lands_a_merging_tickets_branch_and_ends_it_done() {
    // No checks: they would wait for the machine's check lock.
    let repo = Repo::new("  merge:\n    checks: []\n");
    let config_path = repo.fixtures.tasks_root.join("config.yml");
    let config = fs::read_to_string(&config_path).expect("read config").replace("[Todo, Merging, Done]", "[Todo, InProgress, Reviewing, Merging, Done]");
    fs::write(&config_path, config).expect("write config");
    fs::write(
        repo.fixtures.tasks_root.join("automation.yml"),
        "automation:\n  rules:\n    - name: fix lifecycle\n      when: { assignee: '@fix' }\n      on:\n        job_started: { set: { status: InProgress } }\n        job_completed: { set: { status: Reviewing } }\n    - name: merge lifecycle\n      when: { assignee: '@merge' }\n      on:\n        job_completed: { set: { status: Done } }\n",
    )
    .expect("write rules");
    let assign = |assignee: &str, status: Option<&str>| {
        let update = TaskUpdate { status: status.map(str::to_string), assignee: Some(assignee.to_string()), ..Default::default() };
        TaskService::update_with_context(
            &mut repo.fixtures.create_storage(),
            TICKET,
            update,
            lotar::services::task_service::TaskUpdateContext::automation_disabled(),
        )
        .expect("assign");
    };
    let ticket = || TaskService::get(&repo.fixtures.create_storage(), TICKET, None).expect("ticket");
    repo.commit_fix("feature.txt", "feature\n");

    assign("@fix", Some("Merging"));
    let (_, status, prompt) = repo.job_of("fix");

    assert_eq!(status, "completed");
    assert!(prompt.is_some(), "the fix agent ran");
    assert!(!repo.on_main("feature.txt"), "the fix job left the branch for the merge");
    assert_eq!(ticket().status.as_str(), "Reviewing");

    assign("@merge", None);
    let (status, _) = repo.merge();

    assert_eq!(status, "completed");
    assert!(repo.on_main("feature.txt"));
    assert_eq!(ticket().status.as_str(), "Done", "the merge's end rule moved it on from Reviewing");
}

/// DEV-685: the same ticket, merged by an agent that exits 1. Its empty
/// branch is on main already, but that doesn't complete the job.
#[test]
fn a_failed_merge_agent_of_a_ticket_nothing_was_built_for_fails() {
    let repo = Repo::new("");
    let agent = repo.outside.path().join("merge-agent.sh");
    let script = fs::read_to_string(&agent).expect("read agent");
    fs::write(&agent, format!("{script}exit 1\n")).expect("write agent");

    let (status, prompt) = repo.merge();

    assert!(prompt.is_some(), "the merge agent ran");
    assert_eq!(status, "failed");
    let summary = AgentJobService::list_jobs_in(&repo.fixtures.tasks_root).into_iter().find_map(|job| job.summary).unwrap_or_default();
    assert!(summary.contains("nothing was built"), "{summary}");
}

/// DEV-677: lotar's branch is empty, the ticket's commits are on the same
/// branch of another repository its comment names. That repository's main
/// checkout.
fn work_in_another_repository(repo: &Repo) -> PathBuf {
    let other = repo.outside.path().join("other");
    fs::create_dir(&other).expect("mkdir");
    git(&other, &["init", "-q"]);
    for (key, value) in [("user.name", "Agent Tests"), ("user.email", "agent-tests@example.com"), ("commit.gpgsign", "false")] {
        git(&other, &["config", key, value]);
    }
    git(&other, &["commit", "-q", "--allow-empty", "-m", "Initial commit"]);
    git(&other, &["branch", BRANCH]);
    let worktree = repo.outside.path().join("other-fix");
    git(&other, &["worktree", "add", "-q", &worktree.to_string_lossy(), BRANCH]);
    fs::write(worktree.join("work.txt"), "work\n").expect("write work");
    git(&worktree, &["add", "work.txt"]);
    git(&worktree, &["commit", "-q", "-m", "MRG-1 the work"]);
    let mut storage = repo.fixtures.create_storage();
    let text = format!("Reopened: the work is branch `{BRANCH}` in `{}`.", worktree.display());
    TaskService::add_comment_with_context(&mut storage, TICKET, &text, Default::default()).expect("comment");
    other
}

#[test]
fn a_ticket_whose_work_is_in_another_repository_is_not_done() {
    let repo = Repo::new(CHECKS);
    work_in_another_repository(&repo);

    let (status, prompt) = repo.merge();

    assert_eq!(status, "failed", "the merge agent left the other repository's branch unmerged");
    let prompt = prompt.expect("the merge agent ran");
    assert!(prompt.contains("the ticket's work is in another repository") && prompt.contains("holds 1 commit beyond"), "{prompt}");
    assert!(!repo.comments().iter().any(|comment| comment.text.starts_with("Nothing to merge")));
}

#[test]
fn a_merge_agent_that_lands_the_other_repository_completes() {
    let repo = Repo::new(CHECKS);
    let other = work_in_another_repository(&repo);
    let agent = repo.outside.path().join("merge-agent.sh");
    let script = fs::read_to_string(&agent).expect("read agent");
    fs::write(&agent, format!("{script}cd '{}' && git merge -q --ff-only {BRANCH}\n", other.display())).expect("write agent");

    let (status, prompt) = repo.merge();

    assert!(prompt.is_some(), "the merge agent ran");
    assert_eq!(status, "completed", "the other repository's main holds the work");
}

/// DEV-1545: the other repository's main holds the work amended with another
/// file, so the merge has nothing to hand off.
#[test]
fn work_that_landed_amended_in_another_repository_is_done() {
    let repo = Repo::new(CHECKS);
    let other = work_in_another_repository(&repo);
    git(&other, &["merge", "-q", "--ff-only", BRANCH]);
    fs::write(other.join("ticket.yml"), "ticket\n").expect("write ticket");
    git(&other, &["add", "ticket.yml"]);
    git(&other, &["commit", "-q", "--amend", "--no-edit"]);

    let (status, prompt) = repo.merge();

    assert_eq!((status.as_str(), prompt), ("completed", None));
}

#[test]
fn a_failed_merge_agent_leaves_work_in_another_repository_unfinished() {
    let repo = Repo::new(CHECKS);
    work_in_another_repository(&repo);
    let agent = repo.outside.path().join("merge-agent.sh");
    let script = fs::read_to_string(&agent).expect("read agent");
    fs::write(&agent, format!("{script}exit 7\n")).expect("write agent");

    let (status, prompt) = repo.merge();

    assert!(prompt.is_some(), "the merge agent ran");
    assert_eq!(status, "failed", "lotar's branch on main doesn't complete the job: the work is in the other repository");
}

/// DEV-679: lotar's branch has commits too. The merge agent `lands` the
/// other repository's branch or not.
fn work_in_both_repositories(merge_config: &str, lands: bool) -> (Repo, String, Option<String>) {
    let repo = Repo::new(merge_config);
    repo.commit_fix("feature.txt", "feature\n");
    let other = work_in_another_repository(&repo);
    if lands {
        let agent = repo.outside.path().join("merge-agent.sh");
        let script = fs::read_to_string(&agent).expect("read agent");
        fs::write(&agent, format!("{script}cd '{}' && git merge -q --ff-only {BRANCH}\n", other.display())).expect("write agent");
    }
    let (status, prompt) = repo.merge();
    (repo, status, prompt)
}

#[test]
fn lotars_merge_hands_off_before_landing_when_the_work_is_in_both_repositories() {
    let (repo, status, prompt) = work_in_both_repositories(CHECKS, false);

    let prompt = prompt.expect("the merge agent ran");
    assert!(prompt.contains("isn't merged yet, but the ticket's work is in another repository") && prompt.contains("holds 1 commit beyond"), "{prompt}");
    assert!(!repo.on_main("feature.txt"), "lotar's branch waits for the other repository");
    assert_eq!(status, "failed", "the merge agent left the other repository's branch unmerged");
}

#[test]
fn a_merge_agent_that_leaves_the_other_repository_unmerged_fails() {
    let (repo, status, prompt) = work_in_both_repositories("", false);

    assert!(prompt.is_some(), "the merge agent ran");
    assert_eq!(status, "failed", "the other repository's main lacks the work");
    assert!(!repo.on_main("feature.txt"), "lotar doesn't fast-forward its own branch meanwhile");
}

#[test]
fn a_merge_agent_that_lands_the_other_repository_lands_lotars_branch_too() {
    let (repo, status, prompt) = work_in_both_repositories("", true);

    assert!(prompt.is_some(), "the merge agent ran");
    assert_eq!(status, "completed");
    assert!(repo.on_main("feature.txt"), "lotar fast-forwards its own branch");
}

#[test]
fn a_conflict_hands_off_to_the_merge_agent() {
    let repo = Repo::new(CHECKS);
    repo.commit_fix("README.md", "the fix's readme\n");
    repo.commit_main("README.md", "main's readme\n");
    let branch_before = git(repo.root(), &["rev-parse", BRANCH]);

    let (_, prompt) = repo.merge();

    let prompt = prompt.expect("the merge agent ran");
    assert!(prompt.contains("conflicts in `README.md`"), "{prompt}");
    assert!(prompt.contains("Merge the ticket"), "the rule's prompt follows the hand-off: {prompt}");
    assert_eq!(git(repo.root(), &["rev-parse", BRANCH]), branch_before, "the aborted rebase leaves the branch as it was");
    assert!(repo.comments().iter().any(|comment| comment.text.starts_with("lotar's merge needs the merge agent")));
}

/// DEV-2073: git escapes a name with a non-English letter by default.
#[test]
fn a_conflict_names_a_file_with_a_non_english_letter() {
    let repo = Repo::new(CHECKS);
    repo.commit_fix("Übersicht.md", "the fix's overview\n");
    repo.commit_main("Übersicht.md", "main's overview\n");

    let (_, prompt) = repo.merge();

    let prompt = prompt.expect("the merge agent ran");
    assert!(prompt.contains("conflicts in `Übersicht.md`;"), "{prompt}");
}

#[test]
fn a_failed_check_hands_off_with_its_output() {
    let repo = Repo::new("  merge:\n    checks: ['echo the check says boom; exit 3']\n");
    repo.commit_fix("feature.txt", "feature\n");

    let (_, prompt) = repo.merge();

    let prompt = prompt.expect("the merge agent ran");
    assert!(prompt.contains("the check `echo the check says boom; exit 3` failed") && prompt.contains("the check says boom"), "{prompt}");
    let comments = repo.comments();
    let hand_off = comments.iter().find(|comment| comment.text.starts_with("lotar's merge needs the merge agent")).expect("the hand-off comment");
    let report = hand_off.report.as_ref().expect("a report");
    let runs: Vec<_> = report.checks.iter().map(|check| (check.result.as_str(), check.reason.as_deref())).collect();
    assert_eq!(runs, vec![("failed", Some("first run")), ("failed", Some("rerun"))], "the check ran twice");
    assert!(prompt.contains("and again when rerun on its own"), "{prompt}");
    assert!(report.commits.is_empty(), "lotar landed nothing: {report:?}");
}

/// The files between backticks in `text` that hold a check's full output.
fn check_outputs(text: &str) -> Vec<String> {
    named_outputs(text, ".check-")
}

/// What the files between backticks in `text` hold, those with `kind` in their name.
fn named_outputs(text: &str, kind: &str) -> Vec<String> {
    text.split('`').filter(|part| part.contains(kind) && part.ends_with(".log")).map(|path| fs::read_to_string(path).expect(path)).collect()
}

/// DEV-1872: `go test` names the failing test first and prints the package's
/// log after it, so the quoted tail alone doesn't say which test failed.
#[test]
fn a_failed_checks_full_output_is_kept_and_named_in_the_hand_off() {
    // More after the failure than the merge keeps in memory for the tail.
    let check = "echo \"--- FAIL TestFirst\"; seq 1 9000; exit 1";
    let repo = Repo::new(&format!("  merge:\n    checks: ['test -f feature.txt', '{check}']\n"));
    repo.commit_fix("feature.txt", "feature\n");

    let (_, prompt) = repo.merge();

    let comments = repo.comments();
    let hand_off = &comments.iter().find(|comment| comment.text.starts_with("lotar's merge needs the merge agent")).expect("the hand-off comment").text;
    assert!(!hand_off.lines().any(|line| line == "--- FAIL TestFirst"), "the tail doesn't reach the failure: {hand_off}");
    let full = format!("--- FAIL TestFirst\n{}", (1..=9000).map(|line| format!("{line}\n")).collect::<String>());
    assert_eq!(check_outputs(hand_off), vec![full.clone(), full], "the rerun's and the first run's output: {hand_off}");
    assert!(hand_off.contains("9000\n```\n"), "the quote is closed before the steps: {hand_off}");
    assert_eq!(check_outputs(&prompt.expect("the merge agent ran")).len(), 2, "the merge agent reads where they are");
    let logs = fs::read_dir(repo.fixtures.tasks_root.join("@agent-logs")).expect("the log folder");
    let kept = logs.flatten().filter(|entry| entry.path().extension().is_some_and(|ext| ext == "log")).count();
    assert_eq!(kept, 2, "a passed check leaves no file");
}

/// DEV-783: most merge-agent jobs came from a check that fails under load
/// and passes alone. lotar reruns a failed check once and lands when that
/// run passes.
#[test]
fn a_check_that_fails_once_then_passes_lands_without_an_agent() {
    let marker = tempfile::tempdir().expect("tempdir");
    let ran = marker.path().join("ran");
    let check = format!("if [ -e '{0}' ]; then echo second run; else touch '{0}'; echo flaky boom; exit 1; fi", ran.display());
    let repo = Repo::new(&format!("  merge:\n    checks: [\"{check}\", 'test -f feature.txt']\n"));
    repo.commit_fix("feature.txt", "feature\n");

    let (progress, status, prompt) = repo.merge_job();

    assert_eq!(status, "completed");
    assert_eq!(prompt, None, "no agent started");
    assert!(repo.on_main("feature.txt"), "the fix landed");
    assert!(
        progress.iter().any(|line| line.starts_with("Rerunning the check `if [ -e") && line.ends_with("once on its own: its first run failed")),
        "{progress:?}"
    );
    let comments = repo.comments();
    let merged = comments.iter().find(|comment| comment.text.starts_with("Merged without an agent")).expect("the outcome comment");
    assert!(merged.text.contains("failed, then passed when rerun on its own") && merged.text.contains("flaky boom"), "{}", merged.text);
    assert_eq!(check_outputs(&merged.text), vec!["flaky boom\n"], "only the failed run's output is kept: {}", merged.text);
    let report = merged.report.as_ref().expect("a report");
    let runs: Vec<_> = report.checks.iter().map(|check| (check.result.as_str(), check.reason.as_deref())).collect();
    assert_eq!(runs, vec![("failed", Some("first run; the rerun passed")), ("passed", Some("rerun")), ("passed", None)]);
}

#[test]
fn unpushed_commits_of_others_hand_off_after_landing() {
    let repo = Repo::new(CHECKS);
    repo.commit_fix("feature.txt", "feature\n");
    repo.commit_main("other.txt", "someone else's unfinished work\n");
    let pushed = repo.remote_head();

    let (_, prompt) = repo.merge();

    let prompt = prompt.expect("the merge agent ran");
    assert!(prompt.contains("unpushed commits that aren't this merge's") && prompt.contains("other work on other.txt"), "{prompt}");
    assert!(prompt.contains("don't stop at \"nothing to merge\""), "{prompt}");
    assert!(repo.on_main("feature.txt"), "the merge landed before the push");
    assert_eq!(repo.remote_head(), pushed, "nothing was pushed");
}

/// DEV-1792: while this merge waits on CI, another one amends ticket files
/// into its commit and pushes it (DEV-1698, DEV-1723). The replaced copy isn't
/// on main: it doesn't stop the push, and the report names only this ticket's.
#[test]
fn a_commit_amended_and_pushed_during_the_ci_wait_doesnt_stop_the_push() {
    let state = tempfile::tempdir().expect("tempdir");
    let gh = fake_gh(state.path(), &["success"]);
    let repo = Repo::new(&pushing_ci_config(&gh));
    repo.commit_fix("feature.txt", "feature\n");
    repo.commit_main("other.txt", "another ticket's work\n");
    fs::write(state.path().join("in_progress"), "").expect("write in_progress");

    let job = repo.start("merge");
    let deadline = Instant::now() + Duration::from_secs(60);
    while !state.path().join("sha").exists() {
        assert!(Instant::now() < deadline, "the merge didn't wait on CI");
        std::thread::sleep(Duration::from_millis(50));
    }
    fs::write(repo.root().join("ticket.txt"), "its ticket's file\n").expect("write main");
    git(repo.root(), &["add", "ticket.txt"]);
    git(repo.root(), &["commit", "-q", "--amend", "--no-edit"]);
    git(repo.root(), &["push", "-q"]);
    fs::remove_file(state.path().join("in_progress")).expect("end the run");
    let (progress, status, prompt) = repo.wait(&job);

    assert_eq!(status, "completed", "{progress:?}");
    assert_eq!(prompt, None, "no agent started");
    assert_eq!(repo.remote_head(), git(repo.root(), &["rev-parse", "HEAD"]), "main is pushed");
    let comments = repo.comments();
    let merged = comments.iter().find(|comment| comment.text.starts_with("Merged without an agent")).expect("the outcome comment");
    assert!(merged.text.contains("Pushed 1 commit to"), "{}", merged.text);
    let landed: Vec<_> = merged.report.as_ref().expect("a report").commits.iter().filter_map(|commit| commit.what.as_deref()).collect();
    assert_eq!(landed, vec!["MRG-1 Merge me"]);
}

/// DEV-1792: a commit the ticket landed in an earlier round, still unpushed,
/// is pushed with this round's.
#[test]
fn an_unpushed_commit_of_an_earlier_round_is_pushed_too() {
    let repo = Repo::new(CHECKS);
    repo.commit_fix("first.txt", "first round\n");
    git(repo.root(), &["merge", "-q", "--ff-only", BRANCH]);
    repo.commit_fix("feature.txt", "feature\n");

    let (status, prompt) = repo.merge();

    assert_eq!(status, "completed");
    assert_eq!(prompt, None, "no agent started");
    assert_eq!(repo.remote_head(), git(repo.root(), &["rev-parse", "HEAD"]), "main is pushed");
    let comments = repo.comments();
    let merged = comments.iter().find(|comment| comment.text.starts_with("Merged without an agent")).expect("the outcome comment");
    assert!(merged.text.contains("Pushed 2 commits to"), "{}", merged.text);
}

/// Checks on CI and a push. Only merges whose checks run on CI start beside
/// another process's merge; the others wait for it in the queue.
fn pushing_ci_config(gh: &Path) -> String {
    format!("{}    push: true\n", ci_config(gh, "['false']", "[]"))
}

/// A merge of `MRG-2` that another lotar process runs, stood in for by a
/// `sleep`, with its commit on main, not pushed yet.
fn merge_elsewhere(repo: &Repo) -> std::process::Child {
    let owner = Command::new("sleep").arg("120").spawn().expect("the other process");
    let job = serde_json::json!({
        "job_id": "job-elsewhere", "ticket_id": "MRG-2", "runner": "command", "owner_pid": owner.id(), "child_pid": 0,
        "started_at": "2026-01-01T00:00:00Z", "merge": true,
    });
    agent_active_jobs::register(&repo.fixtures.tasks_root, &serde_json::from_value(job).expect("record"));
    fs::write(repo.root().join("other.txt"), "MRG-2's work\n").expect("write main");
    git(repo.root(), &["add", "other.txt"]);
    git(repo.root(), &["commit", "-qm", "MRG-2 Another ticket"]);
    owner
}

/// Wait until job `id` says it waits for MRG-2's merge.
fn wait_for_the_other_merge(id: &str) {
    let deadline = Instant::now() + Duration::from_secs(60);
    while !AgentJobService::events_for(id).iter().filter_map(|event| event.message.as_deref()).any(|line| line.contains("for the merge of MRG-2 to push")) {
        assert!(Instant::now() < deadline, "the merge didn't wait: {:?}", AgentJobService::events_for(id));
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// DEV-1792: main holds the commit of a merge another lotar process is still
/// pushing: this one waits for it, then pushes its own.
#[test]
fn a_push_under_way_in_another_process_is_waited_for() {
    let state = tempfile::tempdir().expect("tempdir");
    let repo = Repo::new(&pushing_ci_config(&fake_gh(state.path(), &["success"])));
    let mut owner = merge_elsewhere(&repo);
    let theirs = git(repo.root(), &["rev-parse", "HEAD"]);
    repo.commit_fix("feature.txt", "feature\n");

    let job = repo.start("merge");
    wait_for_the_other_merge(&job);
    git(repo.root(), &["push", "-q", "origin", &format!("{theirs}:refs/heads/{}", repo.main)]);
    let (progress, status, prompt) = repo.wait(&job);
    owner.kill().and_then(|()| owner.wait()).expect("end the other process");

    assert_eq!(status, "completed", "{progress:?}");
    assert_eq!(prompt, None, "no agent started");
    assert_eq!(repo.remote_head(), git(repo.root(), &["rev-parse", "HEAD"]), "main is pushed");
    let comments = repo.comments();
    let merged = comments.iter().find(|comment| comment.text.starts_with("Merged without an agent")).expect("the outcome comment");
    assert!(merged.text.contains("for the merge of MRG-2 to push") && merged.text.contains("Pushed 1 commit to"), "{}", merged.text);
}

/// DEV-1792: the other merge ends without pushing: its commit isn't this
/// merge's to push, so lotar hands off.
#[test]
fn a_merge_elsewhere_that_ends_without_a_push_hands_off() {
    let state = tempfile::tempdir().expect("tempdir");
    let repo = Repo::new(&pushing_ci_config(&fake_gh(state.path(), &["success"])));
    let mut owner = merge_elsewhere(&repo);
    repo.commit_fix("feature.txt", "feature\n");
    let pushed = repo.remote_head();

    let job = repo.start("merge");
    wait_for_the_other_merge(&job);
    owner.kill().and_then(|()| owner.wait()).expect("end the other process");
    let (_, _, prompt) = repo.wait(&job);

    let prompt = prompt.expect("the merge agent ran");
    assert!(prompt.contains("unpushed commits that aren't this merge's") && prompt.contains("MRG-2 Another ticket"), "{prompt}");
    assert!(prompt.contains("- Waited ") && prompt.contains("for the merge of MRG-2 to push"), "the hand-off says it waited: {prompt}");
    assert_eq!(repo.remote_head(), pushed, "nothing was pushed");
}

/// Another project's ticket `OTH-<n>` in `status`. The project counts only
/// `Shipped` as done, though it has a status named `Done` too.
fn other_ticket(repo: &Repo, status: &str) -> String {
    let project = repo.fixtures.tasks_root.join("OTH");
    fs::create_dir_all(&project).expect("create project");
    fs::write(project.join("config.yml"), "issue:\n  states: [Todo, Done, Shipped, Dropped]\n  done_states: [Shipped]\n").expect("write project config");
    let mut storage = repo.fixtures.create_storage();
    let create =
        TaskCreate { title: "Another ticket".to_string(), project: Some("OTH".to_string()), reporter: Some("Agent Tests".to_string()), ..Default::default() };
    let id = TaskService::create(&mut storage, create).expect("create ticket").id;
    let update = TaskUpdate { status: Some(status.to_string()), ..Default::default() };
    TaskService::update_with_context(&mut storage, &id, update, lotar::services::task_service::TaskUpdateContext::automation_disabled()).expect("set status");
    id
}

/// An unpushed commit on main with this subject; its `<hash> <subject>`.
fn unpushed_commit(repo: &Repo, subject: &str) -> String {
    git(repo.root(), &["commit", "-q", "--allow-empty", "-m", subject]);
    git(repo.root(), &["log", "-1", "--format=%h %s"])
}

/// Merge `MRG-1` over main's unpushed commits of others: lotar lands it,
/// pushes nothing and hands off with `commit` in the list.
fn assert_hands_off_over(repo: &Repo, commit: &str) {
    repo.commit_fix("feature.txt", "feature\n");
    let pushed = repo.remote_head();

    let (progress, _, prompt) = repo.merge_job();

    let prompt = prompt.unwrap_or_else(|| panic!("the merge agent didn't run: {progress:?}"));
    assert!(prompt.contains("unpushed commits that aren't this merge's") && prompt.contains(commit), "{prompt}");
    assert!(repo.on_main("feature.txt"), "the merge landed before the push");
    assert_eq!(repo.remote_head(), pushed, "nothing was pushed");
}

/// A running job of `ticket` in another lotar process, stood in for by a `sleep`.
fn job_elsewhere(repo: &Repo, ticket: &str) -> std::process::Child {
    let owner = Command::new("sleep").arg("120").spawn().expect("the other process");
    let job = serde_json::json!({
        "job_id": "job-elsewhere", "ticket_id": ticket, "runner": "command", "owner_pid": owner.id(), "child_pid": 0,
        "started_at": "2026-01-01T00:00:00Z",
    });
    agent_active_jobs::register(&repo.fixtures.tasks_root, &serde_json::from_value(job).expect("record"));
    owner
}

/// A job of `ticket` that waits in the queue.
fn waiting_job(repo: &Repo, ticket: &str) {
    let request = AgentJobCreateRequest { ticket_id: ticket.to_string(), prompt: "Fix it".to_string(), agent: Some("fix".to_string()), ..Default::default() };
    AgentQueueService::park(&repo.fixtures.tasks_root, &AgentQueueEntry::retry_of(&request, None, None), None).expect("park a job");
}

/// DEV-2231: the other unpushed commits are finished work, their tickets are
/// in a done status and have no job: the merge pushes them with its own.
#[test]
fn unpushed_commits_of_done_tickets_are_pushed_too() {
    let repo = Repo::new(CHECKS);
    let first = unpushed_commit(&repo, &format!("{} Another ticket", other_ticket(&repo, "Shipped")));
    let second = unpushed_commit(&repo, &format!("{}: one more", other_ticket(&repo, "Shipped")));
    repo.commit_fix("feature.txt", "feature\n");

    let (progress, status, prompt) = repo.merge_job();

    assert_eq!(status, "completed", "{progress:?}");
    assert_eq!(prompt, None, "no agent started");
    assert_eq!(repo.remote_head(), git(repo.root(), &["rev-parse", "HEAD"]), "main is pushed");
    let comments = repo.comments();
    let merged = comments.iter().find(|comment| comment.text.starts_with("Merged without an agent")).expect("the outcome comment");
    assert!(merged.text.contains("Pushed 3 commits to"), "{}", merged.text);
    assert!(merged.text.contains(&first) && merged.text.contains(&second), "{}", merged.text);
    let landed: Vec<_> = merged.report.as_ref().expect("a report").commits.iter().filter_map(|commit| commit.what.as_deref()).collect();
    assert_eq!(landed, vec!["MRG-1 Merge me"], "the report names only this ticket's");
}

/// DEV-2231: `Done` is only a name here: the ticket's project doesn't list it
/// in `issue.done_states`. One such commit beside a finished one is enough.
#[test]
fn an_unpushed_commit_of_a_ticket_not_in_a_done_status_hands_off() {
    let repo = Repo::new(CHECKS);
    unpushed_commit(&repo, &format!("{} Finished", other_ticket(&repo, "Shipped")));
    let open = unpushed_commit(&repo, &format!("{} Not finished", other_ticket(&repo, "Done")));
    assert_hands_off_over(&repo, &open);
}

/// DEV-2231: without `issue.done_states`, which statuses are done is a guess
/// from their names and order, not enough to push another ticket's work.
#[test]
fn an_unpushed_commit_of_a_project_without_done_states_hands_off() {
    let repo = Repo::new(CHECKS);
    let ticket = other_ticket(&repo, "Done");
    fs::write(repo.fixtures.tasks_root.join("OTH").join("config.yml"), "issue:\n  states: [Todo, Done]\n").expect("write project config");
    let commit = unpushed_commit(&repo, &format!("{ticket} Another ticket"));
    assert_hands_off_over(&repo, &commit);
}

#[test]
fn an_unpushed_commit_of_a_done_ticket_with_a_running_job_hands_off() {
    let repo = Repo::new(CHECKS);
    let ticket = other_ticket(&repo, "Shipped");
    let commit = unpushed_commit(&repo, &format!("{ticket} Another ticket"));
    let mut owner = job_elsewhere(&repo, &ticket);
    assert_hands_off_over(&repo, &commit);
    owner.kill().and_then(|()| owner.wait()).expect("end the other process");
}

#[test]
fn an_unpushed_commit_of_a_done_ticket_with_a_waiting_job_hands_off() {
    let repo = Repo::new(CHECKS);
    let ticket = other_ticket(&repo, "Shipped");
    let commit = unpushed_commit(&repo, &format!("{ticket} Another ticket"));
    waiting_job(&repo, &ticket);
    assert_hands_off_over(&repo, &commit);
}

#[test]
fn an_unpushed_commit_of_a_missing_ticket_hands_off() {
    let repo = Repo::new(CHECKS);
    other_ticket(&repo, "Shipped");
    let commit = unpushed_commit(&repo, "OTH-99 No such ticket");
    assert_hands_off_over(&repo, &commit);
}

#[test]
fn an_unpushed_commit_of_an_unreadable_ticket_hands_off() {
    let repo = Repo::new(CHECKS);
    let ticket = other_ticket(&repo, "Shipped");
    let commit = unpushed_commit(&repo, &format!("{ticket} Another ticket"));
    fs::write(repo.fixtures.tasks_root.join("OTH").join("1.yml"), "status: [Shipped\n").expect("damage the ticket");
    assert_hands_off_over(&repo, &commit);
}

/// The ID has to start the subject.
#[test]
fn an_unpushed_commit_that_only_mentions_a_done_ticket_hands_off() {
    let repo = Repo::new(CHECKS);
    let commit = unpushed_commit(&repo, &format!("Revert {}", other_ticket(&repo, "Shipped")));
    assert_hands_off_over(&repo, &commit);
}

/// Merge `MRG-1` over `commit` of `ticket`, which is still being worked on:
/// lotar lands it, pushes nothing, starts no agent and says why.
fn assert_stays_unpushed_over(repo: &Repo, ticket: &str, commit: &str) {
    repo.commit_fix("feature.txt", "feature\n");
    let pushed = repo.remote_head();

    let (progress, status, prompt) = repo.merge_job();

    assert_eq!(prompt, None, "no agent started");
    assert_eq!(status, "completed", "{progress:?}");
    assert!(repo.on_main("feature.txt"), "the merge landed");
    assert_eq!(repo.remote_head(), pushed, "nothing was pushed");
    let merged = merged_text_of(repo, TICKET);
    let expected = format!("`{}` stays unpushed: {ticket} is still being worked on; its merge pushes these commits:", repo.main);
    assert!(merged.contains(&expected) && merged.contains(commit) && merged.contains("MRG-1 Merge me"), "{merged}");
}

/// The comment of lotar's own merge of `ticket`.
fn merged_text_of(repo: &Repo, ticket: &str) -> String {
    let comments = TaskService::get(&repo.fixtures.create_storage(), ticket, None).expect("ticket").comments;
    comments.into_iter().find(|comment| comment.text.starts_with("Merged without an agent")).expect("the outcome comment").text
}

/// DEV-2285: an agent could only leave main unpushed too.
#[test]
fn an_unpushed_commit_of_a_ticket_with_a_running_job_stays_unpushed_without_an_agent() {
    let repo = Repo::new(CHECKS);
    unpushed_commit(&repo, &format!("{} Finished", other_ticket(&repo, "Shipped")));
    let ticket = other_ticket(&repo, "Todo");
    let commit = unpushed_commit(&repo, &format!("{ticket} Another ticket"));
    let mut owner = job_elsewhere(&repo, &ticket);
    assert_stays_unpushed_over(&repo, &ticket, &commit);
    owner.kill().and_then(|()| owner.wait()).expect("end the other process");
}

#[test]
fn an_unpushed_commit_of_a_ticket_with_a_waiting_job_stays_unpushed_without_an_agent() {
    let repo = Repo::new(CHECKS);
    let ticket = other_ticket(&repo, "Todo");
    let commit = unpushed_commit(&repo, &format!("{ticket} Another ticket"));
    waiting_job(&repo, &ticket);
    assert_stays_unpushed_over(&repo, &ticket, &commit);
}

/// DEV-2285: one commit nobody works on is enough for the merge agent, which
/// gets the full list.
#[test]
fn an_unpushed_commit_nobody_works_on_beside_one_in_work_hands_off() {
    let repo = Repo::new(CHECKS);
    let ticket = other_ticket(&repo, "Todo");
    let in_work = unpushed_commit(&repo, &format!("{ticket} Another ticket"));
    let mut owner = job_elsewhere(&repo, &ticket);
    let stuck = unpushed_commit(&repo, "work without a ticket");
    assert_hands_off_over(&repo, &format!("{stuck}\n{in_work}"));
    owner.kill().and_then(|()| owner.wait()).expect("end the other process");
}

/// DEV-2285: a job alone isn't enough when the ticket's status can't be
/// judged: its project has no `issue.done_states`.
#[test]
fn an_unpushed_commit_in_work_of_a_project_without_done_states_hands_off() {
    let repo = Repo::new(CHECKS);
    let ticket = other_ticket(&repo, "Todo");
    fs::write(repo.fixtures.tasks_root.join("OTH").join("config.yml"), "issue:\n  states: [Todo, Done]\n").expect("write project config");
    let commit = unpushed_commit(&repo, &format!("{ticket} Another ticket"));
    let mut owner = job_elsewhere(&repo, &ticket);
    assert_hands_off_over(&repo, &commit);
    owner.kill().and_then(|()| owner.wait()).expect("end the other process");
}

/// A ticket's branch `agent/<ticket>` with one commit that adds `<ticket>.txt`.
fn branch_with_work(repo: &Repo, ticket: &str) {
    let worktree = repo.outside.path().join(format!("work-{ticket}"));
    git(repo.root(), &["worktree", "add", "-q", "-b", &format!("agent/{ticket}"), &worktree.to_string_lossy()]);
    fs::write(worktree.join(format!("{ticket}.txt")), "work\n").expect("write work");
    git(&worktree, &["add", "."]);
    git(&worktree, &["commit", "-qm", &format!("{ticket} Its work")]);
}

/// Merge `ticket` to its end; its progress lines, status and the agent's prompt.
fn merge_ticket(repo: &Repo, ticket: &str) -> (Vec<String>, String, Option<String>) {
    let request =
        AgentJobCreateRequest { ticket_id: ticket.to_string(), prompt: "Merge the ticket".to_string(), agent: Some("merge".to_string()), ..Default::default() };
    let job = AgentJobService::start_job_with_tasks_dir(request, &repo.fixtures.tasks_root).expect("start the merge").id;
    repo.wait(&job)
}

/// DEV-2285: three merges in a row land above a ticket still being worked
/// on. Their own tickets aren't done and have no job, which leads to no agent
/// either. The unfinished ticket's merge then pushes everything.
#[test]
fn merges_in_a_row_over_a_ticket_in_work_stay_unpushed_until_its_merge() {
    let repo = Repo::new("  merge:\n    push: true\n");
    fs::write(repo.fixtures.tasks_root.join("MRG").join("config.yml"), "issue:\n  done_states: [Done]\n").expect("write project config");
    let in_work = other_ticket(&repo, "Todo");
    let commit = unpushed_commit(&repo, &format!("{in_work} Another ticket"));
    let mut owner = job_elsewhere(&repo, &in_work);
    let landed: Vec<String> = (0..3).map(|_| new_ticket(&repo)).collect();
    let pushed = repo.remote_head();

    for ticket in &landed {
        branch_with_work(&repo, ticket);
        let (progress, status, prompt) = merge_ticket(&repo, ticket);
        assert_eq!(prompt, None, "no agent started for {ticket}");
        assert_eq!(status, "completed", "{progress:?}");
        assert_eq!(repo.remote_head(), pushed, "nothing was pushed");
        let merged = merged_text_of(&repo, ticket);
        assert!(merged.contains(&format!("{in_work} is still being worked on")) && merged.contains(&commit), "{merged}");
    }
    owner.kill().and_then(|()| owner.wait()).expect("end the other process");
    agent_active_jobs::unregister(&repo.fixtures.tasks_root, "job-elsewhere");
    branch_with_work(&repo, &in_work);
    let (progress, status, prompt) = merge_ticket(&repo, &in_work);

    assert_eq!(prompt, None, "no agent started");
    assert_eq!(status, "completed", "{progress:?}");
    assert_eq!(repo.remote_head(), git(repo.root(), &["rev-parse", "HEAD"]), "main is pushed");
    let merged = merged_text_of(&repo, &in_work);
    assert!(merged.contains("Pushed 5 commits to") && landed.iter().all(|ticket| merged.contains(&format!("{ticket} Its work"))), "{merged}");
    assert_eq!(git(repo.root(), &["for-each-ref", "refs/lotar/unpushed/"]), "", "the notes about the pushed commits are gone");
}

/// Another ticket of the repository's own project.
fn new_ticket(repo: &Repo) -> String {
    let create =
        TaskCreate { title: "One more".to_string(), project: Some("MRG".to_string()), reporter: Some("Agent Tests".to_string()), ..Default::default() };
    TaskService::create(&mut repo.fixtures.create_storage(), create).expect("create ticket").id
}

/// The log of a job of `ticket` that ended `ago`.
fn ended_job(repo: &Repo, ticket: &str, ago: Duration) {
    let at = (jiff::Timestamp::now() - ago).to_string();
    let header = serde_json::json!({ "type": "header", "job_id": "job-ended", "ticket_id": ticket, "runner": "command", "created_at": at });
    let status = serde_json::json!({ "type": "status", "status": "completed", "at": at });
    let logs = lotar::services::agent_log_service::effective_logs_dir(&repo.fixtures.tasks_root, None).expect("a log folder");
    fs::create_dir_all(&logs).expect("create the log folder");
    fs::write(Path::new(&logs).join("job-ended.jsonl"), format!("{header}\n{status}\n")).expect("write the log");
}

/// DEV-2285: the ticket's fix just ended and its review isn't queued yet.
#[test]
fn a_ticket_between_two_jobs_is_waited_for() {
    let repo = Repo::new(CHECKS);
    let ticket = other_ticket(&repo, "Todo");
    let commit = unpushed_commit(&repo, &format!("{ticket} Another ticket"));
    ended_job(&repo, &ticket, Duration::from_secs(5));
    repo.commit_fix("feature.txt", "feature\n");
    let pushed = repo.remote_head();

    let job = repo.start("merge");
    wait_for_progress(&job, &format!("the next job of {ticket}"));
    waiting_job(&repo, &ticket);
    let (progress, status, prompt) = repo.wait(&job);

    assert_eq!(prompt, None, "no agent started");
    assert_eq!(status, "completed", "{progress:?}");
    assert_eq!(repo.remote_head(), pushed, "nothing was pushed");
    let merged = merged_text_of(&repo, TICKET);
    assert!(merged.contains(&format!("{ticket} is still being worked on")) && merged.contains(&commit), "{merged}");
}

/// DEV-2285: the ticket's last job ended a while ago: nobody works on it, so
/// lotar hands off without a wait.
#[test]
fn a_ticket_whose_last_job_ended_long_ago_hands_off_at_once() {
    let repo = Repo::new(CHECKS);
    let ticket = other_ticket(&repo, "Todo");
    let commit = unpushed_commit(&repo, &format!("{ticket} Another ticket"));
    ended_job(&repo, &ticket, Duration::from_hours(1));
    assert_hands_off_over(&repo, &commit);
}

/// DEV-2231: the other ticket's status is read after the wait for its merge:
/// it went done meanwhile, and its merge ended without a push.
#[test]
fn a_ticket_that_goes_done_during_the_wait_is_pushed_too() {
    let state = tempfile::tempdir().expect("tempdir");
    let repo = Repo::new(&pushing_ci_config(&fake_gh(state.path(), &["success"])));
    fs::write(repo.fixtures.tasks_root.join("MRG").join("config.yml"), "issue:\n  done_states: [Done]\n").expect("write project config");
    let mut storage = repo.fixtures.create_storage();
    let create =
        TaskCreate { title: "Another ticket".to_string(), project: Some("MRG".to_string()), reporter: Some("Agent Tests".to_string()), ..Default::default() };
    assert_eq!(TaskService::create(&mut storage, create).expect("create ticket").id, "MRG-2");
    let mut owner = merge_elsewhere(&repo);
    repo.commit_fix("feature.txt", "feature\n");

    let job = repo.start("merge");
    wait_for_the_other_merge(&job);
    let done = TaskUpdate { status: Some("Done".to_string()), ..Default::default() };
    TaskService::update_with_context(&mut storage, "MRG-2", done, lotar::services::task_service::TaskUpdateContext::automation_disabled()).expect("set status");
    owner.kill().and_then(|()| owner.wait()).expect("end the other process");
    let (progress, status, prompt) = repo.wait(&job);

    assert_eq!(status, "completed", "{progress:?}");
    assert_eq!(prompt, None, "no agent started");
    assert_eq!(repo.remote_head(), git(repo.root(), &["rev-parse", "HEAD"]), "main is pushed");
}

/// DEV-1199: an untracked file in the main checkout (a screenshot, another
/// session's new file) can't be in the pushed commits: lotar pushes anyway
/// and leaves the file alone.
#[test]
fn an_untracked_file_in_the_main_checkout_doesnt_stop_the_push() {
    let repo = Repo::new(CHECKS);
    repo.commit_fix("feature.txt", "feature\n");
    fs::write(repo.root().join("b1.png"), "screenshot\n").expect("write untracked");

    let (status, prompt) = repo.merge();

    assert_eq!(status, "completed");
    assert_eq!(prompt, None, "no agent started");
    assert_eq!(repo.remote_head(), git(repo.root(), &["rev-parse", "HEAD"]), "main is pushed");
    assert_eq!(fs::read_to_string(repo.root().join("b1.png")).expect("still there"), "screenshot\n");
}

/// DEV-1199: a tracked change in the main checkout still holds the push back.
#[test]
fn a_tracked_change_in_the_main_checkout_still_hands_off_the_push() {
    let repo = Repo::new(CHECKS);
    repo.commit_fix("feature.txt", "feature\n");
    fs::write(repo.root().join("README.md"), "edited in the main checkout\n").expect("write");
    let pushed = repo.remote_head();

    let (_, prompt) = repo.merge();

    let prompt = prompt.expect("the merge agent ran");
    assert!(prompt.contains("the main checkout has uncommitted changes, so lotar didn't push") && prompt.contains("README.md"), "{prompt}");
    assert_eq!(repo.remote_head(), pushed, "nothing was pushed");
}

/// Commit the tasks directory `tasks` with a second ticket, push it and leave
/// a pending change in that ticket for the merge to amend. The amend's commit
/// then changes the ticket again, as another session's comment does. The
/// ticket's path in the repository.
fn ticket_changed_after_the_amend(repo: &Repo, tasks: &str) -> String {
    let other = TaskService::create(
        &mut repo.fixtures.create_storage(),
        TaskCreate { title: "Another ticket".to_string(), project: Some("MRG".to_string()), reporter: Some("Agent Tests".to_string()), ..Default::default() },
    )
    .expect("create task");
    assert_eq!(other.id, "MRG-2");
    git(repo.root(), &["add", "."]);
    git(repo.root(), &["commit", "-qm", "Track tasks"]);
    git(repo.root(), &["push", "-q"]);
    git(repo.fix_worktree(), &["merge", "-q", "--ff-only", &repo.main]);
    repo.commit_fix("feature.txt", "feature\n");
    let ticket = format!("{tasks}/MRG/2.yml");
    let path = repo.root().join(&ticket);
    fs::write(&path, format!("{}# pending change\n", fs::read_to_string(&path).expect("ticket"))).expect("write ticket");
    let hook = repo.root().join(".git/hooks/post-commit");
    fs::create_dir_all(hook.parent().expect("hooks")).expect("hooks dir");
    fs::write(&hook, format!("#!/bin/sh\necho '# late change' >> '{}'\n", path.display())).expect("write hook");
    fs::set_permissions(&hook, fs::Permissions::from_mode(0o755)).expect("chmod");
    ticket
}

/// The merge pushed past `ticket`, changed after the amend, without an agent.
fn assert_pushed_past(repo: &Repo, tasks: &str, ticket: &str) {
    let (status, prompt) = repo.merge();

    assert_eq!(status, "completed");
    assert_eq!(prompt, None, "no agent started");
    assert_eq!(repo.remote_head(), git(repo.root(), &["rev-parse", "HEAD"]), "main is pushed");
    let committed = git(repo.root(), &["show", &format!("HEAD:{ticket}")]);
    assert!(committed.contains("pending change") && !committed.contains("late change"), "only the change before the amend is committed: {committed}");
    assert!(fs::read_to_string(repo.root().join(ticket)).expect("ticket").contains("late change"), "the late change is kept");
    let comments = repo.comments();
    let merged = comments.iter().find(|comment| comment.text.starts_with("Merged without an agent")).expect("the outcome comment");
    assert!(
        merged.text.contains(&format!("Left pending `{tasks}` changes in the working tree for the next commit")) && merged.text.contains(ticket),
        "{}",
        merged.text
    );
}

/// DEV-1659: a ticket file another session changed after the amend can't be
/// in the pushed commits: lotar pushes and leaves the change for the next one.
#[test]
fn a_ticket_changed_after_the_amend_doesnt_stop_the_push() {
    let repo = Repo::new(CHECKS);
    let ticket = ticket_changed_after_the_amend(&repo, ".tasks");
    assert_pushed_past(&repo, ".tasks", &ticket);
}

/// DEV-1659: the tasks directory is the configured one, not a folder named
/// `.tasks` at the top; `[` in its name is no pattern.
#[test]
fn a_ticket_changed_in_a_renamed_tasks_subfolder_doesnt_stop_the_push() {
    let mut repo = Repo::new(CHECKS);
    let tasks = "planning/[work] tickets";
    let tasks_root = repo.root().join(tasks);
    fs::create_dir_all(repo.root().join("planning")).expect("folder");
    fs::rename(&repo.fixtures.tasks_root, &tasks_root).expect("move the tasks directory");
    repo.fixtures.tasks_root = tasks_root;
    let ticket = ticket_changed_after_the_amend(&repo, tasks);
    assert_pushed_past(&repo, tasks, &ticket);
}

/// DEV-1659: a tracked change outside the tasks directory holds the push back
/// also when ticket files changed; the hand-off names only that change.
#[test]
fn a_tracked_change_next_to_a_changed_ticket_still_hands_off_the_push() {
    let repo = Repo::new(CHECKS);
    let ticket = ticket_changed_after_the_amend(&repo, ".tasks");
    fs::write(repo.root().join("README.md"), "edited in the main checkout\n").expect("write");
    let pushed = repo.remote_head();

    let (_, prompt) = repo.merge();

    let prompt = prompt.expect("the merge agent ran");
    assert!(prompt.contains("the main checkout has uncommitted changes, so lotar didn't push") && prompt.contains("README.md"), "{prompt}");
    assert!(!prompt.contains(&ticket), "the ticket file doesn't hold the push back: {prompt}");
    assert_eq!(repo.remote_head(), pushed, "nothing was pushed");
}

/// DEV-1659: with the tickets kept outside the repository (`.tasks` is a
/// link), their changes aren't in it: a clean checkout is pushed without a
/// word about them, and a tracked change still holds the push back.
#[test]
fn a_tasks_directory_outside_the_repository_changes_nothing_for_the_push() {
    for dirty in [false, true] {
        let repo = Repo::new(CHECKS);
        let elsewhere = repo.outside.path().join("tickets");
        fs::rename(&repo.fixtures.tasks_root, &elsewhere).expect("move the tasks directory");
        std::os::unix::fs::symlink(&elsewhere, &repo.fixtures.tasks_root).expect("link");
        ticket_changed_after_the_amend(&repo, ".tasks");
        if dirty {
            fs::write(repo.root().join("README.md"), "edited in the main checkout\n").expect("write");
        }

        let (_, prompt) = repo.merge();

        assert_eq!(prompt.is_some_and(|prompt| prompt.contains("uncommitted changes, so lotar didn't push")), dirty);
        assert_eq!(repo.remote_head() == git(repo.root(), &["rev-parse", "HEAD"]), !dirty, "pushed only from a clean checkout");
        assert!(!repo.comments().iter().any(|comment| comment.text.contains("Left pending")), "no ticket change to name");
    }
}

/// DEV-2496: what differs from the branch in a worktree a failed setup left
/// half-made are clones, not changes: the merge completes its checkout,
/// installs there as in a new worktree, and goes on.
#[test]
fn a_merge_completes_a_half_made_worktree() {
    let repo = Repo::new("  merge:\n    checks: ['grep -qx feature feature.txt']\n    install: 'true'\n");
    repo.commit_fix("feature.txt", "feature\n");
    let path = repo.fix_worktree().to_string_lossy().to_string();
    git(repo.root(), &["worktree", "remove", "--force", &path]);
    git(repo.root(), &["worktree", "add", "-q", "--no-checkout", &path, BRANCH]);
    fs::write(repo.fix_worktree().join("feature.txt"), "a clone of another version\n").expect("write clone");
    let git_dir = git(repo.fix_worktree(), &["rev-parse", "--absolute-git-dir"]);
    fs::write(Path::new(&git_dir).join("lotar-checkout-incomplete"), "").expect("write marker");

    let (progress, status, prompt) = repo.merge_job();

    let progress = progress.join("\n");
    assert_eq!((status.as_str(), prompt), ("completed", None), "{progress}");
    assert_eq!(git(repo.root(), &["show", "HEAD:feature.txt"]), "feature", "the fix landed, not the clone");
    assert!(progress.contains("Completed the checkout of the worktree"), "{progress}");
    let worktree = fs::canonicalize(repo.fix_worktree()).expect("the worktree stays");
    assert!(progress.contains(&format!("Running the install `true` in {}", worktree.display())), "{progress}");
}

/// DEV-1199: lotar's merge hands off before landing (the ticket's worktree
/// holds uncommitted changes) and the merge agent leaves the fast-forward to
/// lotar. lotar's fallback fast-forward then pushes, as its own merge would.
#[test]
fn a_fast_forward_left_to_lotar_is_pushed() {
    let repo = Repo::new("  merge:\n    push: true\n");
    repo.commit_fix("feature.txt", "feature\n");
    fs::write(repo.fix_worktree().join("draft.txt"), "draft\n").expect("write draft");
    fs::write(repo.root().join("b1.png"), "screenshot\n").expect("write untracked");

    let (status, prompt) = repo.merge();

    assert_eq!(status, "completed");
    assert!(prompt.expect("the merge agent ran").contains("uncommitted changes, which lotar leaves alone"));
    assert!(repo.on_main("feature.txt"), "lotar fast-forwarded");
    assert_eq!(repo.remote_head(), git(repo.root(), &["rev-parse", "HEAD"]), "main is pushed");
    let comments = repo.comments();
    let after = comments.iter().find(|comment| comment.text.starts_with("The merge agent left the fast-forward to lotar")).expect("the outcome comment");
    assert!(after.text.contains("Pushed"), "{}", after.text);
    assert!(after.report.as_ref().expect("a report").commits.iter().any(|commit| commit.what.as_deref() == Some("MRG-1 Merge me")), "{after:?}");
}

/// DEV-1199: the push after lotar's fallback fast-forward stops on others'
/// unpushed commits: the job completes, the work is landed, and the comment
/// says why main stays unpushed.
#[test]
fn a_fast_forward_left_to_lotar_says_why_main_stays_unpushed() {
    let repo = Repo::new("  merge:\n    push: true\n");
    repo.commit_main("other.txt", "someone else's unfinished work\n");
    git(repo.fix_worktree(), &["merge", "-q", "--ff-only", &repo.main]);
    repo.commit_fix("feature.txt", "feature\n");
    fs::write(repo.fix_worktree().join("draft.txt"), "draft\n").expect("write draft");
    let pushed = repo.remote_head();

    let (status, prompt) = repo.merge();

    assert_eq!(status, "completed");
    assert!(prompt.is_some(), "the merge agent ran");
    assert!(repo.on_main("feature.txt"), "lotar fast-forwarded");
    assert_eq!(repo.remote_head(), pushed, "nothing was pushed");
    let comments = repo.comments();
    let after = comments.iter().find(|comment| comment.text.starts_with("The merge agent left the fast-forward to lotar")).expect("the outcome comment");
    assert!(after.text.contains("stays unpushed") && after.text.contains("unpushed commits that aren't this merge's"), "{}", after.text);
}

/// DEV-1199: a finding check that still lists the finding after lotar's
/// fallback fast-forward fails the job.
#[test]
fn a_fast_forward_left_to_lotar_fails_when_the_finding_check_still_lists_it() {
    let marker = tempfile::tempdir().expect("tempdir");
    let ran = marker.path().join("ran");
    let repo = Repo::new(&format!("  merge:\n    finding_check: 'echo \"$LOTAR_FINDING\" >> \"{}\"; echo \"[a:x] still broken\"'\n", ran.display()));
    set_findings(&repo, &["a:x"]);
    repo.commit_fix("feature.txt", "feature\n");
    fs::write(repo.fix_worktree().join("draft.txt"), "draft\n").expect("write draft");

    let (status, _) = repo.merge();

    assert_eq!(status, "failed");
    assert!(repo.on_main("feature.txt"), "lotar fast-forwarded");
    assert_eq!(fs::read_to_string(&ran).expect("the finding check ran"), "a:x\n");
    let comments = repo.comments();
    let after = comments.iter().find(|comment| comment.text.starts_with("The merge agent left the fast-forward to lotar")).expect("the outcome comment");
    assert!(after.text.contains("The merge isn't done: the finding check") && after.text.contains("still lists `[a:x]`"), "{}", after.text);
}

/// DEV-1709: a push refused once starts no merge agent, and the merge
/// comment quotes the refusal.
#[test]
fn a_push_refused_once_is_pushed_without_an_agent() {
    let repo = Repo::new(CHECKS);
    repo.commit_fix("feature.txt", "feature\n");
    let hook = repo.remote().join("hooks/pre-receive");
    fs::write(&hook, "#!/bin/sh\n[ -e refused ] && exit 0\ntouch refused\necho 'flaky test failed' >&2\nexit 1\n").expect("write hook");
    fs::set_permissions(&hook, fs::Permissions::from_mode(0o755)).expect("chmod");

    let (status, prompt) = repo.merge();

    assert_eq!((status.as_str(), prompt), ("completed", None), "no merge agent");
    assert_eq!(repo.remote_head(), git(repo.root(), &["rev-parse", "HEAD"]), "main is pushed");
    let comments = repo.comments();
    let merged = comments.iter().find(|comment| comment.text.contains("Pushed 1 commit")).expect("the merge comment");
    assert!(merged.text.contains("on the second try; the first was refused") && merged.text.contains("flaky test failed"), "{}", merged.text);
    let outputs = named_outputs(&merged.text, ".push-");
    assert!(outputs.len() == 1 && outputs[0].contains("flaky test failed"), "the first try's file: {}", merged.text);
    let logs = fs::read_dir(repo.fixtures.tasks_root.join("@agent-logs")).expect("the log folder");
    let kept = logs.flatten().filter(|entry| entry.path().extension().is_some_and(|ext| ext == "log")).count();
    assert_eq!(kept, 1, "a try that passed leaves no file");
}

#[test]
fn a_refused_push_hands_off() {
    let repo = Repo::new(CHECKS);
    repo.commit_fix("feature.txt", "feature\n");
    let hook = repo.remote().join("hooks/pre-receive");
    fs::write(&hook, "#!/bin/sh\necho 'the remote says no' >&2\nexit 1\n").expect("write hook");
    fs::set_permissions(&hook, fs::Permissions::from_mode(0o755)).expect("chmod");

    let (_, prompt) = repo.merge();

    let prompt = prompt.expect("the merge agent ran");
    assert!(prompt.contains("`git push` was refused") && prompt.contains("the remote says no"), "{prompt}");
    assert!(repo.on_main("feature.txt"));
}

/// `script` as the remote's pre-receive hook, which prints through `git push`.
fn pre_receive(repo: &Repo, script: &str) {
    let hook = repo.remote().join("hooks/pre-receive");
    fs::write(&hook, format!("#!/bin/sh\n{script}\n")).expect("write hook");
    fs::set_permissions(&hook, fs::Permissions::from_mode(0o755)).expect("chmod");
}

/// DEV-2220: a suite in the push's hook names the failing test before the
/// quoted lines, so each refused try leaves all of its output in a file.
#[test]
fn a_push_refused_twice_names_the_file_of_each_try() {
    let repo = Repo::new(CHECKS);
    repo.commit_fix("feature.txt", "feature\n");
    pre_receive(
        &repo,
        "echo x >> tries\nprintf '\\033[31mFAIL\\033[39m on try %s\\n' $(grep -c x tries)\nseq 1 60\nprintf '\\033[33m[1/1]\\033[39m ✖ last\\n'\nexit 1",
    );

    let (_, prompt) = repo.merge();

    let comments = repo.comments();
    let hand_off = &comments.iter().find(|comment| comment.text.starts_with("lotar's merge needs the merge agent")).expect("the hand-off comment").text;
    assert!(!hand_off.contains("FAIL") && hand_off.contains("[1/1] ✖ last"), "the quoted end, without colour codes: {hand_off}");
    assert!(!hand_off.contains('\u{1b}'), "{hand_off}");
    let outputs = named_outputs(hand_off, ".push-");
    assert_eq!(outputs.len(), 2, "{hand_off}");
    for (output, this, other) in [(&outputs[0], "on try 2", "on try 1"), (&outputs[1], "on try 1", "on try 2")] {
        assert!(output.contains(this) && !output.contains(other), "the second try's file first: {output}");
        assert!(output.contains("\u{1b}[31mFAIL\u{1b}[39m") && output.contains("\u{1b}[33m[1/1]"), "the file is unchanged: {output}");
    }
    assert_eq!(named_outputs(&prompt.expect("the merge agent ran"), ".push-").len(), 2, "the merge agent reads where they are");
}

/// DEV-2220: with job logs off the push and its comment are as before.
#[test]
fn a_refused_push_without_job_logs_names_no_file() {
    let repo = Repo::new(&format!("  logs_dir: 'off'\n{CHECKS}"));
    repo.commit_fix("feature.txt", "feature\n");
    refuse_pushes(&repo);

    let (_, prompt) = repo.merge();

    let prompt = prompt.expect("the merge agent ran");
    assert!(prompt.contains("was refused on the second. The second try printed last:\n```\n") && prompt.contains("the remote says no"), "{prompt}");
    assert!(!prompt.contains(".push-"), "{prompt}");
}

/// The merge agent runs `script` in the main checkout instead of its work.
fn replace_agent(repo: &Repo, script: &str) {
    let agent = repo.outside.path().join("merge-agent.sh");
    fs::write(&agent, format!("#!/bin/sh\ncd \"{}\" || exit 3\n{script}\n", repo.root().display())).expect("write agent");
}

/// The remote refuses pushes while the file `refuse` is in it.
fn refuse_pushes(repo: &Repo) {
    let hook = repo.remote().join("hooks/pre-receive");
    fs::write(&hook, "#!/bin/sh\n[ -e refuse ] || exit 0\necho 'the remote says no' >&2\nexit 1\n").expect("write hook");
    fs::set_permissions(&hook, fs::Permissions::from_mode(0o755)).expect("chmod");
    fs::write(repo.remote().join("refuse"), "").expect("write refuse");
}

/// DEV-1870: the push was refused and the merge agent that took over failed
/// at its start: the job fails and names the unpushed main, and the next
/// merge job pushes it.
#[test]
fn a_refused_push_whose_merge_agent_fails_is_not_merged() {
    let repo = Repo::new(CHECKS);
    repo.commit_fix("feature.txt", "feature\n");
    refuse_pushes(&repo);
    replace_agent(&repo, "exit 1");
    let pushed = repo.remote_head();

    let id = repo.start("merge");
    let (progress, status, _) = repo.wait(&id);

    assert_eq!(status, "failed", "{progress:?}");
    assert!(repo.on_main("feature.txt"));
    assert_eq!(repo.remote_head(), pushed, "main is unpushed");
    let why = AgentJobService::get_job(&id).and_then(|job| job.last_message).expect("why it failed");
    assert!(why.contains("exited with code 1") && why.contains(&format!("`{}` is unpushed", repo.main)), "{why}");

    fs::remove_file(repo.remote().join("refuse")).expect("the remote takes pushes again");
    let (progress, status, _) = repo.merge_job();

    assert_eq!(status, "completed", "{progress:?}");
    assert_eq!(repo.remote_head(), git(repo.root(), &["rev-parse", "HEAD"]), "the retry pushed main");
}

/// DEV-1870: a merge agent that fails after it pushed main did its work.
#[test]
fn a_merge_agent_that_fails_after_its_push_completes() {
    let repo = Repo::new(CHECKS);
    repo.commit_fix("feature.txt", "feature\n");
    refuse_pushes(&repo);
    replace_agent(&repo, &format!("rm \"{}\"\ngit push -q || exit 4\nexit 1", repo.remote().join("refuse").display()));

    let (progress, status, _) = repo.merge_job();

    assert_eq!(status, "completed", "{progress:?}");
    assert!(progress.iter().any(|line| line.contains("exited with code 1") && line.contains("the merge job completed")), "{progress:?}");
    assert_eq!(repo.remote_head(), git(repo.root(), &["rev-parse", "HEAD"]), "main is pushed");
}

/// DEV-1870: a repository that lotar doesn't push stays unpushed after a
/// merge, so a merge agent that fails once the branch landed completes.
#[test]
fn a_merge_agent_that_fails_after_landing_completes_without_push() {
    for merge_config in ["", "  merge:\n    checks: ['false']\n"] {
        let repo = Repo::new(merge_config);
        repo.commit_fix("feature.txt", "feature\n");
        replace_agent(&repo, &format!("git merge -q --ff-only {BRANCH} || exit 4\nexit 1"));
        let pushed = repo.remote_head();

        let (progress, status, _) = repo.merge_job();

        assert_eq!(status, "completed", "{merge_config:?}: {progress:?}");
        assert!(progress.iter().any(|line| line.contains("exited with code 1") && line.contains("the merge job completed")), "{progress:?}");
        assert_eq!(repo.remote_head(), pushed, "nothing was pushed");
    }
}

#[test]
fn without_agent_merge_the_merge_agent_merges() {
    let repo = Repo::new("");
    repo.commit_fix("feature.txt", "feature\n");

    let (_, prompt) = repo.merge();

    let prompt = prompt.expect("the merge agent ran");
    assert!(!prompt.contains("LoTaR started this merge itself"), "{prompt}");
}

#[test]
fn a_projects_agent_merge_replaces_the_repositorys() {
    let fixtures = TestFixtures::new();
    fs::write(
        fixtures.tasks_root.join("config.yml"),
        "default:\n  project: MRG\nagent:\n  merge:\n    checks: [npm test]\n    install: npm ci\n    push: true\n",
    )
    .expect("write");
    fs::create_dir_all(fixtures.tasks_root.join("MRG")).expect("mkdir");
    fs::write(fixtures.tasks_root.join("MRG/config.yml"), "agent.merge:\n  checks: [cargo test]\n").expect("write");
    fs::create_dir_all(fixtures.tasks_root.join("OTH")).expect("mkdir");
    fs::write(fixtures.tasks_root.join("OTH/config.yml"), "project:\n  name: Other\n").expect("write");

    let project = lotar::config::resolution::config_for_project(&fixtures.tasks_root, Some("MRG")).expect("config");
    let merge = project.agent().agent_merge.clone().expect("agent.merge");
    assert_eq!((merge.checks, merge.install, merge.push), (vec!["cargo test".to_string()], None, false), "the project's section replaces it whole");
    let other =
        lotar::config::resolution::config_for_project(&fixtures.tasks_root, Some("OTH")).expect("config").agent().agent_merge.clone().expect("agent.merge");
    assert_eq!((other.checks, other.install.as_deref(), other.push), (vec!["npm test".to_string()], Some("npm ci"), true));

    let global = lotar::config::normalization::parse_global_from_yaml_str("agent:\n  merge:\n    checks: [npm test]\n").expect("parse");
    let written = lotar::config::normalization::to_canonical_global_yaml(&global);
    assert!(written.contains("merge:\n    checks:\n    - npm test"), "{written}");
}

#[test]
fn a_check_that_leaves_a_process_running_doesnt_hold_up_the_merge() {
    // The background process outlives `merge()`'s 60 s deadline: a merge that
    // waited for it fails there, however slow the machine. One that doesn't
    // stops it once the check's output has had its few seconds to drain.
    let ran = tempfile::tempdir().expect("tempdir");
    let pid_file = ran.path().join("pid");
    let repo = Repo::new(&format!("  merge:\n    checks: ['sleep 600 & echo $! > \"{}\"; exit 0']\n", pid_file.display()));
    repo.commit_fix("feature.txt", "feature\n");

    let (status, prompt) = repo.merge();

    let pid = fs::read_to_string(&pid_file).expect("the check ran").trim().to_string();
    let running = || Command::new("kill").args(["-0", &pid]).stderr(std::process::Stdio::null()).status().is_ok_and(|status| status.success());
    let deadline = Instant::now() + Duration::from_secs(5);
    while running() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(50));
    }
    let left_running = running();
    if left_running {
        let _ = Command::new("kill").arg(&pid).status();
    }
    assert!(!left_running, "the merge left the background process running");
    assert_eq!(status, "completed");
    assert_eq!(prompt, None, "no agent started");
    assert!(repo.on_main("feature.txt"));
}

/// DEV-1190: a hung install is ended at `LOTAR_CHECK_LOCK_MAX` and hands
/// off, instead of holding the merge slot.
#[test]
fn a_hung_install_is_ended_and_hands_off() {
    use crate::common::env_mutex::EnvVarGuard;
    let _env = EnvVarGuard::set("LOTAR_CHECK_LOCK_MAX", "1s");
    let repo = Repo::new("  merge:\n    install: 'sleep 600'\n    checks: ['true']\n");
    repo.commit_fix("feature.txt", "feature\n");
    // The rebase brings a lockfile change, so the install runs.
    repo.commit_main("package-lock.json", "{}\n");

    let (_, prompt) = repo.merge();

    let prompt = prompt.expect("the merge agent ran");
    // The watch looks every 10 s, so the end comes at the first look past MAX.
    let ended = prompt.split("the install `sleep 600` could not run or finish: it was ended after ").nth(1).expect("the install was ended");
    assert!(ended.split('\n').next().is_some_and(|why| why.ends_with(" s: it ran past LOTAR_CHECK_LOCK_MAX (1 s).")), "{prompt}");
}

/// DEV-1295: an install that notes where it ran and whether the main
/// checkout's `.tasks` changes were still pending, then exits with `exit`.
fn install_config(ran: &Path, exit: u8) -> String {
    format!("  merge:\n    install: 'pwd -P >> \"{0}\"; git status --porcelain -- .tasks >> \"{0}\"; exit {exit}'\n    push: true\n", ran.display())
}

/// DEV-1295: a landed range that changes a lockfile leaves the main
/// checkout's dependencies stale; lotar runs the install there before the
/// `.tasks` amend, whose commit gate checks them.
#[test]
fn a_landed_lockfile_change_runs_the_install_in_the_main_checkout_before_the_amend() {
    let marker = tempfile::tempdir().expect("tempdir");
    let ran = marker.path().join("ran");
    let repo = Repo::new(&install_config(&ran, 0));
    repo.commit_fix("package-lock.json", "{}\n");

    let (status, prompt) = repo.merge();

    assert_eq!((status.as_str(), prompt), ("completed", None));
    let ran = fs::read_to_string(&ran).expect("the install ran");
    let root = repo.root().canonicalize().expect("root");
    assert!(ran.starts_with(&format!("{}\n", root.display())), "only in the main checkout: {ran}");
    assert!(ran.contains(".tasks"), "before the amend: {ran}");
    let comments = repo.comments();
    let merged = comments.iter().find(|comment| comment.text.starts_with("Merged without an agent")).expect("the outcome comment");
    assert!(merged.text.contains("in the main checkout passed") && merged.text.contains("Amended the pending"), "{}", merged.text);
}

#[test]
fn a_landed_range_without_a_lockfile_runs_no_install() {
    let marker = tempfile::tempdir().expect("tempdir");
    let ran = marker.path().join("ran");
    let repo = Repo::new(&install_config(&ran, 0));
    repo.commit_fix("feature.txt", "feature\n");

    let (status, _) = repo.merge();

    assert_eq!(status, "completed");
    assert!(!ran.exists(), "no install ran");
}

/// DEV-1295: a failed install in the main checkout stops before the amend
/// and the push, and hands off with its output.
#[test]
fn a_failed_install_in_the_main_checkout_hands_off_unpushed() {
    let marker = tempfile::tempdir().expect("tempdir");
    let ran = marker.path().join("ran");
    let repo = Repo::new(&install_config(&ran, 3));
    repo.commit_fix("package-lock.json", "{}\n");
    let pushed = repo.remote_head();

    let (_, prompt) = repo.merge();

    let prompt = prompt.expect("the merge agent ran");
    assert!(prompt.contains("in the main checkout failed"), "{prompt}");
    assert!(repo.on_main("package-lock.json"), "the work stays landed");
    assert_eq!(repo.remote_head(), pushed, "nothing was pushed");
    assert!(!prompt.contains("Amended the pending"), "no amend: {prompt}");
}

/// DEV-1295: the fast-forward lotar does for the merge agent runs the
/// install in the main checkout too.
#[test]
fn a_fast_forward_left_to_lotar_runs_the_install_in_the_main_checkout() {
    let marker = tempfile::tempdir().expect("tempdir");
    let ran = marker.path().join("ran");
    let repo = Repo::new(&install_config(&ran, 0));
    repo.commit_fix("package-lock.json", "{}\n");
    fs::write(repo.fix_worktree().join("draft.txt"), "draft\n").expect("write draft");

    let (status, prompt) = repo.merge();

    assert_eq!(status, "completed");
    assert!(prompt.is_some(), "the merge agent ran");
    assert!(fs::read_to_string(&ran).expect("the install ran").contains(".tasks"), "before the amend");
    let comments = repo.comments();
    let after = comments.iter().find(|comment| comment.text.starts_with("The merge agent left the fast-forward to lotar")).expect("the outcome comment");
    assert!(after.text.contains("in the main checkout passed") && after.text.contains("Pushed"), "{}", after.text);
}

/// DEV-1190: under a lotar run that holds the check lock already, the
/// checks keep its limits.
#[test]
fn checks_under_a_lock_held_above_keep_its_limits() {
    use crate::common::env_mutex::EnvVarGuard;
    let _env = [EnvVarGuard::set("LOTAR_CHECK_LOCK_MAX", "1s"), EnvVarGuard::set("LOTAR_CHECK_LOCK_HELD", "1")];
    let repo = Repo::new("  merge:\n    checks: ['sleep 600']\n");
    repo.commit_fix("feature.txt", "feature\n");

    let (_, prompt) = repo.merge();

    let prompt = prompt.expect("the merge agent ran");
    let ended = prompt.split("the check `sleep 600` could not run or finish: it was ended after ").nth(1).expect("the check was ended");
    assert!(
        ended.split('\n').next().is_some_and(|why| why.ends_with(" s, which held the machine's check lock: it ran past LOTAR_CHECK_LOCK_MAX (1 s).")),
        "{prompt}"
    );
}

#[test]
fn an_untrusted_repository_leaves_the_merge_to_the_agent() {
    use crate::common::env_mutex::EnvVarGuard;
    let ran = tempfile::tempdir().expect("tempdir");
    let marker = ran.path().join("check-ran");
    let repo = Repo::new(&format!("  merge:\n    checks: ['touch \"{}\"']\n", marker.display()));
    repo.commit_fix("feature.txt", "feature\n");
    // The merge profile comes from the home config, so the untrusted
    // repository's own `agent.merge` is all that trust holds back.
    let config_path = repo.fixtures.tasks_root.join("config.yml");
    let config = fs::read_to_string(&config_path).expect("read config");
    let (repo_config, profiles) = config.split_once("agents:\n").expect("agents block");
    fs::write(&config_path, repo_config).expect("write config");
    let home = tempfile::tempdir().expect("tempdir");
    fs::write(home.path().join(".lotar"), format!("agents:\n{profiles}")).expect("write home config");
    let trust_file = home.path().join("trust.yml");
    let _env = [
        EnvVarGuard::clear("LOTAR_TRUST_ALL"),
        EnvVarGuard::set("LOTAR_TRUST_FILE", &trust_file.to_string_lossy()),
        EnvVarGuard::set("HOME", &home.path().to_string_lossy()),
        EnvVarGuard::set("LOTAR_IGNORE_HOME_CONFIG", "0"),
        EnvVarGuard::clear("LOTAR_TEST_MODE"),
        EnvVarGuard::clear("RUST_TEST_THREADS"),
    ];
    assert!(!lotar::trust::TrustService::allows_commands(&repo.fixtures.tasks_root), "the repository is untrusted");

    let (_, prompt) = repo.merge();

    let prompt = prompt.expect("the merge agent ran");
    assert!(!prompt.contains("LoTaR started this merge itself"), "{prompt}");
    assert!(!marker.exists(), "the untrusted check didn't run");
}

/// DEV-863: the ticket's finding keys, as `lotar add --finding ... --bundle`
/// leaves them.
fn set_findings(repo: &Repo, keys: &[&str]) {
    let mut storage = repo.fixtures.create_storage();
    let fields =
        [(lotar::utils::custom_fields::FINDING_FIELD.to_string(), lotar::types::custom_value_from_json(&serde_json::json!(keys)))].into_iter().collect();
    TaskService::update(&mut storage, TICKET, lotar::api_types::TaskUpdate { custom_fields: Some(fields), ..Default::default() }).expect("set findings");
}

/// A merge config whose `finding_check` appends `$LOTAR_FINDING` to `ran`
/// and prints `listed`, as a health check prints what is still wrong.
fn finding_check_config(ran: &Path, listed: &str) -> String {
    format!("  merge:\n    checks: ['test -f feature.txt']\n    finding_check: 'echo \"$LOTAR_FINDING\" >> \"{}\"; echo \"{listed}\"'\n", ran.display())
}

fn finding_checks(report: &lotar::types::CommentReport) -> Vec<(&str, Option<&str>)> {
    report.checks.iter().filter(|check| check.command.starts_with("echo")).map(|check| (check.result.as_str(), check.reason.as_deref())).collect()
}

/// DEV-863: a bundle's finding check runs once per key; none still listed
/// lands without an agent.
#[test]
fn a_finding_check_that_lists_no_key_of_the_bundle_completes() {
    let marker = tempfile::tempdir().expect("tempdir");
    let ran = marker.path().join("ran");
    let repo = Repo::new(&finding_check_config(&ran, "[c:z] another finding"));
    set_findings(&repo, &["a:x", "b:y"]);
    repo.commit_fix("feature.txt", "feature\n");

    let (status, prompt) = repo.merge();

    assert_eq!(status, "completed");
    assert_eq!(prompt, None, "no agent started");
    assert_eq!(fs::read_to_string(&ran).expect("the finding check ran"), "a:x\nb:y\n", "once per key, in order");
    let comments = repo.comments();
    let merged = comments.iter().find(|comment| comment.text.starts_with("Merged without an agent")).expect("the outcome comment");
    assert!(merged.text.contains("no longer lists `[a:x]`") && merged.text.contains("no longer lists `[b:y]`"), "{}", merged.text);
    assert_eq!(finding_checks(merged.report.as_ref().expect("a report")), vec![("passed", None), ("passed", None)]);
}

/// DEV-863: the check still lists the bundle's second key: the merge, landed
/// already, hands off naming that key.
#[test]
fn a_finding_check_that_still_lists_the_second_key_hands_off_naming_it() {
    let marker = tempfile::tempdir().expect("tempdir");
    let ran = marker.path().join("ran");
    let repo = Repo::new(&finding_check_config(&ran, "[b:y] still broken"));
    set_findings(&repo, &["a:x", "b:y"]);
    repo.commit_fix("feature.txt", "feature\n");

    let (_, prompt) = repo.merge();

    let prompt = prompt.expect("the merge agent ran");
    assert!(prompt.contains("still lists `[b:y]`: [b:y] still broken"), "{prompt}");
    assert!(!prompt.contains("still lists `[a:x]`"), "{prompt}");
    assert!(repo.on_main("feature.txt"), "the check runs after landing");
    assert_eq!(fs::read_to_string(&ran).expect("the finding check ran"), "a:x\nb:y\n");
    let comments = repo.comments();
    let hand_off = comments.iter().find(|comment| comment.text.starts_with("lotar's merge needs the merge agent")).expect("the hand-off comment");
    assert_eq!(finding_checks(hand_off.report.as_ref().expect("a report")), vec![("passed", None), ("failed", Some("still lists [b:y]"))]);
}

/// DEV-1201: a finding check that crashes (exit 127) or prints nothing
/// hands off as not run, never as a fixed finding.
#[test]
fn a_finding_check_that_crashes_or_prints_nothing_hands_off() {
    for (check, why) in [("echo node: not found >&2; exit 127", "it exited with 127"), ("exit 0", "it exited with 0 without output")] {
        let repo = Repo::new(&format!("  merge:\n    checks: ['test -f feature.txt']\n    finding_check: '{check}'\n"));
        set_findings(&repo, &["a:x"]);
        repo.commit_fix("feature.txt", "feature\n");

        let (_, prompt) = repo.merge();

        let prompt = prompt.expect("the merge agent ran");
        assert!(prompt.contains("could not run or finish") && prompt.contains(why), "{prompt}");
        let comments = repo.comments();
        let hand_off = comments.iter().find(|comment| comment.text.starts_with("lotar's merge needs the merge agent")).expect("the hand-off comment");
        let report = hand_off.report.as_ref().expect("a report");
        let finding = report.checks.iter().filter(|ran| ran.command == check).map(|ran| (ran.result.as_str(), ran.reason.as_deref())).collect::<Vec<_>>();
        assert_eq!(finding, vec![("failed", Some("could not run"))]);
    }
}

/// DEV-863: a ticket without a finding key skips the finding check.
#[test]
fn a_ticket_without_a_finding_key_skips_the_finding_check() {
    let marker = tempfile::tempdir().expect("tempdir");
    let ran = marker.path().join("ran");
    let repo = Repo::new(&finding_check_config(&ran, "[a:x] still broken"));
    repo.commit_fix("feature.txt", "feature\n");

    let (status, prompt) = repo.merge();

    assert_eq!(status, "completed");
    assert_eq!(prompt, None, "no agent started");
    assert!(!ran.exists(), "the finding check didn't run");
}

/// DEV-863: without `finding_check` the keys aren't checked.
#[test]
fn without_a_finding_check_a_finding_ticket_lands() {
    let repo = Repo::new("  merge:\n    checks: ['test -f feature.txt']\n");
    set_findings(&repo, &["a:x", "b:y"]);
    repo.commit_fix("feature.txt", "feature\n");

    let (status, prompt) = repo.merge();

    assert_eq!(status, "completed");
    assert_eq!(prompt, None, "no agent started");
    let comments = repo.comments();
    let merged = comments.iter().find(|comment| comment.text.starts_with("Merged without an agent")).expect("the outcome comment");
    assert!(!merged.text.contains("finding check"), "{}", merged.text);
    let checks: Vec<_> = merged.report.as_ref().expect("a report").checks.iter().map(|check| check.command.as_str()).collect();
    assert_eq!(checks, vec!["test -f feature.txt"]);
}

/// DEV-1079: a fake GitHub CLI in `state`. `gh run list` reports run 7 on
/// the commit it is asked about, completed with the first line of
/// `conclusions`; each `gh run rerun` moves on to the next line. A file
/// `signed-out` makes `gh auth status` fail. While a file `others` holds a
/// count above 0 and `root` the main checkout, each `gh run list` lands
/// another merge on main first (an empty commit) and counts down. A file
/// `in_progress` keeps the run going. `jobs-<attempt>` holds what the jobs
/// question prints; without it GitHub doesn't answer. `log-<attempt>`
/// replaces the failed jobs' log, `no-log` makes that question fail as for
/// a job that never started, `annotations-<job id>` holds a job's
/// annotations, and `rerun-refused` makes `gh run rerun` fail. With a file
/// `rerun-elsewhere` something else starts the next attempt right after
/// `gh run list` (DEV-1817), so `gh run rerun` is refused; the attempt is
/// in progress for as many `gh run view` as the file says. `run-unknown`
/// makes `gh run view` fail when asked for the run itself. While a file
/// `cancelled` holds a count above 0, each `gh run list` counts it down and
/// lists run 7 as cancelled, or no run with a file `no-run`; after that it
/// lists run 8 (DEV-2224). It logs its arguments to `gh.log`.
fn fake_gh(state: &Path, conclusions: &[&str]) -> PathBuf {
    fs::write(state.join("conclusions"), conclusions.join("\n") + "\n").expect("write conclusions");
    fs::write(state.join("attempt"), "1\n").expect("write attempt");
    let gh = state.join("gh");
    let dir = state.display();
    fs::write(
        &gh,
        format!(
            r#"#!/bin/sh
echo "$*" >> "{dir}/gh.log"
run() {{
  attempt=$(cat "{dir}/attempt")
  conclusion=$(sed -n "${{attempt}}p" "{dir}/conclusions")
  status=completed; [ -f "{dir}/in_progress" ] && {{ status=in_progress; conclusion=; }}
  id=7; [ -f "{dir}/cancelled" ] && id=8
  printf '{{"databaseId":'$id',"url":"https://github.com/o/r/actions/runs/'$id'","status":"%s","conclusion":"%s","headSha":"%s","attempt":%s}}' "$status" "$conclusion" "$(cat "{dir}/sha")" "$attempt"
}}
case "$1 $2" in
  "auth status") [ -f "{dir}/signed-out" ] && {{ echo "You are not logged into any GitHub hosts" >&2; exit 1; }}; exit 0 ;;
  "run list") others=$(cat "{dir}/others" 2>/dev/null || echo 0)
    if [ "$others" -gt 0 ]; then echo $(( others - 1 )) > "{dir}/others"; git -C "$(cat "{dir}/root")" commit -q --allow-empty -m "another merge landed during CI"; fi
    while [ $# -gt 0 ]; do [ "$1" = --commit ] && echo "$2" > "{dir}/sha"; shift; done
    cancelled=$(cat "{dir}/cancelled" 2>/dev/null || echo 0)
    if [ "$cancelled" -gt 0 ]; then
      echo $(( cancelled - 1 )) > "{dir}/cancelled"
      if [ -f "{dir}/no-run" ]; then echo '[]'
      else printf '[{{"databaseId":7,"url":"https://github.com/o/r/actions/runs/7","status":"completed","conclusion":"cancelled","headSha":"%s","attempt":1}}]' "$(cat "{dir}/sha")"; fi
      exit 0
    fi
    printf '['; run; printf ']'
    if [ -f "{dir}/rerun-elsewhere" ]; then echo 2 > "{dir}/attempt"; fi ;;
  "run view") attempt=$(cat "{dir}/attempt"); what="$4 $5"
    while [ $# -gt 0 ]; do [ "$1" = --attempt ] && attempt=$2; shift; done
    set -- run view 7 $what
    if [ "$4" = --log-failed ] && [ -f "{dir}/no-log" ]; then echo "log not found: 1" >&2; exit 1
    elif [ "$4" = --log-failed ]; then cat "{dir}/log-$attempt" 2>/dev/null || echo "rust_checks  Run tests  FAIL lotar::flaky_test"
    elif [ "$5" = jobs ]; then cat "{dir}/jobs-$attempt"
    elif [ -f "{dir}/run-unknown" ]; then echo "HTTP 502" >&2; exit 1
    else
      running=$(cat "{dir}/rerun-elsewhere" 2>/dev/null || echo 0)
      if [ "$running" -gt 0 ]; then echo $(( running - 1 )) > "{dir}/rerun-elsewhere"; touch "{dir}/in_progress"; run; rm "{dir}/in_progress"
      else run; fi
    fi ;;
  "api repos/"*) id=${{2%/annotations}}; cat "{dir}/annotations-${{id##*/}}" ;;
  "run rerun") [ -f "{dir}/rerun-refused" ] && {{ echo "run 7 cannot be rerun" >&2; exit 1; }}
    [ -f "{dir}/rerun-elsewhere" ] && {{ echo "This workflow is already running" >&2; exit 1; }}
    echo $(( $(cat "{dir}/attempt") + 1 )) > "{dir}/attempt" ;;
  *) exit 1 ;;
esac
"#
        ),
    )
    .expect("write gh");
    fs::set_permissions(&gh, fs::Permissions::from_mode(0o755)).expect("chmod");
    gh
}

/// `agent.merge` whose checks `covers` run on CI through the fake `gh`.
fn ci_config(gh: &Path, checks: &str, covers: &str) -> String {
    format!("  merge:\n    checks: {checks}\n    ci:\n      workflow: ci.yml\n      covers: {covers}\n      gh: '{}'\n", gh.display())
}

fn remote_has(repo: &Repo, branch: &str) -> bool {
    Command::new("git").args(["rev-parse", "--verify", "--quiet", &format!("refs/heads/{branch}")]).current_dir(repo.remote()).status().expect("git").success()
}

#[test]
fn checks_on_ci_land_the_commit_they_passed_on_and_local_ones_still_run() {
    let lock = crate::common::check_lock::test_lock();
    // DEV-2275: another program on a port further on doesn't keep the lock
    // from the merge: with a port per core of the machine it did.
    let _other = std::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, lock.port + 2));
    let state = tempfile::tempdir().expect("tempdir");
    let gh = fake_gh(state.path(), &["success"]);
    // `false` would fail here: it passes only because CI ran it. The local
    // check in the same round still runs under the check lock.
    let local = "test \"$LOTAR_CHECK_LOCK_HELD\" = 1";
    let repo = Repo::new(&ci_config(&gh, &format!("['false', '{local}']"), "['false']"));
    repo.commit_fix("feature.txt", "feature\n");

    let (status, prompt) = repo.merge();

    assert_eq!(status, "completed");
    assert_eq!(prompt, None, "no agent started");
    assert!(repo.on_main("feature.txt"));
    let pushed = fs::read_to_string(state.path().join("sha")).expect("gh run list was asked about the pushed commit");
    // Main's tip is that commit with the pending ticket changes amended in.
    assert_eq!(pushed.trim(), git(repo.root(), &["rev-parse", BRANCH]), "the branch landed is the commit CI passed");
    assert!(!remote_has(&repo, "merge/MRG-1"), "the temporary branch is deleted");
    let comments = repo.comments();
    let merged = comments.iter().find(|comment| comment.text.starts_with("Merged without an agent")).expect("the outcome comment");
    assert!(merged.text.contains("The checks `false` passed on CI in") && merged.text.contains("https://github.com/o/r/actions/runs/7"), "{}", merged.text);
    let checks: Vec<_> =
        merged.report.as_ref().expect("a report").checks.iter().map(|check| (check.command.as_str(), check.result.as_str(), check.reason.as_deref())).collect();
    assert_eq!(checks, vec![("false", "passed", Some("on CI: https://github.com/o/r/actions/runs/7")), (local, "passed", None)]);
}

/// DEV-1079: a check on CI takes no share of the machine's check lock:
/// another merge holds the lock all along, and the merge lands anyway.
#[test]
fn a_check_on_ci_takes_no_check_lock() {
    use crate::common::env_mutex::EnvVarGuard;
    let other = std::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).expect("another merge's lock");
    let port = other.local_addr().expect("its port").port();
    let _env = (EnvVarGuard::set("LOTAR_CHECK_LOCK_PORT", &port.to_string()), EnvVarGuard::clear("LOTAR_CHECK_LOCK_HELD"));
    let state = tempfile::tempdir().expect("tempdir");
    let gh = fake_gh(state.path(), &["success"]);
    let repo = Repo::new(&ci_config(&gh, "['false']", "[]"));
    repo.commit_fix("feature.txt", "feature\n");

    let (status, prompt) = repo.merge();

    assert_eq!(status, "completed", "a check on CI doesn't wait for the lock another merge holds");
    assert_eq!(prompt, None, "no agent started");
    assert!(repo.on_main("feature.txt"));
}

/// DEV-1079: merges check on CI side by side, and each landing moves main
/// under the others. A merge whose run passed before another merge landed
/// lands after a clean rebase, without a new run (owner 2026-12-06).
#[test]
fn a_run_passed_before_another_merge_landed_lands_after_a_clean_rebase() {
    let state = tempfile::tempdir().expect("tempdir");
    let gh = fake_gh(state.path(), &["success"]);
    let repo = Repo::new(&ci_config(&gh, "['false']", "[]"));
    fs::write(state.path().join("root"), repo.root().to_string_lossy().as_bytes()).expect("write root");
    fs::write(state.path().join("others"), "1\n").expect("write others");
    repo.commit_fix("feature.txt", "feature\n");

    let (status, prompt) = repo.merge();

    assert_eq!(status, "completed");
    assert_eq!(prompt, None, "no agent started");
    assert!(repo.on_main("feature.txt"));
    assert_eq!(git(repo.root(), &["log", "-1", "--format=%s", "HEAD~1"]), "another merge landed during CI", "the branch landed on the other merge");
    let log = fs::read_to_string(state.path().join("gh.log")).expect("log");
    assert_eq!(log.matches("run list").count(), 1, "one CI run: {log}");
    let comments = repo.comments();
    let merged = comments.iter().find(|comment| comment.text.starts_with("Merged without an agent")).expect("the outcome comment");
    assert!(merged.text.contains("moved on during the checks: rebasing again") && merged.text.contains("landed without a new run"), "{}", merged.text);
    let reasons: Vec<_> = merged.report.as_ref().expect("a report").checks.iter().filter_map(|check| check.reason.as_deref()).collect();
    assert!(reasons.len() == 1 && reasons[0].contains("before a clean rebase"), "{reasons:?}");
}

/// DEV-1098: a merge cancelled while it waits for its CI run still
/// deletes `merge/<ticket>`.
#[test]
fn a_merge_cancelled_during_the_ci_wait_deletes_its_branch() {
    let state = tempfile::tempdir().expect("tempdir");
    let gh = fake_gh(state.path(), &["success"]);
    fs::write(state.path().join("in_progress"), "").expect("write in_progress");
    let repo = Repo::new(&ci_config(&gh, "['false']", "[]"));
    repo.commit_fix("feature.txt", "feature\n");

    let id = repo.start("merge");
    let deadline = Instant::now() + Duration::from_secs(60);
    while !fs::read_to_string(state.path().join("gh.log")).unwrap_or_default().contains("run list") {
        assert!(Instant::now() < deadline, "the merge never waited for its CI run");
        std::thread::sleep(Duration::from_millis(50));
    }
    assert!(remote_has(&repo, "merge/MRG-1"), "the branch is pushed for CI");
    AgentJobService::cancel_job(&id).expect("cancel");
    let (_, status, prompt) = repo.wait(&id);

    assert_eq!(status, "cancelled");
    assert_eq!(prompt, None, "no agent started");
    assert!(!repo.on_main("feature.txt"));
    assert!(!remote_has(&repo, "merge/MRG-1"), "the temporary branch is deleted after a cancel too");
}

/// `lotar <args>` in the repository's main checkout, its output dropped.
fn lotar_in(repo: &Repo, args: &[&str]) -> std::process::Child {
    Command::new(crate::common::lotar_bin())
        .env_remove("RUST_TEST_THREADS")
        .env("LOTAR_IGNORE_HOME_CONFIG", "1")
        .env("LOTAR_TRUST_ALL", "1")
        .current_dir(repo.root())
        .args(args)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .expect("start lotar")
}

/// DEV-2224: start the ticket's merge in a lotar process of its own, and
/// kill that once `reached` holds, as an upgrade that ends it does.
fn kill_merge_once(repo: &Repo, reached: impl Fn() -> bool) {
    let mut lotar = lotar_in(repo, &["agent", "run", &repo.ticket, "Merge the ticket", "--agent", "merge", "--wait"]);
    wait_until("the merge never got to its CI run", reached);
    lotar.kill().expect("kill lotar");
    lotar.wait().expect("lotar ends");
}

fn gh_log(state: &Path) -> String {
    fs::read_to_string(state.join("gh.log")).unwrap_or_default()
}

/// A repository whose merge agent has a session, as only such a job runs
/// again after its lotar process exited; the checks `covers` run on CI.
fn session_repo(gh: &Path, checks: &str, covers: &str) -> Repo {
    let repo = Repo::new(&ci_config(gh, checks, covers));
    let config = repo.fixtures.tasks_root.join("config.yml");
    let text = fs::read_to_string(&config).expect("config");
    fs::write(&config, text.replacen("runner: command", "runner: claude", 1)).expect("write config");
    repo
}

/// [`kill_merge_once`] while it waits for its CI run, which then ends.
fn kill_merge_during_the_ci_wait(repo: &Repo, state: &Path) {
    fs::write(state.join("in_progress"), "").expect("write in_progress");
    kill_merge_once(repo, || job_logs(repo).contains("Waiting for the CI run"));
    fs::remove_file(state.join("in_progress")).expect("the run ends");
}

/// The next queue worker takes the merge over and runs it again to its end.
fn run_again(repo: &Repo) {
    assert!(lotar_in(repo, &["agent", "worker"]).wait().expect("the worker ends").success());
}

/// [`run_again`], and the comment that hands the merge to its agent.
fn handed_off(repo: &Repo) -> String {
    run_again(repo);
    let comments = repo.comments();
    let found = comments.iter().find(|comment| comment.text.starts_with("lotar's merge needs the merge agent"));
    found.unwrap_or_else(|| panic!("no hand-off: {comments:?}\n{}", job_logs(repo))).text.clone()
}

/// Every job log of the repository's tickets.
fn job_logs(repo: &Repo) -> String {
    let mut text = String::new();
    let logs = lotar::services::agent_log_service::effective_logs_dir(&repo.fixtures.tasks_root, None).expect("a log folder");
    for entry in fs::read_dir(logs).into_iter().flatten().flatten() {
        text.push_str(&fs::read_to_string(entry.path()).unwrap_or_default());
    }
    text
}

/// Whether a job of this test's queue holds a merge slot.
fn holds_merge_slot() -> bool {
    let queue = std::env::var("LOTAR_AGENT_QUEUE_DIR").expect("the test's queue");
    let folders = fs::read_dir(queue).expect("queue").flatten().filter_map(|folder| fs::read_dir(folder.path()).ok());
    folders.flat_map(Iterator::flatten).any(|file| file.path().extension().is_some_and(|extension| extension == "mergeslot"))
}

fn merged_comment(repo: &Repo) -> lotar::types::TaskComment {
    let comments = repo.comments();
    comments.iter().find(|comment| comment.text.starts_with("Merged without an agent")).unwrap_or_else(|| panic!("the outcome comment: {comments:?}")).clone()
}

/// DEV-2224: lotar exits during the CI wait and main moves on: the merge
/// that runs again waits for the same run and lands after a clean rebase.
#[test]
fn a_merge_run_again_after_lotar_exited_waits_for_its_earlier_ci_run() {
    let state = tempfile::tempdir().expect("tempdir");
    let gh = fake_gh(state.path(), &["success"]);
    let repo = session_repo(&gh, "['false']", "[]");
    repo.commit_fix("feature.txt", "feature\n");
    kill_merge_during_the_ci_wait(&repo, state.path());
    let pushed = git(repo.root(), &["rev-parse", BRANCH]);
    repo.commit_main("other.txt", "another merge\n");

    run_again(&repo);

    assert_eq!(fs::read_to_string(state.path().join("sha")).expect("sha").trim(), pushed, "it asks for the run of the commit pushed first");
    assert!(repo.on_main("feature.txt") && repo.on_main("other.txt"));
    assert!(!remote_has(&repo, "merge/MRG-1"), "the temporary branch is deleted");
    let logs = job_logs(&repo);
    assert!(logs.contains("Waiting again for the CI run https://github.com/o/r/actions/runs/7"), "{logs}");
    assert_eq!(logs.matches("Pushing `").count(), 1, "one push for CI: {logs}");
    let merged = merged_comment(&repo);
    assert!(merged.text.contains(&format!("The CI run passed on `{}`", &pushed[..12])) && merged.text.contains("landed without a new run"), "{}", merged.text);
    let reasons: Vec<_> = merged.report.as_ref().expect("a report").checks.iter().filter_map(|check| check.reason.as_deref()).collect();
    assert!(reasons.len() == 1 && reasons[0].contains("actions/runs/7") && reasons[0].contains("before a clean rebase"), "{reasons:?}");
}

/// DEV-2224: the run passed, but main moved into a conflict: hand-off, as
/// in a merge that nothing interrupted.
#[test]
fn a_merge_run_again_whose_rebase_conflicts_hands_off() {
    let state = tempfile::tempdir().expect("tempdir");
    let gh = fake_gh(state.path(), &["success"]);
    let repo = session_repo(&gh, "['false']", "[]");
    repo.commit_fix("feature.txt", "feature\n");
    kill_merge_during_the_ci_wait(&repo, state.path());
    repo.commit_main("feature.txt", "someone else's\n");

    let prompt = handed_off(&repo);

    assert!(prompt.contains("conflicts in `feature.txt`") && prompt.contains("passed on CI in"), "{prompt}");
}

/// DEV-2224: the process that exited had asked for the one rerun of the
/// failed jobs already: that attempt decides.
#[test]
fn a_merge_run_again_doesnt_rerun_the_failed_jobs_a_second_time() {
    let state = tempfile::tempdir().expect("tempdir");
    let gh = fake_gh(state.path(), &["failure", "failure", "success"]);
    let repo = session_repo(&gh, "['false']", "[]");
    repo.commit_fix("feature.txt", "feature\n");
    kill_merge_once(&repo, || fs::read_to_string(state.path().join("attempt")).is_ok_and(|attempt| attempt.trim() == "2"));

    let prompt = handed_off(&repo);

    assert!(prompt.contains("the CI run https://github.com/o/r/actions/runs/7 failed") && prompt.contains("again when its failed jobs reran"), "{prompt}");
    assert_eq!(gh_log(state.path()).matches("run rerun").count(), 1);
    assert!(!repo.on_main("feature.txt"));
}

/// DEV-2224: the earlier run was cancelled: the merge pushes again and waits
/// for the new run, also while GitHub still lists the old one for the commit.
#[test]
fn a_merge_run_again_starts_a_new_run_when_the_earlier_one_was_cancelled() {
    let state = tempfile::tempdir().expect("tempdir");
    let gh = fake_gh(state.path(), &["success"]);
    let repo = session_repo(&gh, "['false']", "[]");
    repo.commit_fix("feature.txt", "feature\n");
    kill_merge_during_the_ci_wait(&repo, state.path());
    fs::write(state.path().join("cancelled"), "2\n").expect("write cancelled");

    run_again(&repo);

    assert!(repo.on_main("feature.txt"));
    let merged = merged_comment(&repo);
    assert!(merged.text.contains("actions/runs/7 ended `cancelled`") && merged.text.contains("passed on CI in"), "{}", merged.text);
    assert_eq!(merged.report.as_ref().expect("a report").checks[0].reason.as_deref(), Some("on CI: https://github.com/o/r/actions/runs/8"));
}

/// DEV-2224: GitHub has no run for the earlier push, minutes after it.
#[test]
fn a_merge_run_again_starts_a_new_run_when_the_earlier_one_cant_be_found() {
    let state = tempfile::tempdir().expect("tempdir");
    let gh = fake_gh(state.path(), &["success"]);
    let repo = session_repo(&gh, "['false']", "[]");
    repo.commit_fix("feature.txt", "feature\n");
    kill_merge_during_the_ci_wait(&repo, state.path());
    repo.commit_main("other.txt", "another merge\n");
    let mut push = agent_active_jobs::merge_ci_push(&repo.fixtures.tasks_root, TICKET).expect("the push is noted");
    push.pushed_at = (jiff::Timestamp::now() - jiff::SignedDuration::from_mins(10)).to_string();
    agent_active_jobs::note_merge_ci_push(&repo.fixtures.tasks_root, TICKET, &push);
    fs::write(state.path().join("cancelled"), "1\n").expect("write cancelled");
    fs::write(state.path().join("no-run"), "").expect("write no-run");

    run_again(&repo);

    assert!(repo.on_main("feature.txt"));
    let merged = merged_comment(&repo);
    assert!(merged.text.contains("no CI run within 5 min") && merged.text.contains("actions/runs/8"), "{}", merged.text);
}

/// DEV-2224: the branch got another commit meanwhile: the earlier run says
/// nothing about it.
#[test]
fn a_merge_run_again_with_another_commit_starts_a_new_run() {
    let state = tempfile::tempdir().expect("tempdir");
    let gh = fake_gh(state.path(), &["success"]);
    let repo = session_repo(&gh, "['false']", "[]");
    repo.commit_fix("feature.txt", "feature\n");
    kill_merge_during_the_ci_wait(&repo, state.path());
    repo.commit_fix("more.txt", "more\n");

    run_again(&repo);

    assert!(repo.on_main("more.txt"));
    let logs = job_logs(&repo);
    assert!(!logs.contains("Waiting again") && logs.matches("Pushing `").count() == 2, "{logs}");
}

/// DEV-2224: the settings changed while lotar was gone: the earlier run
/// doesn't count for a check it didn't cover, nor for another workflow.
#[test]
fn a_merge_run_again_with_changed_checks_starts_a_new_run() {
    for (from, to) in [("checks: ['false']", "checks: ['false', 'exit 1']"), ("ci.yml", "other.yml")] {
        let state = tempfile::tempdir().expect("tempdir");
        let gh = fake_gh(state.path(), &["success"]);
        let repo = session_repo(&gh, "['false']", "[]");
        repo.commit_fix("feature.txt", "feature\n");
        kill_merge_during_the_ci_wait(&repo, state.path());
        let config = repo.fixtures.tasks_root.join("config.yml");
        let text = fs::read_to_string(&config).expect("config");
        assert!(text.contains(from));
        fs::write(&config, text.replace(from, to)).expect("write config");

        run_again(&repo);

        assert!(repo.on_main("feature.txt"));
        let logs = job_logs(&repo);
        assert!(!logs.contains("Waiting again") && logs.matches("Pushing `").count() == 2, "{to}: {logs}");
    }
}

/// DEV-2224: a check the workflow no longer covers runs here, though the
/// earlier run had it; the ones it still covers count.
#[test]
fn a_check_ci_no_longer_covers_runs_here_when_the_merge_runs_again() {
    let state = tempfile::tempdir().expect("tempdir");
    let gh = fake_gh(state.path(), &["success"]);
    let ran = state.path().join("ran");
    let local = format!("touch {}", ran.display());
    let repo = session_repo(&gh, &format!("['false', '{local}']"), "[]");
    repo.commit_fix("feature.txt", "feature\n");
    kill_merge_during_the_ci_wait(&repo, state.path());
    let config = repo.fixtures.tasks_root.join("config.yml");
    let text = fs::read_to_string(&config).expect("config");
    fs::write(&config, text.replace("covers: []", "covers: ['false']")).expect("write config");

    run_again(&repo);

    assert!(repo.on_main("feature.txt") && ran.exists(), "the check ran here");
    assert!(job_logs(&repo).contains("Waiting again"));
}

/// DEV-2224: the merge that waits again leaves the merge slot to others, and
/// a merge whose process keeps exiting still runs again at most 3 times.
#[test]
fn a_merge_waiting_again_frees_its_slot_and_stops_after_three_reruns() {
    let state = tempfile::tempdir().expect("tempdir");
    let gh = fake_gh(state.path(), &["success"]);
    let repo = session_repo(&gh, "['false']", "[]");
    repo.commit_fix("feature.txt", "feature\n");
    kill_merge_during_the_ci_wait(&repo, state.path());
    fs::write(state.path().join("in_progress"), "").expect("write in_progress");
    for again in 1..=3 {
        let mut worker = lotar_in(&repo, &["agent", "worker"]);
        wait_until("the merge didn't wait again", || job_logs(&repo).matches("\"message\":\"Waiting again").count() == again);
        assert!(!holds_merge_slot(), "the merge slot is free");
        worker.kill().expect("kill the worker");
        worker.wait().expect("the worker ends");
    }

    run_again(&repo);

    assert!(job_logs(&repo).contains("It ran again after 3 such takeovers already, so it doesn't run again by itself"));
    assert!(!repo.on_main("feature.txt"));
}

#[test]
fn a_failed_ci_run_reruns_its_failed_jobs_once_and_lands_when_they_pass() {
    let state = tempfile::tempdir().expect("tempdir");
    let gh = fake_gh(state.path(), &["failure", "success"]);
    let repo = Repo::new(&ci_config(&gh, "['false']", "[]"));
    repo.commit_fix("feature.txt", "feature\n");

    let (status, prompt) = repo.merge();

    assert_eq!(status, "completed");
    assert_eq!(prompt, None, "no agent started");
    assert!(repo.on_main("feature.txt"));
    assert!(fs::read_to_string(state.path().join("gh.log")).expect("log").contains("run rerun 7 --failed"));
    let comments = repo.comments();
    let merged = comments.iter().find(|comment| comment.text.starts_with("Merged without an agent")).expect("the outcome comment");
    assert!(merged.text.contains("Its first attempt failed") && merged.text.contains("lotar::flaky_test"), "{}", merged.text);
}

#[test]
fn a_ci_run_that_fails_twice_hands_off_with_its_log_and_how_to_rerun_on_ci() {
    let state = tempfile::tempdir().expect("tempdir");
    let gh = fake_gh(state.path(), &["failure", "failure"]);
    let repo = Repo::new(&ci_config(&gh, "['false']", "[]"));
    repo.commit_fix("feature.txt", "feature\n");

    let (_, prompt) = repo.merge();

    let prompt = prompt.expect("the merge agent ran");
    assert!(prompt.contains("the CI run https://github.com/o/r/actions/runs/7 failed"), "{prompt}");
    assert!(prompt.contains("lotar::flaky_test"), "the failed jobs' log: {prompt}");
    assert!(prompt.contains("`git push --force origin HEAD:refs/heads/merge/MRG-1`"), "{prompt}");
    assert!(!repo.on_main("feature.txt"), "a failed run doesn't land");
    assert!(!remote_has(&repo, "merge/MRG-1"), "the temporary branch is deleted after a failure too");
    let comments = repo.comments();
    let handed = comments.iter().find(|comment| comment.text.starts_with("lotar's merge needs the merge agent")).expect("the hand-off comment");
    let checks: Vec<_> = handed.report.as_ref().expect("a report").checks.iter().map(|check| (check.command.as_str(), check.result.as_str())).collect();
    assert_eq!(checks, vec![("false", "failed")]);
}

/// DEV-2220: checks, installs and CI logs are quoted without their colour
/// codes, which `gh` writes as `^[[33m`.
#[test]
fn quoted_output_has_no_colour_codes() {
    let red = "printf \"\\033[31m[1/1] ✖ red\\033[39m\\n\"; exit 1";
    let quoted = |config: &str| {
        let repo = Repo::new(config);
        repo.commit_fix("package-lock.json", "{}\n");
        let prompt = repo.merge().1.expect("the merge agent ran");
        assert!(!prompt.contains('\u{1b}') && !prompt.contains("^[["), "{prompt}");
        let files = check_outputs(&prompt);
        (prompt, files)
    };
    let (check, files) = quoted(&format!("  merge:\n    checks: ['{red}']\n"));
    assert!(check.contains("```\n[1/1] ✖ red\n```"), "{check}");
    assert!(files.len() == 2 && files.iter().all(|output| output == "\u{1b}[31m[1/1] ✖ red\u{1b}[39m\n"), "the files are unchanged");
    let (install, _) = quoted(&format!("  merge:\n    install: '{red}'\n    checks: ['true']\n"));
    assert!(install.contains("```\n[1/1] ✖ red\n```"), "{install}");

    let state = tempfile::tempdir().expect("tempdir");
    let gh = fake_gh(state.path(), &["failure", "failure"]);
    for attempt in 1..=2 {
        fs::write(state.path().join(format!("log-{attempt}")), "test\t^[[33mtabindex^[[39m=\u{1b}[32m\"-1\"\u{1b}[39m\n").expect("write log");
    }
    let (ci, _) = quoted(&ci_config(&gh, "['false']", "[]"));
    assert!(ci.contains("test\ttabindex=\"-1\""), "{ci}");
}

/// The jobs of a run's attempt, as lotar asks `gh` for them (DEV-1672):
/// name, conclusion and number of steps; a job's id is its place, from 1.
fn set_jobs(state: &Path, attempt: usize, jobs: &[(&str, &str, usize)]) {
    let jobs: Vec<_> = jobs
        .iter()
        .enumerate()
        .map(|(index, (name, conclusion, steps))| serde_json::json!({"databaseId": index + 1, "name": name, "conclusion": conclusion, "steps": steps}))
        .collect();
    fs::write(state.join(format!("jobs-{attempt}")), serde_json::to_string(&jobs).expect("json")).expect("write jobs");
}

const NO_RUNNER: &[(&str, &str, usize)] = &[("check", "success", 8), ("test (macos-latest)", "cancelled", 0), ("publish", "skipped", 0)];
const NO_RUNNER_NOTE: &str = "The job was not acquired by Runner of type hosted even after multiple attempts\n";

fn check_results(comment: &lotar::types::TaskComment) -> Vec<(&str, &str)> {
    comment.report.as_ref().expect("a report").checks.iter().map(|check| (check.command.as_str(), check.result.as_str())).collect()
}

/// A merge whose CI run fails on every attempt, `setup` saying how.
fn merge_with_failed_ci(check: &str, setup: impl FnOnce(&Path)) -> (Repo, String, Option<String>, String) {
    let state = tempfile::tempdir().expect("tempdir");
    let gh = fake_gh(state.path(), &["failure", "failure"]);
    setup(state.path());
    let repo = Repo::new(&ci_config(&gh, &format!("['{check}']"), "[]"));
    repo.commit_fix("feature.txt", "feature\n");
    let (status, prompt) = repo.merge();
    let log = fs::read_to_string(state.path().join("gh.log")).expect("gh ran");
    (repo, status, prompt, log)
}

/// DEV-1672: GitHub cancels a job it finds no runner for, and the run ends
/// as `failure` though no check failed.
#[test]
fn a_ci_job_without_a_runner_is_rerun_once_then_the_checks_run_here() {
    let (repo, status, prompt, log) = merge_with_failed_ci("test -f feature.txt", |state| {
        for attempt in 1..=2 {
            set_jobs(state, attempt, NO_RUNNER);
            fs::write(state.join(format!("log-{attempt}")), "").expect("write log");
        }
    });

    assert_eq!((status.as_str(), prompt), ("completed", None), "no agent started");
    assert_eq!(log.matches("run rerun 7 --failed").count(), 1, "{log}");
    let comments = repo.comments();
    let merged = comments.iter().find(|comment| comment.text.starts_with("Merged without an agent")).expect("the outcome comment");
    assert!(
        merged.text.contains("GitHub had no runner for `test (macos-latest)` in the CI run https://github.com/o/r/actions/runs/7, also when it reran"),
        "{}",
        merged.text
    );
    assert_eq!(check_results(merged), vec![("test -f feature.txt", "passed")]);
}

#[test]
fn a_ci_job_without_a_runner_whose_rerun_is_refused_runs_the_checks_here() {
    let (repo, status, prompt, _) = merge_with_failed_ci("test -f feature.txt", |state| {
        set_jobs(state, 1, NO_RUNNER);
        fs::write(state.join("rerun-refused"), "").expect("write rerun-refused");
    });

    assert_eq!((status.as_str(), prompt), ("completed", None), "no agent started");
    let comments = repo.comments();
    let merged = comments.iter().find(|comment| comment.text.starts_with("Merged without an agent")).expect("the outcome comment");
    assert!(merged.text.contains("GitHub had no runner for `test (macos-latest)`") && merged.text.contains("run 7 cannot be rerun"), "{}", merged.text);
    assert_eq!(check_results(merged), vec![("test -f feature.txt", "passed")]);
}

#[test]
fn a_ci_job_that_gets_its_runner_on_the_rerun_lands_without_an_empty_log() {
    let state = tempfile::tempdir().expect("tempdir");
    let gh = fake_gh(state.path(), &["failure", "success"]);
    set_jobs(state.path(), 1, NO_RUNNER);
    fs::write(state.path().join("log-1"), "").expect("write log");
    let repo = Repo::new(&ci_config(&gh, "['false']", "[]"));
    repo.commit_fix("feature.txt", "feature\n");

    let (status, prompt) = repo.merge();

    assert_eq!((status.as_str(), prompt), ("completed", None), "no agent started");
    let comments = repo.comments();
    let merged = comments.iter().find(|comment| comment.text.starts_with("Merged without an agent")).expect("the outcome comment");
    assert!(merged.text.contains("GitHub had no runner for `test (macos-latest)`"), "{}", merged.text);
    assert!(!merged.text.contains("```\n\n```"), "{}", merged.text);
}

/// DEV-1817: a workflow of the repository reran the failed run first.
/// `running` is for how many polls that attempt is in progress.
fn rerun_elsewhere(state: &Path, running: usize) {
    fs::write(state.join("rerun-elsewhere"), running.to_string()).expect("write rerun-elsewhere");
    fs::write(state.join("log-1"), "FAIL first_attempt\n").expect("write log");
    fs::write(state.join("log-2"), "FAIL second_attempt\n").expect("write log");
}

#[test]
fn a_rerun_started_elsewhere_is_waited_for_and_lands_when_it_passes() {
    // Still in progress when lotar's own rerun is refused, then finished already.
    for running in [2, 0] {
        let state = tempfile::tempdir().expect("tempdir");
        let gh = fake_gh(state.path(), &["failure", "success"]);
        rerun_elsewhere(state.path(), running);
        set_jobs(state.path(), 1, &[("check", "failure", 8)]);
        set_jobs(state.path(), 2, &[("check", "", 2)]);
        let repo = Repo::new(&ci_config(&gh, "['false']", "[]"));
        repo.commit_fix("feature.txt", "feature\n");

        let (status, prompt) = repo.merge();

        assert_eq!((status.as_str(), prompt), ("completed", None), "no agent started");
        assert!(repo.on_main("feature.txt"));
        let log = fs::read_to_string(state.path().join("gh.log")).expect("log");
        assert_eq!(log.matches("run rerun 7 --failed").count(), 1, "{log}");
        let comments = repo.comments();
        let merged = comments.iter().find(|comment| comment.text.starts_with("Merged without an agent")).expect("the outcome comment");
        assert!(merged.text.contains("waited for its attempt 2, which something else had started"), "{}", merged.text);
        assert!(merged.text.contains("Failed: `check`.") && merged.text.contains("FAIL first_attempt"), "the attempt that failed: {}", merged.text);
        assert!(!merged.text.contains("second_attempt"), "{}", merged.text);
    }
}

#[test]
fn a_rerun_started_elsewhere_that_fails_counts_as_the_one_rerun() {
    let (_repo, _, prompt, log) = merge_with_failed_ci("true", |state| {
        rerun_elsewhere(state, 1);
        set_jobs(state, 1, NO_RUNNER);
        set_jobs(state, 2, &[("test (macos-latest)", "failure", 8)]);
    });

    let prompt = prompt.expect("the merge agent started");
    assert_eq!(log.matches("run rerun 7 --failed").count(), 1, "{log}");
    assert!(prompt.contains("and again when its failed jobs reran. Failed: `test (macos-latest)`."), "{prompt}");
    assert!(prompt.contains("FAIL second_attempt"), "{prompt}");
}

#[test]
fn a_rerun_started_elsewhere_without_a_runner_runs_the_checks_here() {
    let (repo, status, prompt, _) = merge_with_failed_ci("test -f feature.txt", |state| {
        rerun_elsewhere(state, 1);
        set_jobs(state, 1, NO_RUNNER);
        set_jobs(state, 2, NO_RUNNER);
    });

    assert_eq!((status.as_str(), prompt), ("completed", None), "no agent started");
    let comments = repo.comments();
    let merged = comments.iter().find(|comment| comment.text.starts_with("Merged without an agent")).expect("the outcome comment");
    assert!(merged.text.contains("also when it reran"), "{}", merged.text);
    assert_eq!(check_results(merged), vec![("test -f feature.txt", "passed")]);
}

/// Without a newer attempt, or an answer about one, the refusal hands off.
#[test]
fn a_failed_ci_run_whose_rerun_is_refused_hands_off_with_the_refusal() {
    for unknown in [false, true] {
        let (_repo, _, prompt, _) = merge_with_failed_ci("true", |state| {
            set_jobs(state, 1, &[("check", "failure", 8)]);
            fs::write(state.join("rerun-refused"), "").expect("write rerun-refused");
            if unknown {
                fs::write(state.join("run-unknown"), "").expect("write run-unknown");
            }
        });

        let prompt = prompt.expect("the merge agent started");
        assert!(prompt.contains("run 7 cannot be rerun") && prompt.contains("Failed: `check`."), "{prompt}");
    }
}

/// Only GitHub's own note tells a job without a runner from one that
/// fail-fast cancelled while it waited for one.
#[test]
fn a_failed_ci_job_hands_off_and_is_told_from_one_without_a_runner() {
    let jobs = &[("check", "failure", 8), ("test (macos-latest)", "cancelled", 0), ("test (windows-latest)", "cancelled", 0), ("publish", "skipped", 0)];
    let (repo, _, prompt, _) = merge_with_failed_ci("true", |state| {
        set_jobs(state, 1, jobs);
        set_jobs(state, 2, jobs);
        fs::write(state.join("annotations-2"), NO_RUNNER_NOTE).expect("write annotations");
        fs::write(state.join("annotations-3"), "The operation was canceled.\n").expect("write annotations");
    });

    let prompt = prompt.expect("the merge agent started");
    assert!(
        prompt.contains("Failed: `check`. GitHub had no runner for `test (macos-latest)`. Cancelled before it started: `test (windows-latest)`."),
        "{prompt}"
    );
    assert!(prompt.contains("FAIL lotar::flaky_test"), "{prompt}");
    let comments = repo.comments();
    let handed = comments.iter().find(|comment| comment.text.contains("needs the merge agent")).expect("the hand-off comment");
    assert_eq!(check_results(handed), vec![("true", "failed")]);
}

#[test]
fn a_failed_ci_job_that_passes_on_the_rerun_leaves_only_the_missing_runner() {
    let (repo, status, prompt, _) = merge_with_failed_ci("test -f feature.txt", |state| {
        set_jobs(state, 1, &[("check", "failure", 8), ("test (macos-latest)", "cancelled", 0)]);
        fs::write(state.join("annotations-2"), NO_RUNNER_NOTE).expect("write annotations");
        set_jobs(state, 2, NO_RUNNER);
    });

    assert_eq!((status.as_str(), prompt), ("completed", None), "no agent started");
    let comments = repo.comments();
    let merged = comments.iter().find(|comment| comment.text.starts_with("Merged without an agent")).expect("the outcome comment");
    assert!(merged.text.contains("Failed: `check`.") && merged.text.contains("FAIL lotar::flaky_test"), "{}", merged.text);
    assert_eq!(check_results(merged), vec![("test -f feature.txt", "passed")]);
}

/// The rerun didn't disprove the failure: its job never ran again.
#[test]
fn a_failed_ci_job_whose_rerun_gets_no_runner_hands_off_with_the_first_log() {
    let (_repo, _, prompt, _) = merge_with_failed_ci("true", |state| {
        set_jobs(state, 1, &[("check", "success", 8), ("test (macos-latest)", "failure", 8)]);
        set_jobs(state, 2, NO_RUNNER);
        fs::write(state.join("log-2"), "").expect("write log");
    });

    let prompt = prompt.expect("the merge agent started");
    assert!(prompt.contains("GitHub had no runner for `test (macos-latest)`"), "{prompt}");
    assert!(prompt.contains("Failed: `test (macos-latest)`") && prompt.contains("FAIL lotar::flaky_test"), "{prompt}");
}

/// DEV-2219: GitHub refuses to start a job over the account's billing. The
/// job ends as `failure` without a step, and only its note says why.
const REFUSED: &[(&str, &str, usize)] = &[("verify", "failure", 0), ("publish", "skipped", 0)];
const REFUSED_NOTE: &str = "The job was not started because recent account payments have failed or your spending limit needs to be increased.";

/// Every attempt ends with `jobs`, and GitHub has no log for them.
fn refuse_jobs(state: &Path, jobs: &[(&str, &str, usize)], note: &str) {
    for attempt in 1..=2 {
        set_jobs(state, attempt, jobs);
    }
    fs::write(state.join("no-log"), "").expect("write no-log");
    fs::write(state.join("annotations-1"), format!("{note}\n")).expect("write annotations");
}

#[test]
fn a_ci_job_github_refuses_to_start_runs_the_checks_here() {
    for rerun_refused in [false, true] {
        let (repo, status, prompt, log) = merge_with_failed_ci("test -f feature.txt", |state| {
            refuse_jobs(state, REFUSED, REFUSED_NOTE);
            if rerun_refused {
                fs::write(state.join("rerun-refused"), "").expect("write rerun-refused");
            }
        });

        assert_eq!((status.as_str(), prompt), ("completed", None), "no agent started");
        assert_eq!(log.matches("run rerun 7 --failed").count(), 1, "{log}");
        let comments = repo.comments();
        let merged = comments.iter().find(|comment| comment.text.starts_with("Merged without an agent")).expect("the outcome comment");
        let why = format!(
            "Ran the checks here, under the machine's check lock: GitHub didn't start `verify` (its note: \"{REFUSED_NOTE}\") in the CI run https://github.com/o/r/actions/runs/7, "
        );
        assert!(merged.text.contains(&why), "{}", merged.text);
        assert!(merged.text.contains(if rerun_refused { "run 7 cannot be rerun" } else { "also when it reran" }), "{}", merged.text);
        assert!(!merged.text.contains("log not found"), "{}", merged.text);
        assert_eq!(check_results(merged), vec![("test -f feature.txt", "passed")]);
    }
}

/// Fail-fast cancels the jobs that wait next to a refused one: they had no
/// missing runner, and nothing failed.
#[test]
fn a_ci_job_cancelled_next_to_a_refused_one_runs_the_checks_here() {
    let (repo, status, prompt, _) = merge_with_failed_ci("test -f feature.txt", |state| {
        refuse_jobs(state, &[("verify", "failure", 0), ("test", "cancelled", 0)], REFUSED_NOTE);
        fs::write(state.join("annotations-2"), "The operation was canceled.\n").expect("write annotations");
    });

    assert_eq!((status.as_str(), prompt), ("completed", None), "no agent started");
    let comments = repo.comments();
    let merged = comments.iter().find(|comment| comment.text.starts_with("Merged without an agent")).expect("the outcome comment");
    assert!(merged.text.contains("GitHub didn't start `verify`") && !merged.text.contains("no runner"), "{}", merged.text);
}

#[test]
fn a_refused_ci_job_whose_checks_fail_here_hands_off() {
    let (repo, _, prompt, _) = merge_with_failed_ci("echo broken here; false", |state| refuse_jobs(state, REFUSED, REFUSED_NOTE));

    let prompt = prompt.expect("the merge agent started");
    assert!(prompt.contains("broken here"), "{prompt}");
    assert!(!repo.on_main("feature.txt"));
    let comments = repo.comments();
    let handed = comments.iter().find(|comment| comment.text.contains("needs the merge agent")).expect("the hand-off comment");
    let checks = &handed.report.as_ref().expect("a report").checks;
    assert!(checks.iter().any(|check| check.result == "failed"), "{checks:?}");
    assert!(checks.iter().all(|check| !check.reason.as_deref().unwrap_or_default().contains("on CI")), "{checks:?}");
}

#[test]
fn a_ci_job_refused_on_the_first_attempt_lands_when_the_rerun_passes() {
    let state = tempfile::tempdir().expect("tempdir");
    let gh = fake_gh(state.path(), &["failure", "success"]);
    refuse_jobs(state.path(), REFUSED, REFUSED_NOTE);
    let repo = Repo::new(&ci_config(&gh, "['false']", "[]"));
    repo.commit_fix("feature.txt", "feature\n");

    let (status, prompt) = repo.merge();

    assert_eq!((status.as_str(), prompt), ("completed", None), "no agent started");
    let comments = repo.comments();
    let merged = comments.iter().find(|comment| comment.text.starts_with("Merged without an agent")).expect("the outcome comment");
    assert!(merged.text.contains(REFUSED_NOTE) && !merged.text.contains("log not found"), "{}", merged.text);
}

#[test]
fn a_failed_ci_job_next_to_a_refused_one_hands_off() {
    let (repo, _, prompt, _) = merge_with_failed_ci("true", |state| {
        refuse_jobs(state, &[("verify", "failure", 0), ("test", "failure", 8)], REFUSED_NOTE);
        fs::remove_file(state.join("no-log")).expect("a log");
    });

    let prompt = prompt.expect("the merge agent started");
    assert!(prompt.contains(&format!("Failed: `test`. GitHub didn't start `verify` (its note: \"{REFUSED_NOTE}\").")), "{prompt}");
    assert!(prompt.contains("FAIL lotar::flaky_test"), "{prompt}");
    let comments = repo.comments();
    let handed = comments.iter().find(|comment| comment.text.contains("needs the merge agent")).expect("the hand-off comment");
    assert_eq!(check_results(handed), vec![("true", "failed")]);
}

/// The rerun didn't disprove the failure: GitHub refused the job itself, or
/// fail-fast cancelled it next to a refused one.
#[test]
fn a_failed_ci_job_that_never_runs_again_next_to_a_refusal_hands_off() {
    let refused: &[(&str, &str, usize)] = &[("test", "failure", 0)];
    let cancelled: &[(&str, &str, usize)] = &[("verify", "failure", 0), ("test", "cancelled", 0)];
    for rerun in [refused, cancelled] {
        let (_repo, _, prompt, _) = merge_with_failed_ci("true", |state| {
            set_jobs(state, 1, &[("test", "failure", 8)]);
            set_jobs(state, 2, rerun);
            fs::write(state.join("annotations-1"), REFUSED_NOTE).expect("write annotations");
            fs::write(state.join("annotations-2"), "The operation was canceled.\n").expect("write annotations");
        });

        let prompt = prompt.expect("the merge agent started");
        assert!(prompt.contains("Its first attempt: Failed: `test`.") && prompt.contains(REFUSED_NOTE), "{prompt}");
    }
}

#[test]
fn a_ci_job_without_a_step_and_with_another_or_no_note_hands_off() {
    for note in [Some("The self-hosted runner lost communication with the server."), None] {
        let (repo, _, prompt, _) = merge_with_failed_ci("true", |state| {
            refuse_jobs(state, REFUSED, note.unwrap_or_default());
            if note.is_none() {
                fs::remove_file(state.join("annotations-1")).expect("no answer about the note");
            }
        });

        let prompt = prompt.expect("the merge agent started");
        let failed = note.map_or("Failed: `verify`.".to_string(), |note| format!("Failed: `verify` (GitHub's note: \"{note}\")."));
        assert!(prompt.contains(&failed), "{prompt}");
        let comments = repo.comments();
        let handed = comments.iter().find(|comment| comment.text.contains("needs the merge agent")).expect("the hand-off comment");
        assert_eq!(check_results(handed), vec![("true", "failed")]);
    }
}

#[test]
fn an_empty_failed_ci_log_is_named_with_the_failed_jobs() {
    let (_repo, _, prompt, _) = merge_with_failed_ci("true", |state| {
        for attempt in 1..=2 {
            set_jobs(state, attempt, &[("check", "timed_out", 3), ("test (macos-latest)", "success", 8)]);
            fs::write(state.join(format!("log-{attempt}")), "\n").expect("write log");
        }
    });

    let prompt = prompt.expect("the merge agent started");
    assert!(prompt.contains("Failed: `check` (timed_out)."), "{prompt}");
    assert!(prompt.contains("log (`gh run view 7 --log-failed --attempt 2`) is empty"), "{prompt}");
    assert!(!prompt.contains("```\n\n```"), "{prompt}");
}

#[test]
fn without_an_answer_about_the_jobs_a_failed_ci_run_hands_off() {
    let (_repo, _, prompt, _) = merge_with_failed_ci("true", |state| {
        set_jobs(state, 1, NO_RUNNER);
        fs::write(state.join("log-2"), "").expect("write log");
    });

    let prompt = prompt.expect("the merge agent started");
    assert!(prompt.contains("is empty, and GitHub didn't say which jobs failed"), "{prompt}");
}

#[test]
fn without_github_the_checks_run_here_and_the_merge_says_why() {
    let state = tempfile::tempdir().expect("tempdir");
    let gh = fake_gh(state.path(), &["success"]);
    fs::write(state.path().join("signed-out"), "").expect("write");
    let repo = Repo::new(&ci_config(&gh, "['test -f feature.txt']", "[]"));
    repo.commit_fix("feature.txt", "feature\n");

    let (status, prompt) = repo.merge();

    assert_eq!(status, "completed");
    assert_eq!(prompt, None, "no agent started");
    assert!(repo.on_main("feature.txt"));
    assert!(!remote_has(&repo, "merge/MRG-1"), "nothing was pushed for CI");
    let comments = repo.comments();
    let merged = comments.iter().find(|comment| comment.text.starts_with("Merged without an agent")).expect("the outcome comment");
    assert!(merged.text.contains("Ran the checks here, under the machine's check lock:") && merged.text.contains("auth status` failed"), "{}", merged.text);
    let checks: Vec<_> = merged.report.as_ref().expect("a report").checks.iter().map(|check| (check.command.as_str(), check.result.as_str())).collect();
    assert_eq!(checks, vec![("test -f feature.txt", "passed")]);
}

/// DEV-1393: `.tasks` changes written after `main`'s tip is already pushed
/// must not be amended into the pushed commit (they wait in the working tree
/// for the next commit).
#[test]
fn pending_tasks_after_push_are_not_amended_into_pushed_commit() {
    let script_dir = tempfile::tempdir().expect("tempdir");
    let check = script_dir.path().join("push-then-edit-tasks.sh");
    let repo = Repo::new(&format!("  merge:\n    checks: ['sh \"{}\"']\n    push: true\n", check.display()));
    // Commit `.tasks` so the post-push edit is a tracked modification (like DEV-1387).
    git(repo.root(), &["add", ".tasks"]);
    git(repo.root(), &["commit", "-qm", "Track tasks"]);
    git(repo.root(), &["push", "-q"]);
    repo.commit_fix("feature.txt", "feature\n");

    // While the check runs, simulate another merge landing and pushing this
    // commit to origin/main, then writing a post-push ticket change to `.tasks`.
    fs::write(
        &check,
        format!(
            "#!/bin/sh\nset -e\nROOT=\"{root}\"\ngit -C \"$ROOT\" merge --ff-only --quiet \"{BRANCH}\"\ngit -C \"$ROOT\" push -q\nprintf '\\n# post-push ticket update\\n' >> \"$ROOT/.tasks/MRG/1.yml\"\n",
            root = repo.root().display()
        ),
    )
    .expect("write check");

    let (status, prompt) = repo.merge();

    assert_eq!(status, "completed");
    assert_eq!(prompt, None, "no agent started");
    let head = git(repo.root(), &["rev-parse", "HEAD"]);
    assert_eq!(head, repo.remote_head(), "local main did not amend the pushed commit or diverge from origin");
    let tasks_status = git(repo.root(), &["status", "--porcelain", "--", ".tasks"]);
    assert!(tasks_status.contains(".tasks/MRG/1.yml"), "post-push .tasks change waits in the working tree: {tasks_status}");
    let comments = repo.comments();
    let merged = comments.iter().find(|comment| comment.text.starts_with("Merged without an agent")).expect("the outcome comment");
    assert!(!merged.text.contains("Amended the pending"), "must not amend into pushed commit: {}", merged.text);
    assert!(merged.text.contains("already pushed"), "{}", merged.text);
}

/// A pre-commit hook in the main checkout that prints 40 lines and fails.
fn failing_commit_hook(repo: &Repo) {
    let hook = repo.root().join(".git/hooks/pre-commit");
    fs::create_dir_all(hook.parent().expect("hooks")).expect("hooks dir");
    fs::write(&hook, "#!/bin/sh\ni=1\nwhile [ $i -le 40 ]; do echo \"gate line $i.\"; i=$((i + 1)); done\necho 'browser test timed out' >&2\nexit 1\n")
        .expect("write hook");
    fs::set_permissions(&hook, fs::Permissions::from_mode(0o755)).expect("chmod");
}

/// DEV-1660: the amend of pending ticket files is housekeeping: a commit hook
/// that fails on it starts no merge agent, and the push and the finding check
/// still run.
#[test]
fn a_commit_hook_that_fails_the_amend_doesnt_stop_the_merge() {
    let marker = tempfile::tempdir().expect("tempdir");
    let ran = marker.path().join("ran");
    let repo = Repo::new(&format!("{}    push: true\n", finding_check_config(&ran, "[c:z] another finding")));
    set_findings(&repo, &["a:x"]);
    repo.commit_fix("feature.txt", "feature\n");
    let fix = git(repo.fix_worktree(), &["rev-parse", "HEAD"]);
    failing_commit_hook(&repo);

    let (status, prompt) = repo.merge();

    assert_eq!(prompt, None, "no agent started");
    assert_eq!(status, "completed");
    assert_eq!(git(repo.root(), &["rev-parse", "HEAD"]), fix, "the merged commit is unchanged");
    assert_eq!(repo.remote_head(), fix, "main is pushed");
    assert_eq!(fs::read_to_string(&ran).expect("the finding check ran"), "a:x\n");
    assert_eq!(git(repo.root(), &["diff", "--cached", "--name-only"]), "", "nothing stays staged");
    assert!(repo.fixtures.tasks_root.join("MRG/1.yml").exists(), "the ticket is still in the working tree");
    let comments = repo.comments();
    let merged = comments.iter().find(|comment| comment.text.starts_with("Merged without an agent")).expect("the outcome comment");
    assert!(merged.text.contains("amending the pending `.tasks` changes into") && merged.text.contains("browser test timed out"), "{}", merged.text);
    assert!(merged.text.contains("gate line 40.") && !merged.text.contains("gate line 5."), "only the output's end: {}", merged.text);
}

/// DEV-1660: tracked ticket files that a failed amend leaves pending don't
/// stop the push either (DEV-1659), and the comment names both.
#[test]
fn tracked_tickets_a_failed_amend_leaves_pending_dont_stop_the_push() {
    let repo = Repo::new(CHECKS);
    let ticket = ticket_changed_after_the_amend(&repo, ".tasks");
    let fix = git(repo.fix_worktree(), &["rev-parse", "HEAD"]);
    failing_commit_hook(&repo);

    let (status, prompt) = repo.merge();

    assert_eq!(prompt, None, "no agent started");
    assert_eq!(status, "completed");
    assert_eq!(git(repo.root(), &["rev-parse", "HEAD"]), fix, "the merged commit is unchanged");
    assert_eq!(repo.remote_head(), fix, "main is pushed");
    assert_eq!(git(repo.root(), &["diff", "--cached", "--name-only"]), "", "nothing stays staged");
    assert!(git(repo.root(), &["diff", "--name-only"]).contains(&ticket), "the ticket change is still pending");
    let comments = repo.comments();
    let merged = comments.iter().find(|comment| comment.text.starts_with("Merged without an agent")).expect("the outcome comment");
    assert!(merged.text.contains("Kept the merged commit as it was: amending the pending `.tasks` changes into"), "{}", merged.text);
    assert!(merged.text.contains("browser test timed out"), "{}", merged.text);
    assert!(merged.text.contains("Left pending `.tasks` changes in the working tree for the next commit") && merged.text.contains(&ticket), "{}", merged.text);
}

/// DEV-1660: a failed amend unstages what lotar staged for it, and leaves
/// what someone else had staged, in the tasks directory too.
#[test]
fn a_failed_amend_leaves_what_others_staged() {
    let repo = Repo::new("  merge:\n    checks: ['test -f feature.txt']\n");
    let tasks = repo.fixtures.tasks_root.clone();
    for ticket in ["2.yml", "3.yml"] {
        fs::write(tasks.join("MRG").join(ticket), "title: Before\n").expect("write ticket");
    }
    git(repo.root(), &["add", ".tasks"]);
    git(repo.root(), &["commit", "-qm", "Track tasks"]);
    git(repo.fix_worktree(), &["merge", "-q", "--ff-only", &repo.main]);
    repo.commit_fix("feature.txt", "feature\n");
    let fix = git(repo.fix_worktree(), &["rev-parse", "HEAD"]);
    failing_commit_hook(&repo);
    fs::write(repo.root().join("README.md"), "staged by someone\n").expect("write");
    fs::write(tasks.join("MRG/2.yml"), "title: Staged\n").expect("write ticket");
    git(repo.root(), &["add", "README.md", ".tasks/MRG/2.yml"]);
    fs::write(tasks.join("MRG/2.yml"), "title: Edited after\n").expect("write ticket");
    fs::write(tasks.join("MRG/3.yml"), "title: Pending\n").expect("write ticket");
    fs::write(tasks.join("MRG/4.yml"), "title: New\n").expect("write ticket");

    let (status, prompt) = repo.merge();

    assert_eq!(prompt, None, "no agent started");
    assert_eq!(status, "completed");
    assert_eq!(git(repo.root(), &["rev-parse", "HEAD"]), fix, "the merged commit is unchanged");
    assert_eq!(git(repo.root(), &["diff", "--cached", "--name-only"]), ".tasks/MRG/2.yml\nREADME.md", "only what someone else staged");
    assert_eq!(git(repo.root(), &["show", ":.tasks/MRG/2.yml"]), "title: Staged");
    assert_eq!(fs::read_to_string(tasks.join("MRG/2.yml")).expect("read"), "title: Edited after\n");
    assert_eq!(fs::read_to_string(tasks.join("MRG/3.yml")).expect("read"), "title: Pending\n");
    let untracked = git(repo.root(), &["ls-files", "--others", "--exclude-standard", "--", ".tasks/MRG"]);
    assert!(untracked.contains(".tasks/MRG/4.yml"), "{untracked}");
}

/// Commits need a signature from now on, by a signing program that refuses
/// while the returned file exists, with a text lotar doesn't know.
fn broken_signing(repo: &Repo) -> PathBuf {
    let broken = repo.outside.path().join("signing-broken");
    let signer = repo.outside.path().join("signer.sh");
    // As `ssh-keygen -Y sign ... <file>`: the signature goes to `<file>.sig`.
    let script = format!(
        "#!/bin/sh\nif [ -f '{}' ]; then echo 'the vault is locked' >&2; exit 1; fi\nfor file; do :; done\necho fake > \"$file.sig\"\n",
        broken.display()
    );
    fs::write(&signer, script).expect("write signer");
    fs::set_permissions(&signer, fs::Permissions::from_mode(0o755)).expect("chmod");
    fs::write(&broken, "").expect("break signing");
    let signer = signer.to_string_lossy().to_string();
    for (key, value) in [("commit.gpgsign", "true"), ("gpg.format", "ssh"), ("gpg.ssh.program", signer.as_str()), ("user.signingkey", signer.as_str())] {
        git(repo.root(), &["config", key, value]);
    }
    broken
}

/// The next try of a paused queue comes after a second.
fn quick_retries() -> crate::common::env_mutex::EnvVarGuard {
    crate::common::env_mutex::EnvVarGuard::set("LOTAR_AGENT_PAUSE_RETRY_SECONDS", "1")
}

/// The reasons of the queue's open pauses.
fn open_pauses(repo: &Repo) -> Vec<String> {
    let pauses = lotar::services::agent_queue_service::AgentQueueService::pauses(&repo.fixtures.tasks_root);
    pauses.iter().map(|pause| pause.reason.as_str().to_string()).collect()
}

/// The ticket's status and assignee.
fn ticket_state(repo: &Repo) -> (String, Option<String>) {
    let ticket = TaskService::get(&repo.fixtures.create_storage(), &repo.ticket, None).expect("ticket");
    (ticket.status.to_string(), ticket.assignee)
}

/// DEV-2226: a rebase that can't sign its commit starts no merge agent, which
/// couldn't sign either: the queue pauses, and the merge lands by itself once
/// signing works again.
#[test]
fn a_rebase_that_cant_sign_pauses_the_queue_and_lands_once_signing_works() {
    let _env = quick_retries();
    let repo = Repo::new(CHECKS);
    let rules = "automation:\n  rules:\n    - name: signing broke\n      when:\n        job:\n          pause: signing\n      on:\n        job_paused:\n          add:\n            tags: [signing-paused]\n";
    fs::write(repo.fixtures.tasks_root.join("automation.yml"), rules).expect("write rules");
    repo.commit_fix("feature.txt", "feature\n");
    repo.commit_main("other.txt", "other\n");
    git(repo.root(), &["push", "-q"]);
    let broken = broken_signing(&repo);
    let (branch, state) = (git(repo.root(), &["rev-parse", BRANCH]), ticket_state(&repo));

    let (progress, status, prompt) = repo.merge_job();

    assert_eq!((status.as_str(), prompt), ("paused", None), "{progress:?}");
    assert_eq!(open_pauses(&repo), ["signing"]);
    assert_eq!(git(repo.root(), &["rev-parse", BRANCH]), branch, "the branch is as it was");
    assert_eq!(ticket_state(&repo), state);
    let ticket = TaskService::get(&repo.fixtures.create_storage(), TICKET, None).expect("ticket");
    assert!(ticket.tags.iter().any(|tag| tag == "signing-paused"), "the job_paused rule ran: {:?}", ticket.tags);
    assert!(progress.iter().any(|line| line.contains("the vault is locked")), "the job log has the signer's words: {progress:?}");

    fs::remove_file(broken).expect("signing works again");
    run_again(&repo);

    assert!(repo.on_main("feature.txt") && repo.on_main("other.txt"), "{}", job_logs(&repo));
    assert_eq!(repo.remote_head(), git(repo.root(), &["rev-parse", "HEAD"]), "main is pushed");
    assert!(open_pauses(&repo).is_empty(), "the pause ended");
    assert!(!repo.outside.path().join("prompt").exists(), "no agent started");
    merged_comment(&repo);
}

/// DEV-2226: signing also fails on a branch that conflicts: the conflict
/// still needs the merge agent.
#[test]
fn a_conflict_hands_off_while_signing_is_broken() {
    let _env = quick_retries();
    let repo = Repo::new(CHECKS);
    repo.commit_fix("README.md", "the fix's readme\n");
    repo.commit_main("README.md", "main's readme\n");
    broken_signing(&repo);

    let (_, prompt) = repo.merge();

    assert!(prompt.expect("the merge agent ran").contains("conflicts in `README.md`"));
    assert!(open_pauses(&repo).is_empty());
}

/// DEV-2226: the amend after landing can't be signed: the queue pauses, the
/// landed work stays, and the retry takes only the steps left: with `push`
/// and without, and for a commit that doesn't name the ticket.
#[test]
fn an_amend_that_cant_be_signed_pauses_and_the_retry_takes_the_steps_left() {
    let _env = quick_retries();
    for (push, subject) in [(true, "MRG-1 Merge me"), (true, "Feature"), (false, "Feature")] {
        let repo = Repo::new(&format!("  merge:\n    checks: ['test -f feature.txt']\n    push: {push}\n"));
        repo.commit_fix("feature.txt", "feature\n");
        git(repo.fix_worktree(), &["commit", "-q", "--amend", "-m", subject]);
        let broken = broken_signing(&repo);
        let fix = git(repo.root(), &["rev-parse", BRANCH]);
        let pushed = repo.remote_head();

        let (progress, status, prompt) = repo.merge_job();

        assert_eq!((status.as_str(), prompt), ("paused", None), "{progress:?}");
        assert_eq!(open_pauses(&repo), ["signing"]);
        assert_eq!(git(repo.root(), &["rev-parse", "HEAD"]), fix, "the work stays landed");
        assert_eq!(git(repo.root(), &["diff", "--cached", "--name-only"]), "", "nothing stays staged");

        fs::remove_file(broken).expect("signing works again");
        run_again(&repo);

        let logs = job_logs(&repo);
        assert!(!repo.outside.path().join("prompt").exists(), "no agent started: {logs}");
        assert!(open_pauses(&repo).is_empty(), "the pause ended: {logs}");
        assert_eq!(git(repo.root(), &["log", "-1", "--format=%s"]), subject);
        assert!(git(repo.root(), &["show", "--format=", "--name-only", "HEAD"]).contains(".tasks/MRG/"), "the ticket changes are amended: {logs}");
        let head = git(repo.root(), &["rev-parse", "HEAD"]);
        assert_eq!(repo.remote_head(), if push { head } else { pushed }, "{logs}");
        assert_eq!(logs.matches("Running the check").count(), 1, "the checks ran once: {logs}");
        let merged = merged_comment(&repo);
        let commits = &merged.report.as_ref().expect("a report").commits;
        assert_eq!(commits.iter().map(|commit| commit.what.as_deref()).collect::<Vec<_>>(), [Some(subject)]);
        assert_eq!(git(repo.root(), &["for-each-ref", "refs/lotar/unfinished/"]), "", "the note is gone");
    }
}

/// DEV-2226: a full disk pauses the queue too.
#[test]
fn an_amend_on_a_full_disk_pauses_the_queue() {
    let _env = quick_retries();
    let repo = Repo::new(CHECKS);
    repo.commit_fix("feature.txt", "feature\n");
    failing_commit_hook(&repo);
    let hook = repo.root().join(".git/hooks/pre-commit");
    fs::write(&hook, "#!/bin/sh\necho 'write failed: No space left on device' >&2\nexit 1\n").expect("write hook");

    let (progress, status, prompt) = repo.merge_job();

    assert_eq!((status.as_str(), prompt), ("paused", None), "{progress:?}");
    assert_eq!(open_pauses(&repo), ["disk"]);
    assert!(repo.on_main("feature.txt"), "the work stays landed");
}

/// DEV-2226: the merge agent left the fast-forward to lotar, whose amend
/// can't be signed: the job pauses, and its retry needs no agent.
#[test]
fn an_amend_after_the_agents_merge_that_cant_be_signed_pauses_too() {
    let _env = quick_retries();
    let repo = Repo::new("  merge:\n    push: true\n");
    repo.commit_fix("feature.txt", "feature\n");
    let draft = repo.fix_worktree().join("draft.txt");
    fs::write(&draft, "draft\n").expect("write draft");
    let broken = broken_signing(&repo);

    let (progress, status, prompt) = repo.merge_job();

    assert!(prompt.is_some(), "the merge agent ran");
    assert_eq!(status, "paused", "{progress:?}");
    assert_eq!(open_pauses(&repo), ["signing"]);
    assert!(repo.on_main("feature.txt"), "lotar fast-forwarded");

    fs::remove_file(repo.outside.path().join("prompt")).expect("forget the prompt");
    fs::remove_file(broken).expect("signing works again");
    run_again(&repo);

    assert!(!repo.outside.path().join("prompt").exists(), "no second agent: {}", job_logs(&repo));
    assert_eq!(repo.remote_head(), git(repo.root(), &["rev-parse", "HEAD"]), "main is pushed");
}

/// Wait until `done`, 30 s at most.
fn wait_until(what: &str, done: impl Fn() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(30);
    while !done() {
        assert!(Instant::now() < deadline, "{what}");
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// Wait until a progress line of job `id` contains `text`, 30 s at most.
fn wait_for_progress(id: &str, text: &str) {
    let deadline = Instant::now() + Duration::from_secs(30);
    while !progress_of(id).iter().any(|line| line.contains(text)) {
        assert!(Instant::now() < deadline, "the job never said \"{text}\": {}", state_of(id));
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// A shell command that touches `started` in `dir`, then waits for the file
/// `release` there, 40 s at most.
fn held_command(dir: &Path) -> String {
    format!("touch {dir}/started; i=0; while [ ! -e {dir}/release ] && [ $i -lt 800 ]; do sleep 0.05; i=$((i+1)); done", dir = dir.display())
}

/// Replace the repository's merge agent with one that runs `command`.
fn set_agent(repo: &Repo, command: &str) {
    fs::write(repo.outside.path().join("merge-agent.sh"), format!("#!/bin/sh\n{command}\n")).expect("write agent");
}

/// A second ticket, `MRG-2`, in the repository; its merge job once started.
fn start_second_merge(repo: &Repo) -> String {
    AgentJobService::start_job_with_tasks_dir(
        AgentJobCreateRequest {
            ticket_id: "MRG-2".to_string(),
            prompt: "Merge the ticket".to_string(),
            agent: Some("merge".to_string()),
            ..Default::default()
        },
        &repo.fixtures.tasks_root,
    )
    .expect("start the second merge")
    .id
}

fn add_second_ticket(repo: &Repo) {
    let mut storage = repo.fixtures.create_storage();
    let task = TaskService::create(
        &mut storage,
        TaskCreate { title: "Merge me too".to_string(), project: Some("MRG".to_string()), reporter: Some("Agent Tests".to_string()), ..Default::default() },
    )
    .expect("create task");
    assert_eq!(task.id, "MRG-2");
}

fn status_of(job: &str) -> String {
    AgentJobService::get_job(job).map(|job| job.status).unwrap_or_default()
}

/// DEV-1671: a merge whose checks passed on CI lands while a merge of
/// another repository still runs its checks.
#[test]
fn a_merge_passed_on_ci_lands_while_another_repositorys_merge_checks() {
    let state = tempfile::tempdir().expect("tempdir");
    let gh = fake_gh(state.path(), &["success"]);
    fs::write(state.path().join("in_progress"), "").expect("write in_progress");
    let repo = Repo::new(&ci_config(&gh, "['false']", "[]"));
    repo.commit_fix("feature.txt", "feature\n");
    let held = tempfile::tempdir().expect("tempdir");
    let other = Repo::of_project("OTH", &format!("  merge:\n    checks: ['{}']\n", held_command(held.path())));
    other.commit_fix("feature.txt", "feature\n");

    let job = repo.start("merge");
    wait_until("the merge never waited for its CI run", || fs::read_to_string(state.path().join("gh.log")).unwrap_or_default().contains("run list"));
    let other_job = other.start("merge");
    wait_until("the other repository's checks never started", || held.path().join("started").exists());
    fs::remove_file(state.path().join("in_progress")).expect("the run ends");
    let (progress, status, _) = repo.wait(&job);

    assert_eq!(status_of(&other_job), "running", "the other merge still checks: {progress:?}");
    assert_eq!(status, "completed", "{progress:?}");
    assert!(repo.on_main("feature.txt"));
    assert!(!repo.comments().iter().any(|comment| comment.text.contains("after CI for the merge of")), "it waited for no merge");
    fs::write(held.path().join("release"), "").expect("release");
    assert_eq!(other.wait(&other_job).1, "completed");
}

/// DEV-1671: while a merge agent works in one repository, a merge of the
/// same repository stays queued and names the ticket it waits for, and a
/// merge of another repository starts and lands.
#[test]
fn a_merge_starts_while_another_repositorys_merge_agent_works() {
    // Checks on CI, so the queued merge waits for the slot, not for the check lock.
    let state = tempfile::tempdir().expect("tempdir");
    let gh = fake_gh(state.path(), &["failure", "failure"]);
    let repo = Repo::new(&ci_config(&gh, "['false']", "[]"));
    let held = tempfile::tempdir().expect("tempdir");
    set_agent(&repo, &held_command(held.path()));
    repo.commit_fix("feature.txt", "feature\n");
    add_second_ticket(&repo);
    let other = Repo::of_project("OTH", CHECKS);
    other.commit_fix("feature.txt", "feature\n");

    let job = repo.start("merge");
    wait_until("the merge agent never started", || held.path().join("started").exists());
    let second = start_second_merge(&repo);
    let other_job = other.start("merge");
    let (progress, status, _) = other.wait(&other_job);

    assert_eq!(status_of(&job), "running", "the merge agent still works: {progress:?}");
    assert_eq!(status, "completed", "{progress:?}");
    assert!(other.on_main("feature.txt"));
    assert_eq!(status_of(&second), "queued", "merges of one repository run one at a time");
    assert_eq!(AgentJobService::waiting_reason(&second).as_deref(), Some("it waits for the merge of MRG-1 to end"));
    fs::write(held.path().join("release"), "").expect("release");
    repo.wait(&job);
    repo.wait(&second);
}

/// DEV-1671: a merge that passed on CI waits for its repository's other
/// merge to land or hand off, and its comment names that ticket.
#[test]
fn a_merge_passed_on_ci_names_the_merge_of_its_repository_it_waited_for() {
    let state = tempfile::tempdir().expect("tempdir");
    let gh = fake_gh(state.path(), &["success"]);
    fs::write(state.path().join("in_progress"), "").expect("write in_progress");
    let repo = Repo::new(&ci_config(&gh, "['false']", "[]"));
    let held = tempfile::tempdir().expect("tempdir");
    set_agent(&repo, &held_command(held.path()));
    repo.commit_fix("feature.txt", "feature\n");
    // The second ticket's branch conflicts with main, so its merge agent runs.
    add_second_ticket(&repo);
    let second_fix = repo.outside.path().join("second");
    git(repo.root(), &["worktree", "add", "-q", "-b", "agent/MRG-2", &second_fix.to_string_lossy()]);
    fs::write(second_fix.join("README.md"), "the second fix\n").expect("write");
    git(&second_fix, &["commit", "-qam", "MRG-2 Merge me too"]);
    repo.commit_main("README.md", "main moved on\n");

    let job = repo.start("merge");
    wait_until("the merge never waited for its CI run", || fs::read_to_string(state.path().join("gh.log")).unwrap_or_default().contains("run list"));
    let second = start_second_merge(&repo);
    wait_until("the second merge's agent never started", || held.path().join("started").exists());
    fs::remove_file(state.path().join("in_progress")).expect("the run ends");
    let waits = "CI is done: waiting for the merge of MRG-2 to land or hand off";
    wait_until("the merge didn't wait for its repository's other merge", || {
        AgentJobService::events_for(&job).iter().any(|event| event.message.as_deref() == Some(waits))
    });
    assert!(!repo.on_main("feature.txt"), "it doesn't land while the other merge's agent works");
    fs::write(held.path().join("release"), "").expect("release");
    repo.wait(&second);
    let (progress, status, _) = repo.wait(&job);

    assert_eq!(status, "completed", "{progress:?}");
    assert!(repo.on_main("feature.txt"));
    let comments = repo.comments();
    assert!(comments.iter().any(|comment| comment.text.contains("after CI for the merge of MRG-2 to land or hand off")), "{comments:?}");
}

/// Another git process's `index.lock` in the main checkout.
fn hold_index_lock(repo: &Repo) -> PathBuf {
    let lock = repo.root().join(".git").join("index.lock");
    fs::write(&lock, "").expect("write index.lock");
    lock
}

/// [`hold_index_lock`] right after the fast-forward, from a `post-merge` hook.
fn hold_index_lock_after_landing(repo: &Repo) {
    let hook = repo.root().join(".git").join("hooks").join("post-merge");
    fs::create_dir_all(hook.parent().expect("hooks")).expect("hooks dir");
    fs::write(&hook, "#!/bin/sh\n: > \"$(git rev-parse --absolute-git-dir)/index.lock\"\n").expect("write hook");
    fs::set_permissions(&hook, fs::Permissions::from_mode(0o755)).expect("chmod");
}

/// Start the merge job and wait until it waits for the `index.lock`, or ends.
fn start_until_locked(repo: &Repo) -> String {
    let id = repo.start("merge");
    let deadline = Instant::now() + Duration::from_secs(60);
    let waiting = |event: &lotar::api_types::AgentJobEvent| event.message.as_deref().is_some_and(|text| text.starts_with("Waiting up to"));
    let ended = || AgentJobService::get_job(&id).is_some_and(|job| matches!(job.status.as_str(), "completed" | "failed" | "cancelled"));
    while !AgentJobService::events_for(&id).iter().any(waiting) && !ended() {
        assert!(Instant::now() < deadline, "the merge neither waited nor ended");
        std::thread::sleep(Duration::from_millis(20));
    }
    id
}

/// DEV-1754: a fast-forward refused by an `index.lock` waits for it.
#[test]
fn an_index_lock_released_soon_lands_without_an_agent() {
    let repo = Repo::new(CHECKS);
    repo.commit_fix("feature.txt", "feature\n");
    let lock = hold_index_lock(&repo);

    let id = start_until_locked(&repo);
    fs::remove_file(&lock).expect("release the lock");
    let (_, status, prompt) = repo.wait(&id);

    assert_eq!((status.as_str(), prompt), ("completed", None), "no agent started");
    assert!(repo.on_main("feature.txt"));
    assert_eq!(repo.remote_head(), git(repo.root(), &["rev-parse", "HEAD"]), "main is pushed");
}

/// DEV-1754: main moved while the lock was held: the branch lands after a
/// clean rebase, on the CI run it passed before.
#[test]
fn main_moved_under_the_index_lock_lands_without_a_new_ci_run() {
    let state = tempfile::tempdir().expect("tempdir");
    let gh = fake_gh(state.path(), &["success"]);
    let repo = Repo::new(&ci_config(&gh, "['false']", "[]"));
    repo.commit_fix("feature.txt", "feature\n");
    let lock = hold_index_lock(&repo);

    let id = start_until_locked(&repo);
    // The lock holder's commit, without the index the lock guards.
    let other = git(repo.root(), &["commit-tree", "HEAD^{tree}", "-p", "HEAD", "-m", "other work"]);
    git(repo.root(), &["update-ref", "HEAD", &other]);
    fs::remove_file(&lock).expect("release the lock");
    let (_, status, prompt) = repo.wait(&id);

    assert_eq!((status.as_str(), prompt), ("completed", None), "no agent started");
    assert!(repo.on_main("feature.txt"));
    git(repo.root(), &["merge-base", "--is-ancestor", &other, "HEAD"]);
    let comments = repo.comments();
    let merged = comments.iter().find(|comment| comment.text.starts_with("Merged without an agent")).expect("the outcome comment");
    assert!(merged.text.contains("landed without a new run"), "{}", merged.text);
    let log = fs::read_to_string(state.path().join("gh.log")).expect("log");
    assert_eq!(log.matches("run list").count(), 1, "one CI run: {log}");
}

/// DEV-1754: the amend of the pending ticket files waits too.
#[test]
fn the_amend_waits_for_an_index_lock() {
    let repo = Repo::new(CHECKS);
    repo.commit_fix("feature.txt", "feature\n");
    hold_index_lock_after_landing(&repo);

    let id = start_until_locked(&repo);
    fs::remove_file(repo.root().join(".git").join("index.lock")).expect("release the lock");
    let (_, status, prompt) = repo.wait(&id);

    assert_eq!((status.as_str(), prompt), ("completed", None), "no agent started");
    let comments = repo.comments();
    let merged = comments.iter().find(|comment| comment.text.starts_with("Merged without an agent")).expect("the outcome comment");
    assert!(merged.text.contains("Amended the pending `.tasks` changes"), "{}", merged.text);
}

/// DEV-1754: a commit that lands while the amend waits is never rewritten.
#[test]
fn the_amend_leaves_a_commit_that_landed_under_the_index_lock_alone() {
    let repo = Repo::new(CHECKS);
    repo.commit_fix("feature.txt", "feature\n");
    hold_index_lock_after_landing(&repo);

    let id = start_until_locked(&repo);
    let other = git(repo.root(), &["commit-tree", "HEAD^{tree}", "-p", "HEAD", "-m", "other work"]);
    git(repo.root(), &["update-ref", "HEAD", &other]);
    fs::remove_file(repo.root().join(".git").join("index.lock")).expect("release the lock");
    let (_, _, prompt) = repo.wait(&id);

    assert!(prompt.expect("the merge agent ran").contains("another commit landed meanwhile"));
    assert_eq!(git(repo.root(), &["rev-parse", "HEAD"]), other, "the other commit is still main's tip");
}

/// DEV-1754: so does the fast-forward a merge agent left to lotar.
#[test]
fn a_fast_forward_left_to_lotar_waits_for_an_index_lock() {
    let repo = Repo::new(CHECKS.replace("['test -f feature.txt']", "[]").as_str());
    repo.commit_fix("feature.txt", "feature\n");
    fs::write(repo.fix_worktree().join("draft.txt"), "draft\n").expect("write draft");
    let lock = hold_index_lock(&repo);

    let id = start_until_locked(&repo);
    fs::remove_file(&lock).expect("release the lock");
    let (_, status, prompt) = repo.wait(&id);

    assert_eq!(status, "completed");
    assert!(prompt.expect("the merge agent ran").contains("uncommitted changes, which lotar leaves alone"));
    assert!(repo.on_main("feature.txt"), "lotar fast-forwarded");
}

/// DEV-1754: cancelling the job ends the wait, and the lock stays.
#[test]
fn cancelling_the_merge_ends_its_wait_for_the_index_lock() {
    let repo = Repo::new(CHECKS);
    repo.commit_fix("feature.txt", "feature\n");
    let lock = hold_index_lock(&repo);

    let id = start_until_locked(&repo);
    let cancelled = Instant::now();
    AgentJobService::cancel_job(&id).expect("cancel");
    let (_, status, prompt) = repo.wait(&id);

    assert_eq!((status.as_str(), prompt), ("cancelled", None));
    assert!(cancelled.elapsed() < Duration::from_secs(30), "not at the wait's limit");
    assert!(lock.exists() && !repo.on_main("feature.txt"));
}

/// DEV-1845: end the ticket's merge after its fast-forward, before the amend
/// and the push, as an exit of lotar does.
fn end_merge_after_landing(repo: &Repo) {
    hold_index_lock_after_landing(repo);
    let id = start_until_locked(repo);
    AgentJobService::cancel_job(&id).expect("cancel");
    let (_, status, _) = repo.wait(&id);
    assert_eq!(status, "cancelled");
    fs::remove_file(repo.root().join(".git").join("index.lock")).expect("release the lock");
    fs::remove_file(repo.root().join(".git").join("hooks").join("post-merge")).expect("remove the hook");
    assert_ne!(repo.remote_head(), git(repo.root(), &["rev-parse", "HEAD"]), "landed, not pushed");
}

/// DEV-1845: the rerun of a merge that ended between landing and push takes
/// the steps that were left, instead of answering "Nothing to merge".
#[test]
fn a_rerun_after_a_merge_that_ended_before_the_push_takes_the_steps_left() {
    let marker = tempfile::tempdir().expect("tempdir");
    let (installed, found) = (marker.path().join("installed"), marker.path().join("found"));
    let repo = Repo::new(&format!("{}    finding_check: 'echo \"$LOTAR_FINDING\" >> \"{}\"; echo clean'\n", install_config(&installed, 0), found.display()));
    set_findings(&repo, &["a:x"]);
    repo.commit_fix("package-lock.json", "{}\n");
    end_merge_after_landing(&repo);
    fs::remove_file(&installed).expect("the first merge ran the install");

    let (progress, status, prompt) = repo.merge_job();

    assert_eq!((status.as_str(), prompt), ("completed", None), "{progress:?}");
    assert_eq!(repo.remote_head(), git(repo.root(), &["rev-parse", "HEAD"]), "main is pushed");
    assert!(installed.exists(), "the install ran in the main checkout");
    assert_eq!(fs::read_to_string(&found).expect("the finding check ran"), "a:x\n");
    let comments = repo.comments();
    assert!(!comments.iter().any(|comment| comment.text.starts_with("Nothing to merge")), "{comments:?}");
    let merged = comments.iter().find(|comment| comment.text.starts_with("Merged without an agent")).expect("the outcome comment");
    assert!(merged.text.contains("Amended the pending `.tasks` changes") && merged.text.contains("Pushed 1 commit"), "{}", merged.text);
    let commits = &merged.report.as_ref().expect("a report").commits;
    assert_eq!(commits.iter().map(|commit| commit.what.as_deref()).collect::<Vec<_>>(), vec![Some("MRG-1 Merge me")]);
}

/// DEV-1845: someone else's commit landed on top meanwhile: the rerun
/// neither pushes nor amends it, and hands off.
#[test]
fn a_rerun_leaves_a_commit_of_others_on_top_of_the_landed_one_alone() {
    let repo = Repo::new(CHECKS);
    repo.commit_fix("feature.txt", "feature\n");
    end_merge_after_landing(&repo);
    repo.commit_main("other.txt", "someone else's unfinished work\n");
    let (tip, pushed) = (git(repo.root(), &["rev-parse", "HEAD"]), repo.remote_head());

    let (_, prompt) = repo.merge();

    let prompt = prompt.expect("the merge agent ran");
    assert!(prompt.contains("unpushed commits that aren't this merge's") && prompt.contains("other work on other.txt"), "{prompt}");
    assert!(prompt.contains("don't stop at \"nothing to merge\""), "{prompt}");
    assert_eq!(git(repo.root(), &["rev-parse", "HEAD"]), tip, "the other commit is still main's tip");
    assert_eq!(repo.remote_head(), pushed, "nothing was pushed");
}

/// Fails like a program without a network until `up` exists.
const NEEDS_NETWORK: &str = "test -e up || { echo \"fatal: Could not resolve host: files.example\"; exit 1; }";

/// Checks `first`, `net` and `last`, run in `state`, where each notes its
/// runs in `ran`; `net` also runs the shell command `net`.
fn outage_config(state: &Path, net: &str) -> String {
    let check = |name: &str, then: &str| format!("'cd {}; echo {name} >> ran; {then}'", state.display());
    format!("  merge:\n    checks: [{}, {}, {}]\n", check("first", "true"), check("net", net), check("last", "true"))
}

/// The checks that ran in `state`, in order.
fn checks_run(state: &Path) -> String {
    fs::read_to_string(state.join("ran")).unwrap_or_default().split_whitespace().collect::<Vec<_>>().join(" ")
}

/// No server answers at `origin` any more.
fn cut_network(repo: &Repo) {
    git(repo.root(), &["remote", "set-url", "origin", "git://127.0.0.1:1/gone"]);
}

fn restore_network(repo: &Repo) {
    git(repo.root(), &["remote", "set-url", "origin", &repo.remote().to_string_lossy()]);
}

/// Start the merge of a repository whose network is down, up to its wait.
fn start_until_offline(repo: &Repo) -> String {
    cut_network(repo);
    let id = repo.start("merge");
    wait_for_progress(&id, "Waiting up to");
    id
}

/// DEV-2286: a check that fails because the network is down waits for it,
/// without the check lock and the merge slot, and then goes on from there.
#[test]
fn a_check_that_fails_without_a_network_waits_for_it_and_goes_on() {
    let lock = crate::common::check_lock::test_lock();
    // DEV-2569: another program on a port further on doesn't hold up the merge.
    let _other = std::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, lock.port + 2));
    let state = tempfile::tempdir().expect("tempdir");
    let repo = Repo::new(&outage_config(state.path(), NEEDS_NETWORK));
    repo.commit_fix("feature.txt", "feature\n");
    let ticket = || {
        let ticket = TaskService::get(&repo.fixtures.create_storage(), TICKET, None).expect("ticket");
        (ticket.status.to_string(), ticket.assignee, ticket.tags)
    };
    let before = ticket();

    let id = start_until_offline(&repo);

    assert!(!holds_merge_slot(), "the merge slot is free");
    drop(std::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, lock.port)).expect("the check lock is free"));
    assert_eq!(ticket(), before);
    let log = progress_of(&id).join("\n");
    assert!(log.contains("Could not resolve host: files.example") && log.contains("`origin` can't be reached"), "{log}");
    fs::write(state.path().join("up"), "").expect("write up");
    restore_network(&repo);
    let (progress, status, prompt) = repo.wait(&id);

    assert_eq!((status.as_str(), prompt), ("completed", None), "{progress:?}");
    assert!(repo.on_main("feature.txt"));
    assert_eq!(checks_run(state.path()), "first net net net last");
    let merged = merged_comment(&repo);
    assert!(merged.text.contains("for the network"), "{}", merged.text);
    let results: Vec<_> = merged.report.as_ref().expect("a report").checks.iter().map(|check| check.result.as_str()).collect();
    assert_eq!(results, ["passed", "failed", "failed", "passed", "passed"]);
}

/// DEV-2286: the network is back by the time lotar looks: one more run decides.
#[test]
fn a_check_that_failed_without_a_network_that_is_back_runs_once_more() {
    let state = tempfile::tempdir().expect("tempdir");
    let repo = Repo::new(&outage_config(state.path(), &format!("test $(grep -c net ran) = 3 && touch up; {NEEDS_NETWORK}")));
    repo.commit_fix("feature.txt", "feature\n");

    let (progress, status, prompt) = repo.merge_job();

    assert_eq!((status.as_str(), prompt), ("completed", None), "{progress:?}");
    assert_eq!(checks_run(state.path()), "first net net net last");
}

/// DEV-2286: the output names a network error, but the network works and the
/// check still fails: a hand-off.
#[test]
fn a_check_that_only_mentions_the_network_hands_off_after_one_more_run() {
    let state = tempfile::tempdir().expect("tempdir");
    let repo = Repo::new(&outage_config(state.path(), NEEDS_NETWORK));
    repo.commit_fix("feature.txt", "feature\n");

    let (_, _, prompt) = repo.merge_job();

    let prompt = prompt.expect("the merge agent ran");
    assert!(prompt.contains("failed, and again when rerun on its own") && prompt.contains("`origin` can be reached"), "{prompt}");
    assert_eq!(checks_run(state.path()), "first net net net");
}

/// DEV-2286: without a remote to ask, and with a full disk in the output, a
/// failed check hands off after its rerun.
#[test]
fn a_failed_check_without_a_remote_or_on_a_full_disk_doesnt_wait_for_the_network() {
    for (project, disk) in [("NRM", ""), ("DSK", "echo No space left on device; ")] {
        let state = tempfile::tempdir().expect("tempdir");
        let repo = Repo::of_project(project, &outage_config(state.path(), &format!("{disk}{NEEDS_NETWORK}")));
        repo.commit_fix("feature.txt", "feature\n");
        if disk.is_empty() {
            git(repo.root(), &["remote", "remove", "origin"]);
        } else {
            cut_network(&repo);
        }

        let (progress, _, prompt) = repo.merge_job();

        assert!(prompt.is_some_and(|prompt| prompt.contains("again when rerun on its own")), "{progress:?}");
        assert_eq!(checks_run(state.path()), "first net net", "{project}");
    }
}

/// DEV-2286: the wait ends at its limit, and the comment says so.
#[test]
fn a_network_that_stays_down_hands_off_after_the_limit() {
    let _limit = crate::common::env_mutex::EnvVarGuard::set("LOTAR_MERGE_NETWORK_WAIT", "1s");
    let state = tempfile::tempdir().expect("tempdir");
    let repo = Repo::new(&outage_config(state.path(), NEEDS_NETWORK));
    repo.commit_fix("feature.txt", "feature\n");
    cut_network(&repo);

    let (_, _, prompt) = repo.merge_job();

    let prompt = prompt.expect("the merge agent ran");
    assert!(prompt.contains("`origin` still couldn't be reached after a wait of") && prompt.contains("LOTAR_MERGE_NETWORK_WAIT"), "{prompt}");
    assert!(prompt.contains("Could not resolve host: files.example"), "{prompt}");
    assert_eq!(checks_run(state.path()), "first net net");
    assert!(repo.comments().iter().any(|comment| comment.text.contains("after a wait of")));
}

#[test]
fn cancelling_the_merge_ends_its_wait_for_the_network() {
    let state = tempfile::tempdir().expect("tempdir");
    let repo = Repo::new(&outage_config(state.path(), NEEDS_NETWORK));
    repo.commit_fix("feature.txt", "feature\n");
    let id = start_until_offline(&repo);

    AgentJobService::cancel_job(&id).expect("cancel");
    let (_, status, prompt) = repo.wait(&id);

    assert_eq!((status.as_str(), prompt), ("cancelled", None));
    assert!(!repo.on_main("feature.txt"));
}

/// DEV-2286: main moved during the wait, so what passed before it no longer
/// counts: the merge rebases and runs every check.
#[test]
fn main_moved_during_the_wait_for_the_network_starts_a_new_round() {
    let state = tempfile::tempdir().expect("tempdir");
    let repo = Repo::new(&outage_config(state.path(), NEEDS_NETWORK));
    repo.commit_fix("feature.txt", "feature\n");
    let id = start_until_offline(&repo);

    repo.commit_main("other.txt", "other\n");
    fs::write(state.path().join("up"), "").expect("write up");
    restore_network(&repo);
    let (progress, status, prompt) = repo.wait(&id);

    assert_eq!((status.as_str(), prompt), ("completed", None), "{progress:?}");
    assert!(repo.on_main("feature.txt") && repo.on_main("other.txt"));
    assert_eq!(checks_run(state.path()), "first net net first net last");
}

/// DEV-2286: a commit that came onto the branch during the wait wasn't checked.
#[test]
fn a_branch_that_moved_during_the_wait_for_the_network_hands_off() {
    let state = tempfile::tempdir().expect("tempdir");
    let repo = Repo::new(&outage_config(state.path(), NEEDS_NETWORK));
    repo.commit_fix("feature.txt", "feature\n");
    let id = start_until_offline(&repo);

    repo.commit_fix("more.txt", "more\n");
    fs::write(state.path().join("up"), "").expect("write up");
    restore_network(&repo);
    let (_, _, prompt) = repo.wait(&id);

    assert!(prompt.expect("the merge agent ran").contains("moved during the wait for the network"));
    assert!(!repo.on_main("feature.txt"));
}

/// Fails like a test that timed out until `up` exists.
const NEEDS_CALM: &str = "test -e up || { echo \"test ran into its limit\"; exit 1; }";

/// This machine's load as the merge reads it; back to none when dropped.
fn load_of(average: u32) -> crate::common::env_mutex::EnvVarGuard {
    crate::common::env_mutex::EnvVarGuard::set("LOTAR_MEMORY_READING", &format!("load={average}/14"))
}

/// Start the merge of `repo` on an overloaded machine, up to its wait.
fn start_until_overloaded(repo: &Repo) -> String {
    repo.commit_fix("feature.txt", "feature\n");
    let id = repo.start("merge");
    wait_for_progress(&id, "Waiting up to");
    id
}

/// DEV-2312: a check that fails twice on an overloaded machine waits for the
/// load to fall, without the check lock and the merge slot, and runs again.
#[test]
fn a_check_that_fails_on_an_overloaded_machine_waits_for_the_load_to_fall() {
    let lock = crate::common::check_lock::test_lock();
    // DEV-2569: another program on a port further on doesn't hold up the merge.
    let _other = std::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, lock.port + 2));
    let high = load_of(44);
    let state = tempfile::tempdir().expect("tempdir");
    let repo = Repo::new(&outage_config(state.path(), NEEDS_CALM));

    let id = start_until_overloaded(&repo);

    assert!(!holds_merge_slot(), "the merge slot is free");
    drop(std::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, lock.port)).expect("the check lock is free"));
    let log = progress_of(&id).join("\n");
    assert!(log.contains("its first run failed (1-minute load up to 44 on 14 cores)"), "{log}");
    assert!(log.contains("failed again (1-minute load up to 44 on 14 cores)") && log.contains("for the load to fall to 28"), "{log}");
    fs::write(state.path().join("up"), "").expect("write up");
    drop(high);
    let _low = load_of(20);
    let (progress, status, prompt) = repo.wait(&id);

    assert_eq!((status.as_str(), prompt), ("completed", None), "{progress:?}");
    assert!(repo.on_main("feature.txt"));
    assert_eq!(checks_run(state.path()), "first net net net last");
    let merged = merged_comment(&repo);
    assert!(merged.text.contains("highest 1-minute load on 14 cores: 44 in run 1, 44 in run 2"), "{}", merged.text);
    let results: Vec<_> = merged.report.as_ref().expect("a report").checks.iter().map(|check| check.result.as_str()).collect();
    assert_eq!(results, ["passed", "failed", "failed", "passed", "passed"]);
}

/// DEV-2312: the check fails once the load has fallen too: a hand-off.
#[test]
fn a_check_that_fails_again_after_the_load_fell_hands_off() {
    let high = load_of(44);
    let state = tempfile::tempdir().expect("tempdir");
    let repo = Repo::new(&outage_config(state.path(), NEEDS_CALM));
    let id = start_until_overloaded(&repo);

    drop(high);
    let _low = load_of(20);
    let (_, _, prompt) = repo.wait(&id);

    let prompt = prompt.expect("the merge agent ran");
    assert!(prompt.contains("again when rerun on its own, and again after a wait for the load to fall"), "{prompt}");
    assert!(prompt.contains("44 in run 1, 44 in run 2, 20 in run 3") && prompt.contains("test ran into its limit"), "{prompt}");
    assert_eq!(checks_run(state.path()), "first net net net");
}

/// DEV-2312: at a normal load, with a load that can't be read and with the
/// wait turned off, a failed check hands off after its rerun.
#[test]
fn a_failed_check_without_an_overload_hands_off_without_a_wait() {
    use crate::common::env_mutex::EnvVarGuard;
    for (project, reading, wait, loads) in
        [("LDA", "load=28/14", "1h", "28 in run 1, 28 in run 2"), ("LDB", "normal", "1h", ""), ("LDC", "load=44/14", "0", "44 in run 1, 44 in run 2")]
    {
        let _env = (EnvVarGuard::set("LOTAR_MEMORY_READING", reading), EnvVarGuard::set("LOTAR_MERGE_LOAD_WAIT", wait));
        let state = tempfile::tempdir().expect("tempdir");
        let repo = Repo::of_project(project, &outage_config(state.path(), NEEDS_CALM));
        repo.commit_fix("feature.txt", "feature\n");

        let (progress, _, prompt) = repo.merge_job();

        let prompt = prompt.expect("the merge agent ran");
        assert!(prompt.contains("again when rerun on its own") && prompt.contains(loads), "{project}: {prompt}");
        assert_eq!(prompt.contains("1-minute load"), !loads.is_empty(), "{project}: {prompt}");
        assert!(!progress.iter().any(|line| line.contains("Waiting up to")), "{project}: {progress:?}");
        assert_eq!(checks_run(state.path()), "first net net", "{project}");
    }
}

/// DEV-2312: the wait ends at its limit, and the comment says so.
#[test]
fn a_load_that_stays_high_hands_off_after_the_limit() {
    let _limit = crate::common::env_mutex::EnvVarGuard::set("LOTAR_MERGE_LOAD_WAIT", "1s");
    let _high = load_of(44);
    let state = tempfile::tempdir().expect("tempdir");
    let repo = Repo::new(&outage_config(state.path(), NEEDS_CALM));
    repo.commit_fix("feature.txt", "feature\n");

    let (_, _, prompt) = repo.merge_job();

    let prompt = prompt.expect("the merge agent ran");
    assert!(prompt.contains("the load was still 44 after a wait of") && prompt.contains("LOTAR_MERGE_LOAD_WAIT"), "{prompt}");
    assert!(prompt.contains("44 in run 1, 44 in run 2") && prompt.contains("test ran into its limit"), "{prompt}");
    assert_eq!(checks_run(state.path()), "first net net");
    assert!(repo.comments().iter().any(|comment| comment.text.contains("after a wait of")));
}

#[test]
fn cancelling_the_merge_ends_its_wait_for_the_load() {
    let _high = load_of(44);
    let state = tempfile::tempdir().expect("tempdir");
    let repo = Repo::new(&outage_config(state.path(), NEEDS_CALM));
    let id = start_until_overloaded(&repo);

    AgentJobService::cancel_job(&id).expect("cancel");
    let (_, status, prompt) = repo.wait(&id);

    assert_eq!((status.as_str(), prompt), ("cancelled", None));
    assert!(!repo.on_main("feature.txt"));
}

/// DEV-2312: main moved during the wait: the merge rebases and runs every check.
#[test]
fn main_moved_during_the_wait_for_the_load_starts_a_new_round() {
    let high = load_of(44);
    let state = tempfile::tempdir().expect("tempdir");
    let repo = Repo::new(&outage_config(state.path(), NEEDS_CALM));
    let id = start_until_overloaded(&repo);

    repo.commit_main("other.txt", "other\n");
    fs::write(state.path().join("up"), "").expect("write up");
    drop(high);
    let _low = load_of(20);
    let (progress, status, prompt) = repo.wait(&id);

    assert_eq!((status.as_str(), prompt), ("completed", None), "{progress:?}");
    assert!(repo.on_main("feature.txt") && repo.on_main("other.txt"));
    assert_eq!(checks_run(state.path()), "first net net first net last");
}

/// DEV-2312: a commit that came onto the branch during the wait wasn't checked.
#[test]
fn a_branch_that_moved_during_the_wait_for_the_load_hands_off() {
    let high = load_of(44);
    let state = tempfile::tempdir().expect("tempdir");
    let repo = Repo::new(&outage_config(state.path(), NEEDS_CALM));
    let id = start_until_overloaded(&repo);

    repo.commit_fix("more.txt", "more\n");
    fs::write(state.path().join("up"), "").expect("write up");
    drop(high);
    let _low = load_of(20);
    let (_, _, prompt) = repo.wait(&id);

    assert!(prompt.expect("the merge agent ran").contains("moved during the wait for the load to fall"));
    assert!(!repo.on_main("feature.txt"));
}

/// DEV-2517: a repository whose `merge` and `fix` profiles run its checks
/// and hooks in a sandbox that refuses them the file `secret`.
fn sandboxed(merge_config: &str) -> Repo {
    let repo = Repo::new(merge_config);
    let at = repo.outside.path().display().to_string();
    fs::write(repo.outside.path().join("secret"), "token\n").expect("write secret");
    let sandbox = repo.outside.path().join("box");
    fs::write(&sandbox, format!("#!/bin/sh\necho in >> '{at}/boxed'\nchmod 000 '{at}/secret'\n\"$@\"\ncode=$?\nchmod 600 '{at}/secret'\nexit $code\n"))
        .expect("write sandbox");
    fs::set_permissions(&sandbox, fs::Permissions::from_mode(0o755)).expect("chmod");
    let path = repo.fixtures.tasks_root.join("config.yml");
    let config = fs::read_to_string(&path).expect("config");
    let with = config.replace("    runner: command\n", &format!("    runner: command\n    check_sandbox: {{ command: '{}' }}\n", sandbox.display()));
    assert_ne!(config, with);
    fs::write(&path, with).expect("write config");
    repo
}

/// The repository's `hook`, for its worktrees too.
fn repo_hook(repo: &Repo, hook: &str, script: &str) {
    let path = repo.root().join(".git/hooks").join(hook);
    fs::create_dir_all(path.parent().expect("hooks")).expect("hooks folder");
    fs::write(&path, format!("#!/bin/sh\n{script}\n")).expect("write hook");
    fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).expect("chmod");
}

fn read_secret(repo: &Repo) -> String {
    format!("cat \"{}/secret\"", repo.outside.path().display())
}

fn all_comments(repo: &Repo) -> String {
    repo.comments().into_iter().map(|comment| comment.text).collect::<Vec<_>>().join("\n")
}

#[test]
fn a_check_that_reads_outside_the_worktree_is_refused_in_the_sandbox() {
    let repo = sandboxed("  merge:\n    checks: ['sh check.sh']\n");
    repo.commit_fix("check.sh", &read_secret(&repo));

    let (_, prompt) = repo.merge();

    let prompt = prompt.expect("the merge agent got it");
    assert!(prompt.contains("Permission denied"), "{prompt}");
    assert!(prompt.contains("/box /bin/sh -c 'sh check.sh'"), "the agent is told to run it there too: {prompt}");
    assert!(all_comments(&repo).contains("look at them: `check.sh`"), "{}", all_comments(&repo));
    assert!(!repo.on_main("check.sh"));
}

#[test]
fn a_pre_push_that_reads_outside_the_worktree_is_refused_in_the_sandbox() {
    let repo = sandboxed(CHECKS);
    repo.commit_fix("feature.txt", "feature\n");
    repo_hook(&repo, "pre-push", &read_secret(&repo));
    let pushed = repo.remote_head();

    repo.merge();

    assert!(all_comments(&repo).contains("Permission denied"), "{}", all_comments(&repo));
    assert_eq!(repo.remote_head(), pushed, "nothing was pushed");
}

#[test]
fn a_pre_commit_that_reads_outside_the_worktree_is_refused_in_the_sandbox() {
    let repo = sandboxed(CHECKS);
    repo_hook(&repo, "pre-commit", &read_secret(&repo));
    let before = git(repo.fix_worktree(), &["rev-parse", "HEAD"]);
    fs::write(repo.outside.path().join("merge-agent.sh"), "#!/bin/sh\necho left > feature.txt\n").expect("write agent");

    let (progress, status, _) = repo.job_of("fix");

    assert_eq!(git(repo.fix_worktree(), &["rev-parse", "HEAD"]), before, "nothing was committed; {status}: {progress:?}");
    assert!(repo.fix_worktree().join("feature.txt").exists(), "the work is still there");
    assert_eq!(status, "failed", "{progress:?}");
}

#[test]
fn a_branch_lands_through_the_sandbox_with_every_check_and_hook_run() {
    let repo = sandboxed(CHECKS);
    repo.commit_fix("feature.txt", "feature\n");
    let ran = repo.outside.path().join("pushed");
    repo_hook(&repo, "pre-push", &format!("echo ran > '{}'", ran.display()));

    let (status, prompt) = repo.merge();

    assert_eq!((status.as_str(), prompt), ("completed", None), "{}", all_comments(&repo));
    assert!(repo.on_main("feature.txt") && ran.exists());
    assert_eq!(repo.remote_head(), git(repo.root(), &["rev-parse", "HEAD"]));
    let boxed = fs::read_to_string(repo.outside.path().join("boxed")).expect("the sandbox ran");
    assert!(boxed.lines().count() >= 2, "the check and the hook: {boxed}");
    let report = repo.comments().into_iter().find_map(|comment| comment.report).expect("a report");
    assert_eq!(report.checks.iter().map(|check| (check.command.as_str(), check.result.as_str())).collect::<Vec<_>>(), vec![("test -f feature.txt", "passed")]);
}
