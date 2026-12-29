//! `agent worktree list | cleanup | run`.

use super::*;
use crate::config::AgentConfigExt;
use crate::errors::LoTaRResult;

/// Information about an agent worktree
#[derive(Debug, Clone, Serialize)]
struct WorktreeInfo {
    pub(super) path: String,
    /// The branch it has checked out, or the one it was detached from.
    branch: String,
    /// Detached when a later T3 Code thread took over its branch (DEV-476).
    pub(super) detached: bool,
    pub(super) ticket_id: String,
    /// Whether the ticket is in a "done" state
    is_done: bool,
    #[serde(skip)]
    task_known: bool,
    /// Whether there's an active job for this ticket
    has_active_job: bool,
    #[serde(skip)]
    pub(super) worktree: crate::services::agent_job_service::AgentWorktree,
}

impl AgentHandler {
    pub(super) fn worktree_list(resolver: &TasksDirectoryResolver, renderer: &OutputRenderer) -> LoTaRResult<()> {
        let config_manager = ConfigManager::new_manager_with_tasks_dir_readonly(&resolver.path)?;
        let config = config_manager.get_resolved_config();

        let worktrees = list_agent_worktrees(resolver, config)?;

        if matches!(renderer.format, OutputFormat::Json) {
            renderer.emit_json(&serde_json::json!({ "worktrees": worktrees }));
            return Ok(());
        }

        if worktrees.is_empty() {
            renderer.emit_info("No agent worktrees found");
            return Ok(());
        }

        renderer.emit_info(format!("Found {} agent worktree(s):", worktrees.len()));
        for wt in &worktrees {
            let status = if wt.has_active_job {
                " (active job)"
            } else if wt.is_done {
                " (done)"
            } else {
                ""
            };
            let detached = if wt.detached { "detached from " } else { "" };
            renderer.emit_raw_stdout(format_args!("  {} -> {}{} [{}]{}", wt.ticket_id, detached, wt.branch, wt.path, status));
        }
        Ok(())
    }

