//! DEV-2034: files saved with a UTF-8 byte order mark, as some Windows tools
//! do, read the same as without it, on the CLI, over REST and from git, and a
//! save keeps all their content without the mark.

use crate::common;
use crate::common::cli::{Run, lotar_in};
use crate::common::env_mutex::EnvVarGuard;
use crate::common::git::{git, git_with, init_repo};
use lotar::api_server::{ApiServer, HttpRequest};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::fs;
use std::path::PathBuf;
use std::time::{Duration, SystemTime};
use tempfile::TempDir;

const BOM: &str = "\u{feff}";
// A key on the first line: in front of a comment the mark does no harm.
const GLOBAL: &str = "default:\n  project: APP\n# team config\nissue:\n  states: [Todo, InProgress, Done]\n  tags: [red, blue]\n";
const PROJECT: &str = "project:\n  name: Shop\n# app config\ndefault:\n  priority: High\n";
const HOME: &str = "default:\n  reporter: robin\n# my config\nserver:\n  port: 8123\n";
const AUTOMATION: &str =
    "automation:\n  max_iterations: 5\n  # our rules\n  rules:\n    - name: Greet\n      on:\n        created:\n          set:\n            priority: Low\n";
const SPRINT: &str = "plan:\n  label: Kickoff\n  goal: Ship it\nx_team: blue\ntasks:\n  - id: APP-1\n";
const RELEASE: &str = "version: 1.2.0\nlabel: Spring\nx_channel: beta\n";
const TICKET: &str = "title: First\nstatus: Todo\npriority: High\ntask_type: Feature\ncreated: 2026-01-01T00:00:00Z\nmodified: 2026-01-01T00:00:00Z\ntags: [red]\nreleases: [1]\n";
/// Leaves out `created`, so only the tolerant parser reads it.
const HAND_WRITTEN: &str = "title: Second\nstatus: todo\npriority: high\ntask_type: feature\n";

struct Workspace {
    _tmp: TempDir,
    root: PathBuf,
    mark: &'static str,
}

impl Workspace {
    fn new(mark: &'static str) -> Self {
        let tmp = common::temp_dir();
        let root = tmp.path().canonicalize().unwrap();
        for dir in ["home", ".tasks/APP", ".tasks/@sprints", ".tasks/@releases"] {
            fs::create_dir_all(root.join(dir)).unwrap();
        }
        let workspace = Self { _tmp: tmp, root, mark };
        for (file, content) in [
            ("home/.lotar", HOME),
            (".tasks/config.yml", GLOBAL),
            (".tasks/APP/config.yml", PROJECT),
            (".tasks/automation.yml", AUTOMATION),
            (".tasks/@sprints/1.yml", SPRINT),
            (".tasks/@releases/1.yml", RELEASE),
            (".tasks/APP/1.yml", TICKET),
            (".tasks/APP/2.yml", HAND_WRITTEN),
        ] {
            workspace.write(file, content);
        }
        workspace
    }

    fn write(&self, file: &str, content: &str) {
        let path = self.root.join(file);
        fs::write(&path, format!("{}{content}", self.mark)).unwrap();
        if content == HAND_WRITTEN {
            // Without `created` the ticket takes its file's time.
            let time = SystemTime::UNIX_EPOCH + Duration::from_secs(1_767_225_600);
            fs::File::options().write(true).open(&path).unwrap().set_modified(time).unwrap();
        }
    }

    fn read(&self, file: &str) -> String {
        fs::read_to_string(self.root.join(file)).unwrap()
    }

    fn command(&self) -> assert_cmd::Command {
        let mut cmd = lotar_in(&self.root);
        for var in ["LOTAR_WORKSPACE_ROOT", "LOTAR_PROJECT", "LOTAR_DEFAULT_PROJECT", "RUST_TEST_THREADS", "LOTAR_TEST_MODE", "LOTAR_TEST_SILENT"] {
            cmd.env_remove(var);
        }
        cmd.env("HOME", self.root.join("home"))
            .env("USERPROFILE", self.root.join("home"))
            .env("LOTAR_IGNORE_HOME_CONFIG", "0")
            .env("LOTAR_TASKS_DIR", self.root.join(".tasks"));
        cmd
    }

