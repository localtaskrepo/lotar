//! DEV-488: question comments with options, and answers that record the
//! choice and set the ticket's fields, on every surface.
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

fn task_file(dir: &Path, id: &str) -> std::path::PathBuf {
    let (prefix, number) = id.split_once('-').unwrap();
    dir.join(".tasks").join(prefix).join(format!("{number}.yml"))
}

#[test]
fn cli_asks_answers_and_applies_the_option_set() {
    let tf = TestFixtures::new();
    let dir = tf.get_temp_path();
    let created: Value = serde_json::from_str(&lotar(dir, "claude").stdout_ok(&["--format", "json", "add", "Pick one"])).unwrap();
    let id = created["task"]["id"].as_str().unwrap().to_string();

    let asked: Value = serde_json::from_str(&lotar(dir, "claude").stdout_ok(&[
        "--format",
        "json",
        "comment",
        &id,
        "--question",
        "Which approach?",
        "--option",
        "a: Keep it",
        "--option",
        "b: Hand it to bob",
        "--set",
        "b:assignee=bob",
        "--set",
        "b:status=InProgress",
        "--set",
        "b:tags=handed,over",
        "--recommend",
        "b",
    ]))
    .unwrap();
    let question = &asked["added_comment"];
    assert_eq!(question["question"]["recommended"], "b", "{asked}");
    assert_eq!(question["question"]["options"][1]["set"]["assignee"], "bob");
    assert!(question["text"].as_str().unwrap().contains("- b: Hand it to bob (recommended)"), "text keeps the options in prose: {question}");

    let shown = lotar(dir, "claude").stdout_ok(&["show", &id]);
    assert!(shown.contains("[open question] claude: Which approach?"), "{shown}");
    assert!(lotar(dir, "claude").stdout_ok(&["list", "--has", "question"]).contains(&id));
    assert!(lotar(dir, "claude").stdout_ok(&["list", "has:question"]).contains(&id), "the query syntax filters too");

    let wrong = lotar(dir, "mallox").output_of(&["comment", &id, "--answer", "c"]);
    assert!(!wrong.status.success());
    assert!(String::from_utf8_lossy(&wrong.stderr).contains("not an option"), "{}", String::from_utf8_lossy(&wrong.stderr));

    let answered: Value = serde_json::from_str(&lotar(dir, "mallox").stdout_ok(&["--format", "json", "comment", &id, "--answer", "B", "go ahead"])).unwrap();
    let answer = &answered["added_comment"];
    assert_eq!(answer["author"], "mallox", "{answered}");
    assert_eq!(answer["answer"]["choice"], json!(["b"]));
    assert_eq!(answer["answer"]["to"], question["date"]);
    assert_eq!(answer["text"], "Answer: b (Hand it to bob)\n\ngo ahead");

    let task: Value = serde_json::from_str(&lotar(dir, "claude").stdout_ok(&["--format", "json", "show", &id])).unwrap();
    let task = task.get("task").unwrap_or(&task);
    assert_eq!(task["assignee"], "bob", "{task}");
    assert_eq!(task["status"], "InProgress");
    assert_eq!(task["tags"], json!(["handed", "over"]));
    let last = task["history"].as_array().unwrap().last().unwrap();
    assert_eq!(last["actor"], "mallox", "the answerer changed the fields: {last}");

    assert!(!lotar(dir, "claude").stdout_ok(&["list", "--has", "question"]).contains(&id), "an answered question is not open");
    let again = lotar(dir, "mallox").output_of(&["comment", &id, "--answer", "a"]);
    assert!(!again.status.success(), "no open question is left to answer");
}

#[test]
fn cli_refuses_option_sets_it_cannot_apply() {
    let tf = TestFixtures::new();
    let dir = tf.get_temp_path();
    let created: Value = serde_json::from_str(&lotar(dir, "claude").stdout_ok(&["--format", "json", "add", "Refuse"])).unwrap();
    let id = created["task"]["id"].as_str().unwrap().to_string();
    for set in ["a:run=rm -rf /", "a:status=Nope", "z:status=Done"] {
        let out = lotar(dir, "claude").output_of(&["comment", &id, "--question", "Q?", "--option", "a: A", "--set", set]);
        assert!(!out.status.success(), "{set} must be refused");
    }
    let stored = std::fs::read_to_string(task_file(dir, &id)).unwrap();
    assert!(!stored.contains("comments:"), "nothing was asked:\n{stored}");
}

