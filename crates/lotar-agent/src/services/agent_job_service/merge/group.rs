//! One run of the checks for several waiting merges (DEV-2243). The merge
//! that runs its checks on this machine stacks the merges waiting behind it
//! on its own commit and checks the last one. Each ticket still lands in its
//! own merge job, with its own commit and comment; that job skips the checks
//! while its files are the ones that run checked. A group that fails loses
//! the tickets its output names (DEV-2302, [`super::named`]), or is
//! halved, until the merge that runs the checks is alone, and the failed
//! groups are remembered, so the next merges go on halving. As with Mergify's
//! and bors' batches, the commits between are not checked by themselves.

use super::named::{NamedTickets, describe};
use super::*;
use crate::services::agent_active_jobs::{FailedMergeGroup, MergeGroupCheck};
use crate::services::agent_job_service::{build_worktree_branch, git_stdout, merge_settings, review_blocks_merge, sanitize_worktree_token};
use crate::services::task_service::TaskService;
use crate::storage::identity::aliases_match;
use crate::storage::manager::Storage;
use crate::utils::git::read_commit;
use std::collections::HashMap;
use std::sync::{LazyLock, Mutex};

/// The most tickets of a group without `agent.merge.group_size`.
const DEFAULT_GROUP_SIZE: usize = 8;
/// In a worktree's git folder while its merge checks a group there: the
/// branch to check out again.
const GROUP_MARKER: &str = "lotar-merge-group";

/// A merge that waits in the queue.
#[derive(Clone)]
struct Waiting {
    ticket: String,
    tip: String,
    /// Where its own work starts.
    base: String,
}

/// A ticket of a group, in the order they land.
struct Member {
    ticket: String,
    tip: String,
    commit: String,
}

/// Whether a merge of the ticket that started now would land on its group's
/// run: its branch and main, ticket files aside, are as the group had them.
pub(in crate::services::agent_job_service) fn checked_in_group(tasks_dir: &Path, ticket_id: &str) -> bool {
    let Some(record) = agent_active_jobs::merge_group_check(tasks_dir, ticket_id) else {
        return false;
    };
    let Some(root) = resolve_repo_root(tasks_dir) else {
        return false;
    };
    let covered = merge_settings(tasks_dir, ticket_id).is_some_and(|settings| covers(&record, settings.checks.iter().map(|check| check.trim())));
    covered
        && branch_of(tasks_dir, ticket_id).and_then(|branch| read_commit(&root, &format!("refs/heads/{branch}"))).as_deref() == Some(record.tip.as_str())
        && read_commit(&root, "HEAD").is_some_and(|head| same_files(&root, tasks_dir, &record.onto, &head))
}

fn covers<'a>(record: &MergeGroupCheck, mut checks: impl Iterator<Item = &'a str>) -> bool {
    checks.all(|check| check.is_empty() || record.checks.iter().any(|passed| passed == check))
}

/// The ticket's branch, as its project's config names it.
fn branch_of(tasks_dir: &Path, ticket_id: &str) -> Option<String> {
    let project = TaskId::parse(ticket_id).ok().map(|id| id.project);
    let config = crate::config::resolution::config_for_project(tasks_dir, project.as_deref()).ok()?;
    Some(build_worktree_branch(&config.agent().agent_worktree.branch_prefix, &sanitize_worktree_token(ticket_id)))
}

/// Whether two commits, by their full hashes, hold the same files outside the
/// tasks directory: a merge amends ticket changes into the commit it lands.
fn same_files(root: &Path, tasks_dir: &Path, one: &str, other: &str) -> bool {
    one == other || files_id(root, tasks_dir, one).is_some_and(|files| files_id(root, tasks_dir, other) == Some(files))
}

