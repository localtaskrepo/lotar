//! Whether a ticket branch or commit has landed, and the recorded landings.

use super::*;
use crate::config::AgentConfigExt;

/// Whether the work on `branch` is in the checkout's current branch: merged,
/// landed rebased or cherry-picked (DEV-343), or landed reworked (DEV-366).
/// `git cherry` marks a commit HEAD has no equivalent of with `+`. Failing
/// that, the branch landed when a merge job recorded its current commit as
/// landed in a commit of HEAD (DEV-411), or when merging it into HEAD, or
/// into a commit since the fork that touched the branch's files, adds
/// nothing: that commit
/// already holds every change the branch makes. Main may have changed those
/// lines again since, which a merge into HEAD alone would see as a conflict.
pub(super) fn branch_landed(repo_root: &std::path::Path, branch: &str) -> LoTaRResult<bool> {
    commit_landed(repo_root, &format!("refs/heads/{branch}"), branch)
}

/// Whether the work of `rev`, the branch or a commit a worktree detached
/// from `branch` holds, is in the checkout's current branch, as
/// `branch_landed` says. `branch`'s landing records count for the commit
/// they name.
pub(super) fn commit_landed(repo_root: &std::path::Path, rev: &str, branch: &str) -> LoTaRResult<bool> {
    let git_output = |args: &[&str]| git_stdout(repo_root, args);
    if !git_output(&["cherry", "HEAD", rev])?.lines().any(|line| line.starts_with('+')) {
        return Ok(true);
    }
    if landing_recorded(repo_root, branch, rev) {
        return Ok(true);
    }
    let base = git_output(&["merge-base", "HEAD", rev])?;
    let base = base.trim();
    let changed = git_output(&["diff", "--name-only", "--no-renames", "-z", base, rev])?;
    let excluded = format!("^{base}");
    let mut args = vec!["rev-list", "HEAD", excluded.as_str(), "--"];
    args.extend(changed.split('\0').filter(|path| !path.is_empty()));
    let candidates = git_output(&args)?;
    Ok(std::iter::once("HEAD").chain(candidates.lines()).any(|commit| merge_adds_nothing(repo_root, commit, rev)))
}

/// Whether the ticket's work is on the main checkout's branch (DEV-955):
/// its agent branch and the commits its newest hand-off comment names
/// (`--commit`), each landed as `commit_landed` says or superseded by a
/// later commit of the ticket there. A commit the repository doesn't have
/// (another repository's, or amended and gone) doesn't count, and a ticket
/// with neither has nothing off main. Commits a comment names as dropped on
/// purpose (`--dropped`, DEV-1353) don't count either: see `landed_without`.
/// Landed here, its agent branch with commits beyond main in another
/// repository it names, as the merge looks (`merge::work_elsewhere`,
/// DEV-1138), hasn't landed, dropped commits aside. `None`: no repository,
/// or git failed here.
pub(crate) fn ticket_work_landed(
    tasks_dir: &std::path::Path,
    config: &ResolvedConfig,
    ticket_id: &str,
    comments: &[crate::types::TaskComment],
) -> Option<bool> {
    let repo_root = resolve_repo_root(tasks_dir)?;
    let branch = build_worktree_branch(&config.agent().agent_worktree.branch_prefix, &sanitize_worktree_token(ticket_id));
    let is_hash = |hash: &str| !hash.is_empty() && hash.chars().all(|ch| ch.is_ascii_hexdigit());
    let reports = || comments.iter().rev().filter(|comment| !comment.is_deleted()).filter_map(|comment| comment.report.as_ref());
    let dropped: Vec<String> =
        reports().flat_map(|report| report.dropped.iter()).map(|commit| commit.hash.trim().to_string()).filter(|hash| is_hash(hash)).collect();
    let dropped_here = resolve_commits(&repo_root, &dropped);
    let mut revs = Vec::new();
    if branch_exists(&repo_root, &branch) {
        revs.push(format!("refs/heads/{branch}"));
    }
    let handoff = reports().find(|report| !report.commits.is_empty());
    for commit in handoff.map(|report| report.commits.as_slice()).unwrap_or_default() {
        let hash = commit.hash.trim();
        if let Some(full) = is_hash(hash).then(|| rev_parse(&repo_root, &format!("{hash}^{{commit}}"))).flatten().filter(|full| !dropped_here.contains(full)) {
            revs.push(full);
        }
    }
    // With a drop, a commit another of them holds counts together with it
    // (DEV-1353): main may have their changes squashed, also sequential
    // edits of a line. Without one, each counts on its own, as before.
    let tips: Vec<String> = revs.iter().filter_map(|rev| rev_parse(&repo_root, rev)).collect();
    let held_by_another = |rev: &str| {
        !dropped_here.is_empty()
            && rev_parse(&repo_root, rev).is_some_and(|full| {
                tips.iter().any(|tip| {
                    *tip != full
                        && git_command(&repo_root)
                            .args(["merge-base", "--is-ancestor", &full, tip])
                            .current_dir(&repo_root)
                            .status()
                            .is_ok_and(|status| status.success())
                })
            })
    };
    for rev in revs.iter().filter(|rev| !held_by_another(rev)) {
        if !landed_without(&repo_root, rev, &branch, &dropped_here).ok()? && superseded_removal(&repo_root, rev, ticket_id, &branch).is_none() {
            return Some(false);
        }
    }
    Some(merge::work_elsewhere(tasks_dir, ticket_id, &repo_root, &branch, &dropped).is_none())
}

