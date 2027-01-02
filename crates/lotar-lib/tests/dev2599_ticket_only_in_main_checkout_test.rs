//! DEV-2599: in a linked git worktree with its own tasks folder, the error
//! for a ticket that only the main checkout has names that folder.
use crate::common::cli::{Run, lotar_in};
use crate::common::git::{git, init_repo};
use std::path::{Path, PathBuf};

const CONFIG: &str = "default:\n  project: APP\nissue:\n  states: [Todo, InProgress, Done]\n  types: [Feature, Bug]\n  tags: ['*']\n";
const HINT: &str = "main checkout";

struct Repos {
    sandbox: tempfile::TempDir,
}

impl Repos {
    /// `app` tracks `.tasks` (APP-1) and has the linked worktree `wt`; APP-2
    /// and NEW-7 were filed in `app` after that.
    fn new() -> Self {
        crate::common::require_git();
        let repos = Self { sandbox: tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap() };
        let app = repos.at("app");
        ticket(&app, "APP", 1);
        std::fs::write(app.join(".tasks/config.yml"), CONFIG).unwrap();
        init_repo(&app);
        git(&app, &["add", "."]);
        git(&app, &["commit", "-q", "-m", "init"]);
        git(&app, &["worktree", "add", "-q", "-b", "work", &repos.at("wt").to_string_lossy()]);
        ticket(&app, "APP", 2);
        ticket(&app, "NEW", 7);
        repos
    }

    fn at(&self, path: &str) -> PathBuf {
        self.sandbox.path().canonicalize().unwrap().join(path)
    }

    /// What the error must end with for a ticket of the main checkout.
    fn option(&self) -> String {
        format!("--tasks-dir {}", self.at("app/.tasks").display())
    }
}

fn ticket(repo: &Path, project: &str, number: u32) {
    let dir = repo.join(".tasks").join(project);
    std::fs::create_dir_all(&dir).unwrap();
    let text = format!("title: {project} {number}\nstatus: Todo\npriority: Low\ntype: Bug\ncreated: 2026-01-01T00:00:00Z\nmodified: 2026-01-01T00:00:00Z\n");
    std::fs::write(dir.join(format!("{number}.yml")), text).unwrap();
}

fn lotar(dir: &Path) -> assert_cmd::Command {
    let mut cmd = lotar_in(dir);
    for name in ["LOTAR_TASKS_DIR", "LOTAR_WORKSPACE_ROOT", "LOTAR_INSTANCE_DIR", "LOTAR_TEST_MODE", "LOTAR_IGNORE_ENV_TASKS_DIR"] {
        cmd.env_remove(name);
    }
    cmd
}

/// The exit code, stdout and stderr of a command that must fail.
fn failure(cmd: &mut assert_cmd::Command, args: &[&str]) -> (Option<i32>, String, String) {
    let output = cmd.output_of(args);
    let text = |bytes: &[u8]| String::from_utf8_lossy(bytes).into_owned();
    assert!(!output.status.success(), "lotar {args:?} succeeded:\n{}", text(&output.stdout));
    (output.status.code(), text(&output.stdout), text(&output.stderr))
}

/// Tests that need a real Git repository (see `common::require_git`).
mod git_required {
    use super::*;

    #[test]
    fn every_command_on_the_ticket_names_the_main_checkouts_folder_and_changes_nothing() {
        let repos = Repos::new();
        let (app, wt) = (repos.at("app"), repos.at("wt"));
        let status = [git(&app, &["status", "--porcelain", "-uall"]), git(&wt, &["status", "--porcelain", "-uall"])];
        let stored = std::fs::read_to_string(app.join(".tasks/APP/2.yml")).unwrap();
        let commands: [&[&str]; 11] = [
            &["show", "{}"],
            &["show", "{}", "--brief"],
            &["status", "{}"],
            &["status", "{}", "Done"],
            &["comment", "{}"],
            &["comment", "{}", "-m", "Hi"],
            &["assignee", "{}", "ann"],
            &["assignee", "{}", "--clear"],
            &["task", "edit", "{}", "--title", "New"],
            &["task", "timeline", "{}"],
            &["task", "relationships", "{}"],
        ];
        for command in commands {
            let run = |id: &str| failure(&mut lotar(&wt), &command.iter().map(|arg| if *arg == "{}" { id } else { arg }).collect::<Vec<_>>());
            let (missing_code, _, missing) = run("APP-99");
            assert!(!missing.contains(HINT), "{command:?}: {missing}");
            for id in ["APP-2", "app-2", "2", "NEW-7"] {
                let (code, stdout, stderr) = run(id);
                assert_eq!(code, missing_code, "{command:?} {id}");
                assert_eq!(stdout, "", "{command:?} {id}");
                assert!(stderr.contains("not found") && stderr.trim_end().ends_with(&repos.option()), "{command:?} {id}: {stderr}");
                assert_eq!(stderr.matches(HINT).count(), 1, "{command:?} {id}: {stderr}");
            }
        }
        assert_eq!([git(&app, &["status", "--porcelain", "-uall"]), git(&wt, &["status", "--porcelain", "-uall"])], status);
        assert_eq!(std::fs::read_to_string(app.join(".tasks/APP/2.yml")).unwrap(), stored);
        // `--project` limits a bare number to that project.
        let (_, _, stderr) = failure(&mut lotar(&wt), &["--project", "APP", "show", "7"]);
        assert!(!stderr.contains(HINT), "{stderr}");
        let (_, _, stderr) = failure(&mut lotar(&wt), &["--project", "NEW", "show", "7"]);
        assert!(stderr.trim_end().ends_with(&repos.option()), "{stderr}");
        // The worktree's own config problem is told once.
        std::fs::write(wt.join(".tasks/config.yml"), "default: [broken\n").unwrap();
        let (_, _, stderr) = failure(&mut lotar(&wt), &["show", "APP-2"]);
        assert_eq!((stderr.matches("is ignored").count(), stderr.matches(HINT).count()), (1, 1), "{stderr}");
        // The option the error gives works.
        assert!(lotar(&wt).stdout_ok(&["--tasks-dir", &app.join(".tasks").to_string_lossy(), "show", "APP-2"]).contains("APP 2"));
    }