/// What names the files of `commit` outside the tasks directory: a hash of
/// its top folder's entries but the one that holds the tasks, then of that
/// folder's, down to the tasks. A commit never changes, so git reads each
/// once: every look at the queue asks for each waiting merge (DEV-2509).
fn files_id(root: &Path, tasks_dir: &Path, commit: &str) -> Option<blake3::Hash> {
    /// The repository, the tasks' path in it and the commit.
    type Key = (PathBuf, String, String);
    static READ: LazyLock<Mutex<HashMap<Key, blake3::Hash>>> = LazyLock::new(Default::default);
    const KEPT: usize = 1024;
    let tasks = landing::tasks_in_repo(tasks_dir).unwrap_or_default();
    let key: Key = (root.to_path_buf(), tasks, commit.to_string());
    if let Some(files) = READ.lock().ok()?.get(&key) {
        return Some(*files);
    }
    let tasks = key.1.as_str();
    let mut hasher = blake3::Hasher::new();
    let mut folder = "";
    loop {
        let below = tasks.get(folder.len()..).unwrap_or_default();
        let holds_tasks = &tasks[..folder.len() + below.find('/').unwrap_or(below.len())];
        let mut args = vec!["ls-tree", "-z", "--full-tree", commit];
        args.extend(Some(folder).filter(|folder| !folder.is_empty()));
        for entry in git_stdout(root, &args).ok()?.split('\0') {
            if entry.split_once('\t').is_some_and(|(_, path)| path != holds_tasks) {
                hasher.update(entry.as_bytes()).update(b"\0");
            }
        }
        if holds_tasks == tasks {
            break;
        }
        folder = &tasks[..=holds_tasks.len()];
    }
    let files = hasher.finalize();
    let mut read = READ.lock().ok()?;
    if read.len() >= KEPT {
        read.clear();
    }
    read.insert(key, files);
    Some(files)
}

/// The files that differ between two commits, outside the tasks directory.
fn changed_files(root: &Path, tasks_dir: &Path, one: &str, other: &str) -> Option<Vec<String>> {
    let mut args = vec!["diff", "--name-only", "--no-renames", "-z", one, other, "--", ":(top)"];
    let outside = landing::outside_tasks(tasks_dir);
    args.extend(outside.as_deref());
    let files = git_stdout(root, &args).ok()?;
    Some(files.split('\0').filter(|file| !file.is_empty()).map(str::to_string).collect())
}

/// Which tickets leave `group`, whose first one runs the checks, because a
/// group of `failed` is still whole in it: the later half of that one. When
/// the first ticket is all that is left of it, it goes alone.
fn leaving(group: &[String], failed: &[Vec<String>]) -> Vec<String> {
    let Some(failed) = failed.iter().find(|failed| !failed.is_empty() && failed.iter().all(|ticket| group.contains(ticket))) else {
        return Vec::new();
    };
    if failed.as_slice() == &group[..1] {
        return group[1..].to_vec();
    }
    let members: Vec<&String> = group.iter().filter(|ticket| failed.contains(ticket)).collect();
    let keep = if members.len() == 1 { 0 } else { members.len().div_ceil(2) };
    members[keep..].iter().map(|ticket| (*ticket).clone()).collect()
}