/// The full hashes of the `hashes` (full or abbreviated) the repository at
/// `repo_root` has.
pub(super) fn resolve_commits(repo_root: &std::path::Path, hashes: &[String]) -> Vec<String> {
    hashes.iter().filter_map(|hash| rev_parse(repo_root, &format!("{hash}^{{commit}}"))).collect()
}

/// Whether the work of `rev` is in the checkout's current branch, as
/// `commit_landed` says, apart from the `dropped` commits (full hashes,
/// DEV-1353): failing that, `rev` with the dropped commits it has off main
/// reverted on top lands. Its other commits then count together, so main
/// may have them squashed, also with sequential edits of one line. The
/// reverted commit is written to the object store only, as `merge-tree`
/// writes its trees; a dropped commit that can't be reverted (`reverted_tree`)
/// counts as not landed.
pub(super) fn landed_without(repo_root: &std::path::Path, rev: &str, branch: &str, dropped: &[String]) -> LoTaRResult<bool> {
    if commit_landed(repo_root, rev, branch)? {
        return Ok(true);
    }
    if dropped.is_empty() {
        return Ok(false);
    }
    let off_main = git_stdout(repo_root, &["cherry", "HEAD", rev])?;
    let mut kept = rev.to_string();
    let mut reverted = false;
    for commit in off_main.lines().rev().filter_map(|line| line.strip_prefix("+ ")).map(str::trim) {
        if !dropped.iter().any(|drop| drop == commit) {
            continue;
        }
        let Some(tree) = reverted_tree(repo_root, commit, &kept) else {
            return Ok(false);
        };
        let output = git_command(repo_root)
            .args(["-c", "commit.gpgSign=false", "commit-tree", &tree, "-p", &kept, "-m", "lotar: without the dropped commits"])
            .env("GIT_AUTHOR_NAME", "lotar")
            .env("GIT_AUTHOR_EMAIL", "lotar@localhost")
            .env("GIT_COMMITTER_NAME", "lotar")
            .env("GIT_COMMITTER_EMAIL", "lotar@localhost")
            .current_dir(repo_root)
            .output()
            .map_err(LoTaRError::IoError)?;
        if !output.status.success() {
            return Ok(false);
        }
        kept = String::from_utf8_lossy(&output.stdout).trim().to_string();
        reverted = true;
    }
    Ok(reverted && commit_landed(repo_root, &kept, branch)?)
}

/// The tree of `onto` with `commit` reverted: a three-way merge, which also
/// follows lines that moved, failing that file by file with `git merge-file`
/// and each conflict resolved as `resolve_revert` says, so a kept change on
/// the next line or over the dropped lines doesn't hold the revert back
/// (DEV-1353). In a scratch index in the temporary directory; `None` when a
/// conflict has no single answer.
fn reverted_tree(repo_root: &std::path::Path, commit: &str, onto: &str) -> Option<String> {
    let parent = format!("{commit}^");
    if let Ok(tree) = git_stdout(repo_root, &["merge-tree", "--write-tree", "--no-messages", "--merge-base", commit, onto, &parent]) {
        return tree.lines().next().map(str::to_string);
    }
    let scratch = std::env::temp_dir().join(format!("lotar-revert-{}-{commit}", std::process::id()));
    std::fs::create_dir_all(&scratch).ok()?;
    let tree = revert_files(repo_root, commit, onto, &scratch);
    let _ = std::fs::remove_dir_all(&scratch);
    tree
}

