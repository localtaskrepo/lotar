//! DEV-1584: `lotar list` with several words and no match names the command
//! that searches for any of them.

use crate::common::cli::{Run, silent_in};

const HINT: &str = "Every word must match; for any of them: ";

fn workspace() -> tempfile::TempDir {
    let tmp = tempfile::tempdir().unwrap();
    let project = tmp.path().join(".tasks").join("CP");
    std::fs::create_dir_all(&project).unwrap();
    std::fs::write(tmp.path().join(".tasks/config.yml"), "default:\n  project: CP\nissue:\n  states: [Todo, In Progress, Done]\n").unwrap();
    for (num, title, status) in [(1, "Hub page", "Todo"), (2, "Zebra list", "In Progress"), (3, "Read a.b first", "Todo"), (4, "Read axb first", "Done")] {
        std::fs::write(
            project.join(format!("{num}.yml")),
            format!("title: {title}\nstatus: {status}\npriority: Medium\ntype: Feature\ncreated: 2026-01-01T00:00:00Z\nmodified: 2026-01-01T00:00:0{num}Z\n"),
        )
        .unwrap();
    }
    tmp
}

/// The command the hint names, if `lotar list args` prints one.
fn hint(ws: &tempfile::TempDir, args: &[&str]) -> Option<String> {
    let text = silent_in(ws.path()).arg("list").text_ok(args);
    assert!(text.contains("No tasks found matching the search criteria."), "{args:?}: {text}");
    let hints: Vec<&str> = text.lines().filter_map(|line| line.split_once(HINT)).map(|(_, command)| command).collect();
    assert!(hints.len() < 2, "{args:?}: {text}");
    hints.first().map(ToString::to_string)
}

#[test]
fn several_words_without_a_match_name_the_search_for_any_of_them() {
    let ws = workspace();
    assert_eq!(hint(&ws, &["hub", "zebra", "-status:Done"]).unwrap(), "lotar list '/hub|zebra/ -status:Done'");
    assert_eq!(hint(&ws, &["--search", "hub zebra"]).unwrap(), "lotar list '/hub|zebra/'");
    // The query it names finds both.
    let found = silent_in(ws.path()).stdout_ok(&["list", "/hub|zebra/ -status:Done"]);
    assert!(found.contains("CP-1") && found.contains("CP-2"), "{found}");
}

#[test]
fn special_characters_are_escaped() {
    let ws = workspace();
    assert_eq!(hint(&ws, &["a.b", "zebra"]).unwrap(), r"lotar list '/a\.b|zebra/'");
    let found = silent_in(ws.path()).stdout_ok(&["list", r"/a\.b|zebra/"]);
    assert!(found.contains("CP-2") && found.contains("CP-3") && !found.contains("CP-4"), "{found}");
}

#[test]
fn filters_given_as_flags_are_kept() {
    let ws = workspace();
    assert_eq!(
        hint(&ws, &["hub", "zebra", "--status", "In Progress", "--project", "CP", "--limit", "5"]).unwrap(),
        "lotar list '/hub|zebra/' --status 'In Progress' --project CP"
    );
    assert_eq!(hint(&ws, &["hub", "zebra", "--all-repos"]).unwrap(), "lotar list '/hub|zebra/' --all-repos");
    let tasks_dir = ws.path().join(".tasks");
    let command = hint(&ws, &["hub", "zebra", "--tasks-dir", tasks_dir.to_str().unwrap()]).unwrap();
    assert!(command.starts_with("lotar list '/hub|zebra/' --tasks-dir ") && command.contains(".tasks"), "{command}");
}

#[test]
fn other_empty_results_have_no_hint() {
    let ws = workspace();
    for args in
        [&["giraffe"][..], &["status:Done", "-type:Feature"], &["\"hub zebra\""], &["/hub zebra/"], &["/giraffe/", "hub", "zebra"], &["hub", "status:Done"]]
    {
        assert_eq!(hint(&ws, args), None, "{args:?}");
    }
}

#[test]
fn json_output_has_no_hint() {
    let ws = workspace();
    let out = silent_in(ws.path()).succeeds(&["--format", "json", "list", "hub", "zebra"]);
    let payload: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(payload["message"], "No tasks found");
    let printed = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    assert!(!printed.contains("Every word must match"), "{printed}");
}
