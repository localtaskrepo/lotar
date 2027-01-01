//! What an agent job under `agent.job_limits` may do beyond changing
//! tickets, on each surface: the CLI, the MCP tools and the REST API
//! (DEV-2516). What it may change in a ticket is decided where tickets are
//! saved ([`crate::utils::job_identity`]). A command, tool or route this
//! module doesn't know counts as one that changes the workspace.

use crate::cli::args::agent::{AgentQueueAction, WorktreeAction};
use crate::cli::args::release::{ReleaseAction, ReleaseArgs};
use crate::cli::args::task::TaskRelationshipsAction;
use crate::cli::{AgentAction, AutomationAction, Commands, ConfigAction, ScanArgs, SprintAction, SprintArgs, SyncArgs, SyncCommandAction, TaskAction};
use crate::utils::job_identity::{JobPermission, check_action};

/// What an action needs of a job under limits.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Needs {
    /// Nothing: it changes nothing here.
    Nothing,
    /// A job that still runs: the ticket's own check decides the rest.
    RunningJob,
    Permission(JobPermission),
}

const TICKETS: Needs = Needs::Permission(JobPermission::Tickets);
const AGENTS: Needs = Needs::Permission(JobPermission::Agents);
const WORKSPACE: Needs = Needs::Permission(JobPermission::Workspace);

fn check(needs: Needs, what: &str) -> Result<(), String> {
    match needs {
        Needs::Nothing => Ok(()),
        Needs::RunningJob => check_action(None, what),
        Needs::Permission(permission) => check_action(Some(permission), what),
    }
}

fn unless(preview: bool, needs: Needs) -> Needs {
    if preview { Needs::Nothing } else { needs }
}

/// Whether the caller may run this command.
pub fn check_command(command: &Commands) -> Result<(), String> {
    let (needs, what) = command_needs(command);
    check(needs, what)
}

fn command_needs(command: &Commands) -> (Needs, &'static str) {
    use Needs::{Nothing, RunningJob};
    match command {
        Commands::Add(_)
        | Commands::Edit(_)
        | Commands::Status { .. }
        | Commands::Priority { .. }
        | Commands::Assignee { .. }
        | Commands::DueDate { .. }
        | Commands::Effort { .. }
        | Commands::Comment { .. } => (RunningJob, "change tickets"),
        Commands::Task { action } => action.as_ref().map_or((Nothing, ""), task_needs),
        Commands::Sprint(SprintArgs { action }) => action.as_ref().map_or((Nothing, ""), sprint_needs),
        Commands::Release(ReleaseArgs { action }) => action.as_ref().map_or((Nothing, ""), release_needs),
        Commands::Agent(args) => agent_needs(&args.action),
        Commands::Automation(args) => match &args.action {
            AutomationAction::Simulate(_) => (Nothing, ""),
            AutomationAction::Run(args) => (unless(args.dry_run, WORKSPACE), "run automation rules"),
        },
        Commands::Config { action } => match action {
            None | Some(ConfigAction::Show(_) | ConfigAction::Templates | ConfigAction::Validate(_)) => (Nothing, ""),
            Some(ConfigAction::Normalize(args)) => (unless(!args.write, WORKSPACE), "change the config"),
            Some(ConfigAction::Set(args)) => (unless(args.dry_run, WORKSPACE), "change the config"),
            Some(ConfigAction::Init(args)) => (unless(args.dry_run, WORKSPACE), "set up a project"),
        },
        Commands::Init(args) => (unless(args.dry_run, WORKSPACE), "set up a project"),
        Commands::Scan(ScanArgs { dry_run, .. }) => (unless(*dry_run, WORKSPACE), "turn code comments into tickets"),
        Commands::Pull(SyncArgs { dry_run, .. }) | Commands::Push(SyncArgs { dry_run, .. }) => (unless(*dry_run, WORKSPACE), "sync tickets with a remote"),
        Commands::Sync(args) => match args.action {
            SyncCommandAction::Check(_) => (Nothing, ""),
        },
        Commands::Trust { status, .. } => (unless(*status, WORKSPACE), "decide which automation this machine trusts"),
        // `git hooks install` changes the checkout, not tickets; a server
        // checks each request it takes.
        Commands::Git { .. }
        | Commands::Serve(_)
        | Commands::Mcp
        | Commands::Show(_)
        | Commands::List(_)
        | Commands::Stats(_)
        | Commands::Changelog { .. }
        | Commands::Whoami { .. }
        | Commands::Usage { .. }
        | Commands::Verify(_)
        | Commands::Completions(_) => (Nothing, ""),
    }
}