/// `reverted_tree`'s file-by-file revert of `commit` onto `onto`, in an index
/// and files in `scratch`.
fn revert_files(repo_root: &std::path::Path, commit: &str, onto: &str, scratch: &std::path::Path) -> Option<String> {
    let parent = format!("{commit}^");
    let index = scratch.join("index");
    let git = |args: &[&str]| {
        let output = git_command(repo_root).args(args).env("GIT_INDEX_FILE", &index).current_dir(repo_root).output().ok()?;
        output.status.success().then_some(output.stdout)
    };
    let text = |bytes: Vec<u8>| String::from_utf8(bytes).ok();
    let blob = |rev: &str, path: &str| git(&["cat-file", "blob", &format!("{rev}:{path}")]);
    git(&["read-tree", onto])?;
    let changed = text(git(&["diff", "--name-only", "--no-renames", "-z", &parent, commit])?)?;
    for path in changed.split('\0').filter(|path| !path.is_empty()) {
        let (before, after, now) = (blob(&parent, path), blob(commit, path), blob(onto, path));
        let result = if now == after {
            before
        } else if now == before || now.is_none() || after.is_none() {
            // Reverted already, or a kept commit deleted the file or wrote
            // it anew: the kept change wins.
            continue;
        } else {
            let files = [("now", &now), ("after", &after), ("before", &before)].map(|(name, content)| {
                let file = scratch.join(name);
                std::fs::write(&file, content.as_deref().unwrap_or_default()).map(|()| file.to_string_lossy().into_owned())
            });
            let [now_file, after_file, before_file] = files.map(Result::ok);
            let marker = format!("--marker-size={REVERT_MARKER}");
            let output = git_command(repo_root)
                .args(["merge-file", "-p", "--diff3", &marker, &now_file?, &after_file?, &before_file?])
                .current_dir(repo_root)
                .output()
                .ok()
                .filter(|output| output.status.code().is_some_and(|code| (0..128).contains(&code)))?;
            let merged = resolve_conflicts(&text(output.stdout)?)?;
            (!merged.is_empty() || before.is_some()).then(|| merged.into_bytes())
        };
        match result {
            Some(content) => {
                let file = scratch.join("result");
                std::fs::write(&file, content).ok()?;
                let hash = text(git(&["hash-object", "-w", &file.to_string_lossy()])?)?;
                let listed = text(git(&["ls-tree", onto, "--", path]).or_else(|| git(&["ls-tree", &parent, "--", path]))?)?;
                let mode = listed.split_whitespace().next().unwrap_or("100644");
                git(&["update-index", "--add", "--cacheinfo", &format!("{mode},{},{path}", hash.trim())])?;
            }
            None => {
                git(&["update-index", "--force-remove", "--", path])?;
            }
        }
    }
    text(git(&["write-tree"])?).map(|tree| tree.trim().to_string()).filter(|tree| !tree.is_empty())
}

/// The conflict marker size `revert_files` asks `git merge-file` for, long
/// enough that no line of a file looks like one.
const REVERT_MARKER: usize = 41;

/// `git merge-file --diff3` output with each conflict resolved by
/// `resolve_revert`; `None` when one has no single answer.
fn resolve_conflicts(merged: &str) -> Option<String> {
    let marker = |ch: char, line: &str| line.len() > REVERT_MARKER && line.starts_with(&ch.to_string().repeat(REVERT_MARKER));
    let mut out = String::new();
    let mut sides: [Vec<&str>; 3] = Default::default();
    let mut side = None;
    for line in merged.split_inclusive('\n') {
        match side {
            None if marker('<', line) => side = Some(0),
            None => out.push_str(line),
            Some(0) if marker('|', line) => side = Some(1),
            Some(1) if marker('=', line) => side = Some(2),
            Some(2) if marker('>', line) => {
                let [now, after, before] = std::mem::take(&mut sides);
                out.extend(resolve_revert(&now, &after, &before)?);
                side = None;
            }
            Some(index) => sides[index].push(line),
        }
    }
    side.is_none().then_some(out)
}

