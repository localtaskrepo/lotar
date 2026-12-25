//! DEV-1356: a review job that comments its verdict but forgets the tag
//! still passes or blocks. Only the job's own comments count: not a pass
//! from before the job nor one another process posts under the same name
//! while it runs, nor a job's comment someone else edited, and a verdict
//! word running on into a sentence is none. A failed review only blocks,
//! also one that stalls past its timeout after its comment (DEV-1372).
#![cfg(unix)]

use crate::common;
use common::TestFixtures;
use common::cli::Run;

#[test]
fn a_review_jobs_own_verdict_comment_counts_as_its_tag() {
    let fixtures = TestFixtures::new();
    let root = fixtures.get_temp_path().to_path_buf();
    let lotar = common::lotar_bin();
    // `prefix` runs the comment as another process would: without the job's
    // id; `then` runs after it.
    let reviewer = |name: &str, prefix: &str, text: &str, then: &str| {
        format!(
            "  {name}:\n    runner: command\n    command: sh\n    args: ['-c', '{prefix}\"{}\" comment \"$LOTAR_TICKET_ID\" \"{text}\"{then}']\n    env:\n      LOTAR_DEFAULT_REPORTER: reviewer\n",
            lotar.display()
        )
    };
    // A reviewer that comments, then goes silent past its stall timeout.
    let staller = |name: &str, text: &str| format!("{}    stall_timeout_seconds: 1\n", reviewer(name, "", text, "; sleep 30"));
    // A rule the reviewer runs hands the ticket on while the job runs.
    let hand_on = format!("; \"{}\" automation run \"Hand on\" --select \"id:$LOTAR_TICKET_ID\"", lotar.display());
    // Another process turns the reviewer's progress note into a pass.
    let edited = format!("; env -u LOTAR_AGENT_JOB_ID \"{}\" comment \"$LOTAR_TICKET_ID\" --edit 1 \"Review: passed\"", lotar.display());
    std::fs::write(
        fixtures.tasks_root.join("config.yml"),
        format!(
            "default:\n  project: REV\nissue:\n  states: [Todo, InProgress, Reviewing, Done]\n  review_states: [Reviewing]\nagents:\n{}{}{}{}{}{}{}{}{}{}{}{}{}",
            reviewer("review-pass", "", "**Review: passed**", ""),
            reviewer("review-block", "", "Review: blocking, the test is missing", ""),
            reviewer("review-quiet", "", "Looked at the branch", ""),
            reviewer("review-sibling", "env -u LOTAR_AGENT_JOB_ID ", "Review: passed", ""),
            // Not named review: the ticket's Reviewing stage makes it one.
            reviewer("checker", "", "Review: passed", ""),
            reviewer("review-vague", "", "Review: passed over the implementation without deciding", ""),
            reviewer("review-hyphen", "", "Review: passed-looking output needs a closer look", ""),
            reviewer("review-handed", "", "Review: passed", &hand_on),
            reviewer("review-edited", "", "Review in progress", &edited),
            // Failed reviews: a blocking comment sends the work back, a pass doesn't merge.
            reviewer("review-block-fail", "", "Review: blocking", "; exit 1"),
            reviewer("review-pass-fail", "", "Review: passed", "; exit 1"),
            staller("review-block-stall", "Review: blocking"),
            staller("review-pass-stall", "Review: passed"),
        ),
    )
    .unwrap();
    std::fs::write(
        fixtures.tasks_root.join("automation.yml"),
        "automation:\n  rules:\n\
         \x20   - name: Passed\n      when:\n        all:\n          - tags: { any: [review-passed] }\n          - not: { tags: { any: [review-blocked] } }\n      on:\n        job_completed:\n          set:\n            status: Done\n\
         \x20   - name: Blocked\n      when:\n        tags: { any: [review-blocked] }\n      on:\n        job_completed:\n          set:\n            status: InProgress\n            assignee: fixer\n        job_failed:\n          set:\n            status: InProgress\n            assignee: fixer\n\
         \x20   - name: No verdict\n      when:\n        not: { tags: { any: [review-passed, review-blocked] } }\n      on:\n        job_completed:\n          add:\n            tags: [review-no-verdict]\n\
         \x20   - name: Hand on\n      on:\n        manual:\n          set:\n            assignee: next\n",
    )
    .unwrap();
    let cmd = || {
        let mut cmd = std::process::Command::new(&lotar);
        cmd.current_dir(&root)
            .env_remove("RUST_TEST_THREADS")
            .env_remove("LOTAR_AGENT_JOB_ID")
            .env_remove("LOTAR_TICKET_ID")
            .env_remove("LOTAR_DEFAULT_REPORTER")
            .env("LOTAR_IGNORE_HOME_CONFIG", "1")
            .env("LOTAR_AGENT_QUEUE_DIR", root.join("queue"))
            .env("LOTAR_TEST_SILENT", "1");
        cmd
    };
    let ok = |out: std::process::Output| assert!(out.status.success(), "{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    for title in [
        "passed",
        "blocking",
        "older pass",
        "pass by another process",
        "checker",
        "vague",
        "hyphen",
        "handed on",
        "edited",
        "block, failed",
        "pass, failed",
        "block, stalled",
        "pass, stalled",
    ] {
        ok(cmd().args(["add", title, "--status", "Reviewing"]).output().unwrap());
    }
    // An earlier job's pass, by the same reviewer.
    ok(cmd().env("LOTAR_DEFAULT_REPORTER", "reviewer").args(["comment", "REV-3", "Review: passed"]).output().unwrap());
    std::thread::sleep(std::time::Duration::from_millis(20));
    for (ticket, agent) in [
        ("REV-1", "review-pass"),
        ("REV-2", "review-block"),
        ("REV-3", "review-quiet"),
        ("REV-4", "review-sibling"),
        ("REV-5", "checker"),
        ("REV-6", "review-vague"),
        ("REV-7", "review-hyphen"),
        ("REV-8", "review-handed"),
        ("REV-9", "review-edited"),
        ("REV-10", "review-block-fail"),
        ("REV-11", "review-pass-fail"),
        ("REV-12", "review-block-stall"),
        ("REV-13", "review-pass-stall"),
    ] {
        // A failed job's `--wait` exits non-zero: its end rules ran all the same.
        let out = cmd().args(["agent", "run", ticket, "review", "--agent", agent, "--wait"]).output().unwrap();
        if !agent.ends_with("-fail") && !agent.ends_with("-stall") {
            ok(out);
        }
    }

    let show = |ticket: &str| {
        let out = cmd().args(["--format", "json", "list", ticket]).output().unwrap();
        let json: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
        json["tasks"][0].clone()
    };
    let tags = |task: &serde_json::Value| {
        task["tags"].as_array().cloned().unwrap_or_default().iter().filter_map(|t| t.as_str().map(str::to_string)).collect::<Vec<_>>()
    };
    let passed = show("REV-1");
    assert_eq!(passed["status"], "Done", "{passed}");
    assert!(tags(&passed).contains(&"review-passed".to_string()), "{passed}");
    let blocked = show("REV-2");
    assert_eq!((blocked["status"].as_str(), blocked["assignee"].as_str()), (Some("InProgress"), Some("fixer")), "{blocked}");
    assert!(tags(&blocked).contains(&"review-blocked".to_string()), "{blocked}");
    for ticket in ["REV-3", "REV-4", "REV-6", "REV-7", "REV-9"] {
        let none = show(ticket);
        assert_eq!(none["status"], "Reviewing", "{none}");
        assert_eq!(tags(&none), vec!["review-no-verdict".to_string()], "{none}");
    }
    let checker = show("REV-5");
    assert_eq!(checker["status"], "Done", "{checker}");
    // Handed on while the job ran: the next stage's, no verdict carried over.
    let handed = show("REV-8");
    assert_eq!((handed["status"].as_str(), handed["assignee"].as_str()), (Some("Reviewing"), Some("next")), "{handed}");
    assert!(tags(&handed).is_empty(), "{handed}");
    let block_failed = show("REV-10");
    assert_eq!((block_failed["status"].as_str(), block_failed["assignee"].as_str()), (Some("InProgress"), Some("fixer")), "{block_failed}");
    assert_eq!(tags(&block_failed), vec!["review-blocked".to_string()], "{block_failed}");
    let pass_failed = show("REV-11");
    assert_eq!(pass_failed["status"], "Reviewing", "{pass_failed}");
    assert!(tags(&pass_failed).is_empty(), "{pass_failed}");
    // Stalled after its comment (DEV-1372): blocking sends the work back, a pass doesn't merge.
    let block_stalled = show("REV-12");
    assert_eq!((block_stalled["status"].as_str(), block_stalled["assignee"].as_str()), (Some("InProgress"), Some("fixer")), "{block_stalled}");
    assert_eq!(tags(&block_stalled), vec!["review-blocked".to_string()], "{block_stalled}");
    let pass_stalled = show("REV-13");
    assert_eq!(pass_stalled["status"], "Reviewing", "{pass_stalled}");
    assert!(tags(&pass_stalled).is_empty(), "{pass_stalled}");
}

