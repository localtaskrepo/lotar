//! DEV-842: `-D -` reads the description from stdin, like `comment -F -`
//! (DEV-776), in `add`, `task add` and `task edit`.

use crate::common;
use common::TestFixtures;
use common::cli::{Run, lotar_in};

fn description(fixtures: &TestFixtures, id: u32) -> String {
    let yaml = std::fs::read_to_string(fixtures.tasks_root.join("DESC").join(format!("{id}.yml"))).unwrap();
    let task: serde_yaml_ng::Value = serde_yaml_ng::from_str(&yaml).unwrap();
    task["description"].as_str().unwrap_or_default().to_string()
}

#[test]
fn a_dash_description_reads_stdin_in_add_and_edit() {
    let fixtures = TestFixtures::new();
    std::fs::write(fixtures.tasks_root.join("config.yml"), "default:\n  project: DESC\n").unwrap();

    lotar_in(fixtures.get_temp_path()).write_stdin("from add\n\n## Done when\n").succeeds(&["add", "one", "-D", "-"]);
    assert_eq!(description(&fixtures, 1), "from add\n\n## Done when");
    lotar_in(fixtures.get_temp_path()).write_stdin("from task add\n").succeeds(&["task", "add", "two", "--description", "-"]);
    assert_eq!(description(&fixtures, 2), "from task add");

    lotar_in(fixtures.get_temp_path()).write_stdin("from edit\n").succeeds(&["task", "edit", "DESC-1", "-D", "-"]);
    assert_eq!(description(&fixtures, 1), "from edit");

    // `--select`: stdin is read once and every match gets it.
    lotar_in(fixtures.get_temp_path()).write_stdin("for all\n").succeeds(&["edit", "--select", "status:todo", "-D", "-"]);
    assert_eq!(description(&fixtures, 1), "for all");
    assert_eq!(description(&fixtures, 2), "for all");

    // Other values, also ones starting with `-`, stay as given.
    lotar_in(fixtures.get_temp_path()).write_stdin("ignored\n").succeeds(&["task", "edit", "DESC-2", "-D", "- a list item"]);
    assert_eq!(description(&fixtures, 2), "- a list item");
}

#[test]
fn an_unreadable_stdin_fails_and_writes_nothing() {
    let fixtures = TestFixtures::new();
    std::fs::write(fixtures.tasks_root.join("config.yml"), "default:\n  project: DESC\n").unwrap();
    lotar_in(fixtures.get_temp_path()).write_stdin("").succeeds(&["add", "one", "-D", "orig"]);

    let not_utf8: &[u8] = &[0xff, 0xfe, b'\n'];
    for args in [&["add", "two", "-D", "-"][..], &["task", "edit", "DESC-1", "-D", "-"][..]] {
        let out = common::lotar_cmd().unwrap().current_dir(fixtures.get_temp_path()).write_stdin(not_utf8).args(args).output().unwrap();
        assert!(!out.status.success(), "{args:?} should fail");
        assert!(String::from_utf8_lossy(&out.stderr).contains("stdin"), "{args:?}: {}", String::from_utf8_lossy(&out.stderr));
    }
    assert_eq!(description(&fixtures, 1), "orig");
    assert!(!fixtures.tasks_root.join("DESC").join("2.yml").exists());
}