/// One conflict of reverting a dropped commit (DEV-1353): `after` the lines
/// as the dropped commit left them, `before` as they were before it, `now`
/// as the kept commits since left them. The two changes may touch either
/// end of the lines: the kept change only a part the revert leaves alone, and
/// all ways of splitting them must agree. Only when no split exists does a
/// kept change that replaced every line the dropped commit left win; so a
/// dropped deletion next to a kept edit comes back (DEV-1384). Anything else
/// has no single answer, such as a kept change on both sides of a dropped
/// line, which can as well have moved that line as rewritten it: `None`.
fn resolve_revert<'a>(now: &[&'a str], after: &[&'a str], before: &[&'a str]) -> Option<Vec<&'a str>> {
    let mut results = Vec::new();
    for split in 0..=after.len() {
        let (head, tail) = after.split_at(split);
        // The revert changes the head, the kept change the tail.
        if now.starts_with(head) && before.ends_with(tail) {
            results.push([&before[..before.len() - tail.len()], &now[head.len()..]].concat());
        }
        // The kept change changes the head, the revert the tail.
        if before.starts_with(head) && now.ends_with(tail) {
            results.push([&now[..now.len() - tail.len()], &before[head.len()..]].concat());
        }
    }
    let Some(first) = results.first() else {
        return (!after.iter().any(|line| now.contains(line))).then(|| now.to_vec());
    };
    results.iter().all(|result| result == first).then(|| first.clone())
}

/// Whether the changes `branch` makes outside `excluded` (a path relative to
/// the repository root) are in the checkout's current branch: merging the
/// branch into HEAD, or into a commit since the fork that touched those
/// files, changes nothing outside `excluded`. Conflicts inside it don't
/// count; a branch that changes nothing outside it hasn't landed.
pub(super) fn branch_landed_outside(repo_root: &std::path::Path, branch: &str, excluded: &std::path::Path) -> LoTaRResult<bool> {
    let git_output = |args: &[&str]| git_stdout(repo_root, args);
    let branch_ref = format!("refs/heads/{branch}");
    let outside = format!(":(exclude){}", excluded.display());
    let base = git_output(&["merge-base", "HEAD", &branch_ref])?;
    let base = base.trim();
    let changed = git_output(&["diff", "--name-only", "--no-renames", "-z", base, &branch_ref, "--", ".", &outside])?;
    let changed: Vec<&str> = changed.split('\0').filter(|path| !path.is_empty()).collect();
    if changed.is_empty() {
        return Ok(false);
    }
    let excluded_base = format!("^{base}");
    let mut args = vec!["rev-list", "HEAD", excluded_base.as_str(), "--"];
    args.extend(&changed);
    let candidates = git_output(&args)?;
    Ok(std::iter::once("HEAD").chain(candidates.lines()).any(|commit| {
        // `merge-tree` exits 1 on a conflict and still writes the tree, with
        // conflict markers in the conflicted files.
        let merged = git_command(repo_root)
            .args(["merge-tree", "--write-tree", "--no-messages", commit, &branch_ref])
            .current_dir(repo_root)
            .output()
            .ok()
            .filter(|output| matches!(output.status.code(), Some(0 | 1)))
            .and_then(|output| String::from_utf8_lossy(&output.stdout).lines().next().map(str::to_string));
        merged.is_some_and(|tree| {
            git_command(repo_root)
                .args(["diff", "--quiet", commit, &tree, "--", ".", &outside])
                .current_dir(repo_root)
                .status()
                .is_ok_and(|status| status.success())
        })
    }))
}

/// Whether merging `branch` into `commit` yields `commit`'s own tree. A
/// conflict, or a git without `merge-tree --write-tree`, counts as no.
pub(super) fn merge_adds_nothing(repo_root: &std::path::Path, commit: &str, branch: &str) -> bool {
    let tree = |args: &[&str]| {
        git_command(repo_root)
            .args(args)
            .current_dir(repo_root)
            .output()
            .ok()
            .filter(|output| output.status.success())
            .and_then(|output| String::from_utf8_lossy(&output.stdout).lines().next().map(str::to_string))
    };
    let merged = tree(&["merge-tree", "--write-tree", "--no-messages", commit, branch]);
    merged.is_some() && merged == tree(&["rev-parse", &format!("{commit}^{{tree}}")])
}

