//! DEV-809: delete a comment or withdraw a question (soft, kept in history),
//! restore it, and edit a comment from the CLI.
use lotar::api_server::{ApiServer, HttpRequest};
use lotar::routes;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::path::Path;

use crate::common;
use common::TestFixtures;
use common::cli::{Run, lotar_in};
use common::env_mutex::EnvVarGuard;
use common::mcp::tool_call;

fn lotar(dir: &Path, reporter: &str) -> assert_cmd::Command {
    let mut cmd = lotar_in(dir);
    cmd.env("LOTAR_DEFAULT_REPORTER", reporter);
    cmd
}

fn fails(dir: &Path, args: &[&str]) -> String {
    let out = lotar(dir, "claude").output_of(args);
    assert!(!out.status.success(), "{args:?} should fail: {}", String::from_utf8_lossy(&out.stdout));
    String::from_utf8_lossy(&out.stderr).into_owned()
}

fn json_of(text: &str) -> Value {
    serde_json::from_str(text).unwrap_or_else(|e| panic!("{e}: {text}"))
}

fn task_file(dir: &Path, id: &str) -> String {
    let (prefix, number) = id.split_once('-').unwrap();
    std::fs::read_to_string(dir.join(".tasks").join(prefix).join(format!("{number}.yml"))).unwrap()
}

fn add_task(dir: &Path) -> String {
    let created = json_of(&lotar(dir, "claude").stdout_ok(&["--format", "json", "add", "Comment cleanup"]));
    created["task"]["id"].as_str().unwrap().to_string()
}

#[test]
fn cli_deletes_restores_and_edits_by_number_or_date() {
    let tf = TestFixtures::new();
    let dir = tf.get_temp_path();
    let id = add_task(dir);
    lotar(dir, "claude").stdout_ok(&["comment", &id, "first note"]);
    lotar(dir, "claude").stdout_ok(&["comment", &id, "second note"]);
    lotar(dir, "claude").stdout_ok(&["comment", &id, "third note"]);

    let listed = lotar(dir, "claude").stdout_ok(&["comment", &id]);
    assert!(listed.contains("#2  ") && listed.contains("claude: second note"), "{listed}");

    let deleted = json_of(&lotar(dir, "claude").stdout_ok(&["--format", "json", "comment", &id, "--delete", "2"]));
    assert_eq!(deleted["action"], "task.comment.delete", "{deleted}");
    assert_eq!(deleted["status"], "success", "{deleted}");
    assert_eq!(deleted["index"], 2);
    assert!(deleted["comment"]["deleted_at"].is_string(), "{deleted}");
    let yaml = task_file(dir, &id);
    assert!(yaml.contains("second note") && yaml.contains("deleted_at"), "kept in the file: {yaml}");
    assert!(yaml.contains("comment#2.deleted_at"), "history records the delete: {yaml}");

    let again = json_of(&lotar(dir, "claude").stdout_ok(&["--format", "json", "comment", &id, "--delete", "2"]));
    assert_eq!(again["status"], "unchanged", "deleting twice changes nothing: {again}");

    let listed = lotar(dir, "claude").stdout_ok(&["comment", &id]);
    assert!(!listed.contains("second note"), "{listed}");
    assert!(listed.contains("#3  ") && listed.contains("third note"), "numbers stay put: {listed}");
    let shown = lotar(dir, "claude").stdout_ok(&["show", &id]);
    assert!(!shown.contains("second note") && shown.contains("#3  "), "{shown}");
    let shown = json_of(&lotar(dir, "claude").stdout_ok(&["--format", "json", "show", &id]));
    let texts: Vec<&str> = shown["comments"].as_array().unwrap().iter().map(|c| c["text"].as_str().unwrap()).collect();
    assert_eq!(texts, ["first note", "third note"], "{shown}");
    let with_deleted = lotar(dir, "claude").stdout_ok(&["comment", &id, "--deleted"]);
    assert!(with_deleted.contains("[deleted] claude: second note"), "{with_deleted}");

    let refused = fails(dir, &["comment", &id, "--edit", "2", "changed"]);
    assert!(refused.contains("deleted"), "{refused}");

    let date = yaml.split("date: ").nth(2).unwrap().lines().next().unwrap().trim().trim_matches(|c| c == '\'' || c == '"').to_string();
    let restored = json_of(&lotar(dir, "claude").stdout_ok(&["--format", "json", "comment", &id, "--restore", &date]));
    assert_eq!(restored["action"], "task.comment.restore", "{restored}");
    assert!(restored["comment"].get("deleted_at").is_none(), "{restored}");
    assert!(lotar(dir, "claude").stdout_ok(&["comment", &id]).contains("second note"));

    let edited = json_of(&lotar(dir, "claude").stdout_ok(&["--format", "json", "comment", &id, "--edit", "1", "first note, fixed"]));
    assert_eq!(edited["comment"]["text"], "first note, fixed", "{edited}");

    assert!(fails(dir, &["comment", &id, "--delete", "9"]).contains("9"));
    assert!(fails(dir, &["comment", &id, "--delete", "2", "text"]).contains("text"));
}