/// DEV-1208: a profile whose name contains `review` past its first word is a
/// review job too, on a stage not named review: its pass tags the ticket.
#[test]
fn a_profile_named_light_review_gets_its_verdict_on_a_custom_stage() {
    review_profile_gets_its_verdict_on_a_custom_stage("light-review");
}

/// DEV-1497: also one whose kind is another (`merge` here): its name still
/// contains `review`.
#[test]
fn a_profile_named_pre_merge_review_gets_its_verdict_on_a_custom_stage() {
    review_profile_gets_its_verdict_on_a_custom_stage("pre-merge-review");
}

fn review_profile_gets_its_verdict_on_a_custom_stage(profile: &str) {
    let fixtures = TestFixtures::new();
    let root = fixtures.get_temp_path().to_path_buf();
    let lotar = common::lotar_bin();
    std::fs::write(
        fixtures.tasks_root.join("config.yml"),
        format!(
            "default:\n  project: REV\nissue:\n  states: [Todo, QA, Done]\nagents:\n  {profile}:\n    runner: command\n    command: sh\n    args: ['-c', '\"{}\" comment \"$LOTAR_TICKET_ID\" \"Review: passed\"']\n    env:\n      LOTAR_DEFAULT_REPORTER: reviewer\n",
            lotar.display()
        ),
    )
    .unwrap();
    std::fs::write(
        fixtures.tasks_root.join("automation.yml"),
        "automation:\n  rules:\n\
         \x20   - name: Passed\n      when:\n        tags: { any: [review-passed] }\n      on:\n        job_completed:\n          set:\n            status: Done\n",
    )
    .unwrap();
    let cmd = || {
        let mut cmd = std::process::Command::new(&lotar);
        cmd.current_dir(&root)
            .env_remove("RUST_TEST_THREADS")
            .env_remove("LOTAR_AGENT_JOB_ID")
            .env_remove("LOTAR_TICKET_ID")
            .env_remove("LOTAR_DEFAULT_REPORTER")
            .env("LOTAR_IGNORE_HOME_CONFIG", "1")
            .env("LOTAR_AGENT_QUEUE_DIR", root.join("queue"))
            .env("LOTAR_TEST_SILENT", "1");
        cmd
    };
    let ok = |out: std::process::Output| assert!(out.status.success(), "{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    ok(cmd().args(["add", "checked in QA", "--status", "QA"]).output().unwrap());
    ok(cmd().args(["agent", "run", "REV-1", "review", "--agent", profile, "--wait"]).output().unwrap());
    let out = cmd().args(["--format", "json", "list", "REV-1"]).output().unwrap();
    let json: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    let task = &json["tasks"][0];
    assert_eq!(task["status"], "Done", "{task}");
    assert_eq!(task["tags"], serde_json::json!(["review-passed"]), "{task}");
}

/// DEV-1837: the queue worker waits only briefly for a busy storage lock. One
/// held past that wait at the review's end delays the verdict's tag; it
/// doesn't drop it, which would start a second review.
#[test]
fn a_busy_sprints_lock_at_the_reviews_end_keeps_its_verdict() {
    use fs2::FileExt;
    use std::time::{Duration, Instant};

    struct Worker(std::process::Child);
    impl Drop for Worker {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
    let wait_for = |what: &str, done: &dyn Fn() -> bool| {
        let deadline = Instant::now() + Duration::from_secs(60);
        while !done() {
            assert!(Instant::now() < deadline, "{what}");
            std::thread::sleep(Duration::from_millis(20));
        }
    };

    let fixtures = TestFixtures::new();
    let root = fixtures.get_temp_path().to_path_buf();
    let lotar = common::lotar_bin();
    // The reviewer comments, then ends once the test holds the lock.
    std::fs::write(
        fixtures.tasks_root.join("config.yml"),
        format!(
            "default:\n  project: REV\nissue:\n  states: [Reviewing, Done]\nagents:\n  review:\n    runner: command\n    command: sh\n    args: ['-c', '\"{}\" comment \"$LOTAR_TICKET_ID\" \"Review: passed\"; touch \"{root}/commented\"; while [ ! -e \"{root}/locked\" ]; do sleep 0.05; done']\n",
            lotar.display(),
            root = root.display()
        ),
    )
    .unwrap();
    std::fs::write(
        fixtures.tasks_root.join("automation.yml"),
        "automation:\n  rules:\n\
         \x20   - name: Passed\n      when:\n        tags: { any: [review-passed] }\n      on:\n        job_completed:\n          set:\n            status: Done\n\
         \x20   - name: No verdict, review once more\n      when:\n        not: { tags: { any: [review-passed, review-no-verdict] } }\n      on:\n        job_completed:\n          add:\n            tags: [review-no-verdict]\n",
    )
    .unwrap();
    let cmd = || {
        let mut cmd = common::cli::queue_lotar(&root, root.join("queue"));
        for name in ["LOTAR_TASKS_DIR", "LOTAR_WORKSPACE_ROOT", "LOTAR_AGENT_JOB_ID", "LOTAR_TICKET_ID", "LOTAR_AUTOMATION_EVENT"] {
            cmd.env_remove(name);
        }
        cmd.env("LOTAR_TRUST_ALL", "1");
        cmd
    };
    cmd().stdout_ok(&["add", "busy lock", "--status", "Reviewing"]);
    cmd().stdout_ok(&["assignee", "REV-1", "@review"]);
    let sprints = fixtures.tasks_root.join("@sprints");
    std::fs::create_dir_all(&sprints).unwrap();
    let lock = std::fs::File::options().write(true).create(true).truncate(false).open(sprints.join(".sprints.lock")).unwrap();
    let worker = cmd()
        .env_remove("LOTAR_AGENT_QUEUE_DISABLE_WORKER")
        .env("LOTAR_STORAGE_LOCK_WAIT_MS", "500")
        .args(["agent", "worker"])
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .unwrap();
    let _worker = Worker(worker);
    wait_for("the reviewer comments", &|| root.join("commented").exists());
    lock.lock_exclusive().unwrap();
    std::fs::write(root.join("locked"), "").unwrap();
    std::thread::sleep(Duration::from_secs(3));
    FileExt::unlock(&lock).unwrap();

    let ticket = || std::fs::read_to_string(fixtures.tasks_root.join("REV/1.yml")).unwrap();
    wait_for("the end rules run", &|| ticket().contains("status: Done") || ticket().contains("review-no-verdict"));
    let task = ticket();
    assert!(task.contains("status: Done") && task.contains("- review-passed"), "{task}");
    assert!(!task.contains("review-no-verdict"), "{task}");
    assert_eq!(task.matches("Review: passed").count(), 1, "one review: {task}");
}
