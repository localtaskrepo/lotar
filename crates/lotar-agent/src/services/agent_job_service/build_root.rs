//! Build output outside the worktree: clones, links and sweeps of the build root.

use super::*;
use crate::config::AgentConfigExt;

/// More tracked files than this missing from a worktree is a mass deletion
/// no agent job makes uncommitted: a `git worktree remove` cut off half way
/// (DEV-1037).
pub(super) const MASS_DELETION: usize = 100;

/// The tracked files missing from `worktree`'s checkout, deleted or `git
/// rm`'d but not committed.
pub(super) fn deleted_files(worktree: &std::path::Path) -> LoTaRResult<Vec<String>> {
    let listed = git_stdout(worktree, &["diff", "HEAD", "--name-only", "--diff-filter=D", "--no-renames", "-z"])?;
    Ok(listed.split('\0').filter(|path| !path.is_empty()).map(str::to_string).collect())
}

/// A reused worktree missing more than `MASS_DELETION` tracked files lost
/// them to an interrupted removal, not to an agent (DEV-1037). Without
/// commits of its own beyond the main checkout's branch, the files come back
/// from the branch; with commits, the job refuses to start, as restoring
/// could hide a deletion that belongs to them. Returns the note for the job
/// log.
pub(super) fn restore_mass_deletion(repo_root: &std::path::Path, worktree: &std::path::Path) -> LoTaRResult<Option<String>> {
    let deleted = deleted_files(worktree)?;
    if deleted.len() <= MASS_DELETION {
        return Ok(None);
    }
    let main = git_stdout(repo_root, &["rev-parse", "HEAD"])?;
    let ahead = git_stdout(worktree, &["rev-list", "--count", &format!("{}..HEAD", main.trim())])?;
    if ahead.trim() != "0" {
        return Err(LoTaRError::ValidationError(format!(
            "{} tracked files are missing from the worktree {}, and its branch has commits beyond main: restore them (git restore --source=HEAD --staged --worktree .) or remove the worktree, then start the job again.",
            deleted.len(),
            worktree.display()
        )));
    }
    for chunk in deleted.chunks(MASS_DELETION) {
        let mut args = vec!["--literal-pathspecs", "restore", "--source=HEAD", "--staged", "--worktree", "--"];
        args.extend(chunk.iter().map(String::as_str));
        git_stdout(worktree, &args).map_err(|err| {
            LoTaRError::ValidationError(format!(
                "{} tracked files are missing from the worktree {} and LoTaR could not restore them: {err}",
                deleted.len(),
                worktree.display()
            ))
        })?;
    }
    Ok(Some(format!("Restored {} tracked files missing from the worktree {} (an interrupted removal, DEV-1037).", deleted.len(), worktree.display())))
}

/// The ticket's folder without a worktree in it, left by a removed one,
/// fails `git worktree add` ("already exists") on every job of the ticket
/// (DEV-780). One holding nothing but `target/` is build output written
/// after the removal (a test run's `junit.xml`), so it goes; anything else
/// in it stays for git to refuse. Returns the note for the job log.
pub(super) fn clear_leftover_build_output(worktree: &std::path::Path) -> LoTaRResult<Option<String>> {
    let Ok(entries) = fs::read_dir(worktree) else { return Ok(None) };
    let names: Vec<_> = entries.flatten().map(|entry| entry.file_name()).collect();
    if names.len() != 1 || names[0] != "target" || !fs::symlink_metadata(worktree.join("target")).is_ok_and(|meta| meta.is_dir()) {
        return Ok(None);
    }
    remove_tree(worktree).map_err(LoTaRError::IoError)?;
    Ok(Some(format!("Removed the leftover folder {} (only target/, no worktree).", worktree.display())))
}

