//! DEV-1583: `lotar list --all-repos` lists this folder and every registered
//! repo as one result.
use crate::common;
use common::cli::{Run, lotar_in};
use serde_json::Value;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

fn lotar_at(tasks: &Path) -> assert_cmd::Command {
    let mut cmd = lotar_in(tasks.parent().unwrap());
    cmd.env("LOTAR_TEST_MODE", "1").env_remove("LOTAR_TASKS_DIR").arg("--tasks-dir").arg(tasks);
    cmd
}

fn list_json(tasks: &Path, args: &[&str]) -> Value {
    lotar_at(tasks).json_ok(&[&["--format", "json", "list", "--all-repos"], args].concat())
}

/// `repo/ID` of every listed task, in order.
fn listed(json: &Value) -> Vec<String> {
    let text = |task: &Value, key: &str| task[key].as_str().unwrap_or_else(|| panic!("no {key}: {task}")).to_string();
    json["tasks"].as_array().unwrap().iter().map(|task| format!("{}/{}", text(task, "repo"), text(task, "id"))).collect()
}

fn found(tasks: &Path, args: &[&str]) -> Vec<String> {
    listed(&list_json(tasks, args))
}

/// Every file below `root` with its content.
fn files(root: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
    let mut found = BTreeMap::new();
    for entry in std::fs::read_dir(root).unwrap().flatten() {
        let path = entry.path();
        if path.is_dir() {
            found.extend(files(&path));
        } else {
            found.insert(path.clone(), std::fs::read(&path).unwrap());
        }
    }
    found
}

fn sandbox() -> tempfile::TempDir {
    tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap()
}

fn folder(sandbox: &Path, repo: &str, config: &str) -> PathBuf {
    let tasks = sandbox.join(repo).join(".tasks");
    std::fs::create_dir_all(&tasks).unwrap();
    std::fs::write(tasks.join("config.yml"), config).unwrap();
    tasks
}

/// A ticket last changed on `day` of January 2026.
fn ticket(tasks: &Path, id: &str, title: &str, status: &str, priority: &str, day: u32) {
    let (project, number) = id.rsplit_once('-').unwrap();
    std::fs::create_dir_all(tasks.join(project)).unwrap();
    let at = format!("2026-01-{day:02}T00:00:00Z");
    let yaml = format!("title: {title}\nstatus: {status}\npriority: {priority}\ntype: Bug\neffort: 2h\ncreated: {at}\nmodified: {at}\n");
    std::fs::write(tasks.join(project).join(format!("{number}.yml")), yaml).unwrap();
}

/// `app` registers itself, `web` twice and `ops`; `web` and `ops` each know a
/// status the others lack, and `ops` holds an APP-1 of its own.
fn repos(sandbox: &Path) -> (PathBuf, PathBuf, PathBuf) {
    let app = folder(
        sandbox,
        "app",
        "default:\n  project: APP\nissue:\n  states: [Todo, Done]\nrepos:\n  main: ../app\n  ops: ../ops\n  web: ../web\n  web-again: ../web/.tasks\n",
    );
    let web = folder(sandbox, "web", "default:\n  project: WEB\nissue:\n  states: [Todo, Shipped]\n");
    let ops = folder(sandbox, "ops", "issue:\n  states: [Todo, Waiting]\n  priorities: [Low, High, Urgent]\n");
    ticket(&app, "APP-1", "Login redirect", "Todo", "Low", 1);
    ticket(&app, "APP-2", "Unrelated", "Done", "High", 5);
    ticket(&web, "WEB-1", "Login page", "Shipped", "High", 4);
    ticket(&ops, "APP-1", "Login login login", "Waiting", "Urgent", 3);
    ticket(&ops, "OPS-1", "Proxy login", "Todo", "Low", 2);
    (app, web, ops)
}

#[test]
fn lists_every_folder_once_in_one_order_with_one_total_and_page_size() {
    let sandbox = sandbox();
    let (app, _, _) = repos(sandbox.path());
    let before = files(sandbox.path());
    let all = list_json(&app, &[]);
    assert_eq!(listed(&all), ["main/APP-2", "web/WEB-1", "ops/APP-1", "ops/OPS-1", "main/APP-1"]);
    assert_eq!(all["total"], 5);
    assert_eq!(all["warnings"], serde_json::json!([]));

    let page = list_json(&app, &["login", "--page-size", "2", "--page", "2", "--sum", "effort"]);
    assert_eq!(listed(&page), ["ops/OPS-1", "main/APP-1"]);
    assert_eq!((&page["total"], &page["total_pages"], &page["sums"][0]["hours"]), (&4.into(), &2.into(), &8.0.into()));

    // Priorities only `ops` has rank after this folder's.
    let by_priority = found(&app, &["--sort-by", "priority"]);
    assert_eq!(by_priority[0], "ops/APP-1");
    // Each APP-1 is scored by its own text.
    let by_relevance = found(&app, &["title:/^login redirect$/", "--sort-by", "relevance"]);
    assert_eq!(by_relevance, ["main/APP-1"]);
    assert_eq!(files(sandbox.path()), before, "a listing changes no file");
}

