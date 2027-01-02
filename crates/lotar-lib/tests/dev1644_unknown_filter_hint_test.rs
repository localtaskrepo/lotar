//! DEV-1644: `lotar list` says when a `key:value` word is no filter, so a
//! misspelled filter doesn't look like a real "nothing found".

use crate::common::cli::{Run, silent_in};

const HINT: &str = "is no filter, so it was searched as text.";

fn workspace() -> tempfile::TempDir {
    let tmp = tempfile::tempdir().unwrap();
    let project = tmp.path().join(".tasks").join("CP");
    std::fs::create_dir_all(&project).unwrap();
    std::fs::write(tmp.path().join(".tasks/config.yml"), "default:\n  project: CP\nissue:\n  states: [Todo, Done]\ncustom:\n  fields: [iteration, \"*\"]\n")
        .unwrap();
    for (num, title, assignee) in [(1, "Hub page", "bob"), (2, "Fix error:42", "alice")] {
        std::fs::write(
            project.join(format!("{num}.yml")),
            format!(
                "title: {title:?}\nstatus: Todo\npriority: Medium\ntype: Feature\nassignee: {assignee}\ncreated: 2026-01-01T00:00:00Z\nmodified: 2026-01-01T00:00:0{num}Z\n"
            ),
        )
        .unwrap();
    }
    tmp
}

/// The output of `lotar list args` and its hints, from the quoted key on.
fn list(ws: &tempfile::TempDir, args: &[&str]) -> (String, Vec<String>) {
    let text = silent_in(ws.path()).arg("list").text_ok(args);
    let hints = text.lines().filter(|line| line.contains(HINT)).map(|line| line[line.find('"').unwrap()..].to_string()).collect();
    (text, hints)
}