/// A new worktree starts from a copy-on-write clone of the ticket's newest
/// build (DEV-635): `target/` of an earlier worktree of the ticket (its T3
/// Code threads'), the one built last, else of the main checkout. Only
/// `clonefile(2)` clones; a full copy would cost the disk the clone saves,
/// so on failure the job builds cold. With `build_dir`, the build goes there
/// and `target` links to it (DEV-762): a link, not `CARGO_TARGET_DIR`, as
/// T3 Code threads don't get the job's environment and scripts name
/// `target/`. Returns the note for the job log.
pub(super) fn clone_build_output(
    repo_root: &std::path::Path,
    prefix: &str,
    branch: &str,
    worktree: &std::path::Path,
    build_dir: Option<&std::path::Path>,
) -> String {
    let build = |dir: &std::path::Path| dir.join("target");
    let has_build = |dir: &std::path::Path| fs::metadata(build(dir)).is_ok_and(|meta| meta.is_dir());
    // `target/` itself changes only when an entry is added; cargo rewrites
    // `.rustc_info.json` and the profile directories on every build.
    let built_at = |dir: &std::path::Path| {
        fs::read_dir(build(dir)).into_iter().flatten().flatten().filter_map(|entry| entry.metadata().and_then(|meta| meta.modified()).ok()).max()
    };
    let link = build(worktree);
    if fs::symlink_metadata(&link).is_ok() {
        return "The new worktree has a target/ already; nothing cloned.".to_string();
    }
    let mut note = String::new();
    // Git ignores a link only by a pattern without the trailing slash.
    let build_dir = build_dir.filter(|_| {
        let ignored = git_command(worktree).args(["check-ignore", "--quiet", "target"]).current_dir(worktree).status().is_ok_and(|status| status.success());
        if !ignored {
            note = "agent.worktree.build_root needs `target` git-ignored as a link (`/target`, not `target/`); the build stays in the worktree. ".into();
        }
        ignored
    });
    let to = match build_dir {
        Some(dir) => {
            if let Err(err) = link_build_dir(&link, dir) {
                return format!("Couldn't link target/ to {}: {err}; this job builds cold.", dir.display());
            }
            if fs::symlink_metadata(dir).is_ok() {
                return format!("target/ links to {}, which holds a build already.", dir.display());
            }
            dir.to_path_buf()
        }
        None => link,
    };
    let into = build_dir.map(|dir| format!(" into {}", dir.display())).unwrap_or_default();
    // A link to the build root always gets its folder, if only an empty one.
    let cold = |message: String| {
        if build_dir.is_some() {
            let _ = fs::create_dir_all(&to);
        }
        format!("{note}{message}")
    };
    let new = fs::canonicalize(worktree).unwrap_or_else(|_| worktree.to_path_buf());
    let earlier = agent_worktrees(repo_root, prefix)
        .unwrap_or_default()
        .into_iter()
        .filter(|tree| tree.ticket_branch == branch && fs::canonicalize(&tree.path).is_ok_and(|path| path != new) && has_build(&tree.path))
        .max_by_key(|tree| built_at(&tree.path))
        .map(|tree| tree.path);
    let Some(source) = earlier.or_else(|| has_build(repo_root).then(|| repo_root.to_path_buf())) else {
        return cold("No target/ to clone in an earlier worktree of the ticket or in the main checkout; this job builds cold.".to_string());
    };
    // The source's own build root, if it links to one.
    let from = fs::canonicalize(build(&source)).unwrap_or_else(|_| build(&source));
    if build_dir.is_some() && !same_volume(&from, to.parent().unwrap_or(&to)) {
        return cold(format!("{} and the build root are on different volumes, so nothing is cloned; this job builds cold{into}.", from.display()));
    }
    match clonefile(&from, &to) {
        Ok(()) => format!("{note}Cloned target/ from {}{into} (copy-on-write).", source.display()),
        Err(err) => {
            let _ = fs::remove_dir_all(&to);
            cold(format!("Couldn't clone target/ from {}: {err}; this job builds cold.", source.display()))
        }
    }
}

