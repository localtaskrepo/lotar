//! DEV-1063: an epic's `parent` and `children` may name a ticket in another
//! repo as `repo:ID`; it counts in the epic's progress, and `lotar
//! automation run` closes the epic once every child in every repo is done.
use crate::common::cli::{Run, lotar_in};
use serde_json::Value;
use std::path::Path;
use std::process::Output;

/// `lotar --tasks-dir <tasks>`, run from the repository that holds `tasks`.
fn cli(tasks: &Path) -> assert_cmd::Command {
    let mut cmd = lotar_in(tasks.parent().unwrap());
    cmd.env("LOTAR_TEST_MODE", "1").env_remove("LOTAR_TASKS_DIR").env_remove("LOTAR_WORKSPACE_ROOT").arg("--tasks-dir").arg(tasks);
    cmd
}

fn ok(output: Output) -> String {
    assert!(output.status.success(), "stdout={} stderr={}", String::from_utf8_lossy(&output.stdout), String::from_utf8_lossy(&output.stderr));
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn failure(output: Output) -> String {
    assert!(!output.status.success(), "stdout={}", String::from_utf8_lossy(&output.stdout));
    String::from_utf8_lossy(&output.stderr).into_owned()
}

fn show(tasks: &Path, id: &str) -> Value {
    serde_json::from_str(ok(cli(tasks).output_of(&["--format", "json", "show", id])).trim()).unwrap()
}

/// `<sandbox>/lotar/.tasks` with DEV-1 (and a public URL), and
/// `<sandbox>/standards/.tasks` with the Epic STD-1 and its child STD-2,
/// which registers the first as `lotar`.
fn repos(sandbox: &Path) -> (std::path::PathBuf, std::path::PathBuf) {
    let lotar = sandbox.join("lotar/.tasks");
    let standards = sandbox.join("standards/.tasks");
    std::fs::create_dir_all(&lotar).unwrap();
    std::fs::create_dir_all(&standards).unwrap();
    std::fs::write(lotar.join("config.yml"), "default:\n  project: DEV\nserver:\n  public_url: https://lotar.example\n").unwrap();
    std::fs::write(
        standards.join("config.yml"),
        "default:\n  project: STD\nissue:\n  states: [Todo, InProgress, Done, WontDo]\n  types: [Feature, Epic]\nrepos:\n  lotar: ../lotar\n  gone: ../missing\n",
    )
    .unwrap();
    ok(cli(&lotar).output_of(&["add", "Release v1.0.0"]));
    ok(cli(&standards).output_of(&["add", "Design round", "--type", "Epic"]));
    ok(cli(&standards).output_of(&["add", "Staff pages", "--type", "Feature", "--parent", "STD-1"]));
    (lotar, standards)
}

#[test]
fn an_epic_counts_a_child_in_another_repo_and_closes_when_it_is_done() {
    let sandbox = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
    let (lotar, standards) = repos(sandbox.path());

    // Only depends_on, related, parent and children take repo:ID.
    assert!(failure(cli(&standards).output_of(&["task", "relationships", "add", "STD-1", "lotar:DEV-1", "--kind", "fixes"])).contains("parent or children"));
    assert!(failure(cli(&standards).output_of(&["task", "relationships", "add", "STD-1", "lotar:DEV-9", "--kind", "children"])).contains("does not exist"));
    ok(cli(&standards).output_of(&["task", "relationships", "add", "STD-1", "lotar:DEV-1", "--kind", "children"]));
    // The other repo is never written.
    assert!(!std::fs::read_to_string(lotar.join("DEV/1.yml")).unwrap().contains("parent"));

    let epic = show(&standards, "STD-1");
    let progress = &epic["child_progress"];
    assert_eq!((progress["done"].as_u64(), progress["total"].as_u64()), (Some(0), Some(2)), "{progress}");
    let external = progress["children"].as_array().unwrap().iter().find(|child| child["id"] == "lotar:DEV-1").expect("listed");
    assert_eq!(external["title"], "Release v1.0.0");
    assert_eq!(external["status"], "Todo");
    assert_eq!(external["done"], false);
    assert!(external.get("configured_status").is_none(), "{external}");
    assert_eq!(external["url"], "https://lotar.example/task/DEV-1");
    let text = ok(cli(&standards).output_of(&["show", "STD-1"]));
    assert!(text.contains("lotar:DEV-1  Todo") && text.contains("Release v1.0.0 https://lotar.example/task/DEV-1"), "{text}");

    // DEV-2377: named as the other repo configures it when the file differs in letter case.
    let path = lotar.join("DEV/1.yml");
    let yaml = std::fs::read_to_string(&path).unwrap();
    std::fs::write(&path, yaml.replace("status: Todo", "status: todo")).unwrap();
    let children = show(&standards, "STD-1")["child_progress"]["children"].clone();
    let external = children.as_array().unwrap().iter().find(|child| child["id"] == "lotar:DEV-1").unwrap();
    assert_eq!((&external["status"], &external["configured_status"]), (&"todo".into(), &"Todo".into()), "{external}");

    // The local child finishing leaves the epic open: DEV-1 is not done.
    ok(cli(&standards).output_of(&["status", "STD-2", "Done"]));
    assert_eq!(show(&standards, "STD-1")["status"], "Todo");
    assert_eq!(show(&standards, "STD-1")["status"], "Todo");

    // DEV-1 finishes in its own repo, which never tells this one: the run closes the epic.
    ok(cli(&lotar).output_of(&["status", "DEV-1", "Done"]));
    assert_eq!(show(&standards, "STD-1")["child_progress"]["done"], 2);
    let dry = ok(cli(&standards).output_of(&["automation", "run", "--dry-run"]));
    assert!(dry.contains("Would run 'epic-close' on STD-1"), "{dry}");
    let named = ok(cli(&standards).output_of(&["automation", "run", "--dry-run", "epic-close"]));
    assert!(named.contains("Would run 'epic-close' on STD-1"), "{named}");
    assert_eq!(show(&standards, "STD-1")["status"], "Todo");
    let ran = ok(cli(&standards).output_of(&["automation", "run"]));
    assert!(ran.contains("Ran 'epic-close' on STD-1"), "{ran}");
    let closed = show(&standards, "STD-1");
    assert_eq!(closed["status"], "Done");
    let stored = std::fs::read_to_string(standards.join("STD/1.yml")).unwrap();
    assert!(stored.contains("lotar:DEV-1 (Done)"), "{stored}");
    // Closed, it is not closed again.
    assert!(!ok(cli(&standards).output_of(&["automation", "run"])).contains("epic-close"));
}

#[test]
fn an_unreadable_child_in_another_repo_keeps_the_epic_open() {
    let sandbox = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
    let (_lotar, standards) = repos(sandbox.path());
    // Written by hand, or the other repo went away later.
    let path = standards.join("STD/1.yml");
    let yaml = std::fs::read_to_string(&path).unwrap().replace("  children:\n  - STD-2\n", "  children:\n  - STD-2\n  - gone:DEV-1\n");
    assert!(yaml.contains("gone:DEV-1"), "{yaml}");
    std::fs::write(&path, yaml).unwrap();
    // The last readable child finishing does not close it.
    ok(cli(&standards).output_of(&["status", "STD-2", "Done"]));
    assert_eq!(show(&standards, "STD-1")["status"], "Todo");

    let progress = show(&standards, "STD-1")["child_progress"].clone();
    assert_eq!((progress["done"].as_u64(), progress["total"].as_u64()), (Some(1), Some(2)), "{progress}");
    let unresolved = progress["children"].as_array().unwrap().iter().find(|child| child["id"] == "gone:DEV-1").expect("listed").clone();
    assert!(unresolved["unresolved"].as_str().unwrap().contains("no tasks folder"), "{unresolved}");
    assert!(ok(cli(&standards).output_of(&["show", "STD-1"])).contains("gone:DEV-1  (unresolved:"));
    ok(cli(&standards).output_of(&["automation", "run"]));
    assert_eq!(show(&standards, "STD-1")["status"], "Todo");
}

#[test]
fn a_parent_in_another_repo_shows_its_status_and_is_replaced_only_on_purpose() {
    let sandbox = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
    let (_lotar, standards) = repos(sandbox.path());

    // Replacing the local parent STD-1 needs it named, and STD-1 loses the child.
    assert!(
        failure(cli(&standards).output_of(&["task", "relationships", "add", "STD-2", "lotar:DEV-1", "--kind", "parent"]))
            .contains("STD-2 already has parent STD-1; to replace it, set this link in a call of its own with --expected-current STD-1")
    );
    ok(cli(&standards).output_of(&["task", "relationships", "add", "STD-2", "lotar:DEV-1", "--kind", "parent", "--expected-current", "STD-1"]));
    assert_eq!(show(&standards, "STD-2")["relationships"]["parent"], "lotar:DEV-1");
    assert!(show(&standards, "STD-1").get("child_progress").is_none());
    assert!(ok(cli(&standards).output_of(&["show", "STD-2"])).contains("Parent: lotar:DEV-1 [Todo] Release v1.0.0"));
    let listed: Value = serde_json::from_str(ok(cli(&standards).output_of(&["--format", "json", "task", "relationships", "STD-2"])).trim()).unwrap();
    assert_eq!(listed["cross_repo"]["lotar:DEV-1"]["status"], "Todo", "{listed}");

    // A local parent never overwrites it unseen.
    assert!(failure(cli(&standards).output_of(&["task", "relationships", "add", "STD-2", "STD-1", "--kind", "parent"])).contains("remove it first"));
    ok(cli(&standards).output_of(&["task", "relationships", "remove", "STD-2", "lotar:DEV-1", "--kind", "parent"]));
    assert!(show(&standards, "STD-2")["relationships"].get("parent").is_none());
    ok(cli(&standards).output_of(&["task", "relationships", "add", "STD-2", "STD-1", "--kind", "parent"]));
}

/// DEV-1856: the other repo's `issue.wont_do_states` decide, not a status name.
#[test]
fn a_child_in_another_repo_is_finished_in_that_repos_wont_do_state() {
    let sandbox = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
    let (lotar, standards) = repos(sandbox.path());
    ok(cli(&standards).output_of(&["task", "relationships", "add", "STD-1", "lotar:DEV-1", "--kind", "children"]));
    let config = "default:\n  project: DEV\nissue:\n  states: [Todo, Rejected, Shelved, Done]\n  done_states: [Done]\n";
    let done = || show(&standards, "STD-1")["child_progress"]["done"].as_u64();

    std::fs::write(lotar.join("config.yml"), config).unwrap();
    ok(cli(&lotar).output_of(&["status", "DEV-1", "Rejected"]));
    assert_eq!(done(), Some(0));
    std::fs::write(lotar.join("config.yml"), format!("{config}  wont_do_states: [Shelved]\n")).unwrap();
    ok(cli(&lotar).output_of(&["status", "DEV-1", "Shelved"]));
    assert_eq!(done(), Some(1));
}