#[test]
fn cli_free_text_answer_and_old_yaml_round_trip() {
    let tf = TestFixtures::new();
    let dir = tf.get_temp_path();
    let created: Value = serde_json::from_str(&lotar(dir, "claude").stdout_ok(&["--format", "json", "add", "Old yaml"])).unwrap();
    let id = created["task"]["id"].as_str().unwrap().to_string();
    let file = task_file(dir, &id);
    let mut yaml = std::fs::read_to_string(&file).unwrap();
    yaml.push_str("comments:\n- date: 2026-01-01T00:00:00Z\n  text: old note\n  mood: newer-tool key\n");
    std::fs::write(&file, &yaml).unwrap();

    lotar(dir, "claude").stdout_ok(&["comment", &id, "--question", "When?", "--option", "week: In a week", "--option", "ask: When you ask"]);
    lotar(dir, "mallox").stdout_ok(&["comment", &id, "--answer", "--", "Next month"]);
    let stored = std::fs::read_to_string(&file).unwrap();
    assert!(stored.contains("- date: 2026-01-01T00:00:00Z\n  text: old note\n  mood: newer-tool key\n"), "the old comment is unchanged:\n{stored}");
    assert!(stored.contains("note: Next month"), "{stored}");
    assert!(!stored.contains("choice:"), "a free-text answer chooses nothing:\n{stored}");
}

