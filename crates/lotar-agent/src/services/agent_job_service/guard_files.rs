//! The files a branch changes that decide how work is checked: git hooks, CI
//! workflows, check scripts and lotar's config (DEV-2517). Such a change is
//! named on the ticket, as the checks of its own branch can't vouch for it.

use super::git_command;
use crate::config::AgentConfigExt;
use crate::config::types::ResolvedConfig;
use crate::errors::AgentResult;
use crate::utils::git::{ExtraGitConfig, GitOpts, git_out};
use std::path::Path;

/// Folders of hooks and CI definitions, from the repository's root.
const FOLDERS: &[&str] =
    &[".husky/", ".githooks/", ".lefthook/", ".github/workflows/", ".github/actions/", ".circleci/", ".buildkite/", ".forgejo/", ".gitea/"];

/// Files of hooks, CI and check commands, from the repository's root.
const FILES: &[&str] = &[
    "lefthook.yml",
    "lefthook.yaml",
    ".lefthook.yml",
    ".lefthook.yaml",
    ".pre-commit-config.yaml",
    ".gitlab-ci.yml",
    "azure-pipelines.yml",
    "Jenkinsfile",
    "Makefile",
    "makefile",
    "GNUmakefile",
    "justfile",
];

/// The guard files that differ between `head` and where it left `base`, in
/// the repository at `root` or one of its worktrees.
pub(super) fn changed(root: &Path, tasks_dir: &Path, config: &ResolvedConfig, base: &str, head: &str) -> AgentResult<Vec<String>> {
    // The repository's own hooks folder, not that of `check_sandbox`.
    let _own = ExtraGitConfig::set(Vec::new());
    let git = |args: &[&str]| git_out(root, args, GitOpts::default()).map_err(|err| format!("git {}: {err}", args.join(" ")));
    let from = git(&["merge-base", base, head])?;
    let from = from.trim();
    let listed = git(&["diff", "--name-only", "--no-renames", "-z", from, head])?;
    if listed.is_empty() {
        return Ok(Vec::new());
    }
    let hooks = git_command(root).args(["config", "--type=path", "--get", "core.hooksPath"]).output().map_err(|err| err.to_string())?;
    let hooks = in_repository(root, Path::new(String::from_utf8_lossy(&hooks.stdout).trim()));
    let tasks = super::resolve_repo_root(tasks_dir).and_then(|repo| in_repository(&repo, tasks_dir));
    let commands: Vec<&str> = config
        .agent()
        .agent_merge
        .iter()
        .flat_map(|merge| merge.checks.iter().chain(&merge.install).chain(&merge.finding_check))
        .flat_map(|command| command.split(|c: char| c.is_whitespace() || "'\";&|()=".contains(c)))
        .map(|word| word.trim_start_matches("./"))
        .collect();
    let scripts = |commit: &str, path: &str| {
        let text = git_out(root, &["show", &format!("{commit}:{path}")], GitOpts::default()).ok()?;
        serde_json::from_str::<serde_json::Value>(&text).ok()?.get("scripts").cloned()
    };
    let is_guard = |path: &str| {
        let name = path.rsplit('/').next().unwrap_or(path);
        FOLDERS.iter().any(|folder| path.starts_with(folder))
            || FILES.contains(&path)
            || commands.contains(&path)
            || hooks.as_deref().is_some_and(|folder| path.starts_with(folder))
            || (name == "config.yml" && tasks.as_deref().is_some_and(|folder| path.starts_with(folder)))
            || (name == "package.json" && scripts(from, path) != scripts(head, path))
    };
    Ok(listed.split_terminator('\0').filter(|path| is_guard(path)).map(str::to_string).collect())
}

/// `folder` from the repository's `root`, with a closing slash; `None` when
/// it is unset or elsewhere.
fn in_repository(root: &Path, folder: &Path) -> Option<String> {
    let real = |path: &Path| path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
    let folder = if folder.is_absolute() { real(folder).strip_prefix(real(root)).ok()?.to_path_buf() } else { folder.to_path_buf() };
    let folder = folder.to_string_lossy();
    let folder = folder.trim_start_matches("./").trim_end_matches('/');
    (!folder.is_empty()).then(|| format!("{folder}/"))
}

/// The sentence that names them on the ticket; `None` without any.
pub(super) fn note(files: &[String]) -> Option<String> {
    let names = files.iter().map(|file| format!("`{file}`")).collect::<Vec<_>>().join(", ");
    (!files.is_empty())
        .then(|| format!("The branch changes files that decide how work is checked (hooks, CI, check commands or lotar's config), so look at them: {names}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::types::GlobalConfig;

    #[test]
    fn hooks_ci_config_and_check_scripts_are_named_and_other_files_are_not() {
        let dir = tempfile::tempdir().expect("dir");
        let root = dir.path();
        let run = |args: &[&str]| git_out(root, args, GitOpts::default()).unwrap_or_else(|err| panic!("git {args:?}: {err}"));
        let write = |name: &str, text: &str| {
            let path = root.join(name);
            std::fs::create_dir_all(path.parent().expect("parent")).expect("folder");
            std::fs::write(path, text).expect("write");
        };
        run(&["init", "--quiet", "-b", "main"]);
        for (key, value) in [("user.name", "Test"), ("user.email", "test@example.com"), ("commit.gpgsign", "false"), ("core.hooksPath", "tools/hooks")] {
            run(&["config", key, value]);
        }
        write("package.json", r#"{"version":"1","scripts":{"test":"vitest"}}"#);
        write("ui/package.json", r#"{"version":"1","scripts":{"test":"vitest"}}"#);
        run(&["add", "."]);
        run(&["commit", "--quiet", "-m", "first"]);
        run(&["checkout", "--quiet", "-b", "work"]);
        for name in
            [".github/workflows/ci.yml", ".tasks/config.yml", ".tasks/A/1.yml", "scripts/check.sh", "scripts/other.sh", "src/main.rs", "tools/hooks/pre-commit"]
        {
            write(name, "new\n");
        }
        write("package.json", r#"{"version":"1","scripts":{"test":"true"}}"#);
        write("ui/package.json", r#"{"version":"2","scripts":{"test":"vitest"}}"#);
        run(&["add", "."]);
        run(&["commit", "--quiet", "-m", "work"]);

        let global: GlobalConfig =
            crate::config::normalization::parse_global_from_yaml_str("agent:\n  merge:\n    checks: ['sh ./scripts/check.sh --all']\n").expect("config");
        let config = ResolvedConfig::from_global(global);
        let files = changed(root, &root.join(".tasks"), &config, "main", "work").expect("listed");
        assert_eq!(files, [".github/workflows/ci.yml", ".tasks/config.yml", "package.json", "scripts/check.sh", "tools/hooks/pre-commit"]);
        assert!(note(&files).is_some_and(|note| note.contains("`scripts/check.sh`")));
        assert_eq!(note(&changed(root, &root.join(".tasks"), &config, "work", "work").expect("listed")), None);
    }
}
