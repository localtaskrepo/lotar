//! DEV-2216: in a linked git worktree without a tasks folder of its own
//! (git ignores `.tasks`), every command uses the main checkout's.
use crate::common::cli::{Run, lotar_in};
use crate::common::git::{git, init_repo};
use std::path::{Path, PathBuf};

const CONFIG: &str = "default:\n  project: APP\nissue:\n  states: [Todo, InProgress, Done]\n  types: [Feature, Bug]\n  tags: ['*']\n";

struct Repos {
    sandbox: tempfile::TempDir,
}

impl Repos {
    /// `app` ignores its tasks folder `tasks` (APP-1), is on `fix/main` and
    /// has the linked worktree `wt/W-1` on `feat/work`.
    fn with_folder(tasks: &str) -> Self {
        crate::common::require_git();
        let repos = Self { sandbox: tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap() };
        let app = repos.at("app");
        std::fs::create_dir_all(app.join("src/deep")).unwrap();
        std::fs::write(app.join(".gitignore"), format!("{tasks}/\n")).unwrap();
        std::fs::write(app.join("src/deep/a.rs"), "// nothing yet\n").unwrap();
        init_repo(&app);
        git(&app, &["checkout", "-q", "-b", "fix/main"]);
        git(&app, &["add", "."]);
        git(&app, &["commit", "-q", "-m", "init"]);
        git(&app, &["worktree", "add", "-q", "-b", "feat/work", &repos.worktree().to_string_lossy()]);
        folder(&app.join(tasks), CONFIG, "APP", "First of app");
        repos
    }

    fn new() -> Self {
        Self::with_folder(".tasks")
    }

    fn at(&self, path: &str) -> PathBuf {
        self.sandbox.path().join(path)
    }

    fn worktree(&self) -> PathBuf {
        self.at("wt/W-1")
    }

    fn ticket(&self, number: u32) -> String {
        std::fs::read_to_string(self.at(&format!("app/.tasks/APP/{number}.yml"))).unwrap()
    }

    fn no_folder_in_the_worktree(&self) {
        for dir in ["", "src", "src/deep"] {
            assert!(!self.worktree().join(dir).join(".tasks").exists(), "a tasks folder in the worktree's '{dir}'");
        }
    }
}

fn folder(tasks: &Path, config: &str, project: &str, title: &str) {
    std::fs::create_dir_all(tasks.join(project)).unwrap();
    std::fs::write(tasks.join("config.yml"), config).unwrap();
    let ticket = format!("title: {title}\nstatus: Todo\npriority: Low\ntype: Bug\ncreated: 2026-01-01T00:00:00Z\nmodified: 2026-01-01T00:00:00Z\n");
    std::fs::write(tasks.join(project).join("1.yml"), ticket).unwrap();
}

fn lotar(dir: &Path) -> assert_cmd::Command {
    let mut cmd = lotar_in(dir);
    for name in ["LOTAR_TASKS_DIR", "LOTAR_WORKSPACE_ROOT", "LOTAR_INSTANCE_DIR", "LOTAR_TEST_MODE", "LOTAR_IGNORE_ENV_TASKS_DIR"] {
        cmd.env_remove(name);
    }
    cmd
}

fn failure(dir: &Path, args: &[&str]) -> String {
    let (ok, text) = lotar(dir).text(args);
    assert!(!ok, "lotar {args:?} succeeded:\n{text}");
    text
}

/// The tasks directory `config show` names from `dir`.
fn used(cmd: &mut assert_cmd::Command) -> PathBuf {
    let text = cmd.stdout_ok(&["config", "show"]);
    let line = text.lines().find(|line| line.contains("asks directory")).unwrap_or_else(|| panic!("{text}"));
    let path = PathBuf::from(line.split_once(':').unwrap().1.trim());
    path.canonicalize().unwrap_or(path)
}

fn real(path: PathBuf) -> PathBuf {
    path.canonicalize().unwrap()
}

/// Tests that need a real Git repository (see `common::require_git`).
mod git_required {
    use super::*;

