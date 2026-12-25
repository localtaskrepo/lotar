//! DEV-1841: a manifest author without a name gives the email, and one
//! without either counts as none instead of as a person with no name.

use crate::common::env_mutex::EnvVarGuard;
use std::fs;
use tempfile::TempDir;

struct Workspace {
    tmp: TempDir,
    _env: EnvVarGuard,
}

/// A workspace whose only identity sources are these manifests.
fn workspace(manifests: &[(&str, &str)]) -> Workspace {
    let tmp = TempDir::new().unwrap();
    let tasks_dir = tmp.path().join(".tasks");
    fs::create_dir_all(tasks_dir.join("DEMO")).unwrap();
    fs::write(tasks_dir.join("config.yml"), "default.project: DEMO\n").unwrap();
    fs::write(tasks_dir.join("DEMO/config.yml"), "project:\n  name: Demo\n").unwrap();
    for (name, text) in manifests {
        fs::write(tmp.path().join(name), text).unwrap();
    }
    let env = EnvVarGuard::set("LOTAR_TASKS_DIR", tasks_dir.to_str().unwrap());
    Workspace { tmp, _env: env }
}

impl Workspace {
    /// Whether the command succeeded, its output and its errors.
    fn run(&self, args: &[&str]) -> (bool, String, String) {
        let output = crate::common::lotar_cmd()
            .unwrap()
            .env_remove("USER")
            .env_remove("USERNAME")
            .env_remove("LOTAR_DEFAULT_REPORTER")
            .current_dir(self.tmp.path())
            .args(args)
            .output()
            .unwrap();
        (output.status.success(), String::from_utf8(output.stdout).unwrap(), String::from_utf8(output.stderr).unwrap())
    }

    /// The user `whoami` names, or none when it finds no identity.
    fn user(&self) -> Option<String> {
        let (ok, out, err) = self.run(&["whoami", "--format=json"]);
        if !ok {
            assert!(format!("{out}{err}").contains("Could not resolve current user"), "{out}{err}");
            return None;
        }
        let json: serde_json::Value = serde_json::from_str(&out).unwrap();
        Some(json["user"].as_str().unwrap().to_string())
    }
}

fn check(manifest: &str, cases: &[(&str, Option<&str>)]) {
    for (text, expected) in cases {
        assert_eq!(workspace(&[(manifest, text)]).user().as_deref(), *expected, "{manifest}: {text}");
    }
}

#[test]
fn cargo_authors_give_a_name_else_an_email_else_nothing() {
    check(
        "Cargo.toml",
        &[
            ("[package]\nauthors = [\"<only@example.com>\"]\n", Some("only@example.com")),
            ("[package]\nauthors = [\"Jane <jane@example.com>\"]\n", Some("Jane")),
            ("[package]\nauthors = [\"\", \"<>\", \"  \", \"Bob <bob@example.com>\"]\n", Some("Bob")),
            ("[package]\nauthors = [\n  \"<>\", # it's nobody\n  \"<bob@example.com>\",\n]\n", Some("bob@example.com")),
            ("[package]\nauthors = [\"\", \"<>\", \" < > \"]\ndescription = \"not a person\"\n", None),
            ("[package]\nauthors = [\n  \"<>\",\n]\ndescription = \"not a person\"\n", None),
        ],
    );
}

#[test]
fn package_json_people_follow_the_same_rule() {
    check(
        "package.json",
        &[
            (r#"{"author": "Jane Doe <jane@example.com> (https://x.y)"}"#, Some("Jane Doe")),
            (r#"{"author": "Jane Doe (https://x.y)"}"#, Some("Jane Doe")),
            (r#"{"author": "<only@example.com>"}"#, Some("only@example.com")),
            (r#"{"author": "<>", "contributors": ["", "  ", "Bob <bob@example.com>"]}"#, Some("Bob")),
            (r#"{"author": {"name": "Jane", "email": "jane@example.com"}}"#, Some("Jane")),
            (r#"{"author": {"email": "jane@example.com"}}"#, Some("jane@example.com")),
            (r#"{"contributors": [{"name": " "}, {"email": "bob@example.com"}]}"#, Some("bob@example.com")),
            (r#"{"author": "<>", "contributors": ["", {"name": ""}]}"#, None),
        ],
    );
}

#[test]
fn csproj_authors_are_the_text_of_the_element() {
    check(
        "demo.csproj",
        &[
            ("<Project><PropertyGroup><Authors> Jane Doe </Authors></PropertyGroup></Project>", Some("Jane Doe")),
            ("<Project><PropertyGroup><Authors>  </Authors></PropertyGroup></Project>", None),
        ],
    );
}

#[test]
fn a_manifest_with_only_empty_authors_leaves_the_next_one() {
    let ws = workspace(&[("package.json", r#"{"author": "<>"}"#), ("Cargo.toml", "[package]\nauthors = [\"Jane <jane@example.com>\"]\n")]);
    assert_eq!(ws.user().as_deref(), Some("Jane"));
}

#[test]
fn an_empty_author_is_no_reporter_and_does_not_resolve_me() {
    let ws = workspace(&[("Cargo.toml", "[package]\nauthors = [\"<>\"]\n")]);
    let (ok, out, err) = ws.run(&["add", "Blank reporter", "--assignee", "bob"]);
    assert!(ok, "{out}{err}");
    let ticket = ws.tmp.path().join(".tasks/DEMO/1.yml");
    let saved = fs::read_to_string(&ticket).unwrap();
    assert!(!saved.contains("reporter:"), "{saved}");

    let (ok, out, err) = ws.run(&["assignee", "1", "@me"]);
    assert!(!ok && format!("{out}{err}").contains("Could not resolve @me"), "{out}{err}");
    assert_eq!(fs::read_to_string(&ticket).unwrap(), saved);
}

#[test]
fn whoami_explain_ends_the_resolution_order_with_the_manifest() {
    let ws = workspace(&[("Cargo.toml", "[package]\nauthors = [\"Jane <jane@example.com>\"]\n")]);
    let (ok, out, err) = ws.run(&["whoami", "--explain"]);
    assert!(ok, "{out}{err}");
    let text = format!("{out}{err}");
    let order = text.lines().find(|line| line.contains("Resolution order:")).unwrap_or_else(|| panic!("{text}"));
    assert!(order.ends_with("→ project manifest author"), "{order}");
}
