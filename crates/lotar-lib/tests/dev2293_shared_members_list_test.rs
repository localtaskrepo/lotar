//! DEV-2293: a new assignee or reporter joins the members list in use, in the
//! repository file that holds it. A list from outside the repository's files
//! (`~/.lotar`, the environment, `--config`, a hub's instance config) is never
//! copied into a config. The CLI, REST and MCP follow the same rule.

use crate::common::cli::{Run, silent_in};
use crate::common::env_mutex::EnvVarGuard;
use serde_json::{Value, json};
use std::fs;
use std::path::{Path, PathBuf};
use tempfile::TempDir;

/// Comments and spellings lotar would not write itself.
const HEAD: &str = "# Shared settings\ndefault.project: DEMO # the usual one\ndefault:\n  reporter: ann\n";
const SHARED: &str = "members: # everyone\n  - ann\n  - zoe\n# the end\n";
const SHARED_WITH_BOB: &str = "members: # everyone\n  - ann\n  - bob\n  - zoe\n# the end\n";
const PROJECT: &str = "# Demo's own settings\nproject:\n  name: Demo\n";
const TICKET: &str = "title: Seeded\nstatus: Todo\npriority: Medium\ntype: Feature\nreporter: ann\ncreated: 2026-01-01T00:00:00Z\n";
const STRICT: &str = "default.strict_members: true\n";

/// Every way to give a ticket a new assignee.
const WAYS: [&str; 7] = ["add", "assignee", "edit", "rest add", "rest update", "mcp create", "mcp update"];

struct Workspace {
    tmp: TempDir,
    /// `--config` for the CLI ways.
    inline: Option<String>,
    _env: Vec<EnvVarGuard>,
}

impl Workspace {
    fn new(global: &str, project: &str) -> Self {
        let tmp = TempDir::new().unwrap();
        fs::create_dir_all(tmp.path().join("repo/.tasks/DEMO")).unwrap();
        fs::create_dir_all(tmp.path().join("home")).unwrap();
        let env = vec![
            EnvVarGuard::set("LOTAR_TASKS_DIR", tmp.path().join("repo/.tasks").to_str().unwrap()),
            EnvVarGuard::set("HOME", tmp.path().join("home").to_str().unwrap()),
            EnvVarGuard::set("USERPROFILE", tmp.path().join("home").to_str().unwrap()),
            EnvVarGuard::clear("LOTAR_INSTANCE_DIR"),
            EnvVarGuard::clear("LOTAR_DEFAULT_REPORTER"),
        ];
        let workspace = Self { tmp, inline: None, _env: env };
        fs::write(workspace.global(), global).unwrap();
        fs::write(workspace.project(), project).unwrap();
        fs::write(workspace.ticket(), TICKET).unwrap();
        workspace
    }

    fn env(mut self, name: &'static str, value: &str) -> Self {
        self._env.push(EnvVarGuard::set(name, value));
        self
    }

    fn with_home(self, text: &str) -> Self {
        fs::write(self.home(), text).unwrap();
        self.env("LOTAR_IGNORE_HOME_CONFIG", "0")
    }

    fn with_instance(self, text: &str) -> Self {
        fs::create_dir_all(self.instance().parent().unwrap()).unwrap();
        fs::write(self.instance(), text).unwrap();
        let own = fs::read_to_string(self.global()).unwrap();
        fs::write(self.global(), format!("instance: ../hub\n{own}")).unwrap();
        self
    }

    fn tasks(&self) -> PathBuf {
        self.tmp.path().join("repo/.tasks")
    }
    fn global(&self) -> PathBuf {
        self.tasks().join("config.yml")
    }
    fn project(&self) -> PathBuf {
        self.tasks().join("DEMO/config.yml")
    }
    fn ticket(&self) -> PathBuf {
        self.tasks().join("DEMO/1.yml")
    }
    fn home(&self) -> PathBuf {
        self.tmp.path().join("home/.lotar")
    }
    fn instance(&self) -> PathBuf {
        self.tmp.path().join("hub/.tasks/config.yml")
    }

