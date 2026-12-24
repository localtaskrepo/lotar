//! DEV-1728: in a linked git worktree of a served repo, without
//! `--tasks-dir`, the repo registry is the one of its main checkout.
use crate::common::cli::{Run, lotar_in};
use crate::common::env_mutex::EnvVarGuard;
use crate::common::git::{git, init_repo};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

const READS: [&[&str]; 3] = [&["show"], &["task", "timeline"], &["task", "relationships"]];

struct Repos {
    sandbox: tempfile::TempDir,
    _queue: EnvVarGuard,
}

impl Repos {
    /// `hub` served `app` (APP-1) and registers it, its package `app/pkg`
    /// (PKG-1) and `other` (OTH-1); `app` registers `near` (NEAR-1) by a
    /// relative path and has the linked worktree `worktrees/app/W-1`.
    fn new() -> Self {
        let sandbox = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
        let queue = EnvVarGuard::set("LOTAR_AGENT_QUEUE_DIR", &sandbox.path().join("queue").to_string_lossy());
        let repos = Self { sandbox, _queue: queue };
        repos.folder(
            "hub",
            "default:\n  tags: [shared]\nserver:\n  serve: [app]\nrepos:\n  app: ../app\n  pkg: ../app/pkg\n  other: ../other\n  near: ../missing\n",
            &[],
        );
        repos.folder("other", "", &["OTH"]);
        repos.folder("near", "", &["NEAR"]);
        repos.folder("app", "repos:\n  near: ../near\n", &["APP"]);
        repos.folder("app/pkg", "", &["PKG"]);
        let app = repos.at("app");
        init_repo(&app);
        git(&app, &["add", "."]);
        git(&app, &["commit", "-q", "-m", "init"]);
        git(&app, &["worktree", "add", "-q", "-b", "work", &repos.worktree().to_string_lossy()]);
        lotar::services::instance::record_instance(&[repos.at("hub/.tasks"), repos.at("app/.tasks")], None).unwrap();
        repos
    }

    fn at(&self, path: &str) -> PathBuf {
        self.sandbox.path().join(path)
    }

    fn worktree(&self) -> PathBuf {
        self.at("worktrees/app/W-1")
    }

    fn folder(&self, repo: &str, config: &str, projects: &[&str]) {
        let tasks = self.at(repo).join(".tasks");
        std::fs::create_dir_all(&tasks).unwrap();
        std::fs::write(tasks.join("config.yml"), config).unwrap();
        for project in projects {
            std::fs::create_dir_all(tasks.join(project)).unwrap();
            let ticket =
                format!("title: First of {repo}\nstatus: Todo\npriority: Low\ntype: Bug\ncreated: 2026-01-01T00:00:00Z\nmodified: 2026-01-01T00:00:00Z\n");
            std::fs::write(tasks.join(project).join("1.yml"), ticket).unwrap();
        }
    }

    /// `repo:ID` of every ticket `list --all-repos` finds from `dir`.
    fn listed(&self, dir: &Path) -> Vec<String> {
        let json = lotar(dir).json_ok(&["--format", "json", "list", "--all-repos"]);
        let mut found: Vec<String> =
            json["tasks"].as_array().unwrap().iter().map(|task| format!("{}:{}", task["repo"].as_str().unwrap(), task["id"].as_str().unwrap())).collect();
        found.sort();
        found
    }
}

fn lotar(dir: &Path) -> assert_cmd::Command {
    let mut cmd = lotar_in(dir);
    cmd.env("LOTAR_TEST_MODE", "1");
    for name in ["LOTAR_TASKS_DIR", "LOTAR_WORKSPACE_ROOT", "LOTAR_INSTANCE_DIR"] {
        cmd.env_remove(name);
    }
    cmd
}

fn failure(dir: &Path, args: &[&str]) -> String {
    let (ok, text) = lotar(dir).text(args);
    assert!(!ok, "lotar {args:?} succeeded:\n{text}");
    text
}

/// Every file below `root` with its content.
fn files(root: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
    let mut found = BTreeMap::new();
    for entry in std::fs::read_dir(root).unwrap().flatten() {
        let path = entry.path();
        if path.is_dir() {
            found.extend(files(&path));
        } else {
            found.insert(path.clone(), std::fs::read(&path).unwrap());
        }
    }
    found
}

