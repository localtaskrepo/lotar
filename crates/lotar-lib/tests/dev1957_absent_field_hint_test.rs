//! DEV-1957: `lotar list` says when no ticket has the field of a `key=value`
//! word, so a misspelled filter doesn't look like a real "nothing found".

use crate::common::cli::{Run, silent_in};

const HINT: &str = "No ticket here has a field";
const ASSIGNEE: &str = r#"No ticket here has a field "assigne". Did you mean "assignee:"?"#;

/// `CP` declares `iteration` and holds a ticket with the field `area`, `OP`
/// declares `wave` and holds an archived ticket with the field `Àrea`; `fields` ends both lists.
fn workspace(fields: &str) -> tempfile::TempDir {
    let tmp = tempfile::tempdir().unwrap();
    let tasks = tmp.path().join(".tasks");
    std::fs::create_dir_all(tasks.join("CP")).unwrap();
    std::fs::create_dir_all(tasks.join("OP")).unwrap();
    std::fs::create_dir_all(tasks.join("OP/@archive")).unwrap();
    std::fs::write(tasks.join("config.yml"), format!("default:\n  project: CP\nissue:\n  states: [Todo, Done]\ncustom:\n  fields: [iteration{fields}]\n"))
        .unwrap();
    std::fs::write(tasks.join("OP/config.yml"), format!("custom:\n  fields: [wave{fields}]\n")).unwrap();
    for (file, assignee, field) in [("CP/1", "bob", "area: billing"), ("CP/2", "alice", ""), ("OP/1", "bob", ""), ("OP/@archive/2", "bob", "Àrea: x")] {
        std::fs::write(
            tasks.join(format!("{file}.yml")),
            format!(
                "title: Hub page\nstatus: Todo\npriority: Medium\ntype: Feature\nassignee: {assignee}\ncreated: 2026-01-01T00:00:00Z\nmodified: 2026-01-01T00:00:00Z\n{}",
                if field.is_empty() { String::new() } else { format!("custom_fields:\n  {field}\n") }
            ),
        )
        .unwrap();
    }
    tmp
}

/// The output of `lotar list args` and its hints.
fn list(ws: &tempfile::TempDir, args: &[&str]) -> (String, Vec<String>) {
    let text = silent_in(ws.path()).arg("list").text_ok(args);
    let hints = text.lines().filter_map(|line| line.find(HINT).map(|at| line[at..].to_string())).collect();
    (text, hints)
}

#[test]
fn an_empty_result_names_the_field_no_ticket_has_and_the_closest_filter() {
    let ws = workspace(", \"*\"");
    for (args, expected) in [
        (&["assigne=bob"][..], ASSIGNEE),
        (&["Assigne=bob", "hub", "zebra"], ASSIGNEE),
        (&["--search", "assigne=bob"], ASSIGNEE),
        (&["field:assigne=bob"], ASSIGNEE),
        (&["assigne=bob", "--all-repos"], ASSIGNEE),
        (&["assigne=bob", "--project", "OP"], ASSIGNEE),
        (&["owner=bob"], r#"No ticket here has a field "owner". Did you mean "owner:"?"#),
        (&["reportr=bob"], r#"No ticket here has a field "reportr". Did you mean "reporter="?"#),
        (&["iteraton=w2"], r#"No ticket here has a field "iteraton". Did you mean "iteration="?"#),
        (&["zone=x"], r#"No ticket here has a field "zone". See the filters: lotar help list"#),
        // Only a ticket of another project has it.
        (&["area=billing", "project:OP"], r#"No ticket here has a field "area". See the filters: lotar help list"#),
    ] {
        let (text, hints) = list(&ws, args);
        assert!(text.contains("No tasks found matching the search criteria."), "{args:?}: {text}");
        assert_eq!(hints, [expected], "{args:?}: {text}");
        assert!(!text.contains("Every word must match"), "{args:?}: {text}");
    }
}

#[test]
fn an_excluded_misspelled_filter_is_named_also_when_tickets_are_found() {
    let ws = workspace(", \"*\"");
    for args in [&["--", "-assigne=bob"][..], &["--all-repos", "--", "-assigne=bob"]] {
        let (text, hints) = list(&ws, args);
        assert!(text.contains("CP-1") && text.contains("CP-2"), "{text}");
        assert_eq!(hints, [ASSIGNEE], "{args:?}: {text}");
    }
    // Not close to a filter, or a field some ticket has.
    for args in [["--", "-zone=x"], ["--", "-area=other"]] {
        let (text, hints) = list(&ws, &args);
        assert!(text.contains("CP-1") && hints.is_empty(), "{args:?}: {text}");
    }
}

#[test]
fn known_fields_have_no_hint() {
    let ws = workspace(", \"*\"");
    for args in [
        &["area=other"][..],
        &["AREA=other"],
        &["area=other", "--all-repos"],
        // On an archived ticket only.
        &["àrea=other"],
        // Declared, the second one by another project than the default one.
        &["iteration=w2"],
        &["wave=w2"],
        &["wave=w2", "--all-repos"],
        &["finding=x"],
        &["assignee=carol"],
        &["reporter=carol"],
        &["created=x"],
        &["field:\"due\"=friday"],
        &["sort_by=title", "giraffe"],
    ] {
        let (text, hints) = list(&ws, args);
        assert!(text.contains("No tasks found matching the search criteria."), "{args:?}: {text}");
        assert!(hints.is_empty(), "{args:?}: {text}");
    }
}

#[test]
fn json_output_has_no_hint() {
    let ws = workspace(", \"*\"");
    for (query, total) in [("assigne=bob", 0), ("-assigne=bob", 3)] {
        let out = silent_in(ws.path()).succeeds(&["--format", "json", "list", "--", query]);
        let payload: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(payload["total"], total);
        let printed = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
        assert!(!printed.contains(HINT), "{printed}");
    }
}

#[test]
fn a_fixed_field_list_still_refuses_the_key() {
    let ws = workspace("");
    let out = silent_in(ws.path()).args(["list", "assigne=bob"]).output().unwrap();
    let error = String::from_utf8_lossy(&out.stderr);
    assert!(!out.status.success() && error.contains("Unknown filter 'assigne'") && !error.contains(HINT), "{error}");
}