    pub(super) fn worktree_cleanup(args: &WorktreeCleanupArgs, resolver: &TasksDirectoryResolver, renderer: &OutputRenderer) -> LoTaRResult<()> {
        let config_manager = ConfigManager::new_manager_with_tasks_dir_readonly(&resolver.path)?;
        let config = config_manager.get_resolved_config();

        let worktrees = list_agent_worktrees(resolver, config)?;
        let project_config = |ticket_id: &str| {
            ticket_id
                .rsplit_once('-')
                .and_then(|(project, _)| crate::config::resolution::config_for_project(&resolver.path, Some(project)).ok())
                .unwrap_or_else(|| config.clone())
        };
        // What removals cut off left in the build roots, the last
        // worktree's included (DEV-778): the global one and each project's
        // own (DEV-841). A project whose config can't be read is skipped.
        if !args.dry_run
            && let Some(repo_root) = crate::utils::git::find_repo_root(&resolver.path)
        {
            let projects = crate::utils::filesystem::list_visible_subdirs(&resolver.path)
                .into_iter()
                .filter(|(_, path)| path.join("config.yml").is_file())
                .filter_map(|(prefix, _)| crate::config::resolution::config_for_project(&resolver.path, Some(&prefix)).ok());
            let configs: Vec<_> = std::iter::once(config.clone()).chain(projects).collect();
            agent_job_service::sweep_build_roots(&repo_root, &configs, None);
        }

        // Filter to worktrees that should be removed
        let to_remove: Vec<_> = worktrees
            .iter()
            .filter(|wt| {
                if wt.has_active_job || !wt.task_known {
                    return false; // Never remove worktrees with active jobs
                }
                args.all || wt.is_done
            })
            .collect();

        if to_remove.is_empty() && !args.delete_branches {
            if matches!(renderer.format, OutputFormat::Json) {
                renderer.emit_json(&serde_json::json!({
                    "removed": [],
                    "dry_run": args.dry_run
                }));
            } else {
                renderer.emit_info("No worktrees to remove");
            }
            return Ok(());
        }

        let repo_root = crate::utils::git::find_repo_root(&resolver.path).ok_or_else(|| "Git repository not found".to_string())?;

        let mut removed = Vec::new();
        let mut deleted_branches = Vec::new();
        let mut ended = Vec::new();
        let mut errors = Vec::new();
        let may_clean = |ticket_id: &str| {
            let done_state = crate::services::agent_job_service::ticket_done_state(&resolver.path, ticket_id);
            done_state.is_some()
                && (args.all || done_state == Some(true))
                && !AgentJobService::has_active_job(ticket_id)
                && running_job_for_ticket(&resolver.path, ticket_id).is_none()
        };

        for wt in &to_remove {
            if !may_clean(&wt.ticket_id) {
                errors.push(format!("{}: ticket state changed or a job is active", wt.ticket_id));
                continue;
            }
            // A removal cut off left only git's entry (DEV-722); its branch
            // then goes with the idle branches below.
            let path = std::path::Path::new(&wt.path);
            if agent_job_service::missing_worktree_entry(&repo_root, path).is_some() {
                if args.dry_run {
                    renderer.emit_info(format!("Would prune missing worktree: {} ({})", wt.ticket_id, wt.path));
                    removed.push(wt.ticket_id.clone());
                    continue;
                }
                match agent_job_service::prune_missing_worktree(&repo_root, path, &project_config(&wt.ticket_id)) {
                    Ok(_) => {
                        renderer.emit_success(format!("Pruned missing worktree: {} ({})", wt.ticket_id, wt.path));
                        removed.push(wt.ticket_id.clone());
                    }
                    Err(err) => {
                        errors.push(format!("{}: {}", wt.ticket_id, err));
                        renderer.emit_warning(format!("Failed to prune missing worktree {}: {}", wt.ticket_id, err));
                    }
                }
                continue;
            }
            let wt_config = project_config(&wt.ticket_id);
            let allow_ignored = wt_config.agent().agent_worktree.cleanup_ignored_files;
            let removal = if wt.is_done {
                agent_job_service::check_done_worktree_cleanup(&repo_root, &resolver.path, &wt.worktree, &wt.ticket_id, allow_ignored)
            } else {
                agent_job_service::check_agent_worktree_cleanup(&repo_root, &resolver.path, &wt.worktree, allow_ignored)
                    .map(|()| (agent_job_service::Removal::Landed, agent_job_service::Leftovers::default()))
            };
            let (removal, leftovers) = match removal {
                Ok(ready) => ready,
                Err(err) => {
                    errors.push(format!("{}: {}", wt.ticket_id, err));
                    renderer.emit_warning(format!("Preserving worktree {}: {}", wt.ticket_id, err));
                    continue;
                }
            };
            if args.dry_run {
                for process in &leftovers.processes {
                    renderer.emit_info(format!("Would end {process}, left running from the worktree of {}", wt.ticket_id));
                }
                ended.extend(leftovers.processes);
                renderer.emit_info(format!("Would remove: {} ({})", wt.ticket_id, wt.path));
                removed.push(wt.ticket_id.clone());
                continue;
            }
            // A superseded branch kept without its worktree still holds its commit.
            if (wt.detached || args.delete_branches)
                && let Err(err) = removal.archive(&repo_root)
            {
                errors.push(format!("{}: {}", wt.ticket_id, err));
                renderer.emit_warning(format!("Preserving worktree {}: {}", wt.ticket_id, err));
                continue;
            }

            if let Err(err) = leftovers.end() {
                errors.push(format!("{}: {}", wt.ticket_id, err));
                renderer.emit_warning(format!("Preserving worktree {}: {}", wt.ticket_id, err));
                continue;
            }
            for process in &leftovers.processes {
                renderer.emit_success(format!("Ended {process}, left running from the worktree of {}", wt.ticket_id));
            }
            ended.extend(leftovers.processes);

            match agent_job_service::remove_worktree_dir(&repo_root, std::path::Path::new(&wt.path), &wt_config) {
                Ok(()) => {
                    renderer.emit_success(format!("Removed worktree: {} ({})", wt.ticket_id, wt.path));

                    if args.delete_branches && !wt.detached {
                        match crate::services::agent_job_service::delete_landed_branch(&repo_root, &config.agent().agent_worktree.branch_prefix, &wt.branch) {
                            Ok(()) => {
                                renderer.emit_success(format!("Deleted branch: {}", wt.branch));
                                deleted_branches.push(wt.branch.clone());
                            }
                            Err(err) => {
                                errors.push(format!("{}: {}", wt.branch, err));
                                renderer.emit_warning(format!("Failed to delete branch {}: {}", wt.branch, err));
                            }
                        }
                    }
                    removed.push(wt.ticket_id.clone());
                }
                Err(err) => {
                    errors.push(format!("{}: {}", wt.ticket_id, err));
                    renderer.emit_error(format!("Failed to remove worktree {}: {}", wt.ticket_id, err));
                }
            }
        }

        // Branches without a worktree: T3 Code thread branches and ticket
        // branches whose worktrees are gone (DEV-476).
        if args.delete_branches {
            let prefix = &config.agent().agent_worktree.branch_prefix;
            for (ticket_branch, branch) in agent_job_service::idle_agent_branches(&repo_root, prefix, None) {
                let ticket_id = extract_ticket_from_branch(&ticket_branch, prefix);
                if !may_clean(&ticket_id) {
                    continue;
                }
                let done = agent_job_service::ticket_done_state(&resolver.path, &ticket_id) == Some(true);
                let Some(removal) = agent_job_service::branch_removal(&repo_root, &resolver.path, &branch, done.then_some(ticket_id.as_str())) else {
                    continue;
                };
                if args.dry_run {
                    renderer.emit_info(format!("Would delete branch: {branch}"));
                    deleted_branches.push(branch);
                    continue;
                }
                match removal.archive(&repo_root).and_then(|()| agent_job_service::delete_landed_branch(&repo_root, prefix, &branch)) {
                    Ok(()) => {
                        renderer.emit_success(format!("Deleted branch: {branch}"));
                        deleted_branches.push(branch);
                    }
                    Err(err) => {
                        renderer.emit_warning(format!("Failed to delete branch {branch}: {err}"));
                        errors.push(format!("{branch}: {err}"));
                    }
                }
            }
        }

        if matches!(renderer.format, OutputFormat::Json) {
            renderer.emit_json(&serde_json::json!({
                "removed": removed,
                "deleted_branches": deleted_branches,
                "ended_processes": ended,
                "errors": errors,
                "dry_run": args.dry_run,
                "delete_branches": args.delete_branches
            }));
        } else if !args.dry_run {
            renderer.emit_success(format!("Cleanup complete: {} worktree(s) removed", removed.len()));
        }

        if errors.is_empty() { Ok(()) } else { Err("Some worktrees were preserved because cleanup was unsafe or failed".into()) }
    }