fn task_needs(action: &TaskAction) -> (Needs, &'static str) {
    match action {
        TaskAction::Show(_)
        | TaskAction::List(_)
        | TaskAction::History { .. }
        | TaskAction::Timeline { .. }
        | TaskAction::HistoryByField { .. }
        | TaskAction::Diff { .. }
        | TaskAction::At { .. } => (Needs::Nothing, ""),
        TaskAction::Relationships(args) => match &args.action {
            None | Some(TaskRelationshipsAction::Check | TaskRelationshipsAction::Graph { .. }) => (Needs::Nothing, ""),
            Some(TaskRelationshipsAction::Repair { dry_run, .. }) => (unless(*dry_run, WORKSPACE), "repair the links of all tickets"),
            Some(TaskRelationshipsAction::Add { .. } | TaskRelationshipsAction::Remove { .. } | TaskRelationshipsAction::Move { .. }) => {
                (Needs::RunningJob, "link tickets")
            }
        },
        TaskAction::Delete(_) | TaskAction::Restore(_) | TaskAction::Archive(_) | TaskAction::Unarchive(_) | TaskAction::Move(_) | TaskAction::Renumber(_) => {
            (TICKETS, "delete, restore, archive or move tickets")
        }
        TaskAction::Add(_)
        | TaskAction::Edit(_)
        | TaskAction::Status(_)
        | TaskAction::Effort(_)
        | TaskAction::Priority { .. }
        | TaskAction::Assignee { .. }
        | TaskAction::DueDate { .. }
        | TaskAction::Comment { .. }
        | TaskAction::Reference(_) => (Needs::RunningJob, "change tickets"),
    }
}

fn sprint_needs(action: &SprintAction) -> (Needs, &'static str) {
    match action {
        SprintAction::Review(_)
        | SprintAction::Stats(_)
        | SprintAction::Summary(_)
        | SprintAction::Burndown(_)
        | SprintAction::Calendar(_)
        | SprintAction::Velocity(_)
        | SprintAction::Backlog(_)
        | SprintAction::List(_)
        | SprintAction::Show(_) => (Needs::Nothing, ""),
        // Decided per ticket, where its sprints change (`job_identity::check_sprints`).
        SprintAction::Add(_) | SprintAction::Move(_) | SprintAction::Remove(_) => (Needs::RunningJob, "plan tickets"),
        SprintAction::Normalize(args) => (unless(!args.write, WORKSPACE), "change sprints"),
        _ => (WORKSPACE, "change sprints"),
    }
}

fn release_needs(action: &ReleaseAction) -> (Needs, &'static str) {
    match action {
        ReleaseAction::List | ReleaseAction::Show(_) | ReleaseAction::Backlog(_) => (Needs::Nothing, ""),
        ReleaseAction::Add(_) | ReleaseAction::Move(_) | ReleaseAction::Remove(_) => (Needs::RunningJob, "plan tickets"),
        _ => (WORKSPACE, "change releases"),
    }
}

fn agent_needs(action: &AgentAction) -> (Needs, &'static str) {
    match action {
        AgentAction::Status { .. }
        | AgentAction::Logs { .. }
        | AgentAction::Check(_)
        | AgentAction::ListRunning(_)
        | AgentAction::ListJobs(_)
        | AgentAction::Usage(_)
        | AgentAction::Plan(_)
        // Runs one command under the machine's check lock.
        | AgentAction::CheckLock(_)
        // lotar starts it by itself, also for a job's own write.
        | AgentAction::Worker(_) => (Needs::Nothing, ""),
        AgentAction::Queue(args) if matches!(args.action, None | Some(AgentQueueAction::Holds | AgentQueueAction::Resume)) => (Needs::Nothing, ""),
        AgentAction::Worktree(args) if matches!(args.action, WorktreeAction::List) => (Needs::Nothing, ""),
        _ => (AGENTS, "start, stop or steer agent jobs"),
    }
}

/// Whether the caller may use this MCP tool.
pub fn check_tool(tool: &str) -> Result<(), String> {
    check(tool_needs(tool), &format!("use the tool {tool}"))
}

