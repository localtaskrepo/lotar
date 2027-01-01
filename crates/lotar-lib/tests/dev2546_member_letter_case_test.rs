//! DEV-2546: names of people ignore letter case, also of non-English letters:
//! `özil` is the member `Özil`. Accents count: `Ozil` is someone else.

use crate::common::cli::{Run, silent_in};
use crate::common::env_mutex::EnvVarGuard;
use lotar::api_types::TaskUpdate;
use lotar::services::task_service::{TaskService, TaskUpdateContext};
use lotar::storage::manager::Storage;
use serde_json::{Value, json};
use std::fs;
use std::path::PathBuf;
use tempfile::TempDir;

const STRICT: &str = "default.strict_members: true\nauto.populate_members: false\n";

struct Workspace {
    tmp: TempDir,
    tasks_dir: PathBuf,
    _env: [EnvVarGuard; 3],
}

impl Workspace {
    /// Project TP with the members `Özil` and `Bob`, the agent `copilot` and
    /// the ticket TP-1.
    fn new(config: &str, ticket: &str) -> Self {
        let tmp = TempDir::new().unwrap();
        let tasks_dir = tmp.path().join(".tasks");
        fs::create_dir_all(tasks_dir.join("TP")).unwrap();
        fs::write(
            tasks_dir.join("config.yml"),
            format!(
                "default.project: TP\ndefault.reporter: Bob\nauto.identity: false\nissue.states: [Todo, NeedsReview, Done]\nmembers: [Özil, Bob]\nagents:\n  copilot: command\n{config}"
            ),
        )
        .unwrap();
        fs::write(tasks_dir.join("TP/1.yml"), format!("title: Seeded\nstatus: Todo\npriority: Medium\ntype: Feature\ncreated: 2026-01-01T00:00:00Z\n{ticket}"))
            .unwrap();
        let env = [
            EnvVarGuard::set("LOTAR_TASKS_DIR", tasks_dir.to_str().unwrap()),
            EnvVarGuard::set("LOTAR_IGNORE_HOME_CONFIG", "1"),
            EnvVarGuard::clear("LOTAR_DEFAULT_REPORTER"),
        ];
        Self { tmp, tasks_dir, _env: env }
    }

    fn cli(&self, args: &[&str]) -> (bool, String) {
        silent_in(self.tmp.path()).text(args)
    }

    fn ticket(&self) -> String {
        fs::read_to_string(self.tasks_dir.join("TP/1.yml")).unwrap()
    }

    fn members(&self) -> Vec<String> {
        lotar::config::resolution::config_for_project(&self.tasks_dir, Some("TP")).unwrap().members
    }

    fn update(&self, patch: TaskUpdate) -> Result<bool, String> {
        TaskService::update_with_receipt(&mut Storage::new(&self.tasks_dir), "TP-1", patch, TaskUpdateContext::default())
            .map(|receipt| receipt.changed)
            .map_err(|error| error.to_string())
    }
}

fn rest(path: &str, body: &Value) -> (u16, String) {
    let mut api = lotar::api_server::ApiServer::new();
    lotar::routes::initialize(&mut api);
    let response = api.handle_request(&lotar::api_server::HttpRequest {
        method: "POST".to_string(),
        path: path.to_string(),
        query: Default::default(),
        headers: Default::default(),
        body: serde_json::to_vec(body).unwrap(),
    });
    (response.status, String::from_utf8(response.body).unwrap())
}

#[test]
fn strict_members_take_a_name_in_any_letter_case() {
    for (name, allowed) in [("özil", true), ("ÖZIL", true), ("bOB", true), ("Ozil", false), ("Zed", false)] {
        for field in ["assignee", "reporter"] {
            let flag = format!("--{field}");
            let work = Workspace::new(STRICT, "reporter: Bob\n");
            let (ok, output) = work.cli(&["add", "New", &flag, name]);
            assert_eq!(ok, allowed, "add {flag} {name}: {output}");
            let (ok, output) = work.cli(&["task", "edit", "TP-1", &flag, name]);
            assert_eq!(ok, allowed, "edit {flag} {name}: {output}");
            drop(work);

            let work = Workspace::new(STRICT, "");
            let expected = |created: u16| if allowed { created } else { 400 };
            let (status, body) = rest("/api/tasks/add", &json!({"title": "New", "project": "TP", field: name}));
            assert_eq!(status, expected(201), "REST add {field} {name}: {body}");
            let (status, body) = rest("/api/tasks/update", &json!({"id": "TP-1", field: name}));
            assert_eq!(status, expected(200), "REST update {field} {name}: {body}");
            assert_eq!(work.ticket().contains(&format!("{field}: {name}")), allowed, "{}", work.ticket());
            drop(work);
        }
        let work = Workspace::new(STRICT, "");
        let (ok, output) = work.cli(&["assignee", "TP-1", name]);
        assert_eq!(ok, allowed, "assignee {name}: {output}");
        assert!(allowed || output.contains("not in configured members"), "{output}");
    }
}