    /// Run a command in each of the ticket's worktrees, such as
    /// `cargo clean --workspace` when the ticket starts to wait (DEV-653).
    /// Runs nothing while a job runs for the ticket: the job shares them.
    pub(super) fn worktree_run(args: WorktreeRunArgs, project: Option<&str>, resolver: &TasksDirectoryResolver, renderer: &OutputRenderer) -> LoTaRResult<()> {
        let config_manager = ConfigManager::new_manager_with_tasks_dir_readonly(&resolver.path)?;
        let config = config_manager.get_resolved_config();
        let ticket = resolve_number(args.ticket, project, resolver)?;
        let ticket = ticket.trim();
        let (program, program_args) = args.command.split_first().ok_or("Name the command after `--`")?;
        let worktrees: Vec<WorktreeInfo> = list_agent_worktrees(resolver, config)?.into_iter().filter(|wt| wt.ticket_id.eq_ignore_ascii_case(ticket)).collect();
        let skipped = if worktrees.is_empty() {
            Some(format!("{ticket} has no agent worktree"))
        } else if AgentJobService::has_active_job(ticket) || running_job_for_ticket(&resolver.path, ticket).is_some() {
            Some(format!("a job runs for {ticket}"))
        } else {
            // A thread runs on after its job ended (DEV-713).
            AgentJobService::t3_thread_holding(&resolver.path, ticket)
        };
        if let Some(reason) = skipped {
            if matches!(renderer.format, OutputFormat::Json) {
                renderer.emit_json(&serde_json::json!({ "ran_in": [], "skipped": reason }));
            } else {
                renderer.emit_info(format!("Ran nothing: {reason}"));
            }
            return Ok(());
        }
        let mut ran_in = Vec::new();
        let mut errors = Vec::new();
        let repo_root = crate::utils::git::find_repo_root(&resolver.path);
        crate::storage::safety::check_no_storage_lock("agent.worktree.waiting_run");
        for wt in &worktrees {
            // A cleanup for one build tool skips worktrees of repos without it (DEV-1047).
            if let Some(required) = args.if_exists.as_deref()
                && !std::path::Path::new(&wt.path).join(required).exists()
            {
                renderer.emit_info(format!("Skipped {}: it has no {required}", wt.path));
                continue;
            }
            let mut command = std::process::Command::new(program);
            command.args(program_args).current_dir(&wt.path).stdin(std::process::Stdio::null()).stdout(std::io::stderr());
            crate::utils::git::clear_repository_env(&mut command);
            let build_dir = repo_root.as_deref().and_then(|root| agent_job_service::build_root_dir(root, std::path::Path::new(&wt.path)));
            let status = crate::utils::spawn::status(&mut command);
            // `cargo clean` deletes a build root link, not the build (DEV-762).
            if let Some(dir) = build_dir
                && let Err(err) = agent_job_service::relink_build_root_dir(std::path::Path::new(&wt.path), &dir)
            {
                errors.push(format!("{}: emptying {} failed: {err}", wt.path, dir.display()));
            }
            match status {
                Ok(status) if status.success() => {
                    renderer.emit_success(format!("Ran `{}` in {}", args.command.join(" "), wt.path));
                    ran_in.push(wt.path.clone());
                }
                Ok(status) => errors.push(format!("{}: {status}", wt.path)),
                Err(err) => errors.push(format!("{}: {err}", wt.path)),
            }
        }
        if matches!(renderer.format, OutputFormat::Json) {
            renderer.emit_json(&serde_json::json!({ "ran_in": ran_in, "errors": errors }));
        }
        if errors.is_empty() { Ok(()) } else { Err(format!("`{}` failed in {}", args.command.join(" "), errors.join("; ")).into()) }
    }
}