/// DEV-828: JSON lists carry each comment's stored number, the one
/// `--edit/--delete/--restore` take, so a reader needn't count positions.
#[test]
fn json_lists_number_comments_as_stored() {
    let tf = TestFixtures::new();
    let dir = tf.get_temp_path();
    let id = add_task(dir);
    for text in ["first note", "second note", "third note"] {
        lotar(dir, "claude").stdout_ok(&["comment", &id, text]);
    }
    lotar(dir, "claude").stdout_ok(&["comment", &id, "--delete", "2"]);

    let numbers = |items: &Value| -> Vec<(u64, String)> {
        items.as_array().unwrap().iter().map(|c| (c["number"].as_u64().unwrap(), c["text"].as_str().unwrap().to_string())).collect()
    };
    let expected = vec![(1, "first note".to_string()), (3, "third note".to_string())];
    let listed = json_of(&lotar(dir, "claude").stdout_ok(&["--format", "json", "comment", &id]));
    assert_eq!(numbers(&listed["items"]), expected, "{listed}");
    let shown = json_of(&lotar(dir, "claude").stdout_ok(&["--format", "json", "show", &id]));
    assert_eq!(numbers(&shown["comments"]), expected, "{shown}");
    let all = json_of(&lotar(dir, "claude").stdout_ok(&["--format", "json", "comment", &id, "--deleted"]));
    assert_eq!(numbers(&all["items"]).iter().map(|(n, _)| *n).collect::<Vec<_>>(), [1, 2, 3], "{all}");
}

#[test]
fn withdrawn_question_is_closed_and_deleted_answer_reopens_it() {
    let tf = TestFixtures::new();
    let dir = tf.get_temp_path();
    let id = add_task(dir);
    lotar(dir, "claude").stdout_ok(&["comment", &id, "--question", "Ship it?", "--option", "y: Yes", "--option", "n: No"]);
    assert!(lotar(dir, "claude").stdout_ok(&["list", "--has", "question"]).contains(&id));

    lotar(dir, "claude").stdout_ok(&["comment", &id, "--delete", "1"]);
    assert!(!lotar(dir, "claude").stdout_ok(&["list", "--has", "question"]).contains(&id), "a withdrawn question is not open");
    let refused = fails(dir, &["comment", &id, "--answer", "y"]);
    assert!(refused.contains("withdrawn") || refused.contains("open question"), "{refused}");

    lotar(dir, "claude").stdout_ok(&["comment", &id, "--restore", "1"]);
    lotar(dir, "mallox").stdout_ok(&["comment", &id, "--answer", "y"]);
    assert!(!lotar(dir, "claude").stdout_ok(&["list", "--has", "question"]).contains(&id), "answered");
    lotar(dir, "claude").stdout_ok(&["comment", &id, "--delete", "2"]);
    assert!(lotar(dir, "claude").stdout_ok(&["list", "--has", "question"]).contains(&id), "a deleted answer reopens the question");
    assert!(lotar(dir, "claude").stdout_ok(&["show", &id]).contains("[open question]"));
}