/// `git worktree add` for `branch`, with the tracked files of the tasks
/// folder as copy-on-write clones (DEV-1634): a checkout writes its own copy
/// of them, attachments included. Each file comes from the first checkout on
/// the worktree's volume that has it: the main one, then the other
/// worktrees, the newest first. Git then compares every clone with the branch
/// and writes the files that differ or are missing, so the worktree is what a
/// plain checkout gives. Only the tasks folder: a clone keeps its source's
/// modification time, by which build tools would take changed source files for
/// built. Without a checkout to clone from it is the plain `git worktree
/// add`. Returns the note for the job log. [`finish_checkout`] completes a
/// worktree whose checkout and removal both failed.
pub(super) fn add_worktree(repo_root: &std::path::Path, tasks_dir: &std::path::Path, worktree: &std::path::Path, branch: &str) -> LoTaRResult<Option<String>> {
    let arg = worktree.to_string_lossy();
    let volume = worktree.parent().unwrap_or(worktree);
    let mut others: Vec<_> = linked_worktrees(repo_root).unwrap_or_default().into_iter().map(|(path, _)| path).collect();
    // Git writes a worktree's `.git` file when it adds it.
    others.sort_by_key(|path| std::cmp::Reverse(fs::metadata(path.join(".git")).and_then(|meta| meta.modified()).ok()));
    let sources: Vec<_> = std::iter::once(repo_root.to_path_buf()).chain(others).filter(|path| same_volume(path, volume)).collect();
    let files = if cfg!(target_os = "macos") && !sources.is_empty() { tracked_task_files(repo_root, tasks_dir, branch) } else { Vec::new() };
    if files.is_empty() {
        run_git_command(repo_root, &["worktree", "add", &arg, branch])?;
        return Ok(None);
    }
    run_git_command(repo_root, &["worktree", "add", "--no-checkout", &arg, branch])?;
    if let Err(err) = checkout_marker(worktree).and_then(|marker| fs::write(marker, "").map_err(LoTaRError::IoError)) {
        return Err(remove_half_made(repo_root, worktree, &err));
    }
    let mut cloned = 0;
    let mut used = std::collections::BTreeSet::new();
    for file in &files {
        let to = worktree.join(file);
        if to.parent().is_none_or(|parent| fs::create_dir_all(parent).is_err()) {
            continue;
        }
        let source = sources.iter().find(|source| {
            let from = source.join(file);
            fs::symlink_metadata(&from).is_ok_and(|meta| meta.is_file()) && clonefile(&from, &to).is_ok()
        });
        if let Some(source) = source {
            cloned += 1;
            used.insert(source.display().to_string());
        }
    }
    complete_checkout(repo_root, worktree)?;
    let from = if used.is_empty() { String::new() } else { format!(" from {}", used.into_iter().collect::<Vec<_>>().join(", ")) };
    Ok(Some(format!("Cloned {cloned} of {} tracked files in the tasks folder (copy-on-write){from}; git wrote the others and those that differ.", files.len())))
}

/// The file in a new worktree's git folder that says its checkout isn't
/// complete, so no agent has worked there yet (DEV-2488). Found without a git
/// process, as none may start (os error 35).
fn checkout_marker(worktree: &std::path::Path) -> LoTaRResult<std::path::PathBuf> {
    crate::utils::git::metadata_dirs(&worktree.join(".git"))
        .map(|(git_dir, _)| git_dir.join("lotar-checkout-incomplete"))
        .ok_or_else(|| LoTaRError::ValidationError(format!("no git folder found for the worktree {}", worktree.display())))
}

/// Check out over the clones, then drop the marker; when either fails, the
/// worktree goes, as `git worktree add` does when its checkout fails.
fn complete_checkout(repo_root: &std::path::Path, worktree: &std::path::Path) -> LoTaRResult<()> {
    // A marker that stayed would have the next job reset an agent's changes.
    check_out_over_clones(worktree)
        .and_then(|()| fs::remove_file(checkout_marker(worktree)?).map_err(LoTaRError::IoError))
        .map_err(|err| remove_half_made(repo_root, worktree, &err))
}

/// Remove a worktree whose setup failed with `err`. Returns the error for the
/// job log, which names a removal that failed too.
fn remove_half_made(repo_root: &std::path::Path, worktree: &std::path::Path, err: &LoTaRError) -> LoTaRError {
    // Also for a cancelled job, but without a wait: the next job completes it.
    let _once = crate::utils::spawn::stopped().then(crate::utils::spawn::NoStartPatience::new);
    let removed = run_git_command(repo_root, &["worktree", "remove", "--force", &worktree.to_string_lossy()]);
    LoTaRError::ValidationError(match removed {
        Ok(()) => err.to_string(),
        Err(removal) => format!("{err}; removing the half-made worktree {} failed too: {removal}", worktree.display()),
    })
}

/// Complete the checkout of a worktree an earlier job's failed setup left
/// (DEV-2488): what differs from the branch there are clones, not changes.
/// Returns the note for the job log; none for a worktree whose checkout is
/// complete.
pub(super) fn finish_checkout(repo_root: &std::path::Path, worktree: &std::path::Path) -> LoTaRResult<Option<String>> {
    if !checkout_marker(worktree)?.exists() {
        return Ok(None);
    }
    complete_checkout(repo_root, worktree)?;
    Ok(Some(format!("Completed the checkout of the worktree {}, which an earlier job's failed setup left half-made.", worktree.display())))
}