    /// What a command prints, without what differs between two workspaces: the folder and commit hashes.
    fn output(&self, args: &[&str]) -> (bool, String) {
        let (ok, text) = self.command().text(args);
        let mut text = text.replace(self.root.to_str().unwrap(), "<root>");
        if self.root.join(".git").exists() {
            for sha in git(&self.root, &["log", "--format=%H"]).lines() {
                for length in (7..=sha.len()).rev() {
                    text = text.replace(&sha[..length], "<sha>");
                }
            }
        }
        (ok, text)
    }

    /// The [`Self::output`] of a command that succeeds.
    fn printed(&self, args: &[&str]) -> String {
        let (ok, text) = self.output(args);
        assert!(ok, "lotar {args:?} failed:\n{text}");
        text
    }

    fn commit(&self, message: &str, date: &str) {
        git(&self.root, &["add", ".tasks"]);
        git_with(&self.root, &["commit", "-q", "-m", message], &[("GIT_AUTHOR_DATE", date), ("GIT_COMMITTER_DATE", date)]);
    }
}

/// The lines of an output, JSON lines parsed: maps print in any order.
fn lines(text: &str) -> Vec<Value> {
    text.lines().map(|line| serde_json::from_str(line).unwrap_or_else(|_| json!(line))).collect()
}

/// Every command prints the same for both workspaces and never the mark; returns what each printed.
fn same_output(commands: &[&[&str]]) -> Vec<String> {
    let (plain, marked) = (Workspace::new(""), Workspace::new(BOM));
    let printed: Vec<String> = commands.iter().map(|args| plain.printed(args)).collect();
    let differing: Vec<_> = commands.iter().zip(&printed).filter(|(args, plain)| lines(&marked.output(args).1) != lines(plain)).map(|(args, _)| args).collect();
    assert!(differing.is_empty(), "the mark changes: {differing:#?}");
    printed
}

#[test]
fn the_cli_reads_marked_files_like_plain_ones() {
    let printed = same_output(&[
        &["list", "--format", "json"],
        &["task", "show", "APP-1", "--format", "json"],
        &["config", "show", "--format", "json"],
        &["config", "show", "--project", "APP", "--explain"],
        &["config", "validate"],
        &["automation", "simulate", "--ticket", "APP-1", "--event", "created", "--format", "json"],
        &["sprint", "list", "--format", "json"],
        &["sprint", "show", "1", "--format", "json"],
        &["release", "list", "--format", "json"],
        &["release", "show", "1", "--format", "json"],
        &["trust", "--status"],
        &["verify"],
    ]);
    // The fixtures are read, not skipped the same way in both workspaces.
    for (index, needles) in
        [(0, vec!["First", "Second"]), (1, vec!["First"]), (2, vec!["robin", "8123"]), (5, vec!["Greet"]), (6, vec!["Kickoff"]), (8, vec!["1.2.0", "Spring"])]
    {
        for needle in needles {
            assert!(printed[index].contains(needle), "{needle} missing in: {}", printed[index]);
        }
    }
}