    fn configs(&self) -> Vec<Option<String>> {
        [self.global(), self.project(), self.home(), self.instance()].iter().map(|path| fs::read_to_string(path).ok()).collect()
    }

    fn cli(&self, args: &[&str]) -> (bool, String) {
        let mut all: Vec<&str> = self.inline.iter().flat_map(|pair| ["--config", pair.as_str()]).collect();
        all.extend(args);
        let ignore_home = std::env::var("LOTAR_IGNORE_HOME_CONFIG").unwrap_or_else(|_| "1".to_string());
        silent_in(self.tmp.path().join("repo")).env("LOTAR_IGNORE_HOME_CONFIG", ignore_home).text(&all)
    }

    /// Give a ticket the assignee `name`: whether it was saved, and what lotar said.
    fn assign(&self, way: &str, name: &str) -> (bool, String) {
        match way {
            "add" => self.cli(&["add", "New", "--project", "DEMO", "--assignee", name]),
            "assignee" => self.cli(&["assignee", "DEMO-1", name]),
            "edit" => self.cli(&["task", "edit", "DEMO-1", "--assignee", name]),
            "rest add" => rest("/api/tasks/add", &json!({"title": "New", "project": "DEMO", "assignee": name})),
            "rest update" => rest("/api/tasks/update", &json!({"id": "DEMO-1", "assignee": name})),
            "mcp create" => mcp("task_create", &json!({"title": "New", "project": "DEMO", "assignee": name})),
            "mcp update" => mcp("task_update", &json!({"id": "DEMO-1", "patch": {"assignee": name}})),
            other => panic!("unknown way {other}"),
        }
    }

    /// Whether a ticket is assigned to `name`.
    fn saved(&self, name: &str) -> bool {
        fs::read_dir(self.tasks().join("DEMO"))
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .filter(|path| path.file_name().is_some_and(|file| file != "config.yml") && path.extension().is_some_and(|ext| ext == "yml"))
            .any(|path| fs::read_to_string(path).unwrap().contains(&format!("assignee: {name}\n")))
    }

    fn members(&self) -> Vec<String> {
        lotar::config::resolution::config_for_project(&self.tasks(), Some("DEMO")).unwrap().members
    }
}

fn rest(path: &str, body: &Value) -> (bool, String) {
    let mut api = lotar::api_server::ApiServer::new();
    lotar::routes::initialize(&mut api);
    let resp = api.handle_request(&lotar::api_server::HttpRequest {
        method: "POST".to_string(),
        path: path.to_string(),
        query: Default::default(),
        headers: Default::default(),
        body: serde_json::to_vec(body).unwrap(),
    });
    (resp.status < 300, String::from_utf8(resp.body).unwrap())
}

fn mcp(tool: &str, arguments: &Value) -> (bool, String) {
    let line = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": tool, "arguments": arguments}}).to_string();
    let text = lotar::mcp::server::handle_json_line(&line);
    let reply: Value = serde_json::from_str(&text).unwrap();
    (reply["error"].is_null() && reply["result"]["isError"] != json!(true), text)
}

#[test]
fn a_new_name_joins_the_projects_own_list() {
    for way in WAYS {
        let global = format!("{HEAD}{SHARED}");
        let ws = Workspace::new(&global, &format!("{PROJECT}{SHARED}"));
        let (ok, said) = ws.assign(way, "bob");
        assert!(ok && ws.saved("bob"), "{way}: {said}");
        assert_eq!(fs::read_to_string(ws.project()).unwrap(), format!("{PROJECT}{SHARED_WITH_BOB}"), "{way}");
        assert_eq!(fs::read_to_string(ws.global()).unwrap(), global, "{way}");
    }
}

#[test]
fn with_no_list_the_project_gets_one() {
    for way in WAYS {
        let ws = Workspace::new(HEAD, PROJECT);
        let (ok, said) = ws.assign(way, "bob");
        assert!(ok && ws.saved("bob"), "{way}: {said}");
        assert_eq!(fs::read_to_string(ws.project()).unwrap(), format!("{PROJECT}members:\n- ann\n- bob\n"), "{way}");
        assert_eq!(fs::read_to_string(ws.global()).unwrap(), HEAD, "{way}");
    }
}