/// DEV-2162: a question is answered once, so a deleted answer stays deleted
/// while another one answers its question.
#[test]
fn cli_refuses_to_restore_a_second_answer() {
    let tf = TestFixtures::new();
    let dir = tf.get_temp_path();
    let id = add_task(dir);
    lotar(dir, "claude").stdout_ok(&["comment", &id, "--question", "Which?", "--option", "a: A", "--option", "b: B"]);
    lotar(dir, "mallox").stdout_ok(&["comment", &id, "--answer", "b"]);
    lotar(dir, "claude").stdout_ok(&["comment", &id, "--delete", "2"]);
    lotar(dir, "claude").stdout_ok(&["comment", &id, "--restore", "2"]);
    lotar(dir, "claude").stdout_ok(&["comment", &id, "--delete", "2"]);
    lotar(dir, "mallox").stdout_ok(&["comment", &id, "--answer", "a"]);

    let refuses = || {
        let before = task_file(dir, &id);
        let out = lotar(dir, "claude").output_of(&["comment", &id, "--restore", "2"]);
        let message = String::from_utf8_lossy(&out.stderr).into_owned();
        assert_eq!(out.status.code(), Some(1), "{message}");
        assert!(message.contains("answered by comment #3") && message.contains("delete #3 first"), "{message}");
        assert_eq!(task_file(dir, &id), before, "nothing is written");
    };
    refuses();
    // A withdrawn question follows the same rule, and can itself be restored.
    lotar(dir, "claude").stdout_ok(&["comment", &id, "--delete", "1"]);
    refuses();
    lotar(dir, "claude").stdout_ok(&["comment", &id, "--delete", "3"]);
    lotar(dir, "claude").stdout_ok(&["comment", &id, "--restore", "2"]);
    lotar(dir, "claude").stdout_ok(&["comment", &id, "--restore", "1"]);
    let shown = lotar(dir, "claude").stdout_ok(&["show", &id]);
    assert!(shown.contains("Answer: b (B)") && !shown.contains("Answer: a (A)"), "{shown}");
}

/// DEV-2162: a ticket from before the rule, with two live answers, still
/// loads and changes; deleting one of them leaves the other.
#[test]
fn a_ticket_with_two_live_answers_can_still_be_changed() {
    let tf = TestFixtures::new();
    let dir = tf.get_temp_path();
    let id = add_task(dir);
    lotar(dir, "claude").stdout_ok(&["comment", &id, "--question", "Which?", "--option", "a: A", "--option", "b: B"]);
    lotar(dir, "mallox").stdout_ok(&["comment", &id, "--answer", "b"]);
    lotar(dir, "claude").stdout_ok(&["comment", &id, "--delete", "2"]);
    lotar(dir, "mallox").stdout_ok(&["comment", &id, "--answer", "a"]);
    let (prefix, number) = id.split_once('-').unwrap();
    let path = dir.join(".tasks").join(prefix).join(format!("{number}.yml"));
    let yaml = std::fs::read_to_string(&path).unwrap();
    let live: String = yaml.lines().filter(|line| !line.trim_start().starts_with("deleted_at:")).map(|line| format!("{line}\n")).collect();
    assert_ne!(live, yaml);
    std::fs::write(&path, live).unwrap();

    let shown = lotar(dir, "claude").stdout_ok(&["show", &id]);
    assert!(shown.contains("Answer: b (B)") && shown.contains("Answer: a (A)"), "{shown}");
    lotar(dir, "claude").stdout_ok(&["priority", &id, "High"]);
    lotar(dir, "claude").stdout_ok(&["comment", &id, "a plain note"]);
    lotar(dir, "claude").stdout_ok(&["comment", &id, "--delete", "2"]);
    let shown = lotar(dir, "claude").stdout_ok(&["show", &id]);
    assert!(!shown.contains("Answer: b (B)") && shown.contains("Answer: a (A)"), "{shown}");
}