/// List all agent worktrees, detached ones and those of T3 Code thread
/// branches included (DEV-476).
fn list_agent_worktrees(resolver: &TasksDirectoryResolver, config: &crate::config::types::ResolvedConfig) -> LoTaRResult<Vec<WorktreeInfo>> {
    let repo_root = match crate::utils::git::find_repo_root(&resolver.path) {
        Some(root) => root,
        None => return Ok(Vec::new()),
    };

    let branch_prefix = &config.agent().agent_worktree.branch_prefix;
    verified_common_dir(&repo_root).map_err(|e| e.to_string())?;
    let worktrees = crate::services::agent_job_service::agent_worktrees(&repo_root, branch_prefix)?;

    // Enrich with task status information
    let mut results = Vec::new();
    for worktree in worktrees {
        let ticket_id = extract_ticket_from_branch(&worktree.ticket_branch, branch_prefix);
        let done_state = crate::services::agent_job_service::ticket_done_state(&resolver.path, &ticket_id);
        let has_active_job = AgentJobService::has_active_job(&ticket_id) || running_job_for_ticket(&resolver.path, &ticket_id).is_some();

        results.push(WorktreeInfo {
            path: worktree.path.to_string_lossy().into_owned(),
            branch: worktree.branch.clone(),
            detached: worktree.detached,
            ticket_id,
            is_done: done_state == Some(true),
            task_known: done_state.is_some(),
            has_active_job,
            worktree,
        });
    }

    Ok(results)
}

/// Extract ticket ID from branch name
fn extract_ticket_from_branch(branch: &str, prefix: &str) -> String {
    branch.strip_prefix(prefix).unwrap_or(branch).trim_start_matches('/').to_string()
}

#[cfg(test)]
mod tests {
    use super::extract_ticket_from_branch;

    #[test]
    fn extracts_ticket_from_branch() {
        assert_eq!(extract_ticket_from_branch("agent/TEST-1", "agent/"), "TEST-1");
        assert_eq!(extract_ticket_from_branch("agent/PROJ-42", "agent/"), "PROJ-42");
        assert_eq!(extract_ticket_from_branch("custom-prefix/ABC-1", "custom-prefix/"), "ABC-1");
        // Edge case: no match falls back to full branch name
        assert_eq!(extract_ticket_from_branch("main", "agent/"), "main");
    }
}
