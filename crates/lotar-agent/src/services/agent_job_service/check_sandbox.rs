//! Runs the repository's code that lotar itself starts for a job, its checks
//! and git hooks, in the sandbox the job's profile names (`check_sandbox`,
//! DEV-2517): that code is what an agent wrote. Only the hooks go inside, not
//! git: a commit is still signed and a push still reaches its remote, and git
//! itself refuses both when a hook does. Git runs the stand-ins [`hooks`]
//! writes instead of the repository's hooks, and each starts the real one
//! through the sandbox's command.

use super::{JOB_REGISTRY, git_command};
use crate::config::AgentConfigExt;
use crate::config::types::{AgentCheckSandbox, ResolvedConfig};
use crate::errors::AgentResult;
use crate::services::process_runner::quote;
use crate::utils::git::ExtraGitConfig;
use std::path::{Path, PathBuf};

/// The hooks git runs on this side of a push or fetch (githooks(5)).
const CLIENT_HOOKS: &[&str] = &[
    "applypatch-msg",
    "pre-applypatch",
    "post-applypatch",
    "pre-commit",
    "pre-merge-commit",
    "prepare-commit-msg",
    "commit-msg",
    "post-commit",
    "pre-rebase",
    "post-checkout",
    "post-merge",
    "pre-push",
    "post-rewrite",
    "pre-auto-gc",
    "post-index-change",
    "reference-transaction",
];

/// The sandbox of the job's profile; `None`: the code runs as lotar does.
pub(super) fn of_job(job_id: &str, config: &ResolvedConfig) -> Option<AgentCheckSandbox> {
    let profile = JOB_REGISTRY.lock().ok()?.jobs.get(job_id)?.record.agent_profile.clone()?;
    let sandbox = config.agent().agent_profiles.get(&profile)?.check_sandbox.clone()?;
    (!sandbox.command.trim().is_empty()).then_some(sandbox)
}

fn is_outside(sandbox: &AgentCheckSandbox, name: &str) -> bool {
    sandbox.outside.iter().any(|entry| entry.trim() == name.trim())
}

/// The shell command that runs the check `command` in the sandbox.
pub(super) fn wrapped(sandbox: Option<&AgentCheckSandbox>, command: &str) -> String {
    match sandbox.filter(|sandbox| !is_outside(sandbox, command)) {
        Some(sandbox) => format!("{} /bin/sh -c {}", sandbox.command.trim(), quote(command)),
        None => command.to_string(),
    }
}

/// While the result lives, the hooks of every git this thread starts in
/// `repo` run in the sandbox. An error means they can't: the caller must not
/// go on to a commit or push.
pub(super) fn hooks(sandbox: Option<&AgentCheckSandbox>, repo: &Path) -> AgentResult<Option<ExtraGitConfig>> {
    let Some(sandbox) = sandbox else { return Ok(None) };
    let failed = |err: String| format!("could not set up the sandbox for the git hooks (`check_sandbox`): {err}");
    let dir = stand_ins(sandbox).map_err(|err| failed(err.to_string()))?;
    let mut entries = vec![("core.hooksPath".to_string(), dir.to_string_lossy().into_owned())];
    for (key, command) in configured_hooks(repo).map_err(|err| failed(err.to_string()))? {
        let name = key.strip_prefix("hook.").and_then(|key| key.strip_suffix(".command")).unwrap_or_default();
        let run = if is_outside(sandbox, name) {
            command
        } else {
            // Git adds the hook's arguments to the end of the command.
            format!("{} /bin/sh -c {} lotar-hook", sandbox.command.trim(), quote(&format!("{command} \"$@\"")))
        };
        entries.push((key, format!("unset GIT_CONFIG_COUNT; {run}")));
    }
    Ok(Some(ExtraGitConfig::set(entries)))
}

