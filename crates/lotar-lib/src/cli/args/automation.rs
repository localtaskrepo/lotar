use clap::{Args, Subcommand};

#[derive(Args)]
pub struct AutomationArgs {
    #[command(subcommand)]
    pub action: AutomationAction,
}

#[derive(Subcommand)]
pub enum AutomationAction {
    /// Simulate automation rules for a ticket and event (dry-run, no side effects)
    #[command(alias = "dry-run")]
    Simulate(AutomationSimulateArgs),
    /// Run rules' manual actions (on.manual) on the tasks they match now, e.g. from cron, and unblocked rules of tickets whose prerequisites are all done
    Run(AutomationRunArgs),
}

#[derive(Args)]
pub struct AutomationRunArgs {
    /// Names of the rules to run (default: every rule with a manual action)
    pub rules: Vec<String>,
    /// Only consider tasks matching this query (the `lotar list` search syntax)
    #[arg(long, value_name = "QUERY", allow_hyphen_values = true)]
    pub select: Option<String>,
    /// Show what would change without changing anything
    #[arg(long, short = 'n')]
    pub dry_run: bool,
}

#[derive(Args)]
pub struct AutomationSimulateArgs {
    /// Ticket ID to simulate against (e.g. PROJ-1)
    #[arg(long)]
    pub ticket: String,
    /// Event to simulate: created, updated, assigned, commented, sprint_changed, release_changed, archived, unarchived, deleted, restored, moved, sprint_started, sprint_closed, released, job_started, job_completed, job_failed, job_cancelled, job_paused, manual, unblocked, plan_drift, queue_stall, queue_moving, agent_anomaly
    #[arg(long, default_value = "updated")]
    pub event: String,
}