/// The files `branch` tracks in the tasks folder, relative to the
/// repository; none when the folder is ignored or outside it.
fn tracked_task_files(repo_root: &std::path::Path, tasks_dir: &std::path::Path, branch: &str) -> Vec<String> {
    let (Ok(root), Ok(tasks)) = (fs::canonicalize(repo_root), fs::canonicalize(tasks_dir)) else { return Vec::new() };
    let Some(folder) = tasks.strip_prefix(&root).ok().and_then(std::path::Path::to_str).filter(|folder| !folder.is_empty()) else { return Vec::new() };
    let listed = git_stdout(repo_root, &["ls-tree", "-r", "-z", "--name-only", "--full-tree", &format!("refs/heads/{branch}"), "--", folder]);
    listed.unwrap_or_default().split('\0').filter(|path| !path.is_empty()).map(str::to_string).collect()
}

/// The checkout `git worktree add --no-checkout` left out, over files that
/// are there already: the refresh reads each one and marks those equal to the
/// index, and the reset writes only the rest.
fn check_out_over_clones(worktree: &std::path::Path) -> LoTaRResult<()> {
    use crate::utils::git::GIT_LONG_TIMEOUT;
    let git = |args: &[&str]| git_command(worktree).args(args).timeout(GIT_LONG_TIMEOUT).output().map_err(LoTaRError::IoError);
    git(&["read-tree", "HEAD"])?;
    // Exits 1 when files differ; the reset writes those.
    git(&["update-index", "-q", "--refresh"])?;
    let reset = git(&["reset", "--hard", "--quiet", "--no-recurse-submodules"])?;
    if !reset.status.success() {
        return Err(LoTaRError::ValidationError(format!("git reset failed in the new worktree: {}", String::from_utf8_lossy(&reset.stderr).trim())));
    }
    // `--no-checkout` skips this hook; as there, its result doesn't matter.
    if let Some(head) = rev_parse(worktree, "HEAD") {
        let _ = git(&["hook", "run", "--ignore-missing", "post-checkout", "--", &"0".repeat(head.len()), &head, "1"]);
    }
    Ok(())
}

/// Lockfiles whose folder gets a `node_modules` (DEV-1257).
const NODE_LOCKFILES: &[&str] = &["package-lock.json", "npm-shrinkwrap.json", "pnpm-lock.yaml", "yarn.lock", "bun.lock", "bun.lockb"];

/// What a lockfile installs in the workspace folders below its own (DEV-1711).
#[derive(Default)]
struct WorkspaceInstalls {
    /// The workspace folders that can have their own `node_modules`.
    folders: std::collections::BTreeSet<std::path::PathBuf>,
    /// The packages an install puts there: each is at one of its paths.
    packages: Vec<Vec<std::path::PathBuf>>,
}

impl WorkspaceInstalls {
    /// The workspaces the npm and pnpm lockfiles `names` in `dir` list, with
    /// paths relative to it. Yarn's and Bun's aren't read.
    fn read(dir: &std::path::Path, names: &[&str]) -> Self {
        let mut installs = Self::default();
        for name in names {
            let Ok(content) = fs::read_to_string(dir.join(name)) else { continue };
            match *name {
                "package-lock.json" | "npm-shrinkwrap.json" => installs.add_npm(&content),
                "pnpm-lock.yaml" => installs.add_pnpm(&content),
                _ => {}
            }
        }
        installs
    }

    /// npm hoists packages to the root and names each by its path:
    /// `infra/node_modules/typescript` is one whose version conflicts there.
    fn add_npm(&mut self, content: &str) {
        let Ok(lock) = serde_json::from_str::<serde_json::Value>(content) else { return };
        for (path, package) in lock.get("packages").and_then(|packages| packages.as_object()).into_iter().flatten() {
            let Some((folder, _)) = path.split_once("/node_modules/").filter(|(folder, _)| is_workspace_folder(folder)) else { continue };
            self.folders.insert(folder.into());
            // An install may leave these out.
            let set = |key: &str| package.get(key).and_then(|value| value.as_bool()) == Some(true);
            if !set("optional") && !set("extraneous") {
                self.packages.push(vec![path.into()]);
            }
        }
    }