#[test]
fn a_new_name_joins_the_shared_list_the_project_uses() {
    for way in WAYS {
        for strict in ["", STRICT] {
            let ws = Workspace::new(&format!("{HEAD}{strict}{SHARED}"), PROJECT);
            let (ok, said) = ws.assign(way, "bob");
            assert!(ok && ws.saved("bob"), "{way}: {said}");
            assert_eq!(fs::read_to_string(ws.global()).unwrap(), format!("{HEAD}{strict}{SHARED_WITH_BOB}"), "{way}");
            assert_eq!(fs::read_to_string(ws.project()).unwrap(), PROJECT, "{way}");

            fs::write(ws.global(), format!("{HEAD}{strict}members: [ann, bob, carol]\n")).unwrap();
            assert_eq!(ws.members(), ["ann", "bob", "carol"], "{way}: the project follows the shared list");
        }
    }
}

/// The list may be spelled `default.members`; the file isn't rewritten for it.
#[test]
fn a_shared_list_under_default_members_stays_there() {
    let global = |bob: &str| {
        format!(
            "default:\n  project: DEMO\n  reporter: ann\n  # people\n  members:\n    - ann # lead\n{bob}    - zoe # design\nissue:\n  states: [Todo, Done] # two\n"
        )
    };
    for way in WAYS {
        let ws = Workspace::new(&global(""), PROJECT);
        let (ok, said) = ws.assign(way, "bob");
        assert!(ok && ws.saved("bob"), "{way}: {said}");
        assert_eq!(fs::read_to_string(ws.global()).unwrap(), global("    - bob\n"), "{way}");
        assert_eq!(fs::read_to_string(ws.project()).unwrap(), PROJECT, "{way}");
    }
}

/// However the shared file spells the list, only the new name is added.
#[test]
fn a_new_name_changes_nothing_else_in_the_shared_file() {
    let nested = "# shared\ndefault: # defaults\n  project: DEMO\n  reporter: ann\n";
    let rest = "issue:\n  states: [Todo, Done] # keep\n";
    let lists = [
        ("default.members: [ann, zoe] # team\n", "default.members: [ann, bob, zoe] # team\n"),
        ("members: [\n  ann, # lead\n  zoe, # design\n]\n", "members: [\n  ann, # lead\n  bob,\n  zoe, # design\n]\n"),
        ("  members: [\n    ann, # lead\n    # design\n    zoe\n]\n", "  members: [\n    ann, # lead\n    bob,\n    # design\n    zoe\n]\n"),
        ("\"members\":\n  [ann, # lead\n   \"zoe\"] # team\n", "\"members\":\n  [ann, # lead\n   bob,\n   \"zoe\"] # team\n"),
    ];
    for (before, after) in lists {
        for way in WAYS {
            let ws = Workspace::new(&format!("{nested}{before}{rest}"), PROJECT);
            let (ok, said) = ws.assign(way, "bob");
            assert!(ok && ws.saved("bob"), "{way}: {said}");
            assert_eq!(fs::read_to_string(ws.global()).unwrap(), format!("{nested}{after}{rest}"), "{way}");
        }
    }
}

/// A list the owner didn't sort keeps its order and comments.
#[test]
fn a_new_name_ends_a_list_that_is_not_sorted() {
    let list = "members:\n  - zoe # design\n  # leads\n  - ann # lead\n";
    for way in WAYS {
        let ws = Workspace::new(&format!("{HEAD}{list}"), PROJECT);
        let (ok, said) = ws.assign(way, "bob");
        assert!(ok && ws.saved("bob"), "{way}: {said}");
        assert_eq!(fs::read_to_string(ws.global()).unwrap(), format!("{HEAD}{list}  - bob\n"), "{way}");
    }
}