#[test]
fn the_present_assignee_in_another_letter_case_is_no_change() {
    for (held, name) in [("Özil", "özil"), ("özil", "ÖZIL"), ("bob", "BOB")] {
        let work = Workspace::new("auto.populate_members: false\n", &format!("reporter: {held}\nassignee: {held}\n"));
        let before = work.ticket();
        let (ok, output) = work.cli(&["assignee", "TP-1", name]);
        assert!(ok && output.contains(&format!("assignee is already {held}")), "{output}");
        let (status, body) = rest("/api/tasks/update", &json!({"id": "TP-1", "assignee": name, "reporter": name}));
        assert_eq!(status, 200, "{body}");
        assert_eq!(work.ticket(), before, "the stored spelling stays, without a history entry");
    }
}

#[test]
fn a_member_in_another_letter_case_is_not_added_again() {
    for field in ["assignee", "reporter"] {
        let flag = format!("--{field}");
        let work = Workspace::new("auto.populate_members: true\n", "");
        for args in [vec!["task", "edit", "TP-1", &flag, "özil"], vec!["add", "New", &flag, "ÖZIL"]] {
            let (ok, output) = work.cli(&args);
            assert!(ok, "{output}");
            assert_eq!(work.members(), ["Özil", "Bob"], "{args:?}");
        }
        let (status, body) = rest("/api/tasks/update", &json!({"id": "TP-1", field: "ÖZIL"}));
        assert_eq!(status, 200, "{body}");
        assert_eq!(work.members(), ["Özil", "Bob"]);

        let (ok, output) = work.cli(&["task", "edit", "TP-1", &flag, "Ozil"]);
        assert!(ok, "{output}");
        assert_eq!(work.members(), ["Özil", "Bob", "Ozil"], "a new name still joins");
    }
}

#[test]
fn one_new_name_in_two_letter_cases_joins_once() {
    let work = Workspace::new("auto.populate_members: true\n", "");
    let (ok, output) = work.cli(&["add", "New", "--reporter", "Änne", "--assignee", "änne"]);
    assert!(ok, "{output}");
    assert_eq!(work.members(), ["Özil", "Bob", "Änne"]);
}

#[test]
fn a_review_is_resolved_by_its_reporter_or_reviewer_in_any_letter_case() {
    for (actor, reporter, reviewers, allowed) in
        [("özil", "Bob", "Özil", true), ("özil", "Özil", "", true), ("Ozil", "Özil", "Özil", false), ("Zed", "Özil", "Özil", false)]
    {
        let work = Workspace::new("auto.populate_members: false\n", &format!("reporter: {reporter}\nassignee: Bob\n"));
        fs::write(work.tasks_dir.join("TP/config.yml"), format!("project.name: TP\nreview.reviewers: [{reviewers}]\n")).unwrap();
        let file = work.tasks_dir.join("TP/1.yml");
        fs::write(&file, work.ticket().replace("status: Todo", "status: NeedsReview")).unwrap();
        let before = work.ticket();
        let config = work.tasks_dir.join("config.yml");
        fs::write(&config, fs::read_to_string(&config).unwrap().replace("default.reporter: Bob", &format!("default.reporter: {actor}"))).unwrap();
        let result = work.update(TaskUpdate { status: Some("Done".into()), ..TaskUpdate::default() });
        if allowed {
            assert_eq!(result, Ok(true), "{actor} for {reporter} [{reviewers}]");
        } else {
            assert!(result.as_ref().is_err_and(|error| error.contains("awaiting review")), "{actor}: {result:?}");
            assert_eq!(work.ticket(), before);
        }
    }
}

#[test]
fn an_agent_and_a_person_of_the_same_name_stay_different() {
    let work = Workspace::new("auto.populate_members: false\n", "assignee: copilot\n");
    for name in ["@copilot", "copilot"] {
        assert_eq!(work.update(TaskUpdate { assignee: Some(name.into()), ..TaskUpdate::default() }), Ok(true), "{name}");
    }
}