/// DEV-1686: the options are part of a question's text; an edit keeps them.
#[test]
fn cli_edit_of_a_question_keeps_its_options() {
    let tf = TestFixtures::new();
    let dir = tf.get_temp_path();
    let id = add_task(dir);
    lotar(dir, "claude").stdout_ok(&[
        "comment",
        &id,
        "--question",
        "Which color?",
        "--option",
        "a: Red",
        "--option",
        "b: Blue",
        "--recommend",
        "b",
        "--multiple",
        "--no-other",
    ]);
    lotar(dir, "claude").stdout_ok(&["comment", &id, "--edit", "1", "Which colour?"]);
    for command in ["show", "comment"] {
        let shown = lotar(dir, "claude").stdout_ok(&[command, &id]);
        for part in ["Which colour?", "- a: Red", "- b: Blue (recommended)", "Several options may be chosen."] {
            assert_eq!(shown.matches(part).count(), 1, "{command}, {part}: {shown}");
        }
    }
    let edit = ["--format", "json", "comment", &id, "--edit", "1", "Which colour?"];
    let again = json_of(&lotar(dir, "claude").stdout_ok(&edit));
    assert_eq!(again["status"], "unchanged", "{again}");
}

struct ServerFixture {
    temp: tempfile::TempDir,
    _env: Vec<EnvVarGuard>,
}

impl ServerFixture {
    fn new() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join(".tasks");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(
            root.join("config.yml"),
            "default.project: QA\ndefault.reporter: mallox\nissue.states: [Todo, InProgress, Done]\nissue.priorities: [Low, Medium, High]\nissue.types: [Feature, Bug, Chore]\nauto.populate_members: false\nauto.identity: false\nauto.identity_git: false\n",
        )
        .unwrap();
        lotar::utils::identity::invalidate_identity_cache(None);
        let env = vec![
            EnvVarGuard::set("LOTAR_TASKS_DIR", root.to_str().unwrap()),
            EnvVarGuard::set("LOTAR_IGNORE_HOME_CONFIG", "1"),
            EnvVarGuard::set("LOTAR_TEST_FAST_IO", "1"),
            EnvVarGuard::clear("LOTAR_PROJECT"),
            EnvVarGuard::clear("LOTAR_DEFAULT_REPORTER"),
        ];
        Self { temp, _env: env }
    }
}

fn post(api: &ApiServer, route: &str, body: &Value) -> (u16, Value) {
    let response = api.handle_request(&HttpRequest {
        method: "POST".into(),
        path: route.into(),
        query: HashMap::new(),
        headers: HashMap::new(),
        body: serde_json::to_vec(body).unwrap(),
    });
    (response.status, serde_json::from_slice::<Value>(&response.body).unwrap())
}

#[test]
fn rest_deletes_and_restores_keeping_the_index() {
    let _fixture = ServerFixture::new();
    let mut api = ApiServer::new();
    routes::initialize(&mut api);
    let (_, task) = post(&api, "/api/tasks/add", &json!({"project": "QA", "title": "REST delete"}));
    let id = task["data"]["id"].as_str().unwrap().to_string();
    post(&api, "/api/tasks/comment", &json!({"id": id, "text": "keep"}));
    post(&api, "/api/tasks/comment", &json!({"id": id, "text": "oops"}));

    let (status, deleted) = post(&api, "/api/tasks/comment/delete", &json!({"id": id, "index": 1}));
    assert_eq!(status, 200, "{deleted}");
    let comments = deleted["data"]["comments"].as_array().unwrap();
    assert_eq!(comments.len(), 2, "REST keeps deleted comments: {deleted}");
    assert!(comments[1]["deleted_at"].is_string(), "{deleted}");
    let change = &deleted["data"]["history"].as_array().unwrap().last().unwrap()["changes"][0];
    assert_eq!(change["field"], "comment#2.deleted_at", "{deleted}");

    let (status, refused) = post(&api, "/api/tasks/comment/update", &json!({"id": id, "index": 1, "text": "edit"}));
    assert_eq!(status, 400, "{refused}");
    let (status, missing) = post(&api, "/api/tasks/comment/delete", &json!({"id": id}));
    assert_eq!(status, 400, "{missing}");
    let (status, _) = post(&api, "/api/tasks/comment/delete", &json!({"id": id, "index": 7}));
    assert_eq!(status, 400);

    let (status, restored) = post(&api, "/api/tasks/comment/restore", &json!({"id": id, "index": 1}));
    assert_eq!(status, 200, "{restored}");
    assert!(restored["data"]["comments"][1].get("deleted_at").is_none(), "{restored}");
}

fn mcp_result(resp: &Value) -> Value {
    let text = resp["result"]["content"][0]["text"].as_str().unwrap_or_else(|| panic!("{resp}"));
    serde_json::from_str(text).unwrap()
}

