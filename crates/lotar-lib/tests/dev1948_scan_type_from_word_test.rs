//! DEV-1948: a comment whose signal word is one of the project's issue types
//! creates a ticket of that type, the same from the CLI and over REST.

use crate::common;
use common::TestFixtures;
use lotar::api_types::ScanRequest;
use std::fs;

#[derive(Clone, Copy, Debug)]
enum Surface {
    Cli,
    Rest,
}

/// Scan `source` in a project with `config`; the type of each line's new
/// ticket, `None` for a line that got none.
fn types(surface: Surface, config: &str, source: &str) -> Vec<Option<String>> {
    let fixtures = TestFixtures::new();
    fs::write(fixtures.tasks_root.join("config.yml"), format!("default:\n  project: SC\n  reporter: tester\n{config}")).unwrap();
    let src = fixtures.get_temp_path().join("src");
    fs::create_dir_all(&src).unwrap();
    let file = src.join("a.rs");
    fs::write(&file, source).unwrap();
    match surface {
        Surface::Cli => {
            common::lotar_cmd().unwrap().current_dir(fixtures.get_temp_path()).args(["scan", "src"]).output().unwrap();
        }
        Surface::Rest => {
            let resolver = lotar::workspace::TasksDirectoryResolver::resolve(Some(fixtures.tasks_root.to_str().unwrap()), None).unwrap();
            let request = ScanRequest { paths: vec![src.display().to_string()], project: Some("SC".into()), ..Default::default() };
            lotar::services::scan_service::ScanService::run(&resolver, request).unwrap();
        }
    }
    let storage = lotar::storage::manager::Storage::new(&fixtures.tasks_root);
    let key = regex::Regex::new(r"SC-\d+").unwrap();
    fs::read_to_string(&file).unwrap().lines().map(|line| key.find(line).map(|id| storage.get(id.as_str(), "SC").unwrap().task_type.to_string())).collect()
}

fn assert_types(config: &str, lines: &[(&str, Option<&str>)]) {
    let source: String = lines.iter().map(|(line, _)| format!("{line}\n")).collect();
    let expected: Vec<Option<String>> = lines.iter().map(|(_, ty)| ty.map(str::to_string)).collect();
    for surface in [Surface::Cli, Surface::Rest] {
        assert_eq!(types(surface, config, &source), expected, "{surface:?}: {source}");
    }
}

#[test]
fn an_issue_type_as_signal_word_sets_the_type() {
    assert_types(
        "",
        &[
            ("// BUG: a", Some("Bug")),
            ("// chore: b", Some("Chore")),
            ("/* Epic - c */", Some("Epic")),
            ("// TODO: Bug: d", Some("Feature")),
            ("// FIXME: e", Some("Feature")),
            ("// HACK f", Some("Feature")),
            ("// NOTE: g", Some("Feature")),
        ],
    );
}

#[test]
fn the_type_attribute_wins_over_the_signal_word() {
    assert_types("", &[("// BUG: a [type=chore]", Some("Chore")), ("// BUG: b [type=Nope]", None), ("// TODO: c [type=Bug]", Some("Bug"))]);
}

#[test]
fn type_names_come_from_the_project() {
    assert_types(
        "issue:\n  types: [Story, Incident, Übung]\nscan:\n  signal_words: [TODO, BUG, DEBT]\n",
        &[
            ("// INCIDENT: a", Some("Incident")),
            ("// incident: b", Some("Incident")),
            ("// übung: c", Some("Übung")),
            ("// BUG: d", Some("Story")),
            ("// DEBT: e", Some("Story")),
        ],
    );
}

#[test]
fn a_signal_word_sets_the_type_without_ticket_words() {
    assert_types("scan:\n  enable_ticket_words: false\n", &[("// BUG: a", Some("Bug")), ("// Chore: b", None), ("// TODO: c", Some("Feature"))]);
}

#[test]
fn a_comment_with_a_key_keeps_its_tickets_type() {
    // The second line names the ticket the first one creates.
    assert_types("", &[("// TODO: a", Some("Feature")), ("// BUG (SC-1): b", Some("Feature"))]);
}
