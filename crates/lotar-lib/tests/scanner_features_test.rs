// Scanner consolidation suite: block_comments, custom_patterns, inline_effort, insertion_suggestion,
// signal_words, ticket_extraction, words_toggle

use crate::common;
use common::{TestFixtures, cargo_bin_in};

mod block_comments {
    use predicates::prelude::*;
    use std::fs;

    use super::{TestFixtures, cargo_bin_in};

    #[test]
    fn scan_js_block_comments() {
        let tf = TestFixtures::new();
        let root = tf.temp_dir.path();

        fs::write(root.join("file.js"), "/*\n * TODO: inside block js\n */\n const x = 1;").unwrap();

        let _cmd = cargo_bin_in(&tf).arg("scan").assert().success().stdout(predicate::str::contains("Found 1 TODO comment(s):"));
    }

    #[test]
    fn scan_rust_block_comments() {
        let tf = TestFixtures::new();
        let root = tf.temp_dir.path();

        fs::write(root.join("file.rs"), "/* TODO: block in rust */\nfn main() {}").unwrap();

        let _cmd = cargo_bin_in(&tf).arg("scan").assert().success().stdout(predicate::str::contains("Found 1 TODO comment(s):"));
    }
}

mod custom_patterns {
    use lotar::scanner::Scanner;
    use std::fs;
    use std::path::PathBuf;

    fn write_file(root: &std::path::Path, rel: &str, contents: &str) -> std::path::PathBuf {
        let p = root.join(rel);
        if let Some(parent) = p.parent() {
            fs::create_dir_all(parent).unwrap();
        }
        fs::write(&p, contents).unwrap();
        p
    }

    #[test]
    fn custom_ticket_pattern_captures_group_1() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        write_file(root, "src/a.rs", "// TODO: BLZ_2025-999 do something");

        let patterns = vec![r"\b(BLZ_\d{4}-\d{3})\b".to_string()];
        let mut scanner = Scanner::new(PathBuf::from(root)).with_ticket_detection(Some(&patterns), false);
        let refs = scanner.scan();
        assert_eq!(refs.len(), 1);
        assert_eq!(refs[0].uuid, "BLZ_2025-999");
    }

    #[test]
    fn invalid_patterns_are_ignored_gracefully() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        write_file(root, "src/c.rs", "// TODO: AUTH-321 fix");

        let patterns = vec!["[".to_string()];
        let mut scanner = Scanner::new(PathBuf::from(root)).with_ticket_detection(Some(&patterns), false);
        let refs = scanner.scan();
        assert_eq!(refs.len(), 1);
        assert_eq!(refs[0].uuid, "AUTH-321");
    }

    #[test]
    fn custom_pattern_does_not_trigger_without_signal_even_when_toggle_on() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        write_file(root, "src/b.rs", "// BLZ_2025-777 implement");

        let patterns = vec![r"\b(BLZ_\d{4}-\d{3})\b".to_string()];

        let mut scanner = Scanner::new(PathBuf::from(root)).with_ticket_detection(Some(&patterns), true);
        let refs = scanner.scan();
        // With new semantics, a signal word is required regardless of custom patterns or toggles
        assert_eq!(refs.len(), 0);
    }
}

mod inline_effort {
    use serde_yaml_ng::Value as Y;
    use std::fs;

    use super::{TestFixtures, cargo_bin_in};

    fn read_task_yaml_effort(root: &std::path::Path) -> String {
        let tasks_dir = root.join(".tasks");
        let mut projects = std::fs::read_dir(&tasks_dir)
            .unwrap()
            .filter_map(|e| e.ok())
            .filter(|e| e.file_type().map(|t| t.is_dir()).unwrap_or(false))
            .map(|e| e.file_name().to_string_lossy().to_string())
            // Internal reserved folders (@sprints, created by the coordinated
            // creation transaction) are not project directories.
            .filter(|name| !name.starts_with('@') && !name.starts_with('.'))
            .collect::<Vec<_>>();
        projects.sort();
        assert!(!projects.is_empty(), "expected a project folder under .tasks");
        let project = &projects[0];

        let task_file = tasks_dir.join(project).join("1.yml");
        assert!(task_file.exists(), "expected {} to exist", task_file.display());
        let yaml = fs::read_to_string(&task_file).unwrap();
        let parsed: Y = serde_yaml_ng::from_str(&yaml).expect("valid yaml");
        parsed.get("effort").and_then(|v| v.as_str()).unwrap_or("").to_string()
    }