#[test]
fn mcp_deletes_and_restores() {
    let _fixture = ServerFixture::new();
    let created = mcp_result(&tool_call(1, "task_create", &json!({"project": "QA", "title": "MCP delete"})));
    let id = created["task"]["id"].as_str().unwrap().to_string();
    mcp_result(&tool_call(2, "task_comment_add", &json!({"id": id, "text": "Ask?", "question": {"options": [{"key": "a", "label": "A"}]}})));

    let deleted = mcp_result(&tool_call(3, "task_comment_delete", &json!({"id": id, "index": 0})));
    assert_eq!(deleted["action"], "comment_delete", "{deleted}");
    assert_eq!(deleted["changed"], true);
    assert!(deleted["task"]["comments"][0]["deleted_at"].is_string(), "{deleted}");
    let again = mcp_result(&tool_call(4, "task_comment_delete", &json!({"id": id, "index": 0})));
    assert_eq!(again["changed"], false, "{again}");

    let answer = tool_call(5, "task_comment_add", &json!({"id": id, "answer": {"choice": "a"}}));
    assert!(answer.get("error").is_some() || answer["result"]["isError"] == true, "a withdrawn question can't be answered: {answer}");

    let restored = mcp_result(&tool_call(6, "task_comment_restore", &json!({"id": id, "index": 0})));
    assert_eq!(restored["changed"], true, "{restored}");
    assert!(restored["task"]["comments"][0].get("deleted_at").is_none());
}

/// DEV-2162: REST and MCP refuse to restore an answer whose question has
/// another live one.
#[test]
fn rest_and_mcp_refuse_to_restore_a_second_answer() {
    let _fixture = ServerFixture::new();
    let mut api = ApiServer::new();
    routes::initialize(&mut api);
    let (_, task) = post(&api, "/api/tasks/add", &json!({"project": "QA", "title": "Two answers"}));
    let id = task["data"]["id"].as_str().unwrap().to_string();
    let question = json!({"options": [{"key": "a", "label": "A"}, {"key": "b", "label": "B"}]});
    post(&api, "/api/tasks/comment", &json!({"id": id, "text": "Which?", "question": question}));
    post(&api, "/api/tasks/comment", &json!({"id": id, "answer": {"choice": "b"}}));
    post(&api, "/api/tasks/comment/delete", &json!({"id": id, "index": 1}));
    let (status, answered) = post(&api, "/api/tasks/comment", &json!({"id": id, "answer": {"choice": "a"}}));
    assert_eq!(status, 200, "{answered}");

    let expected = "delete #3 first";
    let (status, refused) = post(&api, "/api/tasks/comment/restore", &json!({"id": id, "index": 1}));
    assert_eq!(status, 400, "{refused}");
    assert!(refused["error"]["message"].as_str().unwrap().contains(expected), "{refused}");
    let refused = tool_call(1, "task_comment_restore", &json!({"id": id, "index": 1}));
    assert!(refused.get("error").is_some() || refused["result"]["isError"] == true, "{refused}");
    assert!(refused.to_string().contains(expected), "{refused}");
    let unchanged = mcp_result(&tool_call(2, "task_get", &json!({"id": id})));
    assert!(unchanged.to_string().contains("deleted_at"), "{unchanged}");
}

/// DEV-1686: REST (also the web UI's editor, which sends the whole text) and
/// MCP keep a question's options once.
#[test]
fn rest_and_mcp_edits_of_a_question_keep_its_options() {
    let _fixture = ServerFixture::new();
    let mut api = ApiServer::new();
    routes::initialize(&mut api);
    let (_, task) = post(&api, "/api/tasks/add", &json!({"project": "QA", "title": "Edit a question"}));
    let id = task["data"]["id"].as_str().unwrap().to_string();
    let question = json!({"options": [{"key": "a", "label": "Red"}, {"key": "b", "label": "Blue"}], "recommended": "b"});
    post(&api, "/api/tasks/comment", &json!({"id": id, "text": "Which color?", "question": question}));

    let options = "\n\nOptions:\n- a: Red\n- b: Blue (recommended)";
    for (prompt, sent) in [("Which colour?", "Which colour?".to_string()), ("What colour?", format!("What colour?{options}"))] {
        let (status, edited) = post(&api, "/api/tasks/comment/update", &json!({"id": id, "index": 0, "text": sent}));
        assert_eq!(status, 200, "{edited}");
        assert_eq!(edited["data"]["comments"][0]["text"], format!("{prompt}{options}"), "{edited}");
    }
    let edited = mcp_result(&tool_call(1, "task_comment_update", &json!({"id": id, "index": 0, "text": "Which one?"})));
    assert_eq!(edited["task"]["comments"][0]["text"], format!("Which one?{options}"), "{edited}");
}