/// The commit `rev` names, if git knows it.
pub(super) fn rev_parse(repo_root: &std::path::Path, rev: &str) -> Option<String> {
    let output = git_command(repo_root).args(["rev-parse", "--verify", "--quiet", rev]).current_dir(repo_root).output().ok()?;
    output.status.success().then(|| String::from_utf8_lossy(&output.stdout).trim().to_string()).filter(|commit| !commit.is_empty())
}

/// Where a merge job records that `branch` landed (DEV-411):
/// `refs/lotar/landed/<branch>/<branch commit>` points at main's commit
/// once the job ended. Named after the commit, so a branch that moved
/// since has no record.
pub(super) fn landing_ref(branch: &str, commit: &str) -> String {
    format!("refs/lotar/landed/{branch}/{commit}")
}

/// Whether a merge job recorded `rev`'s commit as a landed commit of
/// `branch`, and the main commit it landed as is in the checkout's current
/// branch. Work a merge job reworked so it conflicts with the branch
/// (DEV-343's branch) counts as landed this way only.
pub(super) fn landing_recorded(repo_root: &std::path::Path, branch: &str, rev: &str) -> bool {
    let Some(tip) = rev_parse(repo_root, rev) else {
        return false;
    };
    let Some(landed) = rev_parse(repo_root, &landing_ref(branch, &tip)) else {
        return false;
    };
    git_command(repo_root).args(["merge-base", "--is-ancestor", &landed, "HEAD"]).current_dir(repo_root).status().is_ok_and(|status| status.success())
}

/// Record that the branch's current commit landed as main's `HEAD`.
pub(super) fn record_landing(repo_root: &std::path::Path, branch: &str) -> Option<String> {
    let tip = rev_parse(repo_root, &format!("refs/heads/{branch}"))?;
    let head = rev_parse(repo_root, "HEAD")?;
    run_git_command(repo_root, &["update-ref", &landing_ref(branch, &tip), &head]).ok()?;
    Some(head)
}

/// Drop the landing records of a deleted branch.
pub(crate) fn forget_landings(repo_root: &std::path::Path, branch: &str) {
    let Ok(output) =
        git_command(repo_root).args(["for-each-ref", "--format=%(refname)", &format!("refs/lotar/landed/{branch}/")]).current_dir(repo_root).output()
    else {
        return;
    };
    for reference in String::from_utf8_lossy(&output.stdout).lines() {
        let _ = run_git_command(repo_root, &["update-ref", "-d", reference]);
    }
}

/// The commits a merge job added to main since `start` that land the
/// ticket's branch reworked: their subject starts with the ticket ID, and
/// together they change every file the branch changes. Empty when any
/// file is left out, or when git can't tell.
pub(super) fn reworked_landing(repo_root: &std::path::Path, start: &str, branch: &str, ticket_id: &str) -> Vec<String> {
    let git_output = |args: &[&str]| git_stdout(repo_root, args).ok();
    let branch_ref = format!("refs/heads/{branch}");
    let Some(base) = git_output(&["merge-base", "HEAD", &branch_ref]) else {
        return Vec::new();
    };
    let Some(changed) = git_output(&["diff", "--name-only", "--no-renames", "-z", base.trim(), &branch_ref]) else {
        return Vec::new();
    };
    let range = format!("{start}..HEAD");
    let Some(log) = git_output(&["log", "--format=%H %s", &range]) else {
        return Vec::new();
    };
    let commits: Vec<String> = log
        .lines()
        .filter_map(|line| line.split_once(' '))
        .filter(|(_, subject)| subject.split_whitespace().next().is_some_and(|word| word.eq_ignore_ascii_case(ticket_id)))
        .map(|(commit, _)| commit.to_string())
        .collect();
    let mut touched = std::collections::HashSet::new();
    for commit in &commits {
        let Some(files) = git_output(&["diff-tree", "--no-commit-id", "--name-only", "--no-renames", "-r", "-z", commit]) else {
            return Vec::new();
        };
        touched.extend(files.split('\0').filter(|path| !path.is_empty()).map(str::to_string));
    }
    let mut changed = changed.split('\0').filter(|path| !path.is_empty()).peekable();
    if changed.peek().is_none() || !changed.all(|path| touched.contains(path)) {
        return Vec::new();
    }
    commits
}