    #[test]
    fn scan_inline_effort_minutes_normalized_to_hours() {
        let tf = TestFixtures::new();
        let root = tf.temp_dir.path();

        let src = r#"// TODO: implement foo [effort=90m]"#;
        fs::write(root.join("main.rs"), src).unwrap();

        let _cmd = cargo_bin_in(&tf).env("LOTAR_TEST_SILENT", "1").arg("scan").assert().success();

        let effort = read_task_yaml_effort(root);
        assert_eq!(effort, "1.50h");
    }

    #[test]
    fn scan_inline_effort_combined_tokens() {
        let tf = TestFixtures::new();
        let root = tf.temp_dir.path();

        let src = r#"// TODO: handle bar [effort=1h 30m]"#;
        fs::write(root.join("lib.rs"), src).unwrap();

        let _cmd = cargo_bin_in(&tf).env("LOTAR_TEST_SILENT", "1").arg("scan").assert().success();

        let effort = read_task_yaml_effort(root);
        assert_eq!(effort, "1.50h");
    }

    #[test]
    fn scan_inline_effort_points_preserved() {
        let tf = TestFixtures::new();
        let root = tf.temp_dir.path();

        let src = r#"// TODO: estimate baz [effort=3pt]"#;
        fs::write(root.join("mod.rs"), src).unwrap();

        let _cmd = cargo_bin_in(&tf).env("LOTAR_TEST_SILENT", "1").arg("scan").assert().success();

        let effort = read_task_yaml_effort(root);
        assert_eq!(effort, "3pt");
    }
}

mod insertion_suggestion {
    use lotar::scanner::Scanner;

    /// The only finding of a one-line file, its line with `DEMO-123` inserted.
    fn insert(name: &str, line: &str) -> Option<String> {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join(name), line).unwrap();
        let mut scanner = Scanner::new(dir.path().to_path_buf());
        let found = scanner.scan();
        assert_eq!(found.len(), 1, "{line}");
        scanner.suggest_source_insertion(&found[0], line, "DEMO-123", false)
    }

    #[test]
    fn suggest_insertion_after_signal_word() {
        assert_eq!(insert("a.rs", "// TODO: implement later").as_deref(), Some("// TODO (DEMO-123): implement later"));
    }

    #[test]
    fn idempotent_no_duplicate_insertion() {
        assert_eq!(insert("a.rs", "// TODO (DEMO-123): implement later"), None);
    }

    #[test]
    fn insert_before_colon_or_dash() {
        assert_eq!(insert("a.rs", "// TODO Feature: thing").as_deref(), Some("// TODO (DEMO-123) Feature: thing"));
        assert_eq!(insert("a.py", "# TODO Chore - tidy").as_deref(), Some("# TODO (DEMO-123) Chore - tidy"));
        assert_eq!(insert("a.py", "# TODO - tidy").as_deref(), Some("# TODO (DEMO-123) - tidy"));
    }
}

mod signal_words {
    use std::fs;
    use std::io::Write;
    use tempfile::tempdir;

    use lotar::scanner::Scanner;

    fn write(path: &std::path::Path, content: &str) {
        if let Some(parent) = path.parent() {
            let _ = fs::create_dir_all(parent);
        }
        let mut f = fs::File::create(path).unwrap();
        f.write_all(content.as_bytes()).unwrap();
    }

    #[test]
    fn detects_common_signal_words_by_default() {
        let dir = tempdir().unwrap();
        let root = dir.path();

        write(
            &root.join("file.rs"),
            "
// TODO: one
// FIXME: two
// HACK: three
// BUG: four
// NOTE: five
",
        );

        let mut scanner = Scanner::new(std::path::PathBuf::from(root));
        let results = scanner.scan();
        assert_eq!(results.len(), 5);
    }