/// DEV-2310: an edit that names the text it was based on is refused once the
/// comment has another one; other changes to the ticket don't matter.
#[test]
fn rest_edit_of_a_comment_changed_since_is_a_conflict() {
    let fixture = ServerFixture::new();
    let mut api = ApiServer::new();
    routes::initialize(&mut api);
    let (_, task) = post(&api, "/api/tasks/add", &json!({"project": "QA", "title": "Edit conflict"}));
    let id = task["data"]["id"].as_str().unwrap().to_string();
    let update = |body: Value| {
        let mut request = json!({"id": id, "index": 0});
        request.as_object_mut().unwrap().extend(body.as_object().unwrap().clone());
        post(&api, "/api/tasks/comment/update", &request)
    };
    post(&api, "/api/tasks/comment", &json!({"id": id, "text": "old text"}));
    assert_eq!(update(json!({"text": "newer text"})).0, 200, "no expected_text: as before");

    let before = task_file(fixture.temp.path(), &id);
    let (status, refused) = update(json!({"text": "old text plus mine", "expected_text": "old text"}));
    assert_eq!(status, 409, "{refused}");
    assert_eq!(refused["error"]["code"], "CONFLICT", "{refused}");
    assert_eq!(task_file(fixture.temp.path(), &id), before, "file and history stay");
    assert_eq!(update(json!({"text": "x", "expected_text": 5})).0, 400);

    post(&api, "/api/tasks/comment", &json!({"id": id, "text": "another comment"}));
    post(&api, "/api/tasks/status", &json!({"id": id, "status": "InProgress"}));
    let (status, edited) = update(json!({"text": "mine", "expected_text": "newer text"}));
    assert_eq!(status, 200, "{edited}");
    assert_eq!(edited["data"]["comments"][0]["text"], "mine");
    assert_eq!(update(json!({"text": "again", "expected_text": null})).0, 200);
}

/// DEV-2310: the text the API returns is the one it compares, also where it
/// is built from a question's options, a choice or a review's findings.
#[test]
fn rest_edit_expects_the_text_as_returned() {
    let _fixture = ServerFixture::new();
    let mut api = ApiServer::new();
    routes::initialize(&mut api);
    let (_, task) = post(&api, "/api/tasks/add", &json!({"project": "QA", "title": "Edit built texts"}));
    let id = task["data"]["id"].as_str().unwrap().to_string();
    let question = json!({"options": [{"key": "a", "label": "Red"}, {"key": "b", "label": "Blue"}], "recommended": "b"});
    let (_, asked) = post(&api, "/api/tasks/comment", &json!({"id": id, "text": "Which color?", "question": question}));
    let to = &asked["data"]["comments"][0]["date"];
    post(&api, "/api/tasks/comment", &json!({"id": id, "answer": {"to": to, "choice": ["a"], "note": "Warmer."}}));
    let review = json!({"verdict": "block", "findings": [{"summary": "Too bright", "blocking": true}]});
    post(&api, "/api/tasks/comment", &json!({"id": id, "text": "Not yet.", "review": review}));

    for index in 0..3 {
        let (_, shown) = post(&api, "/api/tasks/comment/restore", &json!({"id": id, "index": index}));
        let comment = &shown["data"]["comments"][index];
        assert!(["question", "answer", "review"].iter().any(|kind| comment[kind].is_object()), "{comment}");
        let text = comment["text"].as_str().unwrap();
        let (status, edited) =
            post(&api, "/api/tasks/comment/update", &json!({"id": id, "index": index, "text": format!("{text} More"), "expected_text": text}));
        assert_eq!(status, 200, "{edited}");
    }
}