#[test]
fn an_empty_result_names_the_unknown_key_and_the_closest_one() {
    let ws = workspace();
    for (args, expected) in [
        (&["asignee:bob"][..], r#""asignee:" is no filter, so it was searched as text. Did you mean "assignee:"?"#),
        (&["--search", "asignee:bob"], r#""asignee:" is no filter, so it was searched as text. Did you mean "assignee:"?"#),
        (&["asignee:bob", "--all-repos"], r#""asignee:" is no filter, so it was searched as text. Did you mean "assignee:"?"#),
        (&["iteraton:w2"], r#""iteraton:" is no filter, so it was searched as text. Did you mean "iteration="?"#),
        (&["iteration:w2"], r#""iteration:" is no filter, so it was searched as text. Did you mean "iteration="?"#),
        (&["archived:all"], r#""archived:" is no filter, so it was searched as text. Did you mean "archived="?"#),
        (&["created:>2026-01-01"], r#""created:" is no filter, so it was searched as text. See the filters: lotar help list"#),
    ] {
        let (text, hints) = list(&ws, args);
        assert!(text.contains("No tasks found matching the search criteria."), "{args:?}: {text}");
        assert_eq!(hints, [expected], "{args:?}: {text}");
    }
}

#[test]
fn an_excluded_misspelled_filter_is_named_also_when_tickets_are_found() {
    let ws = workspace();
    let (text, hints) = list(&ws, &["--", "-asignee:bob"]);
    assert!(text.contains("CP-1") && text.contains("CP-2"), "{text}");
    assert_eq!(hints, [r#""asignee:" is no filter, so it was searched as text. Did you mean "assignee:"?"#]);
    // Not close to a filter: a real exclusion of text.
    let (text, hints) = list(&ws, &["--", "-error:42"]);
    assert!(text.contains("CP-1") && !text.contains("CP-2"), "{text}");
    assert!(hints.is_empty(), "{text}");
    // A word that finds its text needs no hint.
    let (text, hints) = list(&ws, &["error:42"]);
    assert!(text.contains("CP-2"), "{text}");
    assert!(hints.is_empty(), "{text}");
}

/// DEV-2404: a filter without a value is search text too.
#[test]
fn a_filter_without_a_value_is_named() {
    let ws = workspace();
    let hint = |key: &str| format!("\"{key}:\" has no value, so it can't filter. Write the value right after the colon.");
    for (args, found, keys) in [
        (&["status:"][..], false, &["status"][..]),
        (&["status:", "todo"], false, &["status"]),
        (&["assignee:bob", "Prio:", "tag:"], false, &["Prio", "tag"]),
        (&["status:", "--all-repos"], false, &["status"]),
        (&["--", "status:todo -tag:"], true, &["tag"]),
        (&["--", "-tag: -tag:\"\" -me:"], true, &["tag", "me"]),
        (&["--", "-\"tag:\""], true, &[]),
        (&["--", "-title:"], true, &[]),
        (&["\"status:\""], false, &[]),
        (&["title:"], false, &[]),
        (&["note:"], false, &[]),
    ] {
        let (text, _) = list(&ws, args);
        assert_eq!(text.contains("CP-1"), found, "{args:?}: {text}");
        assert_eq!(text.matches("has no value").count(), keys.len(), "{args:?}: {text}");
        assert!(keys.iter().all(|key| text.contains(&hint(key))), "{args:?}: {text}");
    }
    let json = silent_in(ws.path()).text_ok(&["--format", "json", "list", "--", "-tag:"]);
    assert!(!json.contains("has no value"), "{json}");
}

/// DEV-2585: `OR` and `AND` are no operators.
#[test]
fn an_operator_between_filters_is_named_when_nothing_is_found() {
    let ws = workspace();
    let hint = |operator: &str| {
        format!(
            "\"{operator}\" between filters was searched as text. Filters are combined already: a ticket must match them all. Write several values of one filter in one: tag:a,b."
        )
    };
    for (args, operator) in [
        (&["assignee:bob OR status:todo"][..], "OR"),
        (&["assignee:bob", "AND", "status:todo"], "AND"),
        (&["assignee:bob OR status:todo", "--all-repos"], "OR"),
    ] {
        let (text, _) = list(&ws, args);
        assert!(text.contains("No tasks found matching the search criteria."), "{args:?}: {text}");
        assert!(text.contains(&hint(operator)) && text.matches("between filters").count() == 1, "{args:?}: {text}");
    }
    for query in [
        "assignee:bob or status:todo",
        "assignee:bob and status:todo",
        "assignee:bob \"OR\" status:todo",
        "/assignee:bob OR assignee:alice/",
        "giraffe OR zebra",
        "assignee:bob,alice priority:high",
    ] {
        let (text, _) = list(&ws, &[query]);
        assert!(text.contains("No tasks found matching the search criteria."), "{query}: {text}");
        assert!(!text.contains("between filters"), "{query}: {text}");
    }
    let json = silent_in(ws.path()).text_ok(&["--format", "json", "list", "assignee:bob OR status:todo"]);
    assert!(!json.contains("between filters"), "{json}");
    // It stays search text, so a ticket with that text is found, without a hint.
    let ticket = ws.path().join(".tasks/CP/1.yml");
    std::fs::write(&ticket, std::fs::read_to_string(&ticket).unwrap().replace("Hub page", "Hub or page")).unwrap();
    let (text, _) = list(&ws, &["assignee:bob OR status:todo"]);
    assert!(text.contains("CP-1") && !text.contains("CP-2") && !text.contains("between filters"), "{text}");
}

/// DEV-2587: no suggested command is made of the pieces.
#[test]
fn parentheses_around_filters_are_named_when_nothing_is_found() {
    let ws = workspace();
    let hint = "Parentheses don't group filters: they are read as part of the words and values. Filters are combined already: a ticket must match them all. Write several values of one filter in one: tag:a,b.";
    for args in [
        &["(tag:a OR tag:b)"][..],
        &["(tag:a or tag:b)"],
        &["(tag:a", "OR", "tag:b)"],
        &["(tag:a OR tag:b)", "--all-repos"],
        &["(tag:a) OR (tag:b)"],
        &["(giraffe OR zebra tag:a)"],
        &["(title:giraffe OR title:zebra)"],
        &["(tag:a tag:c OR tag:b)"],
    ] {
        let (text, _) = list(&ws, args);
        assert!(text.contains("No tasks found matching the search criteria.") && text.contains(hint), "{args:?}: {text}");
        assert!(!text.contains("Every word must match") && !text.contains("between filters"), "{args:?}: {text}");
    }
    let (text, _) = list(&ws, &["(giraffe zebra)"]);
    assert!(!text.contains(hint) && text.contains(r"for any of them: lotar list '/\(giraffe|zebra\)/'"), "{text}");
    let json = silent_in(ws.path()).text_ok(&["--format", "json", "list", "(tag:a OR tag:b)"]);
    assert!(!json.contains("Parentheses"), "{json}");
    // They stay search text, so a ticket with that text is found, without a hint.
    let ticket = ws.path().join(".tasks/CP/1.yml");
    std::fs::write(&ticket, std::fs::read_to_string(&ticket).unwrap().replace("Hub page", "Hub (tag:a) page")).unwrap();
    let (text, _) = list(&ws, &["(tag:a)"]);
    assert!(text.contains("CP-1") && !text.contains("CP-2") && !text.contains(hint), "{text}");
    // The command for plain words runs and finds them as written.
    let (text, _) = list(&ws, &[r"/\(tag|zebra\)/"]);
    assert!(text.contains("CP-1"), "{text}");
}

#[test]
fn this_hint_replaces_the_one_for_several_words() {
    let ws = workspace();
    let (text, hints) = list(&ws, &["asignee:bob", "zebra"]);
    assert_eq!(hints.len(), 1, "{text}");
    assert!(!text.contains("Every word must match"), "{text}");
}

#[test]
fn other_empty_results_have_no_hint() {
    let ws = workspace();
    for args in [
        &["http://example.org/a:b"][..],
        &["\"asignee:bob\""],
        &["/asignee:bob/"],
        &["/x asignee:bob y/"],
        &["title:giraffe"],
        &["id:CP-9"],
        &["ref:giraffe"],
        &["assignee:carol"],
        &["iteration=w2"],
    ] {
        let (text, hints) = list(&ws, args);
        assert!(text.contains("No tasks found matching the search criteria."), "{args:?}: {text}");
        assert!(hints.is_empty(), "{args:?}: {text}");
    }
}

#[test]
fn json_output_has_no_hint() {
    let ws = workspace();
    for (args, total) in [(["--format", "json", "list", "--", "asignee:bob"], 0), (["--format", "json", "list", "--", "-asignee:bob"], 2)] {
        let out = silent_in(ws.path()).succeeds(&args);
        let payload: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(payload["total"], total);
        let printed = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
        assert!(!printed.contains("is no filter"), "{printed}");
    }
}