    #[test]
    fn custom_signal_words_can_be_provided() {
        let dir = tempdir().unwrap();
        let root = dir.path();

        write(
            &root.join("file.rs"),
            "
// FOO: hidden
// BAR: visible
",
        );

        let mut scanner = Scanner::new(std::path::PathBuf::from(root)).with_signal_words(&["bar".into()]);
        let results = scanner.scan();
        assert_eq!(results.len(), 1);
    }
}

mod ticket_extraction {
    use super::{TestFixtures, cargo_bin_in};
    // use assert_cmd::Command; // not used after cargo_bin_in refactor

    #[test]
    fn extracts_ticket_from_bracket_attr() {
        let tf = TestFixtures::new();
        let root = tf.temp_dir.path();

        std::fs::write(root.join("a.js"), "// TODO [ticket=DEMO-123] implement thing").unwrap();

        let mut cmd = cargo_bin_in(&tf);
        let out = cmd.arg("--format").arg("json").arg("scan").output().unwrap();
        assert!(out.status.success());
        let s = String::from_utf8_lossy(&out.stdout);
        assert!(s.contains("DEMO-123"), "expected DEMO-123 in JSON: {s}");
    }

    #[test]
    fn extracts_ticket_from_bare_key() {
        let tf = TestFixtures::new();
        let root = tf.temp_dir.path();

        std::fs::write(root.join("b.rs"), "// TODO DEMO-999: implement more").unwrap();

        let mut cmd = cargo_bin_in(&tf);
        let out = cmd.arg("--format").arg("json").arg("scan").output().unwrap();
        assert!(out.status.success());
        let s = String::from_utf8_lossy(&out.stdout);
        assert!(s.contains("DEMO-999"), "expected DEMO-999 in JSON: {s}");
    }
}

mod words_toggle {
    use lotar::scanner::Scanner;
    use std::fs;
    use std::path::PathBuf;

    fn write_file(root: &std::path::Path, rel: &str, contents: &str) -> PathBuf {
        let p = root.join(rel);
        if let Some(parent) = p.parent() {
            fs::create_dir_all(parent).unwrap();
        }
        fs::write(&p, contents).unwrap();
        p
    }

    #[test]
    fn bare_ticket_key_is_not_detected_without_toggle() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        write_file(root, "src/main.rs", "// AUTH-123 implement login");

        let mut scanner = Scanner::new(PathBuf::from(root));
        scanner = scanner.with_ticket_detection(None, false);
        let refs = scanner.scan();
        assert_eq!(refs.len(), 0, "expected no detections without toggle");

        assert_eq!(scanner.extract_ticket_key_from_line("// AUTH-123 implement login"), Some("AUTH-123".to_string()));
    }

    #[test]
    fn issue_type_word_is_detected_as_signal() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        write_file(root, "src/lib.rs", "// Feature: implement signup");

        let mut scanner =
            Scanner::new(PathBuf::from(root)).with_signal_words(&["TODO".into(), "FIXME".into(), "Feature".into()]).with_ticket_detection(None, false);
        let refs = scanner.scan();
        assert_eq!(refs.len(), 1, "expected one detection with issue-type word");
        assert_eq!(refs[0].title.to_lowercase(), "implement signup");
    }
}

// Additional languages coverage consolidated from scanner_more_languages_test.rs
mod more_languages {
    use predicates::prelude::*;
    use std::fs;

    use super::{TestFixtures, cargo_bin_in};

    #[test]
    fn scan_html_block_comments() {
        let tf = TestFixtures::new();
        let root = tf.temp_dir.path();

        fs::write(root.join("index.html"), "<!DOCTYPE html>\n<!-- TODO: fix header layout -->\n<html><head></head><body></body></html>\n").unwrap();

        cargo_bin_in(&tf).arg("scan").assert().success().stdout(predicate::str::contains("Found 1 TODO comment(s):"));
    }