    /// pnpm links each workspace folder's dependencies in its own
    /// `node_modules`. With `nodeLinker: hoisted` or `dedupeDirectDeps` one
    /// can be in the root's instead, unless the root has another version.
    fn add_pnpm(&mut self, content: &str) {
        use serde::Deserialize;
        // pnpm's own version can come first, as a document of its own.
        for document in serde_yaml_ng::Deserializer::from_str(content) {
            let Ok(lock) = serde_yaml_ng::Value::deserialize(document) else { return };
            let Some(importers) = lock.get("importers").and_then(|importers| importers.as_mapping()) else { continue };
            let dependencies = |importer: &serde_yaml_ng::Value, kinds: &[&str]| -> std::collections::BTreeMap<String, serde_yaml_ng::Value> {
                let listed = kinds.iter().filter_map(|kind| importer.get(*kind)?.as_mapping());
                listed.flatten().filter_map(|(name, at)| Some((name.as_str()?.to_string(), at.get("version").unwrap_or(at).clone()))).collect()
            };
            let root = importers.get(".").map(|root| dependencies(root, &["dependencies", "devDependencies", "optionalDependencies"])).unwrap_or_default();
            for (folder, importer) in importers {
                let Some(folder) = folder.as_str().filter(|folder| is_workspace_folder(folder)) else { continue };
                self.folders.insert(folder.into());
                for (name, version) in dependencies(importer, &["dependencies", "devDependencies"]) {
                    let in_root = std::path::Path::new("node_modules").join(&name);
                    let mut paths = vec![std::path::Path::new(folder).join(&in_root)];
                    if root.get(&name).is_none_or(|at| *at == version) {
                        paths.push(in_root);
                    }
                    self.packages.push(paths);
                }
            }
        }
    }

    /// The first package that `dir`'s install lacks.
    fn missing_in(&self, dir: &std::path::Path) -> Option<&std::path::Path> {
        let absent = |path: &std::path::PathBuf| fs::symlink_metadata(dir.join(path)).is_err();
        self.packages.iter().find(|paths| paths.iter().all(absent)).and_then(|paths| paths.first()).map(std::path::PathBuf::as_path)
    }
}

/// Whether a lockfile's path names a folder below the lockfile's own, not
/// that one (`.`) or one outside it (`../shared`).
fn is_workspace_folder(path: &str) -> bool {
    !path.is_empty() && std::path::Path::new(path).components().all(|part| matches!(part, std::path::Component::Normal(name) if name != "node_modules"))
}

/// A new worktree's `node_modules` start as copy-on-write clones (DEV-1257):
/// per folder with a tracked lockfile, from the main checkout when its
/// lockfiles equal the new worktree's and it is on the same volume, else
/// from the earlier worktree of the repository that fits, the newest
/// install first (DEV-1331: worktrees on another volume than the main
/// checkout). The workspace folders the lockfile fills come along from the
/// same source, and a source lacking a package there doesn't fit (DEV-1711).
/// Any other folder is left for the install (the agent's, or
/// `agent.merge.install`), as is one whose clone fails. Returns the note
/// for the job log; `None` without lockfiles.
pub(super) fn clone_dependencies(repo_root: &std::path::Path, worktree: &std::path::Path) -> Option<String> {
    let listed = git_stdout(worktree, &["ls-files", "-z"]).ok()?;
    let mut folders: std::collections::BTreeMap<std::path::PathBuf, Vec<&str>> = std::collections::BTreeMap::new();
    for file in listed.split('\0').map(std::path::Path::new) {
        let Some(name) = file.file_name().and_then(|name| name.to_str()) else { continue };
        if NODE_LOCKFILES.contains(&name) && !file.components().any(|part| part.as_os_str() == "node_modules") {
            folders.entry(file.parent().unwrap_or(std::path::Path::new("")).to_path_buf()).or_default().push(name);
        }
    }
    if folders.is_empty() {
        return None;
    }
    let new = fs::canonicalize(worktree).unwrap_or_else(|_| worktree.to_path_buf());
    let earlier: Vec<std::path::PathBuf> = linked_worktrees(repo_root)
        .unwrap_or_default()
        .into_iter()
        .map(|(path, _)| path)
        .filter(|path| fs::canonicalize(path).is_ok_and(|path| path != new))
        .collect();
    let mut cloned = Vec::new();
    let mut left = Vec::new();
    for (folder, lockfiles) in folders {
        let shown = if folder.as_os_str().is_empty() { ".".to_string() } else { folder.display().to_string() };
        let to = worktree.join(&folder).join("node_modules");
        if fs::symlink_metadata(&to).is_ok() {
            left.push(format!("`{shown}` (has node_modules already)"));
            continue;
        }
        let workspaces = WorkspaceInstalls::read(&worktree.join(&folder), &lockfiles);
        // Why `source` can't give this folder its node_modules, if it can't.
        let unfit = |source: &std::path::Path| {
            let from = source.join(&folder).join("node_modules");
            if let Some(name) = lockfiles.iter().find(|name| fs::read(source.join(&folder).join(name)).ok() != fs::read(worktree.join(&folder).join(name)).ok())
            {
                Some(format!("its {name} differs"))
            } else if !fs::metadata(&from).is_ok_and(|meta| meta.is_dir()) {
                Some("it has no node_modules there".to_string())
            } else if !same_volume(&from, &worktree.join(&folder)) {
                Some("it is on another volume".to_string())
            } else {
                workspaces.missing_in(&source.join(&folder)).map(|package| format!("it lacks {}", folder.join(package).display()))
            }
        };
        let source = match unfit(repo_root) {
            None => Ok((repo_root.to_path_buf(), "the main checkout".to_string())),
            Some(reason) => earlier
                .iter()
                .filter(|tree| unfit(tree).is_none())
                .max_by_key(|tree| fs::metadata(tree.join(&folder).join("node_modules")).and_then(|meta| meta.modified()).ok())
                .map(|tree| (tree.clone(), tree.display().to_string()))
                .ok_or(reason),
        };
        let (source, named) = match source {
            Ok(source) => source,
            Err(reason) => {
                left.push(format!(
                    "`{shown}` (not from the main checkout: {reason}; no earlier worktree on this volume has the same lockfiles and node_modules)"
                ));
                continue;
            }
        };
        let mut made = Vec::new();
        let mut nested = Vec::new();
        let result = clone_new(&source.join(&folder).join("node_modules"), &to, &mut made).and_then(|()| {
            for workspace in &workspaces.folders {
                let path = folder.join(workspace);
                let (from, to) = (source.join(&path).join("node_modules"), worktree.join(&path).join("node_modules"));
                if fs::metadata(&from).is_ok_and(|meta| meta.is_dir()) && worktree.join(&path).is_dir() && fs::symlink_metadata(&to).is_err() {
                    clone_new(&from, &to, &mut made)?;
                    nested.push(format!("`{}`", path.display()));
                }
            }
            Ok(())
        });
        match result {
            Ok(()) if nested.is_empty() => cloned.push(format!("`{shown}` from {named}")),
            Ok(()) => cloned.push(format!("`{shown}` (and its workspaces {}) from {named}", nested.join(", "))),
            Err(err) => {
                // Without all of them the install must run anyway.
                for dir in made {
                    let _ = fs::remove_dir_all(dir);
                }
                left.push(format!("`{shown}` (the clone from {named} failed: {err})"));
            }
        }
    }
    let mut note = Vec::new();
    if !cloned.is_empty() {
        note.push(format!("Cloned node_modules (copy-on-write) in {}.", cloned.join(", ")));
    }
    if !left.is_empty() {
        note.push(format!("No node_modules cloned, the install fills them: {}.", left.join(", ")));
    }
    Some(note.join(" "))
}