    #[test]
    fn with_several_ids_only_those_of_the_main_checkout_get_the_hint() {
        let repos = Repos::new();
        let (_, stdout, stderr) = failure(&mut lotar(&repos.at("wt")), &["show", "APP-1", "APP-2", "APP-99", "NEW-7"]);
        assert!(stdout.contains("APP 1"), "{stdout}");
        let line = |id: &str| stderr.lines().find(|line| line.contains(&format!("'{id}'"))).unwrap_or_else(|| panic!("{id}: {stderr}"));
        assert!(line("APP-2").ends_with(&repos.option()) && line("NEW-7").ends_with(&repos.option()), "{stderr}");
        assert!(!line("APP-99").contains(HINT), "{stderr}");
    }

    #[test]
    fn json_errors_stay_json_and_carry_the_hint() {
        let repos = Repos::new();
        for args in [&["show", "APP-2"][..], &["status", "APP-2", "Done"], &["show", "APP-1", "APP-2"]] {
            let (_, stdout, stderr) = failure(&mut lotar(&repos.at("wt")), &[&["--format", "json"], args].concat());
            let error: serde_json::Value = serde_json::from_str(stderr.trim()).unwrap_or_else(|e| panic!("{e}: {stderr}"));
            assert!(error["message"].as_str().unwrap().ends_with(&repos.option()), "{error}");
            if args.len() == 3 && args[0] == "show" {
                let found: serde_json::Value = serde_json::from_str(&stdout).unwrap();
                assert_eq!((&found["tasks"][0]["id"], &found["not_found"][0]), (&"APP-1".into(), &"APP-2".into()));
            }
        }
    }

    #[test]
    fn no_hint_when_the_folder_was_chosen_or_this_is_the_main_checkout() {
        let repos = Repos::new();
        let wt = repos.at("wt");
        let own = wt.join(".tasks").to_string_lossy().into_owned();
        let plain = |cmd: &mut assert_cmd::Command, args: &[&str], id: &str| {
            let (_, _, stderr) = failure(cmd, args);
            assert!(stderr.contains(&format!("Task '{id}' not found")) && !stderr.contains(HINT), "{args:?}: {stderr}");
        };
        plain(&mut lotar(&wt), &["--tasks-dir", &own, "show", "APP-2"], "APP-2");
        for value in [own.as_str(), ".tasks"] {
            plain(lotar(&wt).env("LOTAR_TASKS_DIR", value), &["show", "APP-2"], "APP-2");
        }
        plain(&mut lotar(&repos.at("app")), &["show", "APP-3"], "APP-3");
        // Without a git repository.
        let bare = repos.at("bare");
        ticket(&bare, "APP", 1);
        std::fs::write(bare.join(".tasks/config.yml"), CONFIG).unwrap();
        plain(&mut lotar(&bare), &["show", "APP-2"], "APP-2");
    }

    #[test]
    fn a_main_checkout_that_cant_be_read_gives_the_plain_error() {
        let repos = Repos::new();
        let (wt, tasks) = (repos.at("wt"), repos.at("app/.tasks"));
        let plain = |id: &str| {
            let (_, _, stderr) = failure(&mut lotar(&wt), &["show", id]);
            assert!(stderr.trim_end().ends_with(&format!("Task '{id}' not found")) && stderr.lines().count() == 1, "{stderr}");
        };
        // Its broken config is not this command's problem, its tickets are there.
        std::fs::write(tasks.join("config.yml"), "default: [broken\n").unwrap();
        for id in ["APP-2", "2"] {
            let (_, _, stderr) = failure(&mut lotar(&wt), &["show", id]);
            assert!(stderr.trim_end().ends_with(&repos.option()) && stderr.lines().count() == 1, "{stderr}");
        }
        std::fs::remove_dir_all(&tasks).unwrap();
        plain("APP-2");
        std::fs::write(&tasks, "a file").unwrap();
        plain("APP-2");
        std::fs::remove_dir_all(repos.at("app")).unwrap();
        plain("APP-2");
    }
}