/// A workspace whose list comes from outside the repository's files, and what
/// a refusal calls the source. `--config` applies to the CLI only.
fn outside(case: usize, strict: &str) -> (Workspace, &'static str) {
    let global = format!("{HEAD}{strict}");
    let own_list = format!("{PROJECT}members: [ann, dan]\n");
    match case {
        0 => (Workspace::new(&global, PROJECT).with_home("members: [ann, zoe]\n"), "~/.lotar"),
        // Home ranks above the repository's shared list.
        1 => (Workspace::new(&format!("{global}members: [ann, dan]\n"), PROJECT).with_home("members: [ann, zoe]\n"), "~/.lotar"),
        // The environment and `--config` also rank above the project's own list.
        2 => (Workspace::new(&global, &own_list).env("LOTAR_MEMBERS", "ann,zoe"), "LOTAR_MEMBERS"),
        3 => (Workspace::new(&global, PROJECT).with_instance("members: [ann, zoe]\n"), "hub"),
        _ => {
            let mut inline = Workspace::new(&global, &own_list);
            inline.inline = Some("members=[ann, zoe]".to_string());
            (inline, "--config")
        }
    }
}

/// Runs `check` for each outside source and each way that can use it.
fn each_outside(strict: &str, check: impl Fn(&Workspace, &str, &str)) {
    for case in 0..5 {
        for way in WAYS {
            let (ws, source) = outside(case, strict);
            if ws.inline.is_none() || !way.contains(' ') {
                check(&ws, source, way);
            }
        }
    }
}

#[test]
fn a_list_from_outside_the_repository_is_not_copied() {
    each_outside("", |ws, source, way| {
        let before = ws.configs();
        let (ok, said) = ws.assign(way, "bob");
        assert!(ok && ws.saved("bob"), "{source}, {way}: {said}");
        assert_eq!(ws.configs(), before, "{source}, {way}");
    });
}

#[test]
fn strict_members_refuse_a_name_missing_from_a_list_outside_the_repository() {
    each_outside(STRICT, |ws, source, way| {
        let before = ws.configs();
        let (ok, said) = ws.assign(way, "bob");
        assert!(!ok && !ws.saved("bob"), "{source}, {way}: {said}");
        assert!(said.contains("'bob' is not in configured members"), "{source}, {way}: {said}");
        assert!(said.contains("The list comes from") && said.contains(source), "{source}, {way}: {said}");
        assert_eq!(ws.configs(), before, "{source}, {way}");

        let (ok, said) = ws.assign(way, "zoe");
        assert!(ok && ws.saved("zoe"), "{source}, {way}: {said}");
        assert_eq!(ws.configs(), before, "{source}, {way}");
    });
}

#[test]
fn a_dry_run_agrees_and_writes_nothing() {
    let runs: [&[&str]; 3] = [
        &["add", "New", "--project", "DEMO", "--assignee", "bob", "--dry-run"],
        &["assignee", "DEMO-1", "bob", "--dry-run"],
        &["task", "edit", "DEMO-1", "--assignee", "bob", "--dry-run"],
    ];
    for args in runs {
        let ws = Workspace::new(&format!("{HEAD}{STRICT}{SHARED}"), PROJECT);
        let before = ws.configs();
        let (ok, said) = ws.cli(args);
        assert!(ok && !ws.saved("bob"), "{args:?}: {said}");
        assert_eq!(ws.configs(), before, "{args:?}");
        // Two workspaces at once would wait for each other's environment.
        drop(ws);

        let ws = Workspace::new(&format!("{HEAD}{STRICT}"), PROJECT).with_home("members: [ann, zoe]\n");
        let (ok, said) = ws.cli(args);
        assert!(!ok && said.contains("The list comes from ~/.lotar"), "{args:?}: {said}");
    }
}

#[test]
fn the_ticket_and_the_shared_list_are_written_together() {
    for way in ["rest add", "rest update"] {
        // The shared config is written first, the ticket second.
        for failing in [0, 1] {
            let ws = Workspace::new(&format!("{HEAD}{SHARED}"), PROJECT);
            let before = (ws.configs(), fs::read_to_string(ws.ticket()).unwrap());
            lotar::storage::transaction::fault::fail_publish_at(failing);
            let (ok, said) = ws.assign(way, "bob");
            assert!(!ok && said.contains("injected publish failure"), "{way}, write {failing}: {said}");
            assert_eq!((ws.configs(), fs::read_to_string(ws.ticket()).unwrap()), before, "{way}, write {failing}");
            assert!(!ws.saved("bob"), "{way}, write {failing}");
        }
    }
}