/// Clones `from` to `to`, noted in `made` first: a failed clone can leave a part.
fn clone_new(from: &std::path::Path, to: &std::path::Path, made: &mut Vec<std::path::PathBuf>) -> std::io::Result<()> {
    made.push(to.to_path_buf());
    clonefile(from, to)
}

/// `link` (a worktree's `target`) to `dir`, whose parent it makes.
pub(super) fn link_build_dir(link: &std::path::Path, dir: &std::path::Path) -> std::io::Result<()> {
    if let Some(parent) = dir.parent() {
        fs::create_dir_all(parent)?;
    }
    symlink_dir(dir, link)
}

#[cfg(unix)]
pub(super) fn symlink_dir(dir: &std::path::Path, link: &std::path::Path) -> std::io::Result<()> {
    std::os::unix::fs::symlink(dir, link)
}

#[cfg(windows)]
pub(super) fn symlink_dir(dir: &std::path::Path, link: &std::path::Path) -> std::io::Result<()> {
    std::os::windows::fs::symlink_dir(dir, link)
}

/// Whether both paths are on one file system, as a clone needs.
#[cfg(unix)]
pub(super) fn same_volume(a: &std::path::Path, b: &std::path::Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    matches!((fs::metadata(a), fs::metadata(b)), (Ok(a), Ok(b)) if a.dev() == b.dev())
}

#[cfg(not(unix))]
pub(super) fn same_volume(_a: &std::path::Path, _b: &std::path::Path) -> bool {
    false
}

/// `agent.worktree.build_root` (DEV-762) resolved as `agent.worktree.dir`:
/// absolute, or relative to the main checkout's parent folder.
pub(crate) fn resolve_build_root(repo_root: &std::path::Path, configured: Option<&str>) -> LoTaRResult<Option<std::path::PathBuf>> {
    let Some(raw) = configured.map(str::trim).filter(|raw| !raw.is_empty()) else {
        return Ok(None);
    };
    let path = std::path::Path::new(raw);
    if path.components().any(|component| matches!(component, std::path::Component::ParentDir)) {
        return Err(LoTaRError::ValidationError("agent.worktree.build_root cannot contain '..'".to_string()));
    }
    Ok(Some(if path.is_absolute() { path.to_path_buf() } else { repo_root.parent().unwrap_or(repo_root).join(path) }))
}