    #[test]
    fn a_worktree_reads_and_changes_the_main_checkouts_tickets() {
        let repos = Repos::new();
        for dir in [repos.worktree(), repos.worktree().join("src/deep")] {
            assert_eq!(used(&mut lotar(&dir)), real(repos.at("app/.tasks")));
            assert!(lotar(&dir).stdout_ok(&["list"]).contains("First of app"));
            assert!(lotar(&dir).stdout_ok(&["show", "APP-1"]).contains("First of app"));
            for status in ["InProgress", "Todo"] {
                lotar(&dir).stdout_ok(&["status", "APP-1", status]);
                assert!(repos.ticket(1).contains(&format!("status: {status}")), "{}", repos.ticket(1));
            }
            let note = format!("Note from {}", dir.file_name().unwrap().to_string_lossy());
            lotar(&dir).stdout_ok(&["comment", "APP-1", "-m", &note]);
            lotar(&dir).stdout_ok(&["task", "edit", "APP-1", "--append", &format!("Text: {note}")]);
            assert!(repos.ticket(1).contains(&note) && repos.ticket(1).contains(&format!("Text: {note}")), "{}", repos.ticket(1));
        }
        repos.no_folder_in_the_worktree();
    }

    #[test]
    fn add_creates_the_ticket_in_the_main_checkouts_project_with_the_worktrees_branch() {
        let repos = Repos::new();
        lotar(&repos.worktree()).stdout_ok(&["add", "From the top"]);
        lotar(&repos.worktree().join("src/deep")).stdout_ok(&["add", "From below"]);
        for (number, title) in [(2, "From the top"), (3, "From below")] {
            let ticket = repos.ticket(number);
            assert!(ticket.contains(title) && ticket.contains("type: Feature"), "the branch is feat/work:\n{ticket}");
        }
        lotar(&repos.at("app")).stdout_ok(&["add", "In the main checkout"]);
        assert!(repos.ticket(4).contains("type: Bug"), "the branch is fix/main:\n{}", repos.ticket(4));
        repos.no_folder_in_the_worktree();
    }

    #[test]
    fn a_first_project_is_named_after_the_main_checkout() {
        let repos = Repos::new();
        std::fs::remove_dir_all(repos.at("app/.tasks/APP")).unwrap();
        std::fs::write(repos.at("app/.tasks/config.yml"), "issue:\n  tags: ['*']\n").unwrap();
        lotar(&repos.worktree()).stdout_ok(&["add", "First"]);
        assert!(repos.ticket(1).contains("First"));
        repos.no_folder_in_the_worktree();
    }