/// A crash between the two writes leaves the journal; until the next ticket
/// write rolls it back, no command changes the shared config under it.
#[test]
fn a_crashed_write_of_the_shared_list_is_rolled_back() {
    let global = format!("{HEAD}{SHARED}");
    let ws = Workspace::new(&global, PROJECT);
    lotar::storage::transaction::fault::fail_journal_removal_times(2);
    let (ok, said) = ws.assign("rest update", "bob");
    assert!(!ok, "{said}");
    let journal = ws.tasks().join(".txn-pending.json");
    assert!(fs::read_to_string(&journal).unwrap().contains("\"config.yml\""), "the journal names the shared config");
    fs::write(ws.global(), format!("{HEAD}{SHARED_WITH_BOB}")).unwrap();

    let (ok, said) = ws.cli(&["config", "set", "default.status", "Todo", "--global"]);
    assert!(!ok && said.contains("pending"), "{said}");
    assert_eq!(fs::read_to_string(ws.global()).unwrap(), format!("{HEAD}{SHARED_WITH_BOB}"));

    let (ok, said) = ws.assign("rest update", "zoe");
    assert!(ok, "{said}");
    assert!(!journal.exists());
    assert_eq!(fs::read_to_string(ws.global()).unwrap(), global);
}

/// The state a process leaves that dies after it wrote `bob` to the strict
/// shared list and before it wrote the ticket.
fn crashed_adding_bob() -> Workspace {
    let ws = Workspace::new(&format!("{HEAD}{STRICT}{SHARED}"), PROJECT);
    lotar::storage::transaction::fault::fail_journal_removal_times(2);
    let (ok, said) = ws.assign("rest add", "bob");
    assert!(!ok, "{said}");
    assert!(ws.tasks().join(".txn-pending.json").exists());
    fs::write(ws.global(), format!("{HEAD}{STRICT}{SHARED_WITH_BOB}")).unwrap();
    ws
}

/// The retry rolls the crashed write back, so it adds the name again.
#[test]
fn a_retry_after_a_crash_adds_the_name_again() {
    for way in WAYS {
        let ws = crashed_adding_bob();
        let (ok, said) = ws.assign(way, "bob");
        assert!(ok && ws.saved("bob"), "{way}: {said}");
        assert_eq!(fs::read_to_string(ws.global()).unwrap(), format!("{HEAD}{STRICT}{SHARED_WITH_BOB}"), "{way}");
    }
}

/// A move checks the list as it is after the rollback, too.
#[test]
fn a_move_after_a_crash_is_checked_against_the_restored_list() {
    let ws = crashed_adding_bob();
    fs::write(ws.ticket(), format!("{TICKET}assignee: bob\n")).unwrap();
    fs::create_dir_all(ws.tasks().join("OTHER")).unwrap();
    let (ok, said) = ws.cli(&["task", "move", "DEMO-1", "--to", "OTHER"]);
    assert!(!ok && said.contains("Allowed members: ann, zoe"), "{said}");
}

/// Projects that use the shared list add names to it at the same time.
#[test]
fn names_added_at_the_same_time_all_stay() {
    let ws = Workspace::new(&format!("{HEAD}{SHARED}"), PROJECT);
    let root = ws.tasks();
    let threads: Vec<_> = (0..6)
        .map(|number| {
            let root = root.clone();
            fs::create_dir_all(root.join(format!("P{number}"))).unwrap();
            std::thread::spawn(move || add_with_assignee(&root, &format!("P{number}"), &format!("user{number}")))
        })
        .collect();
    for thread in threads {
        thread.join().unwrap();
    }
    let members = ws.members();
    for number in 0..6 {
        assert!(members.contains(&format!("user{number}")), "{members:?}");
    }
}

fn add_with_assignee(root: &Path, project: &str, name: &str) {
    let mut storage = lotar::storage::manager::Storage::new(root);
    let new =
        lotar::api_types::TaskCreate { title: "New".to_string(), project: Some(project.to_string()), assignee: Some(name.to_string()), ..Default::default() };
    lotar::services::task_service::TaskService::create(&mut storage, new).unwrap();
}
