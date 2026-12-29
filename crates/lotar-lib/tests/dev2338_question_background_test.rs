//! DEV-2338: a comment text given with `--question` is saved as its own
//! comment right before the question, in one write.
use crate::common;
use common::TestFixtures;
use common::cli::{Run, lotar_in};
use serde_json::Value;
use std::path::Path;

const ASK: [&str; 6] = ["--question", "Go?", "--option", "a: Yes", "--option", "b: No"];

fn lotar(dir: &Path) -> assert_cmd::Command {
    let mut cmd = lotar_in(dir);
    cmd.env("LOTAR_DEFAULT_REPORTER", "claude").env("LOTAR_IGNORE_HOME_CONFIG", "1");
    cmd
}

fn add(dir: &Path) -> String {
    let created: Value = serde_json::from_str(&lotar(dir).stdout_ok(&["--format", "json", "add", "Ask with background"])).unwrap();
    created["task"]["id"].as_str().unwrap().to_string()
}

fn comments(dir: &Path, id: &str) -> Vec<Value> {
    let listed: Value = serde_json::from_str(&lotar(dir).stdout_ok(&["--format", "json", "comment", id])).unwrap();
    listed["items"].as_array().unwrap().clone()
}

fn ask<'a>(id: &'a str, more: &[&'a str]) -> Vec<&'a str> {
    [&["comment", id], &ASK[..], more].concat()
}

fn refused(dir: &Path, args: &[&str], says: &str) {
    let out = lotar(dir).output_of(args);
    let stderr = String::from_utf8_lossy(&out.stderr).to_string();
    assert_eq!(out.status.code(), Some(1), "{args:?}: {stderr}");
    assert!(stderr.contains(says), "{args:?}: {stderr}");
}

#[test]
fn a_text_is_saved_before_the_question_however_it_is_given() {
    let tf = TestFixtures::new();
    let dir = tf.get_temp_path();
    let file = dir.join("background.md");
    std::fs::write(&file, "Background\n").unwrap();
    let ways: [&[&str]; 4] = [&["Background"], &["-m", "Background"], &["-F", file.to_str().unwrap()], &["-F", "-"]];
    for way in ways {
        let id = add(dir);
        let out = lotar(dir).args(ask(&id, way)).write_stdin("Background\n").output().unwrap();
        let stdout = String::from_utf8_lossy(&out.stdout);
        assert!(out.status.success(), "{way:?}: {}", String::from_utf8_lossy(&out.stderr));
        assert!(stdout.contains(&format!("Comment #1 and question #2 added to {id} (2 total)")), "{way:?}: {stdout}");
        let saved = comments(dir, &id);
        assert_eq!(saved.len(), 2, "{way:?}: {saved:?}");
        assert_eq!(saved[0]["text"], "Background");
        assert!(saved[0].get("question").is_none(), "{saved:?}");
        assert!(saved[1]["text"].as_str().unwrap().starts_with("Go?"), "{saved:?}");
        assert_eq!(saved[1]["question"]["options"].as_array().unwrap().len(), 2);

        lotar(dir).stdout_ok(&["comment", &id, "--answer", "a"]);
        assert_eq!(comments(dir, &id)[2]["answer"]["choice"][0], "a", "the question is the last open one");
    }
}

#[test]
fn json_names_both_and_a_question_alone_keeps_its_shape() {
    let tf = TestFixtures::new();
    let dir = tf.get_temp_path();
    let id = add(dir);
    let json = |args: &[&str]| -> Value { serde_json::from_str(&lotar(dir).stdout_ok(&[&["--format", "json"], args].concat())).unwrap() };

    let preview = json(&ask(&id, &["-m", "Background", "--dry-run"]));
    assert_eq!(preview["status"], "preview", "{preview}");
    assert_eq!(preview["background_comment"]["text"], "Background");
    assert_eq!(preview["added_comment"]["question"]["options"][0]["key"], "a");
    assert_eq!(preview["comments"], 2);
    let text = lotar(dir).stdout_ok(&ask(&id, &["-m", "Background", "--next", "merge", "--dry-run"]));
    for part in ["Background", "next: merge", "Go?", "- b: No"] {
        assert!(text.contains(part), "{part}: {text}");
    }
    refused(dir, &ask(&id, &["-m", "Background", "--dry-run", "--recommend", "z"]), "recommended 'z'");
    assert!(comments(dir, &id).is_empty(), "a dry run saves nothing");

    let both = json(&ask(&id, &["-m", "Background"]));
    assert_eq!(both["status"], "success", "{both}");
    assert_eq!(both["background_comment"]["text"], "Background");
    assert!(both["added_comment"]["question"].is_object(), "{both}");

    let alone = json(&["comment", &id, "--question", "Alone?", "--option", "a: Yes"]);
    let mut keys: Vec<&str> = alone.as_object().unwrap().keys().map(String::as_str).collect();
    keys.sort_unstable();
    assert_eq!(keys, ["action", "added_comment", "comments", "project", "status", "task_id"], "{alone}");
    assert_eq!(comments(dir, &id).len(), 3);
}

#[test]
fn report_options_go_on_the_text_and_need_it() {
    let tf = TestFixtures::new();
    let dir = tf.get_temp_path();
    let id = add(dir);
    let report = ["--commit", "5b7385dc: Work", "--dropped", "abcd1234: Blocked", "--check", "npm test=passed", "--next", "merge"];
    for option in report.chunks(2) {
        refused(dir, &ask(&id, option), "need a text next to --question");
    }
    assert!(comments(dir, &id).is_empty());

    lotar(dir).stdout_ok(&ask(&id, &[&["-m", "Background"], &report[..]].concat()));
    let saved = comments(dir, &id);
    assert_eq!(saved.len(), 2, "{saved:?}");
    let stored = &saved[0]["report"];
    assert_eq!(stored["commits"][0]["hash"], "5b7385dc", "{saved:?}");
    assert_eq!(stored["dropped"][0]["hash"], "abcd1234");
    assert_eq!(stored["checks"][0]["result"], "passed");
    assert_eq!(stored["next"], "merge");
    assert!(saved[1].get("report").is_none(), "{saved:?}");
}

#[test]
fn a_refused_question_saves_no_text() {
    let tf = TestFixtures::new();
    let dir = tf.get_temp_path();
    let id = add(dir);
    let bad: [(&[&str], &str); 4] = [
        (&["--option", "no label"], "--option 'no label'"),
        (&["--option", "a: Again"], "used twice"),
        (&["--set", "a:status=Nope"], "Nope"),
        (&["--recommend", "z"], "recommended 'z'"),
    ];
    for (more, says) in bad {
        refused(dir, &ask(&id, &[&["-m", "Background"], more].concat()), says);
    }
    for blank in [&["-F", "-"][..], &["-m", " "], &[""]] {
        refused(dir, &ask(&id, blank), "its text is empty. Leave the text out to ask the question alone.");
    }
    assert!(comments(dir, &id).is_empty(), "nothing was saved");

    lotar(dir).stdout_ok(&ask(&id, &[]));
    let again = lotar(dir).stdout_ok(&ask(&id, &["-m", "Background"]));
    assert!(again.contains("has this question open since") && again.contains("text was not saved either"), "{again}");
    assert_eq!(comments(dir, &id).len(), 1);
}

/// `--edit` and `--delete` take a comment's date, and `open_question` hands
/// out the question's.
#[test]
fn the_question_is_edited_and_withdrawn_by_its_own_date() {
    let tf = TestFixtures::new();
    let dir = tf.get_temp_path();
    let id = add(dir);
    lotar(dir).stdout_ok(&ask(&id, &["-m", "Background"]));
    let again: Value = serde_json::from_str(&lotar(dir).stdout_ok(&[&["--format", "json"], &ask(&id, &["-m", "Background"])[..]].concat())).unwrap();
    let date = again["open_question"].as_str().unwrap();
    let saved = comments(dir, &id);
    assert_eq!(saved[1]["date"], date);
    assert!(saved[0]["date"].as_str().unwrap() < date, "the text comes first: {saved:?}");

    lotar(dir).stdout_ok(&["comment", &id, "--edit", date, "Go now?"]);
    let edited = comments(dir, &id);
    assert_eq!(edited[0]["text"], "Background");
    assert!(edited[1]["text"].as_str().unwrap().starts_with("Go now?"), "{edited:?}");

    let deleted = lotar(dir).stdout_ok(&["comment", &id, "--delete", date]);
    assert!(deleted.contains("Comment #2 deleted"), "{deleted}");
    let left = comments(dir, &id);
    assert_eq!(left.len(), 1, "{left:?}");
    assert_eq!(left[0]["text"], "Background");
}

#[cfg(unix)]
#[test]
fn a_failed_write_saves_neither() {
    use std::os::unix::fs::PermissionsExt;
    let tf = TestFixtures::new();
    let dir = tf.get_temp_path();
    let id = add(dir);
    let (project, number) = id.split_once('-').unwrap();
    let folder = dir.join(".tasks").join(project);
    let file = folder.join(format!("{number}.yml"));
    let before = std::fs::read_to_string(&file).unwrap();
    std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(0o555)).unwrap();
    let out = lotar(dir).output_of(&ask(&id, &["-m", "Background"]));
    std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(0o755)).unwrap();
    assert_eq!(out.status.code(), Some(1), "{}", String::from_utf8_lossy(&out.stdout));
    assert_eq!(std::fs::read_to_string(&file).unwrap(), before);
}