    #[test]
    fn component_block_comments_get_their_keys_once() {
        let source = "<script setup lang=\"ts\">\r\n// TODO: in script\r\n/* TODO: block in script */\r\n</script>\r\n<template><!-- TODO: tpl --></template>\r\n<style>\r\n/* TODO: css in style */\r\n</style>\r\n";
        for name in ["a.vue", "a.svelte", "a.html"] {
            let tf = TestFixtures::new();
            let file = tf.temp_dir.path().join(name);
            fs::write(&file, source).unwrap();

            let output = cargo_bin_in(&tf).args(["--format", "json", "verify"]).output().unwrap();
            let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
            let untracked: Vec<_> =
                report["findings"].as_array().unwrap().iter().filter(|f| f["code"] == "untracked_todo").map(|f| f["location"].as_str().unwrap()).collect();
            assert_eq!(untracked, [2, 3, 5, 7].map(|line| format!("{name}:{line}")), "{report}");

            let scan = || -> serde_json::Value {
                let output = cargo_bin_in(&tf).args(["--format", "json", "scan"]).assert().success();
                serde_json::from_slice(&output.get_output().stdout).unwrap()
            };
            let first = scan();
            assert_eq!(first["summary"]["created"], 4, "{first}");
            let keys: Vec<_> = first["findings"].as_array().unwrap().iter().map(|f| f["task_id"].as_str().unwrap().to_string()).collect();
            let mut expected = source.to_string();
            for (title, key) in ["in script", "block in script", "tpl", "css in style"].iter().zip(&keys) {
                expected = expected.replace(&format!("TODO: {title}"), &format!("TODO ({key}): {title}"));
            }
            assert_eq!(fs::read_to_string(&file).unwrap(), expected);

            let second = scan();
            assert_eq!((&second["count"], &second["summary"]["created"]), (&4.into(), &0.into()), "{second}");
            assert_eq!(fs::read_to_string(&file).unwrap(), expected);
        }
    }

    #[test]
    fn scan_css_block_comments() {
        let tf = TestFixtures::new();
        let root = tf.temp_dir.path();

        fs::write(root.join("styles.css"), "/* TODO: replace color palette */\nbody { color: #333; }\n").unwrap();

        cargo_bin_in(&tf).arg("scan").assert().success().stdout(predicate::str::contains("Found 1 TODO comment(s):"));
    }

    #[test]
    fn scan_sql_single_line_comments() {
        let tf = TestFixtures::new();
        let root = tf.temp_dir.path();

        fs::write(root.join("schema.sql"), "-- TODO: add indexes\nCREATE TABLE t(id INT);\n").unwrap();

        cargo_bin_in(&tf).arg("scan").assert().success().stdout(predicate::str::contains("Found 1 TODO comment(s):"));
    }

    #[test]
    fn scan_ini_semicolon_comments() {
        let tf = TestFixtures::new();
        let root = tf.temp_dir.path();

        fs::write(root.join("config.ini"), "; TODO: verify defaults\nkey=value\n").unwrap();

        cargo_bin_in(&tf).arg("scan").assert().success().stdout(predicate::str::contains("Found 1 TODO comment(s):"));
    }

    #[test]
    fn scan_toml_hash_comments() {
        let tf = TestFixtures::new();
        let root = tf.temp_dir.path();

        fs::write(root.join("config.toml"), "# TODO: refine config\nname = \"app\"\n").unwrap();

        cargo_bin_in(&tf).arg("scan").assert().success().stdout(predicate::str::contains("Found 1 TODO comment(s):"));
    }

    #[test]
    fn scan_hcl_hash_comments() {
        let tf = TestFixtures::new();
        let root = tf.temp_dir.path();

        fs::write(root.join("infra.hcl"), "# TODO: pin provider versions\n").unwrap();

        cargo_bin_in(&tf).arg("scan").assert().success().stdout(predicate::str::contains("Found 1 TODO comment(s):"));
    }

    #[test]
    fn scan_tf_hash_comments() {
        let tf = TestFixtures::new();
        let root = tf.temp_dir.path();

        fs::write(root.join("main.tf"), "# TODO: split modules\n").unwrap();

        cargo_bin_in(&tf).arg("scan").assert().success().stdout(predicate::str::contains("Found 1 TODO comment(s):"));
    }

    #[test]
    fn scan_lua_double_dash_comments() {
        let tf = TestFixtures::new();
        let root = tf.temp_dir.path();

        fs::write(root.join("script.lua"), "-- TODO: optimize loop\n").unwrap();

        cargo_bin_in(&tf).arg("scan").assert().success().stdout(predicate::str::contains("Found 1 TODO comment(s):"));
    }