fn tool_needs(tool: &str) -> Needs {
    match tool {
        "whoami" | "relationship_graph" | "relationship_check" | "task_get" | "task_timeline" | "task_list" | "sprint_list" | "sprint_get"
        | "sprint_summary" | "sprint_burndown" | "sprint_velocity" | "sprint_backlog" | "release_list" | "release_get" | "release_backlog" | "project_list"
        | "project_stats" | "config_show" | "schema_discover" | "agent_status" | "agent_list_jobs" => Needs::Nothing,
        "task_create"
        | "task_update"
        | "task_comment_add"
        | "task_comment_update"
        | "task_comment_delete"
        | "task_comment_restore"
        | "task_bulk_update"
        | "task_bulk_comment_add"
        | "task_bulk_reference_add"
        | "task_bulk_reference_remove"
        | "task_reference_add"
        | "task_reference_remove"
        | "relationship_mutate"
        | "sprint_add"
        | "sprint_remove"
        | "release_add"
        | "release_move"
        | "release_remove" => Needs::RunningJob,
        "task_delete" | "task_restore" | "task_archive" | "task_unarchive" | "task_move" => TICKETS,
        "agent_run" | "agent_cancel" | "agent_send_message" => AGENTS,
        _ => WORKSPACE,
    }
}

/// Whether the caller may send this REST request.
pub fn check_request(method: &str, path: &str) -> Result<(), String> {
    check(request_needs(method, path), &format!("send {} {path}", method.to_uppercase()))
}

fn request_needs(method: &str, path: &str) -> Needs {
    if method.eq_ignore_ascii_case("GET") {
        return Needs::Nothing;
    }
    let path = path.trim_end_matches('/').to_lowercase();
    match path.strip_prefix("/api/").unwrap_or_default() {
        "attachments/info" | "files/resolve" | "sync/validate" | "automation/simulate" => Needs::Nothing,
        "tasks/delete" | "tasks/restore" | "tasks/archive" | "tasks/unarchive" | "tasks/move" => TICKETS,
        "tasks/add"
        | "tasks/update"
        | "tasks/status"
        | "tasks/comment"
        | "relationships/mutate"
        | "relationships/add"
        | "sprints/add"
        | "sprints/remove"
        | "releases/add"
        | "releases/move"
        | "releases/remove" => Needs::RunningJob,
        route if ["tasks/comment/", "tasks/references/", "tasks/attachments/"].iter().any(|group| route.starts_with(group)) => Needs::RunningJob,
        route if route == "jobs" || route.starts_with("jobs/") || route.starts_with("agent-queue/") => AGENTS,
        _ => WORKSPACE,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cli::Cli;
    use clap::Parser;

    #[test]
    fn a_command_needs_what_it_changes() {
        let needs = |line: &str| command_needs(&Cli::try_parse_from(line.split(' ')).unwrap_or_else(|err| panic!("{line}: {err}")).command).0;
        for read in ["lotar list", "lotar show T-1", "lotar config show", "lotar config set a b --dry-run", "lotar agent queue", "lotar sprint", "lotar mcp"] {
            assert_eq!(needs(read), Needs::Nothing, "{read}");
        }
        for write in ["lotar add title", "lotar comment T-1 text", "lotar status T-1 Done", "lotar task relationships add T-1 --kind related T-2"] {
            assert_eq!(needs(write), Needs::RunningJob, "{write}");
        }
        for tickets in ["lotar task delete T-1", "lotar task archive T-1"] {
            assert_eq!(needs(tickets), TICKETS, "{tickets}");
        }
        for agents in ["lotar agent run T-1 go", "lotar agent cancel j", "lotar agent queue flush"] {
            assert_eq!(needs(agents), AGENTS, "{agents}");
        }
        for workspace in ["lotar config set a b", "lotar trust", "lotar sprint create", "lotar automation run rule"] {
            assert_eq!(needs(workspace), WORKSPACE, "{workspace}");
        }
    }

    #[test]
    fn a_tool_or_route_nobody_listed_changes_the_workspace() {
        assert_eq!(tool_needs("a_tool_of_tomorrow"), WORKSPACE);
        assert_eq!(request_needs("POST", "/api/tomorrow"), WORKSPACE);
        assert_eq!(request_needs("POST", "/api/tasks/tomorrow"), WORKSPACE);
        assert_eq!(request_needs("POST", "/api/tasks/references/link/add"), Needs::RunningJob);
        assert_eq!(request_needs("POST", "/api/jobs/cancel"), AGENTS);
        assert_eq!(request_needs("get", "/api/jobs"), Needs::Nothing);
    }
}