impl Merge<'_> {
    /// Whether an earlier merge's run checked `head`'s files: then its
    /// checks count as this merge's.
    pub(super) fn passed_in_group(&mut self, head: &str, checks: &[&str]) -> bool {
        let Some(record) = agent_active_jobs::merge_group_check(self.tasks_dir, self.ticket_id) else {
            return false;
        };
        if checks.is_empty() || !covers(&record, checks.iter().copied()) || !same_files(&self.repo_root, self.tasks_dir, &record.commit, head) {
            return false;
        }
        let reason = self.group_reason(&record.tickets, &record.checked);
        self.done.push(format!("Ran no checks again, as these files passed them already: {reason}"));
        self.checks.extend(checks.iter().map(|check| ReportCheck {
            command: (*check).to_string(),
            result: "passed".to_string(),
            reason: Some(reason.clone()),
            ..ReportCheck::default()
        }));
        true
    }

    fn group_reason(&self, tickets: &[String], checked: &str) -> String {
        let others: Vec<&str> = tickets.iter().map(String::as_str).filter(|ticket| *ticket != self.ticket_id).collect();
        format!("one run with {} on `{}`", others.join(", "), short(checked))
    }

    /// Run the checks once for this merge's commit and the merges that wait
    /// behind it, stacked on it. `true` when they passed: the others' merges
    /// then land without a run. `false` when nothing can join, or each group
    /// failed: this merge runs the checks alone. `head` is the branch before
    /// and after its rebase onto `target`.
    pub(super) fn check_group(&mut self, worktree: &Path, target: &str, (before, head): (&str, &str), checks: &[&str]) -> Result<bool, Stop> {
        let size = self.settings.group_size.unwrap_or(DEFAULT_GROUP_SIZE);
        if size < 2 {
            return Ok(false);
        }
        let mut waiting = self.waiting_merges(target, size * 2);
        if waiting.is_empty() {
            return Ok(false);
        }
        let mut failed = self.failed_groups(before, head);
        loop {
            let (group, conflicts) = self.stack(head, &waiting, size, &failed);
            let Some(checked) = group.last().filter(|_| group.len() > 1).map(|last| last.commit.clone()) else {
                break;
            };
            let tickets: Vec<String> = group.iter().map(|member| member.ticket.clone()).collect();
            let reason = self.group_reason(&tickets, &checked);
            let left_out = if conflicts.is_empty() { String::new() } else { format!("; {} would conflict and merges by itself", conflicts.join(", ")) };
            self.progress(&format!("Checking {} waiting merges at once: {reason}{left_out}", tickets.len()));
            let steps = self.done.len();
            let mut output = NamedTickets::new(worktree, self.changes(target, &group));
            let ran = self.run_on_group(worktree, (head, &checked), checks, &mut output);
            // Also after a cancel: the worktree goes back to its branch.
            let back = {
                // Tried once then: the ticket's next merge makes up for it.
                let _once = crate::utils::spawn::stopped().then(crate::utils::spawn::NoStartPatience::new);
                self.end_group(worktree)
            };
            match (ran, back) {
                // A failure for the network or the load isn't the group's (DEV-2286, DEV-2312).
                (Err(Stop::HandOff(why)), Ok(())) if !self.wait_stop => {
                    self.done.truncate(steps);
                    self.checks.clear();
                    let why = why.lines().next().unwrap_or_default().trim_end_matches(':');
                    let named = output.named;
                    let is_named = |ticket: &str| named.iter().any(|(named, _)| named == ticket);
                    let next = if named.is_empty() {
                        "so a smaller group is next".to_string()
                    } else {
                        let rest = if is_named(self.ticket_id) { "this merge goes on alone and the others stay queued" } else { "the rest is checked next" };
                        format!(
                            "and the output names files that only these tickets of the group change, so each is checked by itself: {}; {rest}",
                            describe(&named)
                        )
                    };
                    let note = format!("The checks failed in {reason}, {next}: {why}");
                    self.progress(&note);
                    self.done.push(note);
                    let tips = group.iter().map(|member| (member.ticket.clone(), member.tip.clone()));
                    if named.is_empty() {
                        failed.push(tips.collect());
                    } else {
                        // Each named ticket is a failed group of its own; it
                        // also explains the larger ones it was in.
                        failed.retain(|group| !group.iter().any(|(ticket, _)| is_named(ticket)));
                        failed.extend(tips.filter(|(ticket, _)| is_named(ticket)).map(|named| vec![named]));
                    }
                    agent_active_jobs::note_failed_merge_groups(self.tasks_dir, &failed);
                    waiting.retain(|merge| tickets.contains(&merge.ticket));
                    self.start_watch();
                }
                (Err(Stop::Rebase(_)) | Ok(()), Err(stop)) | (Err(stop), _) => return Err(stop),
                (Ok(()), Ok(())) => {
                    self.done.push(format!("The checks passed in {reason}{left_out}"));
                    for check in self.checks.iter_mut().filter(|check| check.result == "passed") {
                        check.reason = Some(check.reason.take().map_or_else(|| reason.clone(), |first| format!("{first}, {reason}")));
                    }
                    let mut onto = target.to_string();
                    for Member { ticket, tip, commit } in group {
                        let record = MergeGroupCheck {
                            tip,
                            commit: commit.clone(),
                            onto: std::mem::replace(&mut onto, commit),
                            checked: checked.clone(),
                            tickets: tickets.clone(),
                            checks: checks.iter().map(|check| (*check).to_string()).collect(),
                        };
                        agent_active_jobs::note_merge_group_check(self.tasks_dir, &ticket, &record);
                    }
                    return Ok(true);
                }
            }
        }
        self.install_for(worktree, head)?;
        Ok(false)
    }

    /// The files each ticket of the group changes, stacked on `target`.
    fn changes(&self, target: &str, group: &[Member]) -> Vec<(String, Vec<String>)> {
        let mut onto = target;
        let mut changes = Vec::new();
        for Member { ticket, commit, .. } in group {
            changes.push((ticket.clone(), changed_files(&self.repo_root, self.tasks_dir, onto, commit).unwrap_or_default()));
            onto = commit;
        }
        changes
    }

    /// The merges queued in this tasks folder, in queue order, that could
    /// start now and would run the same checks. At most `limit`.
    fn waiting_merges(&self, target: &str, limit: usize) -> Vec<Waiting> {
        let root = &self.repo_root;
        let running = agent_active_jobs::list(self.tasks_dir);
        let worktrees = linked_worktrees(root).unwrap_or_default();
        let Some(storage) = Storage::try_open(self.tasks_dir) else {
            return Vec::new();
        };
        let mut seen = vec![self.ticket_id.to_string()];
        let entries = AgentQueueService::list_pending(self.tasks_dir).unwrap_or_default();
        entries
            .into_iter()
            .filter_map(|entry| {
                let ticket = entry.ticket_id.clone();
                if seen.iter().any(|seen| aliases_match(seen, &ticket)) || running.iter().any(|job| aliases_match(&job.ticket_id, &ticket)) {
                    return None;
                }
                seen.push(ticket.clone());
                if !entry.merges_next(self.tasks_dir) || merge_settings(self.tasks_dir, &ticket).as_ref() != Some(self.settings) {
                    return None;
                }
                let task = TaskService::get(&storage, &ticket, None).ok()?;
                let agent = (!entry.agent.is_empty()).then_some(entry.agent.as_str());
                if review_blocks_merge(self.tasks_dir, &task, agent).is_some() {
                    return None;
                }
                let branch = branch_of(self.tasks_dir, &ticket)?;
                let tip = rev_parse(root, &format!("refs/heads/{branch}"))?;
                // Its merge would hand off before any check.
                let dirty = worktrees
                    .iter()
                    .filter(|(path, on)| on.as_deref() == Some(branch.as_str()) && path.is_dir())
                    .any(|(path, _)| !git(path, &["status", "--porcelain"]).is_ok_and(|changes| changes.is_empty()));
                if dirty
                    || merged_landed(root, self.tasks_dir, &branch).unwrap_or(true)
                    || work_elsewhere(self.tasks_dir, &ticket, root, &branch, &[]).is_some()
                {
                    return None;
                }
                let base = landing::old_copy_base(root, self.tasks_dir, target, &tip).or_else(|| git(root, &["merge-base", target, &tip]).ok())?;
                Some(Waiting { ticket, tip, base })
            })
            .take(limit)
            .collect()
    }

    /// The failed groups that still say something: without the tickets that
    /// landed since. One with a branch that changed is dropped, as the change
    /// may be the fix; this merge's own rebase from `before` to `head` is none.
    fn failed_groups(&self, before: &str, head: &str) -> Vec<FailedMergeGroup> {
        let current = |group: FailedMergeGroup| -> Option<FailedMergeGroup> {
            let mut left = Vec::new();
            for (ticket, tip) in group {
                if ticket == self.ticket_id {
                    if tip != before && tip != head {
                        return None;
                    }
                    left.push((ticket, head.to_string()));
                    continue;
                }
                let branch = branch_of(self.tasks_dir, &ticket)?;
                match rev_parse(&self.repo_root, &format!("refs/heads/{branch}")) {
                    // Its cleanup deletes a landed ticket's branch.
                    None => {}
                    Some(_) if merged_landed(&self.repo_root, self.tasks_dir, &branch).unwrap_or(false) => {}
                    Some(now) if now == tip => left.push((ticket, tip)),
                    Some(_) => return None,
                }
            }
            (!left.is_empty()).then_some(left)
        };
        let groups: Vec<_> = agent_active_jobs::failed_merge_groups(self.tasks_dir).into_iter().filter_map(current).collect();
        agent_active_jobs::note_failed_merge_groups(self.tasks_dir, &groups);
        groups
    }

    /// Stack the waiting merges on `head`, up to `size` tickets with this
    /// one, without a group that failed; and those that conflict with it.
    fn stack(&self, head: &str, waiting: &[Waiting], size: usize, failed: &[FailedMergeGroup]) -> (Vec<Member>, Vec<String>) {
        let failed: Vec<Vec<String>> = failed.iter().map(|group| group.iter().map(|(ticket, _)| ticket.clone()).collect()).collect();
        let mut waiting = waiting.to_vec();
        loop {
            let mut group = vec![Member { ticket: self.ticket_id.to_string(), tip: head.to_string(), commit: head.to_string() }];
            let mut conflicts = Vec::new();
            let mut onto = head.to_string();
            for merge in &waiting {
                if group.len() == size {
                    break;
                }
                match self.stacked(&onto, merge) {
                    Some(commit) => {
                        onto.clone_from(&commit);
                        group.push(Member { ticket: merge.ticket.clone(), tip: merge.tip.clone(), commit });
                    }
                    None => conflicts.push(merge.ticket.clone()),
                }
            }
            let tickets: Vec<String> = group.iter().map(|member| member.ticket.clone()).collect();
            let leaving = leaving(&tickets, &failed);
            if leaving.is_empty() {
                return (group, conflicts);
            }
            waiting.retain(|merge| !leaving.contains(&merge.ticket));
        }
    }

    /// `merge`'s work as one commit on `onto`; `None` when it conflicts. No
    /// branch holds the commit and it never lands, so it isn't signed.
    fn stacked(&self, onto: &str, merge: &Waiting) -> Option<String> {
        let root = &self.repo_root;
        let base = format!("--merge-base={}", merge.base);
        let tree = git(root, &["merge-tree", "--write-tree", "--no-messages", &base, onto, &merge.tip]).ok()?;
        let subject = git(root, &["log", "-1", "--format=%s", &merge.tip]).ok()?;
        git(root, &["-c", "user.name=lotar", "-c", "user.email=lotar@localhost", "commit-tree", &tree, "-p", onto, "-m", &subject]).ok()
    }

    /// Check the group's last commit out in the worktree, in place of the
    /// branch at `head`, and run the checks on it. `output` gets what a failed
    /// check printed. One that names tickets isn't rerun: they are checked by
    /// themselves anyway. One that names none is, as a flaky failure would
    /// split the group for nothing (DEV-2302).
    fn run_on_group(&mut self, worktree: &Path, (head, checked): (&str, &str), checks: &[&str], output: &mut NamedTickets) -> Result<(), Stop> {
        let marker = group_marker(worktree)?;
        std::fs::write(&marker, &self.branch).map_err(|err| hand_off(format!("`{}` can't be written: {err}", marker.display())))?;
        switch(worktree, &["--detach", checked])?;
        self.install_for(worktree, checked)?;
        for check in checks {
            self.check(check, worktree, &mut |tail, file| output.look(tail, file))?;
        }
        let changes = git(worktree, &["status", "--porcelain"]).map_err(hand_off)?;
        if !changes.is_empty() {
            return Err(hand_off(format!("the checks left changes: {}", first_lines(&changes, 10).replace('\n', ", "))));
        }
        let now = rev_parse(worktree, "HEAD").unwrap_or_default();
        if now != checked {
            return Err(hand_off(format!("the checks moved the worktree to `{now}`")));
        }
        // The branch itself can't move meanwhile, or the group isn't its work.
        if rev_parse(worktree, &format!("refs/heads/{}", self.branch)).as_deref() != Some(head) {
            return Err(hand_off(format!("`{}` moved during the checks", self.branch)));
        }
        Ok(())
    }

    /// Check the ticket's branch out again. The worktree had no changes before the
    /// group, so changed tracked files are the checks' own and go; new files stay.
    fn end_group(&self, worktree: &Path) -> Result<(), Stop> {
        switch(worktree, &["--force", &self.branch])?;
        let marker = group_marker(worktree)?;
        std::fs::remove_file(&marker).map_err(|err| hand_off(format!("`{}` can't be deleted: {err}", marker.display())))
    }

    /// A merge of this ticket whose process exited while it checked a group
    /// left its worktree on the group's commit: go back to the branch.
    /// `true` when there was one.
    pub(super) fn end_group_left_behind(&mut self) -> Result<bool, Stop> {
        let mut found = false;
        let worktrees = linked_worktrees(&self.repo_root).unwrap_or_default();
        for (path, _) in worktrees.iter().filter(|(path, on)| on.is_none() && path.is_dir()) {
            let left = group_marker(path).ok().and_then(|marker| std::fs::read_to_string(marker).ok());
            if left.as_deref() == Some(self.branch.as_str()) {
                self.end_group(path)?;
                found = true;
                self.done.push(format!("Checked `{}` out again: an earlier merge exited while it checked a group of tickets", self.branch));
            }
        }
        Ok(found)
    }
}