    #[test]
    fn scan_powershell_hash_comments() {
        let tf = TestFixtures::new();
        let root = tf.temp_dir.path();

        fs::write(root.join("script.ps1"), "# TODO: handle errors\n").unwrap();

        cargo_bin_in(&tf).arg("scan").assert().success().stdout(predicate::str::contains("Found 1 TODO comment(s):"));
    }

    #[test]
    fn scan_yaml_hash_comments() {
        let tf = TestFixtures::new();
        let root = tf.temp_dir.path();

        fs::write(root.join("config.yaml"), "# TODO: adjust vars\nkey: val\n").unwrap();

        cargo_bin_in(&tf).arg("scan").assert().success().stdout(predicate::str::contains("Found 1 TODO comment(s):"));
    }

    #[test]
    fn scan_tsx_line_comments() {
        let tf = TestFixtures::new();
        let root = tf.temp_dir.path();

        fs::write(root.join("App.tsx"), "// TODO: wire props\nexport default function App(){ return null }\n").unwrap();

        cargo_bin_in(&tf).arg("scan").assert().success().stdout(predicate::str::contains("Found 1 TODO comment(s):"));
    }

    #[test]
    fn scan_markdown_html_comments() {
        let tf = TestFixtures::new();
        let root = tf.temp_dir.path();

        fs::write(root.join("README.md"), "# Doc\n<!-- TODO: refine docs -->\n").unwrap();

        cargo_bin_in(&tf).arg("scan").assert().success().stdout(predicate::str::contains("Found 1 TODO comment(s):"));
    }
}

/// DEV-285: module and extensionless file types are scanned, prose
/// "Note that ..." is not a finding, and --modified-only keeps the
/// --include filter while seeing new untracked folders.
#[test]
fn dev285_scanner_covers_new_types_and_modified_only_filters() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let git = |args: &[&str]| std::process::Command::new("git").current_dir(root).args(args).output().unwrap();
    git(&["init", "-q"]);
    std::fs::write(root.join("tracked.rs"), "fn a() {}\n").unwrap();
    git(&["add", "tracked.rs"]);
    git(&["-c", "user.name=t", "-c", "user.email=t@e", "-c", "commit.gpgsign=false", "commit", "-q", "-m", "init"]);
    std::fs::write(root.join("m.mjs"), "// TODO: module item\n").unwrap();
    std::fs::write(root.join("Makefile"), "# TODO: make item\n").unwrap();
    std::fs::write(root.join("prose.rs"), "// Note that this is prose\n// NOTE: real\n").unwrap();
    std::fs::create_dir_all(root.join("feature")).unwrap();
    std::fs::write(root.join("feature/new.rs"), "// TODO: new module\n").unwrap();
    std::fs::write(root.join("b.py"), "# TODO: python\n").unwrap();

    let titles = |scanner: &mut lotar::scanner::Scanner| {
        let mut t: Vec<String> = scanner.scan().into_iter().map(|r| r.title).collect();
        t.sort();
        t
    };
    let mut all = lotar::scanner::Scanner::new(root.to_path_buf());
    let found = titles(&mut all);
    for expected in ["make item", "module item", "new module", "python", "real"] {
        assert!(found.iter().any(|t| t == expected), "{expected}: {found:?}");
    }
    assert!(!found.iter().any(|t| t.contains("prose")), "{found:?}");

    let mut modified = lotar::scanner::Scanner::new(root.to_path_buf()).with_modified_only(true).with_include_ext(&["rs".to_string()]);
    let found = titles(&mut modified);
    assert_eq!(found, ["new module", "real"], "{found:?}");
}

/// DEV-1630: attributes set the ticket's fields and stay out of its title,
/// on both surfaces and whether or not the source keeps them.
mod ticket_titles {
    use lotar::api_types::ScanRequest;
    use lotar::services::scan_service::ScanService;
    use lotar::storage::manager::Storage;
    use lotar::storage::task::Task;
    use lotar::workspace::TasksDirectoryResolver;

    const SOURCE: &str = "// TODO: first thing [priority=high]\n\
        // TODO: fix [tags=infra,login] the login [assignee=sam]\n\
        // TODO: read arr[0] here [not metadata] [effort=3pt]\n\
        // TODO: [priority=high]\n\
        // TODO: keep  this   spacing\n";