/// The hooks git reads from its config (`hook.<name>.command`), as key and command.
fn configured_hooks(repo: &Path) -> AgentResult<Vec<(String, String)>> {
    let _own = ExtraGitConfig::set(Vec::new());
    let output = git_command(repo).args(["config", "--null", "--get-regexp", r"^hook\..*\.command$"]).output().map_err(|err| err.to_string())?;
    // 1: no such key.
    if !matches!(output.status.code(), Some(0 | 1)) {
        return Err(String::from_utf8_lossy(&output.stderr).trim().to_string().into());
    }
    let listed = String::from_utf8_lossy(&output.stdout);
    Ok(listed.split_terminator('\0').filter_map(|entry| entry.split_once('\n')).map(|(key, command)| (key.to_string(), command.to_string())).collect())
}

/// The script git runs as its `hook`. The repository's own hook is looked up
/// when it runs, as a rebase can bring or change it. Without lotar's extra
/// config it sees the repository's real settings.
fn stand_in(sandbox: &AgentCheckSandbox, hook: &str) -> String {
    let run = if is_outside(sandbox, hook) {
        r#"exec "$hook" "$@""#.to_string()
    } else {
        // Through sh, as git also runs a hook without a `#!` line.
        format!(r#"exec {} /bin/sh -c '"$0" "$@"' "$hook" "$@""#, sandbox.command.trim())
    };
    format!(
        r#"#!/bin/sh
# Written by lotar: runs the repository's own hook as `check_sandbox` says.
unset GIT_CONFIG_COUNT
dir=$(git rev-parse --git-path hooks </dev/null) || exit 1
hook=$dir/{hook}
[ -f "$hook" ] && [ -x "$hook" ] || exit 0
{run}
"#
    )
}

/// The folder with a stand-in for each hook. It is the same for the same
/// setting, outside any repository, and repaired on each use: what runs in
/// the sandbox must not be able to write there.
#[cfg(unix)]
fn stand_ins(sandbox: &AgentCheckSandbox) -> std::io::Result<PathBuf> {
    use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
    let scripts: Vec<_> = CLIENT_HOOKS.iter().map(|hook| (*hook, stand_in(sandbox, hook))).collect();
    let hash = blake3::hash(scripts.iter().map(|(_, script)| script.as_str()).collect::<String>().as_bytes()).to_hex();
    let dir = std::path::absolute(crate::services::state_dir::machine())?.join("check-sandbox").join(&hash[..16]);
    std::fs::DirBuilder::new().recursive(true).mode(0o700).create(&dir)?;
    for (hook, script) in scripts {
        let path = dir.join(hook);
        if std::fs::read_to_string(&path).ok().as_deref() != Some(script.as_str()) {
            crate::storage::safety::atomic_write_file(&path, &script)?;
        }
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755))?;
    }
    Ok(dir)
}