/// `git checkout` in the worktree without the repository's hooks.
fn switch(worktree: &Path, to: &[&str]) -> Result<(), Stop> {
    let mut args = vec!["-c", "core.hooksPath=/dev/null", "checkout", "--quiet"];
    args.extend(to);
    args.push("--");
    git(worktree, &args).map(|_| ()).map_err(|err| hand_off(format!("switching `{}` for a group's checks failed: {err}", worktree.display())))
}

fn group_marker(worktree: &Path) -> Result<PathBuf, Stop> {
    Ok(PathBuf::from(git(worktree, &["rev-parse", "--absolute-git-dir"]).map_err(hand_off)?).join(GROUP_MARKER))
}

#[cfg(test)]
mod tests {
    use super::{leaving, same_files};

    fn tickets(names: &str) -> Vec<String> {
        names.split_whitespace().map(str::to_string).collect()
    }

    #[test]
    fn a_failed_group_loses_its_later_half() {
        assert_eq!(leaving(&tickets("A B C D"), &[tickets("A B C D")]), tickets("C D"));
        assert_eq!(leaving(&tickets("A B C"), &[tickets("A B C")]), tickets("C"));
        assert_eq!(leaving(&tickets("A B"), &[tickets("A B")]), tickets("B"));
    }

    #[test]
    fn a_group_without_all_of_a_failed_one_stays() {
        assert_eq!(leaving(&tickets("A B C"), &[tickets("A B D")]), tickets(""));
        assert_eq!(leaving(&tickets("A"), &[tickets("A")]), tickets(""));
    }