#[test]
fn text_names_the_repo_and_output_without_the_flag_does_not() {
    let sandbox = sandbox();
    let (app, web, _) = repos(sandbox.path());
    let text = lotar_at(&app).stdout_ok(&["list", "--all-repos", "login"]);
    assert!(text.contains("OPS-1 - Proxy login [Todo] (Low) | type: Bug | assignee: unassigned | repo: ops | effort: 2h"), "{text}");
    assert!(text.contains("of 4,"), "{text}");

    let text = lotar_at(&app).text_ok(&["list"]);
    assert!(text.contains("APP-1") && !text.contains("repo") && !text.contains("WEB-1"), "{text}");
    let json = lotar_at(&app).json_ok(&["--format", "json", "list"]);
    assert_eq!(json["total"], 2);
    assert!(json.get("warnings").is_none() && json["tasks"][0].get("repo").is_none(), "{json}");

    // `web` registers no repo: it is the current folder, and says it is the only one.
    let alone = list_json(&web, &[]);
    assert_eq!(listed(&alone), ["./WEB-1"]);
    assert!(alone["warnings"][0].as_str().unwrap().contains("this folder only"), "{alone}");
    let output = lotar_at(&web).succeeds(&["list", "--all-repos"]);
    assert!(String::from_utf8_lossy(&output.stderr).contains("this folder only"));
}

#[test]
fn a_value_one_repo_lacks_matches_nothing_there_and_one_no_repo_has_is_an_error() {
    let sandbox = sandbox();
    let (app, _, _) = repos(sandbox.path());
    assert_eq!(found(&app, &["status:shipped"]), ["web/WEB-1"]);
    assert_eq!(found(&app, &["status:shipped,waiting"]), ["web/WEB-1", "ops/APP-1"]);
    assert_eq!(found(&app, &["priority:urgent"]), ["ops/APP-1"]);
    assert!(found(&app, &["status:shipped", "priority:urgent"]).is_empty());
    assert_eq!(found(&app, &["-status:shipped", "-status:done"]), ["ops/APP-1", "ops/OPS-1", "main/APP-1"]);
    // Next to a known value or excluded, it is no error (DEV-1776).
    assert_eq!(found(&app, &["status:todo,bogus"]), ["ops/OPS-1", "main/APP-1"]);
    assert_eq!(found(&app, &["-status:bogus"]).len(), 5);
    for (query, error) in
        [("status:bogus", "Status validation failed"), ("priority:bogus", "Priority validation failed"), ("type:bogus", "Task type validation failed")]
    {
        let (ok, text) = lotar_at(&app).text(&["list", "--all-repos", query]);
        assert!(!ok && text.contains(error), "{query}: {text}");
    }
}

#[test]
fn a_type_only_another_project_of_a_repo_has_is_found_there() {
    let sandbox = sandbox();
    let (app, web, _) = repos(sandbox.path());
    ticket(&web, "LAB-1", "Trial", "Todo", "Low", 9);
    std::fs::write(web.join("LAB/config.yml"), "issue:\n  types: [Experiment]\n").unwrap();
    let file = web.join("LAB/1.yml");
    std::fs::write(&file, std::fs::read_to_string(&file).unwrap().replace("type: Bug", "type: Experiment")).unwrap();
    assert_eq!(found(&app, &["type:experiment"]), ["web/LAB-1"]);
}

