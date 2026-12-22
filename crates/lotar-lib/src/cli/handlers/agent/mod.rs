use crate::api_types::{AgentJobCreateRequest, AgentQueueMove};
use crate::cli::args::{
    AgentAction, AgentCheckArgs, AgentCheckLockArgs, AgentListJobsArgs, AgentListRunningArgs, AgentPlanArgs, AgentQueueAction, AgentQueueArgs, AgentRunArgs,
    AgentUsageArgs, AgentWorkerArgs, WorktreeAction, WorktreeCleanupArgs, WorktreeRunArgs,
};
use crate::config::manager::ConfigManager;
use crate::output::{OutputFormat, OutputRenderer};
use crate::services::agent_job_service::{self, AgentJobService};
use crate::services::agent_log_service::AgentLogService;
use crate::services::agent_queue_service::{AgentQueueService, WorkerState};
use crate::services::automation_service::AutomationService;
use crate::services::running_jobs::{RunningAgentJob, list_running_jobs_everywhere, list_still_running_jobs, running_job_for_ticket};
use crate::services::task_service::TaskService;
use crate::utils::git::verified_common_dir;
use crate::workspace::TasksDirectoryResolver;
use serde::Serialize;
use std::fmt::Write as _;
use std::thread;
use std::time::{Duration, Instant};

mod queue;
mod run;
mod worktree;

pub(crate) use run::cancel_through_instance;

pub struct AgentHandler;

impl AgentHandler {
    pub fn execute(action: AgentAction, project: Option<&str>, resolver: &TasksDirectoryResolver, renderer: &OutputRenderer) -> Result<(), String> {
        match action {
            AgentAction::Run(args) => Self::run(args, resolver, renderer),
            AgentAction::Status { id } => Self::status(&id, resolver, renderer),
            AgentAction::Logs { id, inputs: true } => Self::run_inputs(&id, resolver, renderer),
            AgentAction::Logs { id, inputs: false } => Self::logs(&id, resolver, renderer),
            AgentAction::Cancel { id } => Self::cancel(&id, resolver, renderer),
            AgentAction::Check(args) => Self::check(&args, project, resolver, renderer),
            AgentAction::ListRunning(args) => Self::list_running(&args, resolver, renderer),
            AgentAction::ListJobs(args) => Self::list_jobs(&args, project, resolver, renderer),
            AgentAction::Usage(args) => Self::usage(&args, project, resolver, renderer),
            AgentAction::Plan(args) => Self::plan(&args, resolver, renderer),
            AgentAction::Queue(args) => Self::queue(args, resolver, renderer),
            AgentAction::Worktree(args) => match args.action {
                WorktreeAction::List => Self::worktree_list(resolver, renderer),
                WorktreeAction::Cleanup(cleanup_args) => Self::worktree_cleanup(&cleanup_args, resolver, renderer),
                WorktreeAction::Run(run_args) => Self::worktree_run(&run_args, resolver, renderer),
            },
            AgentAction::CheckLock(args) => Self::check_lock(&args),
            AgentAction::Worker(args) => Self::worker(args, resolver),
        }
    }

    /// `lotar agent check-lock -- <command>`: a merge agent's check holds
    /// the machine's check lock only while it runs (DEV-1077); lotar exits
    /// with the command's exit code. `--cores` takes that share of it
    /// (DEV-1078), else the current folder's `agent.merge.check_cores`
    /// (DEV-1223).
    fn check_lock(args: &AgentCheckLockArgs) -> Result<(), String> {
        match AgentJobService::run_in_check_lock(&args.command, args.cores)? {
            0 => Ok(()),
            code => std::process::exit(code),
        }
    }

    fn check(args: &AgentCheckArgs, project: Option<&str>, resolver: &TasksDirectoryResolver, renderer: &OutputRenderer) -> Result<(), String> {
        let config = crate::config::resolution::config_for_project(&resolver.path, project).map_err(|e| e.to_string())?;

        let statuses = if args.statuses.is_empty() {
            let derived = derive_default_statuses(resolver.path.as_path(), project, &config).map_err(|e| e.to_string())?;
            if derived.is_empty() {
                return Err("No automation status configured; pass --status to check.".to_string());
            }
            derived
        } else {
            let mut parsed = Vec::new();
            for raw in &args.statuses {
                let status = crate::types::TaskStatus::parse_with_config(raw, &config).map_err(|e| e.to_string())?;
                parsed.push(status);
            }
            parsed
        };

        let filter = crate::api_types::TaskListFilter { status: statuses.clone(), project: project.map(|p| p.to_string()), ..Default::default() };
        let storage = crate::storage::manager::Storage::new(&resolver.path.clone());
        let mut matches: Vec<crate::api_types::TaskDTO> = TaskService::list(&storage, &filter).into_iter().map(|(_, task)| task).collect();

        if let Some(target) = args.assignee.as_deref() {
            let trimmed = target.trim();
            if !trimmed.is_empty() {
                matches.retain(|task| task.assignee.as_deref().is_some_and(|val| val.eq_ignore_ascii_case(trimmed)));
            }
        }

        if matches.is_empty() {
            if matches!(renderer.format, OutputFormat::Json) {
                renderer.emit_json(&serde_json::json!({
                    "matches": [],
                    "count": 0,
                    "statuses": statuses,
                }));
            } else {
                renderer.emit_success("No matching tasks found.");
            }
            return Ok(());
        }

        if matches!(renderer.format, OutputFormat::Json) {
            renderer.emit_json(&serde_json::json!({
                "matches": matches,
                "count": matches.len(),
                "statuses": statuses,
            }));
        } else {
            renderer.emit_warning(format!("Found {} task(s) matching the check criteria.", matches.len()));
            renderer.emit_raw_stdout(format_args!("id\tstatus\tassignee\ttitle"));
            for task in &matches {
                let mut line = String::new();
                let _ = write!(&mut line, "{}\t{}\t{}\t{}", task.id, task.status, task.assignee.as_deref().unwrap_or("-"), task.title);
                renderer.emit_raw_stdout(format_args!("{}", line));
            }
        }

        Err("Agent check failed: matching tasks found.".to_string())
    }
}

fn derive_default_statuses(
    tasks_dir: &std::path::Path,
    project: Option<&str>,
    config: &crate::config::types::ResolvedConfig,
) -> Result<Vec<crate::types::TaskStatus>, String> {
    let file = AutomationService::effective_rules(tasks_dir, project).map_err(|e| e.to_string())?;
    let mut statuses = Vec::new();
    for rule in file.automation.rules() {
        let action = rule.on.job_started.as_ref().or(rule.on.start.as_ref());
        if let Some(action) = action
            && let Some(set) = action.set.as_ref()
            && let Some(value) = set.status.as_ref()
            && let Ok(status) = crate::types::TaskStatus::parse_with_config(value, config)
            && !statuses.iter().any(|entry: &crate::types::TaskStatus| entry.eq_ignore_case(status.as_str()))
        {
            statuses.push(status);
        }
    }
    Ok(statuses)
}