    #[test]
    fn the_last_ticket_of_a_failed_group_goes_alone() {
        assert_eq!(leaving(&tickets("A B C"), &[tickets("B")]), tickets("B"), "B merges alone later");
        assert_eq!(leaving(&tickets("A B C"), &[tickets("A")]), tickets("B C"), "A merges alone now");
    }

    #[test]
    fn other_tickets_stay_with_the_half_that_is_left() {
        assert_eq!(leaving(&tickets("A B C D"), &[tickets("B C")]), tickets("C"));
    }

    /// DEV-2509: tasks below a folder of the repository; files beside them count.
    #[test]
    fn only_files_outside_the_tasks_tell_commits_apart() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let tasks_dir = root.join("app/.tasks");
        std::fs::create_dir_all(&tasks_dir).unwrap();
        let git = |args: &[&str]| {
            let identity = ["-c", "user.name=t", "-c", "user.email=t@localhost", "-c", "commit.gpgSign=false"];
            let output = crate::utils::git::git_command(&root).args(identity).args(args).output().unwrap();
            assert!(output.status.success(), "{output:?}");
            String::from_utf8(output.stdout).unwrap().trim().to_string()
        };
        git(&["init", "-q"]);
        let commit = |file: &str, text: &str| {
            std::fs::write(root.join(file), text).unwrap();
            git(&["add", "-A"]);
            git(&["commit", "-q", "-m", file]);
            git(&["rev-parse", "HEAD"])
        };
        let first = commit("top.txt", "1");
        let ticket = commit("app/.tasks/1.yml", "1");
        assert!(same_files(&root, &tasks_dir, &first, &ticket), "the folder holds nothing but tickets");
        let beside = commit("app/code.rs", "1");
        assert!(!same_files(&root, &tasks_dir, &ticket, &beside));
        assert!(same_files(&root, &tasks_dir, &beside, &commit("app/.tasks/1.yml", "2")));
        assert!(!same_files(&root, &tasks_dir, &beside, &commit("top.txt", "2")));
        assert!(!same_files(&root, &tasks_dir, &beside, &"0".repeat(40)), "a commit git doesn't have");
    }
}