#[test]
fn a_repo_that_is_missing_or_broken_is_named_and_the_others_are_listed() {
    let sandbox = sandbox();
    std::fs::write(sandbox.path().join("file"), "").unwrap();
    std::fs::create_dir_all(sandbox.path().join("plain")).unwrap();
    // Next to `plain`, but registered nowhere: its tickets are not `plain`'s.
    ticket(&folder(sandbox.path(), "private", ""), "PRV-1", "Private", "Todo", "Low", 3);
    let app = folder(sandbox.path(), "app", "repos:\n  gone: ../missing\n  file: ../file\n  plain: ../plain\n  web: ../web\n");
    let web = folder(sandbox.path(), "web", "");
    ticket(&app, "APP-1", "Here", "Todo", "Low", 1);
    ticket(&web, "WEB-1", "There", "Todo", "Low", 2);

    let json = list_json(&app, &[]);
    assert_eq!(listed(&json), ["web/WEB-1", "./APP-1"]);
    let warnings: Vec<&str> = json["warnings"].as_array().unwrap().iter().filter_map(Value::as_str).collect();
    assert_eq!(warnings.len(), 3, "{warnings:?}");
    for repo in ["'gone'", "'file'", "'plain'"] {
        assert!(warnings.iter().any(|warning| warning.contains(repo)), "{repo}: {warnings:?}");
    }
    let (found_it, text) = lotar_at(&app).text(&["list", "--all-repos", "--project", "PRV"]);
    assert!(!found_it && text.contains("Project 'PRV' not found") && !text.contains("Private"), "{text}");
    // Tickets `plain` holds itself are listed, still without its neighbor's.
    ticket(&sandbox.path().join("plain"), "PLN-1", "Own", "Todo", "Low", 4);
    assert_eq!(found(&app, &[]), ["plain/PLN-1", "web/WEB-1", "./APP-1"]);
    // Also when it has a `config.yml`, which may be another tool's.
    std::fs::write(sandbox.path().join("plain/config.yml"), "title: Site\n").unwrap();
    assert_eq!(found(&app, &[]), ["plain/PLN-1", "web/WEB-1", "./APP-1"]);

    let output = lotar_at(&app).succeeds(&["list", "--all-repos"]);
    let (stdout, stderr) = (String::from_utf8_lossy(&output.stdout), String::from_utf8_lossy(&output.stderr));
    assert!(stderr.contains("'gone'") && stderr.contains("missing") && !stdout.contains("'gone'"), "{stdout}\n{stderr}");
    assert!(stdout.contains("WEB-1") && stdout.contains("APP-1"), "{stdout}");
}

#[test]
fn a_repo_with_a_broken_config_is_named_also_when_only_it_holds_the_project() {
    let sandbox = sandbox();
    let (app, web, _) = repos(sandbox.path());
    std::fs::write(web.join("config.yml"), "issue: [\n").unwrap();
    assert_eq!(found(&app, &["login"]), ["ops/APP-1", "ops/OPS-1", "main/APP-1"]);
    let json = list_json(&app, &["--project", "WEB"]);
    assert_eq!(json["total"], 0, "{json}");
    assert!(json["warnings"].to_string().contains("repo 'web' at"), "{json}");
    // The status is unknown because of the repo left out, so both are said.
    let (ok, text) = lotar_at(&app).text(&["list", "--all-repos", "status:shipped"]);
    assert!(!ok && text.contains("repo 'web' at") && text.contains("Status validation failed"), "{text}");
}

#[cfg(unix)]
#[test]
fn an_unreadable_repo_is_named() {
    use std::os::unix::fs::PermissionsExt;
    let sandbox = sandbox();
    let (app, web, _) = repos(sandbox.path());
    std::fs::set_permissions(&web, std::fs::Permissions::from_mode(0o000)).unwrap();
    let readable = std::fs::read_dir(&web).is_ok();
    let json = list_json(&app, &["login"]);
    std::fs::set_permissions(&web, std::fs::Permissions::from_mode(0o755)).unwrap();
    if readable {
        return; // Root reads it anyway.
    }
    assert_eq!(listed(&json), ["ops/APP-1", "ops/OPS-1", "main/APP-1"]);
    assert!(json["warnings"].to_string().contains("repo 'web' at"), "{json}");
}

#[test]
fn a_project_is_listed_from_whichever_repos_hold_it() {
    let sandbox = sandbox();
    let (app, web, _) = repos(sandbox.path());
    std::fs::write(web.join("WEB/config.yml"), "project:\n  name: Web shop\n").unwrap();
    let project = |name: &str| listed(&lotar_at(&app).json_ok(&["--format", "json", "--project", name, "list", "--all-repos"]));
    assert_eq!(project("WEB"), ["web/WEB-1"]);
    assert_eq!(project("Web shop"), ["web/WEB-1"]);
    assert_eq!(project("APP"), ["main/APP-2", "ops/APP-1", "main/APP-1"]);
    assert!(!lotar_at(&app).output_of(&["list", "--all-repos", "--project", "NONE"]).status.success());
    assert_eq!(found(&app, &["project:ops"]), ["ops/OPS-1"]);
}

#[test]
fn a_sibling_workspace_folder_is_listed_once() {
    let sandbox = sandbox();
    // `one`, `two` and `three` lie side by side in the folder that holds `.tasks`.
    let root = folder(&sandbox.path().join("mono"), "", "repos:\n  one: one\n  two: two\n");
    let mono = root.parent().unwrap();
    ticket(&root, "TOP-1", "Top", "Todo", "Low", 1);
    for (day, name) in [(2, "one"), (3, "two"), (4, "three")] {
        ticket(&folder(mono, name, ""), &format!("{}-1", name.to_uppercase()), "Part", "Todo", "Low", day);
    }
    assert_eq!(found(&root, &[]), ["./THREE-1", "two/TWO-1", "one/ONE-1", "./TOP-1"]);
    assert_eq!(found(&root, &["--project", "THREE"]), ["./THREE-1"]);
}