    fn scan(rest: bool, strip: bool, text: &str) -> (Vec<Task>, String) {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("workspace");
        let tasks = root.join(".tasks");
        std::fs::create_dir_all(&tasks).unwrap();
        std::fs::write(tasks.join("config.yml"), "default:\n  project: SAFE\n  reporter: tester\n").unwrap();
        let source = root.join("main.rs");
        std::fs::write(&source, text).unwrap();
        let count = text.lines().count();
        let run = |created: usize| {
            if rest {
                let resolver = TasksDirectoryResolver::resolve(Some(tasks.to_str().unwrap()), None).unwrap();
                let request = ScanRequest {
                    paths: vec![source.to_string_lossy().to_string()],
                    project: Some("SAFE".into()),
                    strip_attributes: Some(strip),
                    ..Default::default()
                };
                let response = ScanService::run(&resolver, request).unwrap();
                assert_eq!(response.summary.created, created, "{:?}", response.entries);
            } else {
                let strip = format!("--strip-attributes={strip}");
                super::common::lotar_cmd().unwrap().current_dir(&root).args(["scan", "main.rs", &strip]).assert().success();
            }
            let tickets: Vec<_> = (1..=count).map(|n| std::fs::read_to_string(tasks.join(format!("SAFE/{n}.yml"))).unwrap()).collect();
            assert!(!tasks.join(format!("SAFE/{}.yml", count + 1)).exists());
            (tickets, std::fs::read_to_string(&source).unwrap())
        };
        let first = run(count);
        assert_eq!(run(0), first, "a second scan changes nothing");
        let storage = Storage::new(&tasks);
        let tasks = (1..=count).map(|n| storage.get(&format!("SAFE-{n}"), "SAFE").unwrap()).collect();
        (tasks, std::fs::read_to_string(&source).unwrap())
    }

    #[test]
    fn scan_titles_leave_out_attribute_blocks() {
        for rest in [false, true] {
            for strip in [false, true] {
                let (tasks, source) = scan(rest, strip, SOURCE);
                let titles: Vec<&str> = tasks.iter().map(|task| task.title.as_str()).collect();
                let case = format!("rest={rest} strip={strip}");
                assert_eq!(tasks[0].priority.as_str(), "High", "{case}");
                assert_eq!(tasks[1].tags, ["infra", "login"], "{case}");
                assert_eq!(titles[..3], ["first thing", "fix the login", "read arr[0] here [not metadata]"], "{case}");
                assert!(titles[3].starts_with("TODO in ") && titles[3].ends_with("main.rs:4"), "{case}: {}", titles[3]);
                assert_eq!(titles[4], "keep  this   spacing", "{case}");
                assert_eq!(source.contains("[priority=high]"), !strip, "{case}: {source}");
            }
        }
    }