/// The folder in the build root a worktree's `target` links to (DEV-762):
/// `<build_root>/<repo>/<worktree folder>`, as `clone_build_output` makes
/// it. Found from the link, so it holds when the setting changed since.
pub fn build_root_dir(repo_root: &std::path::Path, worktree: &std::path::Path) -> Option<std::path::PathBuf> {
    build_root_link(repo_root, worktree).filter(|dir| fs::symlink_metadata(dir).is_ok_and(|folder| folder.is_dir()))
}

/// Where a worktree's `target` link points in the build root, whether the
/// folder is there or not.
fn build_root_link(repo_root: &std::path::Path, worktree: &std::path::Path) -> Option<std::path::PathBuf> {
    let link = worktree.join("target");
    if !fs::symlink_metadata(&link).ok()?.file_type().is_symlink() {
        return None;
    }
    let dir = fs::read_link(&link).ok()?;
    (dir.is_absolute()
        && dir.file_name() == worktree.file_name()
        && dir.parent().and_then(std::path::Path::file_name) == repo_root.file_name()
        && !dir.starts_with(repo_root)
        && !dir.starts_with(worktree))
    .then_some(dir)
}

/// A reused worktree's `target` links to a build root folder that is gone
/// (DEV-1244): cargo then stops with "File exists". Make the folder, empty,
/// and return the note for the job log.
pub(super) fn restore_build_root_dir(repo_root: &std::path::Path, worktree: &std::path::Path) -> Option<String> {
    let dir = build_root_link(repo_root, worktree)?;
    if fs::symlink_metadata(&dir).is_ok() {
        return None;
    }
    Some(match fs::create_dir_all(&dir) {
        Ok(()) => format!("Made the missing build root folder {} that target/ links to; this job builds cold.", dir.display()),
        Err(err) => format!("Couldn't make the missing build root folder {} that target/ links to: {err}.", dir.display()),
    })
}

/// The suffix part of a build root folder `remove_build_output` parked to
/// delete: `.<worktree folder>.lotar-cleanup-<job>`.
pub(super) const PARKED_BUILD_MARKER: &str = ".lotar-cleanup-";

/// `fs::remove_dir_all` with a second try that opens folders without owner
/// permissions, as a test killed half way leaves them (DEV-1633). Its error
/// names the path that failed.
pub(super) fn remove_tree(dir: &std::path::Path) -> std::io::Result<()> {
    match fs::remove_dir_all(dir) {
        Err(err) if err.kind() != std::io::ErrorKind::NotFound => remove_opened(dir),
        result => result,
    }
}

fn remove_opened(path: &std::path::Path) -> std::io::Result<()> {
    let named = |err: std::io::Error| std::io::Error::new(err.kind(), format!("{}: {err}", path.display()));
    // Another process may delete the same folder.
    let gone_is_fine = |result: std::io::Result<()>| match result {
        Err(err) if err.kind() != std::io::ErrorKind::NotFound => Err(named(err)),
        _ => Ok(()),
    };
    let meta = match fs::symlink_metadata(path) {
        Ok(meta) if meta.is_dir() => meta,
        _ => return gone_is_fine(fs::remove_file(path)),
    };
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = meta.permissions().mode();
        if mode & 0o700 != 0o700 {
            gone_is_fine(fs::set_permissions(path, fs::Permissions::from_mode(mode | 0o700)))?;
        }
    }
    let entries = match fs::read_dir(path) {
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        entries => entries.map_err(named)?,
    };
    for entry in entries {
        remove_opened(&entry.map_err(named)?.path())?;
    }
    gone_is_fine(fs::remove_dir(path))
}

/// Delete what a cut-off removal or cleanup left in the repository's build
/// root folder (DEV-778): parked `.<name>.lotar-cleanup-<job>` folders and
/// `<name>` folders of worktrees that are gone. It sweeps the folder of
/// `agent.worktree.build_root` and the one a removed worktree's `target`
/// linked to (`linked`), when they differ. A folder stays while a worktree
/// of the repository (the main checkout included) is named after it, links
/// `target` to it, or is being added (its folder exists in
/// `agent.worktree.dir` or beside a listed worktree); when git can't list
/// the worktrees, nothing goes. A failed delete is a warning.
pub fn sweep_build_root(repo_root: &std::path::Path, config: &ResolvedConfig, linked: Option<&std::path::Path>) {
    sweep_build_roots(repo_root, std::slice::from_ref(config), linked);
}