#[test]
fn a_worktree_reads_other_repos_tickets_and_refuses_to_change_them() {
    let repos = Repos::new();
    let before = files(repos.sandbox.path());
    for dir in [repos.at("app"), repos.worktree()] {
        for id in ["OTH-1", "other:OTH-1", "NEAR-1", "near:NEAR-1"] {
            let repo = if id.contains("OTH") { "other" } else { "near" };
            for command in READS {
                let text = lotar(&dir).stdout_ok(&[command, &[id]].concat());
                let first = text.lines().next().unwrap();
                assert!(first.starts_with(&format!("From repo {repo}: ")) && first.ends_with(&format!("{repo}/.tasks")), "{command:?} {id}: {text}");
            }
            for args in [vec!["status", id, "Done"], vec!["assignee", id, "ann"], vec!["comment", id, "-m", "Hi"], vec!["task", "edit", id, "--title", "New"]] {
                let text = failure(&dir, &args);
                assert!(
                    text.contains(&format!("repo {repo}")) && text.contains("--tasks-dir ") && text.contains(&format!("{repo}/.tasks")),
                    "{args:?}: {text}"
                );
            }
        }
    }
    let after = files(repos.sandbox.path());
    let changed: Vec<_> = after.keys().chain(before.keys()).filter(|path| after.get(*path) != before.get(*path)).collect();
    assert!(changed.is_empty(), "{changed:?}");
}

#[test]
fn a_worktree_lists_the_same_repos_and_its_own_tickets_once() {
    let repos = Repos::new();
    let expected = ["app:APP-1", "near:NEAR-1", "other:OTH-1", "pkg:PKG-1"];
    assert_eq!(repos.listed(&repos.at("app")), expected);
    assert_eq!(repos.listed(&repos.worktree()), expected);
}

#[test]
fn a_worktree_reads_its_own_tickets_and_settings() {
    let repos = Repos::new();
    let ticket = repos.worktree().join(".tasks/APP/1.yml");
    std::fs::write(&ticket, std::fs::read_to_string(&ticket).unwrap().replace("First of app", "Changed here")).unwrap();
    for id in ["APP-1", "app:APP-1"] {
        assert!(lotar(&repos.worktree()).stdout_ok(&["show", id]).contains("Changed here"), "{id}");
        assert!(lotar(&repos.at("app")).stdout_ok(&["show", id]).contains("First of app"), "{id}");
    }
    let shown = |dir: &Path| lotar(dir).stdout_ok(&["config", "show", "--explain"]);
    assert!(shown(&repos.at("app")).contains("shared"));
    let here = shown(&repos.worktree());
    assert!(!here.contains("shared"), "only the registry comes from the main checkout\n{here}");
    assert!(here.contains("  other: ../other"), "config show names the repos in use\n{here}");
}

#[test]
fn own_config_wins_over_the_hub_and_the_hub_over_home() {
    let repos = Repos::new();
    for name in ["own", "from-hub", "from-home"] {
        repos.folder(name, "", &["SAME"]);
    }
    let path = |name: &str| repos.at(name).to_string_lossy().into_owned();
    let home = repos.at("home");
    std::fs::create_dir_all(&home).unwrap();
    let home_config = format!("repos:\n  a: {0}\n  b: {0}\n  c: {0}\n", path("from-home"));
    std::fs::write(home.join(concat!(".lo", "tar")), home_config).unwrap();
    let hub_config = format!("server:\n  serve: [app]\nrepos:\n  app: ../app\n  a: {0}\n  b: {0}\n", path("from-hub"));
    std::fs::write(repos.at("hub/.tasks/config.yml"), hub_config).unwrap();
    std::fs::write(repos.worktree().join(".tasks/config.yml"), format!("repos:\n  a: {}\n", path("own"))).unwrap();
    for (id, holder) in [("a:SAME-1", "own"), ("b:SAME-1", "from-hub"), ("c:SAME-1", "from-home")] {
        let mut cmd = lotar(&repos.worktree());
        cmd.env("HOME", &home).env("LOTAR_IGNORE_HOME_CONFIG", "0").env_remove("LOTAR_TEST_MODE").env_remove("RUST_TEST_THREADS");
        let text = cmd.stdout_ok(&["show", id]);
        assert!(text.contains(&format!("First of {holder}")), "{id}: {text}");
    }
}

#[test]
fn without_a_main_checkout_or_its_tasks_folder_the_ticket_is_not_found_as_before() {
    let repos = Repos::new();
    let not_found = || {
        for command in READS {
            let text = failure(&repos.worktree(), &[command, &["OTH-1"]].concat());
            assert!(text.contains("not found") && !text.contains("repo"), "{command:?}: {text}");
        }
        assert!(lotar(&repos.worktree()).stdout_ok(&["show", "APP-1"]).contains("First of app"));
    };
    std::fs::rename(repos.at("app/.tasks"), repos.at("app/moved")).unwrap();
    not_found();
    std::fs::rename(repos.at("app"), repos.at("gone")).unwrap();
    not_found();
    // Neither a repository nor a worktree.
    std::fs::remove_file(repos.worktree().join(".git")).unwrap();
    not_found();
}