    /// DEV-2042: a separator behind the blocks is no part of the title, and
    /// the edited line gets no gap before it.
    #[test]
    fn scan_titles_leave_out_the_separator_behind_leading_blocks() {
        // Comment, title, and the edited line without and with its blocks.
        const CASES: [(&str, &str, &str, &str); 12] = [
            ("FIXME [priority=High] [tag=ui]: fix y", "fix y", "FIXME KEY: fix y", "FIXME KEY [priority=High] [tag=ui]: fix y"),
            ("Bug [priority=high]: crashes", "crashes", "Bug KEY: crashes", "Bug KEY [priority=high]: crashes"),
            ("TODO [tag=ui] - dash", "dash", "TODO KEY - dash", "TODO KEY [tag=ui] - dash"),
            ("TODO [tag=ui]!: bang", "bang", "TODO KEY!: bang", "TODO KEY [tag=ui]!: bang"),
            ("TODO [tag=ui]:", "", "TODO KEY:", "TODO KEY [tag=ui]:"),
            ("TODO [tag=ui]: x: y - z", "x: y - z", "TODO KEY: x: y - z", "TODO KEY [tag=ui]: x: y - z"),
            ("TODO [tag=ui] --strict fails", "--strict fails", "TODO KEY --strict fails", "TODO KEY [tag=ui] --strict fails"),
            ("TODO: x - y", "x - y", "TODO KEY: x - y", "TODO KEY: x - y"),
            ("TODO: - x [tag=ui]", "- x", "TODO KEY: - x", "TODO KEY: - x [tag=ui]"),
            ("TODO: fix [tag=ui]: later", "fix: later", "TODO KEY: fix: later", "TODO KEY: fix [tag=ui]: later"),
            ("TODO [not metadata]: x [tag=ui]", "[not metadata]: x", "TODO KEY [not metadata]: x", "TODO KEY [not metadata]: x [tag=ui]"),
            ("TODO: arr[0]: x", "arr[0]: x", "TODO KEY: arr[0]: x", "TODO KEY: arr[0]: x"),
        ];
        let text: String = CASES.iter().map(|case| format!("// {}\n", case.0)).collect();
        for rest in [false, true] {
            for strip in [false, true] {
                let (tasks, source) = scan(rest, strip, &text);
                for (index, (task, line)) in tasks.iter().zip(source.lines()).enumerate() {
                    let (comment, title, stripped, kept) = CASES[index];
                    let case = format!("rest={rest} strip={strip} {comment}");
                    if title.is_empty() {
                        assert!(task.title.starts_with("TODO in ") && task.title.ends_with(&format!("main.rs:{}", index + 1)), "{case}: {}", task.title);
                    } else {
                        assert_eq!(task.title, title, "{case}");
                    }
                    let edited = if strip { stripped } else { kept };
                    assert_eq!(line, format!("// {}", edited.replace("KEY", &format!("(SAFE-{})", index + 1))), "{case}");
                }
            }
        }
    }

    /// DEV-1733: every tag of a comma list reaches the ticket, for `tag` and `tags`.
    #[test]
    fn scan_keeps_every_tag_of_a_comma_list() {
        const TAGS: &str = "// TODO: one [tags=infra,login]\n\
            // TODO: two [tags=q, r, effort=2h]\n\
            // TODO: three [tag=a,b]\n\
            // TODO: four [effort=1h, tag=k,l]\n\
            // TODO: five [tags=m] [tags=n]\n\
            // TODO: six [priority=high, note]\n";
        for rest in [false, true] {
            for strip in [false, true] {
                let (tasks, source) = scan(rest, strip, TAGS);
                let case = format!("rest={rest} strip={strip}");
                let found: Vec<_> = tasks.iter().map(|task| (task.title.as_str(), task.tags.join(" "), task.effort.as_deref())).collect();
                let expected = [
                    ("one", "infra login", None),
                    ("two", "q r", Some("2.00h")),
                    ("three", "a b", None),
                    ("four", "k l", Some("1.00h")),
                    ("five", "m n", None),
                    ("six [priority=high, note]", "", None),
                ]
                .map(|(title, tags, effort)| (title, tags.to_string(), effort));
                assert_eq!(found, expected, "{case}");
                assert_ne!(tasks[5].priority.as_str(), "High", "{case}");
                assert_eq!(source.contains("[tags=infra,login]"), !strip, "{case}: {source}");
                assert_eq!(source.contains("[tag=a,b]"), !strip, "{case}: {source}");
                assert!(source.contains("[priority=high, note]"), "{case}: {source}");
            }
        }
    }
}

/// DEV-1630: `--include .rs` means `--include rs`; the same for `--exclude`.
#[test]
fn extension_filters_accept_a_leading_dot() {
    let tmp = tempfile::tempdir().unwrap();
    std::fs::write(tmp.path().join("a.rs"), "// TODO: rust\n").unwrap();
    std::fs::write(tmp.path().join("b.py"), "# TODO: python\n").unwrap();
    let titles = |include: &[String], exclude: &[String]| -> Vec<String> {
        let mut scanner = lotar::scanner::Scanner::new(tmp.path().to_path_buf()).with_include_ext(include).with_exclude_ext(exclude);
        scanner.scan().into_iter().map(|r| r.title).collect()
    };
    assert_eq!(titles(&[".RS".into()], &[]), ["rust"]);
    assert_eq!(titles(&[], &[".rs".into()]), ["python"]);
}