/// [`sweep_build_root`] over several configs (DEV-841: the global one and
/// each project's): every resolved build root once, and a folder in any
/// of their `agent.worktree.dir` counts as a worktree being added.
/// Returns the folders it deleted.
pub fn sweep_build_roots(repo_root: &std::path::Path, configs: &[ResolvedConfig], linked: Option<&std::path::Path>) -> Vec<std::path::PathBuf> {
    let mut removed = Vec::new();
    let Some(repo_name) = repo_root.file_name() else {
        return removed;
    };
    let mut dirs: Vec<std::path::PathBuf> = Vec::new();
    for config in configs {
        if let Ok(Some(root)) = resolve_build_root(repo_root, config.agent().agent_worktree.build_root.as_deref()) {
            dirs.push(root.join(repo_name));
        }
    }
    if let Some(dir) = linked.and_then(std::path::Path::parent).filter(|dir| dir.file_name() == Some(repo_name)) {
        dirs.push(dir.to_path_buf());
    }
    let dirs: Vec<_> = dirs.into_iter().filter_map(|dir| fs::canonicalize(dir).ok()).collect::<std::collections::BTreeSet<_>>().into_iter().collect();
    if dirs.is_empty() {
        return removed;
    }
    let Ok(worktrees) = worktree_paths(repo_root) else {
        return removed;
    };
    let names: std::collections::HashSet<_> = worktrees.iter().filter_map(|path| path.file_name()).collect();
    let builds: std::collections::HashSet<_> = worktrees.iter().filter_map(|path| fs::canonicalize(path.join("target")).ok()).collect();
    let worktree_roots: Vec<_> =
        configs.iter().filter_map(|config| resolve_worktree_root(repo_root, config.agent().agent_worktree.dir.as_deref()).ok()).collect();
    let places: std::collections::HashSet<_> =
        worktrees.iter().filter_map(|path| path.parent()).chain(worktree_roots.iter().map(std::path::PathBuf::as_path)).collect();
    for dir in dirs {
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let name = entry.file_name();
            if !fs::symlink_metadata(&path).is_ok_and(|meta| meta.is_dir()) {
                continue;
            }
            let leftover = match name.to_string_lossy().strip_prefix('.') {
                Some(hidden) => hidden.contains(PARKED_BUILD_MARKER),
                None => {
                    !names.contains(name.as_os_str()) && !builds.contains(&path) && !places.iter().any(|place| fs::symlink_metadata(place.join(&name)).is_ok())
                }
            };
            if !leftover {
                continue;
            }
            match remove_tree(&path) {
                Ok(()) => removed.push(path),
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
                Err(err) => eprintln!("[lotar][warn] Could not delete the leftover build {}: {err}", path.display()),
            }
        }
    }
    removed
}

/// A command (`cargo clean`) deleted the worktree's `target` link instead
/// of what it points to: empty the build root folder and link it again.
pub fn relink_build_root_dir(worktree: &std::path::Path, dir: &std::path::Path) -> std::io::Result<()> {
    let link = worktree.join("target");
    if fs::symlink_metadata(&link).is_ok() {
        return Ok(());
    }
    remove_tree(dir)?;
    fs::create_dir(dir)?;
    symlink_dir(dir, &link)
}

/// Clone a directory tree copy-on-write (APFS); other filesystems fail.
#[cfg(target_os = "macos")]
pub(super) fn clonefile(from: &std::path::Path, to: &std::path::Path) -> std::io::Result<()> {
    use std::os::unix::ffi::OsStrExt;
    let from = std::ffi::CString::new(from.as_os_str().as_bytes())?;
    let to = std::ffi::CString::new(to.as_os_str().as_bytes())?;
    // SAFETY: both are NUL-terminated paths that outlive the call.
    if unsafe { libc::clonefile(from.as_ptr(), to.as_ptr(), 0) } == 0 { Ok(()) } else { Err(std::io::Error::last_os_error()) }
}

#[cfg(not(target_os = "macos"))]
pub(super) fn clonefile(_from: &std::path::Path, _to: &std::path::Path) -> std::io::Result<()> {
    Err(std::io::Error::new(std::io::ErrorKind::Unsupported, "clonefile(2) isn't available on this system"))
}