struct ServerFixture {
    root: std::path::PathBuf,
    _temp: tempfile::TempDir,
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
        Self { root, _temp: temp, _env: env }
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

fn question_body(id: &str) -> Value {
    json!({
        "id": id,
        "text": "Rework or close?",
        "question": {
            "options": [
                {"key": "rework", "label": "Rework it", "set": {"status": "InProgress"}},
                {"key": "close", "label": "Close it", "set": {"status": "Done"}}
            ],
            "recommended": "rework"
        }
    })
}

#[test]
fn rest_asks_and_answers_and_automation_sees_the_choice() {
    let fixture = ServerFixture::new();
    std::fs::write(
        fixture.root.join("automation.yml"),
        "automation:\n  rules:\n    - name: Closed by answer\n      when:\n        comment: { answer: close }\n      on:\n        commented:\n          comment: \"Chose ${{comment.choice}}\"\n",
    )
    .unwrap();
    let mut api = ApiServer::new();
    routes::initialize(&mut api);
    let (_, task) = post(&api, "/api/tasks/add", &json!({"project": "QA", "title": "REST question"}));
    let id = task["data"]["id"].as_str().unwrap().to_string();

    let (status, refused) =
        post(&api, "/api/tasks/comment", &json!({"id": id, "text": "Q?", "question": {"options": [{"key": "a", "label": "A", "set": {"run": "ls"}}]}}));
    assert_eq!(status, 400, "{refused}");

    let (status, asked) = post(&api, "/api/tasks/comment", &question_body(&id));
    assert_eq!(status, 200, "{asked}");
    let question = &asked["data"]["comments"][0];
    assert_eq!(question["question"]["options"][1]["set"]["status"], "Done", "{asked}");
    assert!(question["question"].get("multiple").is_none(), "defaults stay out of the stored question: {question}");

    let (status, answered) = post(&api, "/api/tasks/comment", &json!({"id": id, "answer": {"choice": "close"}, "text": "done here"}));
    assert_eq!(status, 200, "{answered}");
    let task = &answered["data"];
    assert_eq!(task["status"], "Done", "{task}");
    let comments = task["comments"].as_array().unwrap();
    assert_eq!(comments[1]["answer"]["choice"], json!(["close"]));
    assert_eq!(comments[1]["answer"]["note"], "done here");
    assert_eq!(comments.last().unwrap()["text"], "Chose close", "the commented rule saw the answer: {task}");
}

fn mcp_result(resp: &Value) -> Value {
    let text = resp["result"]["content"][0]["text"].as_str().unwrap_or_else(|| panic!("{resp}"));
    serde_json::from_str(text).unwrap()
}

#[test]
fn mcp_asks_and_answers() {
    let _fixture = ServerFixture::new();
    let created = mcp_result(&tool_call(1, "task_create", &json!({"project": "QA", "title": "MCP question"})));
    let id = created["task"]["id"].as_str().unwrap().to_string();

    let asked = mcp_result(&tool_call(2, "task_comment_add", &question_body(&id)));
    let date = asked["task"]["comments"][0]["date"].as_str().unwrap().to_string();

    let two = tool_call(3, "task_comment_add", &json!({"id": id, "answer": {"choice": ["rework", "close"]}}));
    assert_eq!(two["error"]["code"], -32602, "one option only: {two}");

    let answered = mcp_result(&tool_call(4, "task_comment_add", &json!({"id": id, "answer": {"to": date, "choice": "rework"}})));
    assert_eq!(answered["task"]["status"], "InProgress", "{answered}");
    assert_eq!(answered["task"]["comments"][1]["answer"]["to"], date);
}

#[test]
fn rejected_answer_keeps_question_open_and_task_unchanged() {
    let tf = TestFixtures::new();
    let dir = tf.get_temp_path();
    let created: Value = serde_json::from_str(&lotar(dir, "claude").stdout_ok(&["--format", "json", "add", "Retry routing"])).unwrap();
    let id = created["task"]["id"].as_str().unwrap();
    lotar(dir, "claude").stdout_ok(&["comment", id, "--question", "Who?", "--option", "a: Assign outsider", "--set", "a:assignee=outsider"]);
    let project = id.split_once('-').unwrap().0;
    let config = dir.join(".tasks").join(project).join("config.yml");
    std::fs::write(&config, "members: [claude, mallox]\nstrict_members: true\nauto.populate_members: false\n").unwrap();
    let path = task_file(dir, id);
    let before = std::fs::read(&path).unwrap();
    let out = lotar(dir, "mallox").output_of(&["comment", id, "--answer", "a"]);
    assert!(!out.status.success(), "{}", String::from_utf8_lossy(&out.stdout));
    assert_eq!(std::fs::read(&path).unwrap(), before, "failed routing must not close the question");
    lotar(dir, "mallox").stdout_ok(&["comment", id, "--answer", "--", "Let me decide later"]);
}

/// An option sets only tags `lotar edit --tag` accepts too (DEV-1685).
#[test]
fn option_tags_outside_the_project_are_refused_when_asked_and_answered() {
    let tf = TestFixtures::new();
    let dir = tf.get_temp_path();
    let created: Value = serde_json::from_str(&lotar(dir, "claude").stdout_ok(&["--format", "json", "add", "Tag it"])).unwrap();
    let id = created["task"]["id"].as_str().unwrap();
    let ask = |prompt: &'static str, set: &'static str| ["comment", id, "--question", prompt, "--option", "a: A", "--set", set];
    let refused = |reporter: &str, args: &[&str]| {
        let out = lotar(dir, reporter).output_of(args);
        let stderr = String::from_utf8_lossy(&out.stderr).into_owned();
        assert!(!out.status.success(), "{args:?} must be refused");
        assert!(stderr.contains("Tag 'bogus' is not allowed in this project. Valid tags: frontend, backend."), "{stderr}");
        stderr
    };

    // Any tag is allowed by default, so this question is stored.
    lotar(dir, "claude").stdout_ok(&ask("Old?", "a:tags=frontend,bogus"));
    let project = id.split_once('-').unwrap().0;
    std::fs::write(dir.join(".tasks").join(project).join("config.yml"), "issue.tags: [frontend, backend]\n").unwrap();
    let path = task_file(dir, id);
    let before = std::fs::read(&path).unwrap();

    refused("mallox", &["comment", id, "--answer", "a"]);
    assert!(refused("claude", &ask("New?", "a:tags=backend,bogus")).contains("option 'a'"), "the option is named");
    refused("claude", &["edit", id, "--tag", "bogus"]);
    assert_eq!(std::fs::read(&path).unwrap(), before, "nothing was asked, answered or tagged");

    lotar(dir, "mallox").stdout_ok(&["comment", id, "--answer", "--", "Neither"]);
    lotar(dir, "claude").stdout_ok(&ask("Listed?", "a:tags=backend"));
    lotar(dir, "mallox").stdout_ok(&["comment", id, "--answer", "a"]);
    let shown: Value = serde_json::from_str(&lotar(dir, "claude").stdout_ok(&["--format", "json", "show", id])).unwrap();
    assert_eq!(shown.get("task").unwrap_or(&shown)["tags"], json!(["backend"]), "{shown}");

    // `tags=` clears the tags; no tag is checked.
    lotar(dir, "claude").stdout_ok(&ask("Clear?", "a:tags="));
    lotar(dir, "mallox").stdout_ok(&["comment", id, "--answer", "a"]);
    assert!(!lotar(dir, "claude").stdout_ok(&["show", id]).contains("Tags:"), "the tags are cleared");
}

/// DEV-2049: null in an option's `set` clears the field, as an empty value does.
#[test]
fn an_option_clears_the_fields_it_sets_to_null() {
    let _fixture = ServerFixture::new();
    let mut api = ApiServer::new();
    routes::initialize(&mut api);
    let sets = [
        json!({"assignee": null, "due_date": null, "effort": null, "tags": null, "priority": "High"}),
        json!({"assignee": "", "due_date": "", "effort": "", "tags": [], "priority": "High"}),
    ];
    for set in sets {
        let (status, task) = post(
            &api,
            "/api/tasks/add",
            &json!({"project": "QA", "title": "Let go", "assignee": "alice", "reporter": "bob", "due_date": "2030-01-02", "effort": "2h", "tags": ["seed"]}),
        );
        assert!(status < 300, "{task}");
        let id = task["data"]["id"].as_str().unwrap().to_string();
        let options = json!([
            {"key": "free", "label": "Free it", "set": set},
            {"key": "raise", "label": "Raise it", "set": {"priority": "High"}},
            {"key": "orphan", "label": "Drop the reporter", "set": {"reporter": null}}
        ]);
        let ask = |text: &str| json!({"id": id, "text": text, "question": {"options": options}});
        let answer = |key: &str| {
            let (status, answered) = post(&api, "/api/tasks/comment", &json!({"id": id, "answer": {"choice": key}}));
            assert_eq!(status, 200, "{answered}");
            answered["data"].clone()
        };

        let (status, asked) = post(&api, "/api/tasks/comment", &ask("One?"));
        assert_eq!(status, 200, "{asked}");
        assert_eq!(asked["data"]["comments"][0]["question"]["options"][0]["set"]["assignee"], "", "{asked}");
        let kept = answer("raise");
        assert_eq!((&kept["assignee"], &kept["reporter"], &kept["tags"]), (&json!("alice"), &json!("bob"), &json!(["seed"])), "a key left out: {kept}");
        assert_eq!((&kept["priority"], &kept["effort"]), (&json!("High"), &task["data"]["effort"]), "{kept}");

        assert_eq!(post(&api, "/api/tasks/comment", &ask("Two?")).0, 200);
        let cleared = answer("free");
        assert!(["assignee", "due_date", "effort"].iter().all(|field| cleared[field].is_null()), "{cleared}");
        assert!(cleared["tags"].as_array().is_none_or(Vec::is_empty), "{cleared}");
        assert_eq!(cleared["reporter"], "bob", "{cleared}");

        assert_eq!(post(&api, "/api/tasks/comment", &ask("Three?")).0, 200);
        let orphan = answer("orphan");
        assert!(orphan["reporter"].is_null(), "{orphan}");
    }
}

/// DEV-2049: every ticket has a status, priority and type, so asking refuses
/// null for them, with the message an empty value gets.
#[test]
fn an_option_cannot_empty_a_required_field() {
    let _fixture = ServerFixture::new();
    let mut api = ApiServer::new();
    routes::initialize(&mut api);
    let (_, task) = post(&api, "/api/tasks/add", &json!({"project": "QA", "title": "Keep"}));
    let id = task["data"]["id"].as_str().unwrap().to_string();
    for field in ["status", "priority", "type"] {
        let ask = |value: Value| {
            let set = Value::Object([(field.to_string(), value)].into_iter().collect());
            post(&api, "/api/tasks/comment", &json!({"id": id, "text": "Q?", "question": {"options": [{"key": "a", "label": "A", "set": set}]}}))
        };
        let (status, refused) = ask(Value::Null);
        assert_eq!(status, 400, "{field}: {refused}");
        assert!(refused.to_string().contains("option 'a'"), "{field}: {refused}");
        assert_eq!(refused, ask(json!("")).1, "{field}");
    }
}

/// DEV-2161: the tags of all chosen options reach the ticket; of a field with
/// one value, the last chosen option's in the question's order.
#[test]
fn several_chosen_options_join_their_tags() {
    let tf = TestFixtures::new();
    let dir = tf.get_temp_path();
    let created: Value = serde_json::from_str(&lotar(dir, "claude").stdout_ok(&["--format", "json", "add", "Areas", "--tag", "old"])).unwrap();
    let id = created["task"]["id"].as_str().unwrap();
    let answered = |choice: &str| {
        let mut ask = vec!["comment", id, "--question", "Which areas?", "--multiple"];
        for option in ["x: X", "y: Y", "none: No tags", "blank: No tags either", "plain: Sets no tags"] {
            ask.extend(["--option", option]);
        }
        for set in ["x:tags=foo,both", "x:priority=High", "y:tags=both,bar", "y:priority=Low", "none:tags=", "blank:tags=", "plain:priority=Medium"] {
            ask.extend(["--set", set]);
        }
        lotar(dir, "claude").stdout_ok(&ask);
        lotar(dir, "mallox").stdout_ok(&["comment", id, "--answer", choice]);
        let shown: Value = serde_json::from_str(&lotar(dir, "claude").stdout_ok(&["--format", "json", "show", id])).unwrap();
        let task = shown.get("task").unwrap_or(&shown);
        let tags: Vec<String> = task["tags"].as_array().into_iter().flatten().map(|tag| tag.as_str().unwrap().to_string()).collect();
        (tags.join(","), task["priority"].as_str().unwrap().to_string())
    };
    // The question's order counts, not the answer's.
    for (choice, tags, priority) in [
        ("y,x", "foo,both,bar", "Low"),
        ("x", "foo,both", "High"),
        ("y,none", "both,bar", "Low"),
        ("x,plain", "foo,both", "Medium"),
        ("none,blank", "", "Medium"),
    ] {
        assert_eq!(answered(choice), (tags.to_string(), priority.to_string()), "{choice}");
    }
}

/// DEV-2161: REST joins the chosen options' tags too.
#[test]
fn rest_joins_the_tags_of_several_chosen_options() {
    let _fixture = ServerFixture::new();
    let mut api = ApiServer::new();
    routes::initialize(&mut api);
    let (_, task) = post(&api, "/api/tasks/add", &json!({"project": "QA", "title": "Areas", "tags": ["old"]}));
    let id = task["data"]["id"].as_str().unwrap().to_string();
    let options = json!([
        {"key": "x", "label": "X", "set": {"tags": ["foo"]}},
        {"key": "y", "label": "Y", "set": {"tags": ["bar", "foo"]}},
        {"key": "none", "label": "No tags", "set": {"tags": null}}
    ]);
    let (status, asked) = post(&api, "/api/tasks/comment", &json!({"id": id, "text": "Which?", "question": {"options": options, "multiple": true}}));
    assert_eq!(status, 200, "{asked}");
    let (status, answered) = post(&api, "/api/tasks/comment", &json!({"id": id, "answer": {"choice": ["x", "y", "none"]}}));
    assert_eq!(status, 200, "{answered}");
    assert_eq!(answered["data"]["tags"], json!(["foo", "bar"]), "{answered}");
}