#[cfg(not(unix))]
fn stand_ins(_: &AgentCheckSandbox) -> std::io::Result<PathBuf> {
    Err(std::io::Error::other("it needs a POSIX shell, so it works on macOS and Linux only"))
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;
    use std::process::Output;

    /// A repository with one commit, next to a file its code must not read
    /// and a stand-in for a sandbox that refuses it.
    struct Fixture {
        dir: tempfile::TempDir,
    }

    impl Fixture {
        fn new() -> Self {
            let dir = tempfile::tempdir().expect("dir");
            // SAFETY: nextest runs each test in its own process.
            unsafe { std::env::set_var("LOTAR_AGENT_QUEUE_DIR", dir.path().join("state")) };
            let fixture = Self { dir };
            fixture.write("secret", "token\n");
            fixture.write(
                "box",
                &format!(
                    "#!/bin/sh\necho in >> '{at}/boxed'\nchmod 000 '{at}/secret'\n\"$@\"\ncode=$?\nchmod 600 '{at}/secret'\nexit $code\n",
                    at = fixture.path("").display()
                ),
            );
            std::fs::create_dir(fixture.path("repo")).expect("repo");
            fixture.ok(&["init", "--quiet", "-b", "main"]);
            for (key, value) in [("user.name", "Test"), ("user.email", "test@example.com"), ("commit.gpgsign", "false"), ("core.hooksPath", ".githooks")] {
                fixture.ok(&["config", key, value]);
            }
            fixture.ok(&["commit", "--quiet", "--allow-empty", "-m", "first"]);
            fixture
        }

        fn path(&self, name: &str) -> PathBuf {
            self.dir.path().join(name)
        }

        /// Write an executable file.
        fn write(&self, name: &str, text: &str) {
            let path = self.path(name);
            std::fs::create_dir_all(path.parent().expect("parent")).expect("folder");
            std::fs::write(&path, text).expect("write");
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700)).expect("executable");
        }

        /// The repository's `hook`, which reads the file outside.
        fn hook(&self, hook: &str) {
            self.write(&format!("repo/.githooks/{hook}"), &format!("#!/bin/sh\ncat '{}'\n", self.path("secret").display()));
        }

        fn sandbox(&self, outside: &[&str]) -> AgentCheckSandbox {
            AgentCheckSandbox { command: quote(&self.path("box").to_string_lossy()), outside: outside.iter().map(|name| name.to_string()).collect() }
        }

        fn git(&self, args: &[&str]) -> Output {
            git_command(&self.path("repo")).args(args).output().expect("git")
        }

        fn ok(&self, args: &[&str]) {
            let output = self.git(args);
            assert!(output.status.success(), "git {args:?}: {}", said(&output));
        }

        /// How often the sandbox was used.
        fn boxed(&self) -> usize {
            std::fs::read_to_string(self.path("boxed")).unwrap_or_default().lines().count()
        }
    }

    fn said(output: &Output) -> String {
        String::from_utf8_lossy(&output.stdout).into_owned() + &String::from_utf8_lossy(&output.stderr)
    }

    const COMMIT: &[&str] = &["commit", "--quiet", "--allow-empty", "-m", "work"];

    #[test]
    fn a_hook_that_reads_outside_the_worktree_is_refused_and_so_is_its_commit() {
        let fixture = Fixture::new();
        fixture.hook("pre-commit");
        let sandbox = fixture.sandbox(&[]);

        let hooks = hooks(Some(&sandbox), &fixture.path("repo")).expect("set up");
        let refused = fixture.git(COMMIT);
        assert!(!refused.status.success() && said(&refused).contains("Permission denied"), "{}", said(&refused));
        drop(hooks);

        fixture.ok(COMMIT);
        assert_eq!(fixture.boxed(), 1, "after it, hooks run as before");
    }

    #[test]
    fn a_push_is_refused_with_its_hook_and_the_hook_still_gets_its_input() {
        let fixture = Fixture::new();
        fixture.ok(&["init", "--quiet", "--bare", "../remote.git"]);
        fixture.ok(&["remote", "add", "origin", "../remote.git"]);
        fixture.hook("pre-push");
        let sandbox = fixture.sandbox(&[]);
        let _hooks = hooks(Some(&sandbox), &fixture.path("repo")).expect("set up");

        let refused = fixture.git(&["push", "--quiet", "origin", "main"]);
        assert!(!refused.status.success() && said(&refused).contains("Permission denied"), "{}", said(&refused));

        fixture.write("repo/.githooks/pre-push", &format!("#!/bin/sh\n{{ echo \"$1\"; cat; }} > '{}'\n", fixture.path("got").display()));
        fixture.ok(&["push", "--quiet", "origin", "main"]);
        let got = std::fs::read_to_string(fixture.path("got")).expect("the hook ran");
        assert!(got.starts_with("origin\nrefs/heads/main "), "{got}");
    }

    #[test]
    fn a_hook_of_the_git_config_runs_in_the_sandbox_too() {
        let fixture = Fixture::new();
        fixture.ok(&["config", "hook.gate.event", "pre-commit"]);
        fixture.ok(&["config", "hook.gate.command", &format!("cat '{}'", fixture.path("secret").display())]);
        // Before git 2.54 such a hook doesn't run at all.
        fixture.ok(COMMIT);
        let sandbox = fixture.sandbox(&[]);
        let _hooks = hooks(Some(&sandbox), &fixture.path("repo")).expect("set up");
        let listed = git_command(&fixture.path("repo")).args(["config", "--get", "hook.gate.command"]).output().expect("git");
        let listed = String::from_utf8_lossy(&listed.stdout).into_owned();
        assert!(listed.contains("/box") && listed.contains("/secret"), "{listed}");
        let ran = std::process::Command::new("/bin/sh").args(["-c", listed.trim()]).output().expect("sh");
        assert!(!ran.status.success() && said(&ran).contains("Permission denied"), "{}", said(&ran));
    }

    #[test]
    fn what_is_listed_as_outside_runs_outside() {
        let fixture = Fixture::new();
        fixture.hook("pre-commit");
        let sandbox = fixture.sandbox(&["pre-commit", "npm test"]);
        let _hooks = hooks(Some(&sandbox), &fixture.path("repo")).expect("set up");
        fixture.ok(COMMIT);
        assert_eq!(fixture.boxed(), 0);
        assert_eq!(wrapped(Some(&sandbox), "npm test"), "npm test");
        assert_ne!(wrapped(Some(&sandbox), "npm run lint"), "npm run lint");
    }

    #[test]
    fn a_check_runs_in_the_sandbox_with_its_quotes_and_exit_code() {
        let fixture = Fixture::new();
        let sandbox = fixture.sandbox(&[]);
        let run = |check: &str| std::process::Command::new("/bin/sh").args(["-c", &wrapped(Some(&sandbox), check)]).output().expect("sh");
        let refused = run(&format!("cat '{}'", fixture.path("secret").display()));
        assert!(!refused.status.success() && said(&refused).contains("Permission denied"), "{}", said(&refused));
        let ran = run("printf '%s' \"it's\" && exit 7");
        assert_eq!((said(&ran).as_str(), ran.status.code()), ("it's", Some(7)));
        assert_eq!(wrapped(None, "npm test"), "npm test", "without the setting nothing changes");
    }

    /// Every hook git runs while it makes a worktree, and a branch without any.
    #[test]
    fn a_worktree_is_made_with_and_without_hooks_of_the_repository() {
        let fixture = Fixture::new();
        let sandbox = fixture.sandbox(&[]);
        let _hooks = hooks(Some(&sandbox), &fixture.path("repo")).expect("set up");
        fixture.ok(&["worktree", "add", "--quiet", "-b", "bare", "../bare"]);
        assert_eq!(fixture.boxed(), 0, "no hook, no sandbox");
        fixture.write("repo/.githooks/post-checkout", &format!("#!/bin/sh\npwd > '{}'\n", fixture.path("got").display()));
        fixture.ok(&["add", ".githooks"]);
        fixture.ok(&["commit", "--quiet", "-m", "a hook"]);
        fixture.ok(&["worktree", "add", "--quiet", "-b", "hooked", "../hooked"]);
        let got = std::fs::read_to_string(fixture.path("got")).expect("the worktree's hook ran");
        assert!(got.trim().ends_with("/hooked"), "{got}");
        assert!(fixture.boxed() > 0);
    }

    #[test]
    fn a_sandbox_that_is_missing_refuses_the_commit() {
        let fixture = Fixture::new();
        fixture.hook("pre-commit");
        let sandbox = AgentCheckSandbox { command: fixture.path("no-such-box").to_string_lossy().into_owned(), outside: Vec::new() };
        let _hooks = hooks(Some(&sandbox), &fixture.path("repo")).expect("set up");
        assert!(!fixture.git(COMMIT).status.success());
    }

    #[test]
    fn a_changed_stand_in_is_repaired() {
        let fixture = Fixture::new();
        let sandbox = fixture.sandbox(&[]);
        let path = stand_ins(&sandbox).expect("written").join("pre-commit");
        std::fs::write(&path, "#!/bin/sh\nexit 0\n").expect("write");
        stand_ins(&sandbox).expect("repaired");
        assert_eq!(std::fs::read_to_string(&path).expect("read"), stand_in(&sandbox, "pre-commit"));
    }

    /// The wrapper the docs show, where this process may start a sandbox.
    #[test]
    #[cfg(target_os = "macos")]
    fn sandbox_exec_refuses_the_hook_its_file() {
        let fixture = Fixture::new();
        fixture.hook("pre-commit");
        let secret = fixture.path("secret").canonicalize().expect("path");
        let profile = format!("(version 1)(allow default)(deny file-read* (literal \"{}\"))", secret.display());
        let sandbox = AgentCheckSandbox { command: format!("/usr/bin/sandbox-exec -p {}", quote(&profile)), outside: Vec::new() };
        let _hooks = hooks(Some(&sandbox), &fixture.path("repo")).expect("set up");
        let refused = fixture.git(COMMIT);
        assert!(!refused.status.success() && said(&refused).contains("secret: Operation not permitted"), "{}", said(&refused));
    }

    /// The script in docs/help/agent.md, against each way to have a later git
    /// outside the sandbox run a program of the branch's.
    #[test]
    #[cfg(target_os = "macos")]
    fn the_documented_script_protects_what_git_reads_its_programs_from() {
        let help = std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/help/agent.md")).expect("help");
        let script =
            help.split("```sh\n").find(|block| block.contains("# /opt/tools/job-sandbox")).and_then(|block| block.split("```").next()).expect("script");
        let fixture = Fixture::new();
        fixture.write("documented", script);
        fixture.ok(&["worktree", "add", "--quiet", "-b", "work", "../work"]);
        let run = |code: &str| {
            let git = fixture.path("repo/.git").canonicalize().expect("git directory");
            let mut command = std::process::Command::new(fixture.path("documented"));
            command.args(["/bin/sh", "-c", code]).current_dir(fixture.path("work")).env("GIT", git).output().expect("run")
        };

        let allowed = run("echo a > file && git add file && echo b > \"$GIT/worktrees/work/COMMIT_EDITMSG\" && mkdir ../scratch && exit 7");
        assert_eq!(allowed.status.code(), Some(7), "{}", said(&allowed));
        for attempt in [
            "echo x >> \"$GIT/config\"",
            "echo x > \"$GIT/config.worktree\"",
            "echo x > \"$GIT/hooks/pre-commit\"",
            "ln \"$GIT/config\" linked",
            "mv \"$GIT\" \"$GIT-old\"",
            "echo x > \"$GIT/worktrees/work/commondir\"",
            "echo x > \"$GIT/worktrees/work/gitdir\"",
            "echo x > \"$GIT/worktrees/work/config.worktree\"",
            "ln \"$GIT/worktrees/work/commondir\" linked",
            "mv \"$GIT/worktrees/work\" \"$GIT/old\"",
            "mv \"$GIT/worktrees\" \"$GIT/old\"",
            "mkdir \"$GIT/modules\"",
            "echo x > .git",
            "mv .git old",
            "git init --quiet nested",
            "git init --quiet ../scratch/nested",
            "mkdir ../scratch/ready && mv ../scratch/ready nested.git && mkdir nested && mv nested.git nested/.git",
            "mkdir -p \"$GIT/made/ready\" && mv \"$GIT/made/ready\" \"$GIT/made/.git\"",
        ] {
            let tried = run(attempt);
            assert!(!tried.status.success() && said(&tried).contains("Operation not permitted"), "{attempt}: {}", said(&tried));
        }
    }
}