    #[test]
    fn mcp_uses_the_main_checkouts_folder() {
        let repos = Repos::new();
        let message =
            |id: u64, method: &str, params: serde_json::Value| serde_json::json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}).to_string();
        let hello = serde_json::json!({"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "test", "version": "1"}});
        let input = [
            message(0, "initialize", hello),
            serde_json::json!({"jsonrpc": "2.0", "method": "notifications/initialized"}).to_string(),
            message(1, "tools/call", serde_json::json!({"name": "task_list", "arguments": {}})),
            message(2, "tools/call", serde_json::json!({"name": "task_create", "arguments": {"title": "Over MCP", "project": "APP"}})),
        ]
        .map(|line| line + "\n")
        .concat();
        let out = lotar(&repos.worktree()).arg("mcp").write_stdin(input).output().unwrap();
        let text = String::from_utf8_lossy(&out.stdout);
        assert!(text.contains("First of app"), "{text}\n{}", String::from_utf8_lossy(&out.stderr));
        assert!(repos.ticket(2).contains("Over MCP"));
        repos.no_folder_in_the_worktree();
    }

    #[test]
    fn a_worktree_finds_tickets_of_repos_only_the_hub_registers() {
        let repos = Repos::new();
        let hub = "server:\n  serve: [app]\nrepos:\n  app: ../app\n  other: ../other\n";
        std::fs::create_dir_all(repos.at("hub/.tasks")).unwrap();
        std::fs::write(repos.at("hub/.tasks/config.yml"), hub).unwrap();
        folder(&repos.at("other/.tasks"), "", "OTH", "First of other");
        let queue = crate::common::env_mutex::EnvVarGuard::set("LOTAR_AGENT_QUEUE_DIR", &repos.at("queue").to_string_lossy());
        lotar::services::instance::record_instance(&[repos.at("hub/.tasks"), repos.at("app/.tasks")], None).unwrap();
        for id in ["OTH-1", "other:OTH-1"] {
            assert!(lotar(&repos.worktree()).stdout_ok(&["show", id]).contains("First of other"), "{id}");
        }
        let json = lotar(&repos.worktree()).json_ok(&["--format", "json", "list", "--all-repos"]);
        let mut ids: Vec<&str> = json["tasks"].as_array().unwrap().iter().map(|task| task["id"].as_str().unwrap()).collect();
        ids.sort_unstable();
        assert_eq!(ids, ["APP-1", "OTH-1"]);
        drop(queue);
    }

    #[test]
    fn the_flag_the_variable_and_an_own_folder_come_first() {
        let repos = Repos::new();
        for name in ["flag", "variable"] {
            folder(&repos.at(name), CONFIG, "APP", name);
        }
        let at = |name: &str| repos.at(name).to_string_lossy().into_owned();
        let worktree = repos.worktree();
        // An uninitialized folder of the worktree isn't one of its own.
        std::fs::create_dir_all(worktree.join(".tasks")).unwrap();
        assert_eq!(used(&mut lotar(&worktree)), real(repos.at("app/.tasks")));
        folder(&worktree.join(".tasks"), CONFIG, "APP", "own");
        assert_eq!(used(&mut lotar(&worktree.join("src"))), real(worktree.join(".tasks")));
        assert_eq!(used(lotar(&worktree).env("LOTAR_TASKS_DIR", at("variable"))), real(repos.at("variable")));
        let mut both = lotar(&worktree);
        both.env("LOTAR_TASKS_DIR", at("variable")).args(["--tasks-dir", &at("flag")]);
        assert_eq!(used(&mut both), real(repos.at("flag")));
    }

    #[test]
    fn the_nearest_folder_of_the_main_checkout_is_used() {
        let repos = Repos::new();
        folder(&repos.at("app/src/.tasks"), CONFIG, "APP", "of src");
        assert_eq!(used(&mut lotar(&repos.worktree().join("src/deep"))), real(repos.at("app/src/.tasks")));
        assert_eq!(used(&mut lotar(&repos.worktree())), real(repos.at("app/.tasks")));
    }

    #[test]
    fn a_folder_name_from_the_home_config_is_used_in_the_main_checkout() {
        let repos = Repos::with_folder(".work");
        let home = repos.at("home");
        std::fs::create_dir_all(&home).unwrap();
        std::fs::write(home.join(concat!(".lo", "tar")), "tasks_folder: .work\n").unwrap();
        let mut cmd = lotar(&repos.worktree());
        cmd.env("HOME", &home).env("LOTAR_IGNORE_HOME_CONFIG", "0").env_remove("RUST_TEST_THREADS");
        assert_eq!(used(&mut cmd), real(repos.at("app/.work")));
    }

    /// DEV-2239: test runs keep their temp folders in the checkout's `target/tmp`.
    #[test]
    fn a_test_in_a_temp_folder_of_a_checkout_does_not_use_its_tickets() {
        let repos = Repos::new();
        let test_mode = |dir: &Path| used(lotar(dir).env("LOTAR_TEST_MODE", "1"));
        for checkout in [repos.worktree(), repos.at("app")] {
            for temp in ["target/tmp/.tmpA", "target/tmp/.tmpA/.tmpB", "target/tmp/.tmpA/src"] {
                let dir = checkout.join(temp);
                std::fs::create_dir_all(&dir).unwrap();
                assert_eq!(test_mode(&dir), real(dir.clone()).join(".tasks"), "{}", dir.display());
                assert_eq!(used(&mut lotar(&dir)), real(repos.at("app/.tasks")), "outside tests: {}", dir.display());
            }
            assert_eq!(test_mode(&checkout.join("src/deep")), real(repos.at("app/.tasks")));
        }
    }

    /// `list` finds nothing from `dir`, and `add` makes a folder there.
    fn as_without_a_main_checkout(dir: &Path) {
        let (_, text) = lotar(dir).text(&["list"]);
        assert!(!text.contains("First of app"), "{}: {text}", dir.display());
        lotar(dir).stdout_ok(&["add", "Here"]);
        assert!(dir.join(".tasks/config.yml").exists(), "{}", dir.display());
    }

    #[test]
    fn without_a_main_checkout_with_tasks_the_current_folder_is_used_as_before() {
        // The main checkout has no initialized folder.
        let repos = Repos::new();
        std::fs::remove_file(repos.at("app/.tasks/config.yml")).unwrap();
        as_without_a_main_checkout(&repos.worktree());

        // The main checkout is gone.
        let repos = Repos::new();
        std::fs::rename(repos.at("app"), repos.at("gone")).unwrap();
        as_without_a_main_checkout(&repos.worktree());

        // No git repository.
        let plain = repos.at("plain");
        std::fs::create_dir_all(&plain).unwrap();
        std::fs::write(plain.join(".git"), "gitdir: nowhere\n").unwrap();
        as_without_a_main_checkout(&plain);

        // A bare repository, also one whose directory is named `.git`.
        for name in ["bare.git", "holder/.git"] {
            let repos = Repos::new();
            let bare = repos.at(name);
            std::fs::create_dir_all(bare.parent().unwrap()).unwrap();
            git(repos.at("app"), &["clone", "-q", "--bare", ".", &bare.to_string_lossy()]);
            folder(&bare.parent().unwrap().join(".tasks"), CONFIG, "APP", "First of app");
            let worktree = repos.at("wt/of-bare");
            git(&bare, &["worktree", "add", "-q", &worktree.to_string_lossy(), "feat/work"]);
            as_without_a_main_checkout(&worktree);
        }
    }

    #[test]
    fn a_submodule_or_nested_repository_does_not_get_the_outer_folder() {
        let repos = Repos::new();
        let library = repos.at("library");
        std::fs::create_dir_all(&library).unwrap();
        init_repo(&library);
        git(&library, &["commit", "-q", "--allow-empty", "-m", "init"]);
        let source = library.to_string_lossy();
        for checkout in [repos.at("app"), repos.worktree()] {
            git(&checkout, &["-c", "protocol.file.allow=always", "submodule", "--quiet", "add", "--force", &source, "sub"]);
            assert!(checkout.join("sub/.git").is_file());
            as_without_a_main_checkout(&checkout.join("sub"));
            let nested = checkout.join("nested");
            std::fs::create_dir_all(&nested).unwrap();
            init_repo(&nested);
            as_without_a_main_checkout(&nested);
        }
    }

    #[test]
    fn init_names_the_main_checkouts_folder_and_stops() {
        let repos = Repos::new();
        let before = std::fs::read_to_string(repos.at("app/.tasks/config.yml")).unwrap();
        for args in [&["init", "--yes"][..], &["config", "init", "--project=Second", "--dry-run"], &["config", "init", "--global", "--yes"]] {
            let text = failure(&repos.worktree(), args);
            assert!(text.contains(&real(repos.at("app/.tasks")).to_string_lossy().into_owned()) && text.contains("--tasks-dir"), "{args:?}: {text}");
        }
        repos.no_folder_in_the_worktree();
        assert_eq!(std::fs::read_to_string(repos.at("app/.tasks/config.yml")).unwrap(), before);
        assert_eq!(std::fs::read_dir(repos.at("app/.tasks")).unwrap().filter(|entry| entry.as_ref().unwrap().path().is_dir()).count(), 1);
        lotar(&repos.worktree()).stdout_ok(&["init", "--yes", "--project=Second", "--tasks-dir", ".tasks"]);
        assert_eq!(used(&mut lotar(&repos.worktree())), real(repos.worktree().join(".tasks")));
    }

    #[test]
    fn scan_reads_the_worktrees_code_and_files_in_the_main_checkout() {
        let repos = Repos::new();
        let (here, main) = (repos.worktree().join("src/deep/a.rs"), repos.at("app/src/deep/a.rs"));
        std::fs::write(&here, "// TODO: only in the worktree\n").unwrap();
        std::fs::write(&main, "// TODO: only in the main checkout\n").unwrap();
        lotar(&repos.worktree()).stdout_ok(&["scan"]);
        assert!(repos.ticket(2).contains("only in the worktree"), "{}", repos.ticket(2));
        assert!(!repos.at("app/.tasks/APP/3.yml").exists());
        assert!(std::fs::read_to_string(&here).unwrap().contains("APP-2"));
        assert_eq!(std::fs::read_to_string(&main).unwrap(), "// TODO: only in the main checkout\n");
        repos.no_folder_in_the_worktree();
    }

    #[test]
    fn verify_checks_the_worktrees_code_and_index() {
        let repos = Repos::new();
        std::fs::write(repos.at("app/src/deep/a.rs"), "// TODO: of the main checkout\n").unwrap();
        git(repos.at("app"), &["add", "."]);
        std::fs::write(repos.worktree().join("src/deep/a.rs"), "// TODO: of the worktree\n").unwrap();
        git(repos.worktree(), &["add", "."]);
        for args in [&["verify"][..], &["verify", "--staged"]] {
            let (_, text) = lotar(&repos.worktree()).text(args);
            assert!(text.contains("of the worktree") && !text.contains("of the main checkout"), "{args:?}: {text}");
        }
    }

    #[test]
    fn the_actor_comes_from_the_worktrees_git_config() {
        let repos = Repos::new();
        lotar(&repos.worktree()).env_remove("LOTAR_DEFAULT_REPORTER").stdout_ok(&["comment", "APP-1", "-m", "Who"]);
        assert!(repos.ticket(1).contains("Test User") || repos.ticket(1).contains("test@example.com"), "{}", repos.ticket(1));
        let text = lotar(&repos.worktree()).env_remove("LOTAR_DEFAULT_REPORTER").stdout_ok(&["whoami", "--explain"]);
        assert!(text.contains("feat/work") && !text.contains("fix/main"), "{text}");
    }
}