#[test]
fn rest_reads_marked_files_like_plain_ones() {
    let read = |mark| {
        let workspace = Workspace::new(mark);
        let home = workspace.root.join("home");
        let _env = [
            EnvVarGuard::set("LOTAR_TASKS_DIR", workspace.root.join(".tasks").to_str().unwrap()),
            EnvVarGuard::set("HOME", home.to_str().unwrap()),
            EnvVarGuard::set("USERPROFILE", home.to_str().unwrap()),
            EnvVarGuard::set("LOTAR_IGNORE_HOME_CONFIG", "0"),
            EnvVarGuard::clear("LOTAR_TEST_MODE"),
            EnvVarGuard::clear("LOTAR_PROJECT"),
            EnvVarGuard::clear("LOTAR_DEFAULT_REPORTER"),
        ];
        let mut api = ApiServer::new();
        lotar::routes::initialize(&mut api);
        [
            ("/api/tasks/list", None),
            ("/api/tasks/get", Some(("id", "APP-1"))),
            ("/api/config/show", Some(("project", "APP"))),
            ("/api/config/inspect", Some(("project", "APP"))),
            ("/api/automation/show", None),
            ("/api/sprints/list", None),
            ("/api/releases/list", None),
        ]
        .map(|(path, query)| {
            let response = api.handle_request(&HttpRequest {
                method: "GET".into(),
                path: path.into(),
                query: query.into_iter().map(|(key, value): (&str, &str)| (key.to_string(), value.to_string())).collect::<HashMap<_, _>>(),
                headers: HashMap::new(),
                body: Vec::new(),
            });
            let body = String::from_utf8(response.body).unwrap();
            assert!(!mark.is_empty() || response.status == 200, "{path}: {body}");
            (path, body.replace(workspace.root.to_str().unwrap(), "<root>"))
        })
    };
    let plain = read("");
    let differing: Vec<_> =
        read(BOM).into_iter().zip(&plain).filter(|((_, marked), (_, plain))| lines(marked) != lines(plain)).map(|((path, _), _)| path).collect();
    assert!(differing.is_empty(), "the mark changes: {differing:#?}");
    for (index, needles) in [(0, ["First", "Second"]), (2, ["robin", "High"]), (4, ["Greet", "Low"]), (5, ["Kickoff", "Ship it"]), (6, ["1.2.0", "Spring"])] {
        for needle in needles {
            assert!(plain[index].1.contains(needle), "{needle} missing in {}: {}", plain[index].0, plain[index].1);
        }
    }
}

#[test]
fn versions_in_git_read_like_plain_ones() {
    let read = |mark| {
        let workspace = Workspace::new(mark);
        init_repo(&workspace.root);
        workspace.commit("first", "2026-01-02T00:00:00Z");
        workspace.write(".tasks/APP/1.yml", &TICKET.replace("status: Todo", "status: Done"));
        workspace.commit("second", "2026-01-03T00:00:00Z");
        let first = git(&workspace.root, &["rev-parse", "HEAD~1"]);
        [
            vec!["changelog", "HEAD~1", "--format", "json"],
            vec!["changelog", "HEAD~1"],
            vec!["task", "history", "APP-1", "--format", "json"],
            vec!["task", "history-by-field", "status", "APP-1", "--format", "json"],
            vec!["task", "diff", "APP-1", "--fields", "--format", "json"],
            vec!["task", "at", "APP-1", &first],
        ]
        .map(|args| (args[..args.len().min(4)].join(" "), workspace.output(&args).1))
    };
    let plain = read("");
    let differing: Vec<_> =
        read(BOM).into_iter().zip(&plain).filter(|((_, marked), (_, plain))| lines(marked) != lines(plain)).map(|((command, _), _)| command).collect();
    assert!(differing.is_empty(), "the mark changes: {differing:#?}");
    assert!(plain[0].1.contains("Todo") && plain[0].1.contains("Done"), "{}", plain[0].1);
    assert!(plain[4].1.contains("Todo") && plain[4].1.contains("Done"), "{}", plain[4].1);
    assert!(plain[5].1.contains("title: First"), "{}", plain[5].1);
}