#[test]
fn comment_rules_see_each_comment_once_in_order() {
    let tf = TestFixtures::new();
    let dir = tf.get_temp_path();
    std::fs::write(
        tf.tasks_root.join("automation.yml"),
        "automation:\n  rules:\n    - name: Echo\n      on:\n        commented:\n          comment: \"saw ${{comment.text}}\"\n",
    )
    .unwrap();
    let id = add(dir);
    let both: Value = serde_json::from_str(&lotar(dir).stdout_ok(&[&["--format", "json"], &ask(&id, &["-m", "Background"])[..]].concat())).unwrap();
    assert_eq!(both["background_comment"]["text"], "Background", "{both}");
    let texts: Vec<String> =
        comments(dir, &id).iter().map(|comment| comment["text"].as_str().unwrap().lines().next().unwrap_or_default().to_string()).collect();
    assert_eq!(texts, ["Background", "Go?", "saw Background", "saw Go?"]);
}

/// The CLI hands both comments to a running `lotar serve` in one request.
#[cfg(unix)]
#[test]
fn both_are_saved_through_a_running_instance() {
    use crate::dev1030_writes_through_instance_test::{lotar as sender, serve, workspace};
    let ws = workspace();
    std::fs::write(
        ws.fixtures.tasks_root.join("automation.yml"),
        "automation:\n  rules:\n    - name: Echo\n      on:\n        commented:\n          comment: \"saw ${{comment.text}}\"\n",
    )
    .unwrap();
    let _server = serve(&ws);
    let bad = sender(&ws).args(ask("TEST-1", &["-m", "Background", "--recommend", "z"])).output().unwrap();
    assert_eq!(bad.status.code(), Some(1), "{}", String::from_utf8_lossy(&bad.stdout));

    let out = sender(&ws).args(["--verbose", "--format", "json"]).args(ask("TEST-1", &["-m", "Background", "--next", "merge"])).output().unwrap();
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success() && stderr.contains("Writing through the running instance at"), "{stderr}");
    let both: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(both["background_comment"]["report"]["next"], "merge", "{both}");
    assert!(both["added_comment"]["question"].is_object(), "{both}");
    let listed: Value = serde_json::from_str(&sender(&ws).text_ok(&["--format", "json", "comment", "TEST-1"])).unwrap();
    let texts: Vec<&str> =
        listed["items"].as_array().unwrap().iter().map(|comment| comment["text"].as_str().unwrap().lines().next().unwrap_or_default()).collect();
    assert_eq!(texts, ["Background", "Go?", "saw Background", "saw Go?"]);
}