/// Each save, the file it writes and the text that file must still hold.
#[test]
fn a_save_keeps_the_content_and_drops_the_mark() {
    let saves: [(&[&str], &str, &[&str]); 6] = [
        (&["config", "set", "--global", "default.assignee", "sam"], ".tasks/config.yml", &["# team config", "tags: [red, blue]", "sam"]),
        (&["config", "set", "--project", "APP", "default.assignee", "sam"], ".tasks/APP/config.yml", &["# app config", "name: Shop", "sam"]),
        (&["task", "edit", "APP-1", "--title", "Renamed"], ".tasks/APP/1.yml", &["Renamed", "red", "created: 2026-01-01"]),
        (&["status", "APP-2", "Done"], ".tasks/APP/2.yml", &["Second", "Done"]),
        (&["sprint", "update", "1", "--goal", "Ship more"], ".tasks/@sprints/1.yml", &["Kickoff", "Ship more", "x_team: blue", "APP-1"]),
        (&["release", "update", "1", "--label", "Summer"], ".tasks/@releases/1.yml", &["1.2.0", "Summer", "x_channel: beta"]),
    ];
    for (args, file, kept) in saves {
        let (plain, marked) = (Workspace::new(""), Workspace::new(BOM));
        for workspace in [&plain, &marked] {
            workspace.printed(args);
            let saved = workspace.read(file);
            assert!(!saved.contains(BOM), "{args:?}: {saved:?}");
            for text in kept {
                assert!(saved.contains(text), "{args:?} lost {text}: {saved}");
            }
        }
        // Tickets and releases record the time of the save.
        if file.ends_with("config.yml") {
            assert_eq!(marked.read(file), plain.read(file), "{args:?}");
        }
    }
}

#[test]
fn saving_rules_keeps_comments_and_drops_the_mark() {
    let save = |mark| {
        let workspace = Workspace::new(mark);
        let _env = [
            EnvVarGuard::set("LOTAR_TASKS_DIR", workspace.root.join(".tasks").to_str().unwrap()),
            EnvVarGuard::set("LOTAR_IGNORE_HOME_CONFIG", "1"),
            EnvVarGuard::clear("LOTAR_PROJECT"),
        ];
        let mut api = ApiServer::new();
        lotar::routes::initialize(&mut api);
        let yaml = format!("{mark}{}", AUTOMATION.replace("priority: Low", "priority: Medium"));
        let response = api.handle_request(&HttpRequest {
            method: "POST".into(),
            path: "/api/automation/set".into(),
            query: HashMap::new(),
            headers: HashMap::new(),
            body: serde_json::to_vec(&json!({ "yaml": yaml })).unwrap(),
        });
        assert_eq!(response.status, 200, "{}", String::from_utf8_lossy(&response.body));
        workspace.read(".tasks/automation.yml")
    };
    let plain = save("");
    assert!(plain.contains("# our rules") && plain.contains("priority: Medium"), "{plain}");
    assert_eq!(save(BOM), plain);
}

#[test]
fn misspelled_config_keys_are_named_in_marked_files_too() {
    let (plain, marked) = (Workspace::new(""), Workspace::new(BOM));
    for workspace in [&plain, &marked] {
        workspace.write(".tasks/config.yml", &format!("{GLOBAL}strict_member: true\n"));
        workspace.write(".tasks/APP/config.yml", &format!("{PROJECT}auto:\n  identitiy: false\n"));
    }
    for args in [&["config", "validate", "--global"][..], &["config", "validate", "--project", "APP"], &["verify", "--strict"], &["config", "normalize"]] {
        let [(plain_ok, plain_text), (marked_ok, marked_text)] = [&plain, &marked].map(|workspace| workspace.command().text(args));
        assert_eq!(marked_ok, plain_ok, "lotar {args:?}: {marked_text}");
        let mut named = 0;
        for key in ["did you mean 'strict_members'", "did you mean 'auto.identity'"] {
            assert_eq!(marked_text.contains(key), plain_text.contains(key), "lotar {args:?}, {key}\nplain: {plain_text}\nmarked: {marked_text}");
            named += usize::from(plain_text.contains(key));
        }
        assert!(named > 0, "lotar {args:?} names no key: {plain_text}");
    }
}
