use crate::cli::args::release::{ReleaseAction, ReleaseArgs};
use crate::output::{LogLevel, OutputFormat};
use crate::workspace::MissingTasksDir;
use clap::{CommandFactory, Parser, Subcommand};
use std::sync::LazyLock;

// CLI argument modules consolidated under cli/args
pub mod args;
pub use args::{
    AddArgs, AgentAction, AgentArgs, AgentCheckArgs, AgentRunArgs, AgentWorkerArgs, AutomationAction, AutomationArgs, AutomationRunArgs,
    AutomationSimulateArgs, CompletionShell, CompletionsAction, CompletionsArgs, ConfigAction, ConfigInitArgs, ConfigNormalizeArgs, ConfigSetArgs,
    ConfigShowArgs, ConfigValidateArgs, GitAction, GitHooksAction, GitHooksInstallArgs, ScanArgs, ServeArgs, SortField, SprintAction, SprintArgs,
    SprintCreateArgs, SprintListArgs, SprintShowArgs, StatsArgs, SyncArgs, SyncCheckArgs, SyncCommandAction, SyncCommandArgs, TaskAction, TaskAddArgs,
    TaskArchiveArgs, TaskDeleteArgs, TaskEditArgs, TaskMoveArgs, TaskRenumberArgs, TaskRestoreArgs, TaskSearchArgs, TaskShowArgs, TaskStatusArgs,
    parse_key_value,
};
pub mod command_tip;
pub mod dash_text;
pub mod preprocess;
pub mod separator;
pub mod subcommand_help;

#[derive(Parser)]
#[command(name = "lotar")]
#[command(about = "Local Task Repository - Git-integrated task management")]
#[command(version, author)]
pub struct Cli {
    /// Global project context (overrides auto-detection)
    #[arg(long, short = 'p', global = true, help_heading = "Global options")]
    pub project: Option<String>,

    /// Inline configuration overrides (KEY=VALUE). Applies to this invocation only.
    #[arg(
        long = "config",
        value_name = "KEY=VALUE",
        global = true, help_heading = "Global options",
        value_parser = crate::cli::args::parse_key_value
    )]
    pub config_overrides: Vec<(String, String)>,

    /// Tasks directory path (overrides default)
    #[arg(long, global = true, help_heading = "Global options")]
    pub tasks_dir: Option<String>,

    /// Output format
    #[arg(long, short = 'f', global = true, help_heading = "Global options", value_parser = crate::output::parse_output_format, default_value = "text")]
    pub format: OutputFormat,

    /// Log level (controls diagnostic verbosity)
    #[arg(long, short = 'l', global = true, help_heading = "Global options", value_parser = args::common::choice::<LogLevel>(&LogLevel::NAMES), default_value = "warn")]
    pub log_level: LogLevel,

    /// Backward-compat verbose flag (maps to Info level)
    #[arg(long, short = 'v', global = true, help_heading = "Global options", hide = true)]
    pub verbose: bool,

    /// Allow this command to change archived tasks, which are read-only otherwise
    #[arg(long, global = true, help_heading = "Global options")]
    pub force_archived: bool,

    #[command(subcommand)]
    pub command: Commands,
}

/// The examples in `lotar add -h` (DEV-1750); a test runs each one.
const ADD_EXAMPLES: &str = r#"Examples:
  lotar add "Fix login crash" --type bug --priority high --tag web --related AUTH-12
  lotar add "Fix login crash" --format json -D - < description.md
  lotar add "CI red on main" --finding ci:main -D "The lint job fails""#;

/// The examples in `lotar comment -h`.
const COMMENT_EXAMPLES: &str = r#"Examples:
  lotar comment AUTH-12                       (no text: lists the comments)
  lotar comment AUTH-12 -F - < comment.md
  lotar comment AUTH-12 "Fixed" --commit "5b7385dc: the fix" --check "npm test=passed" --next "review""#;

#[derive(Subcommand)]
pub enum Commands {
    /// Quick add task with smart defaults
    #[command(after_help = ADD_EXAMPLES)]
    Add(AddArgs),

    /// Quick list tasks  
    #[command(aliases = ["ls"])]
    List(TaskSearchArgs),

    /// Show one or more tasks with all their details (same as `task show`)
    #[command(alias = "view")]
    Show(TaskShowArgs),

    /// Edit a task (same as `task edit`)
    #[command(alias = "update")]
    Edit(TaskEditArgs),

    /// Change task status (validates against project config)
    Status {
        /// Task ID (with or without project prefix)
        id: String,
        /// New status (must be valid for project). If omitted, shows current status.
        status: Option<String>,
        /// Set the assignee together with the status; an empty value clears it
        #[arg(long, short = 'a', value_name = "HANDLE")]
        assignee: Option<String>,
        /// Preview the change without saving
        #[arg(long, short = 'n')]
        dry_run: bool,
        /// Explain what values are chosen and why
        #[arg(long, short = 'e')]
        explain: bool,
    },

    /// Change task priority (validates against project config)
    Priority {
        /// Task ID (with or without project prefix)
        id: String,
        /// New priority (must be valid for project). If omitted, shows current priority.
        priority: Option<String>,
        /// Preview the change without saving
        #[arg(long, short = 'n')]
        dry_run: bool,
        /// Explain validation decisions
        #[arg(long, short = 'e')]
        explain: bool,
    },

    /// Change task assignee
    Assignee {
        /// Task ID (with or without project prefix)
        id: String,
        /// New assignee; an empty value clears it, like --clear. If omitted, shows current assignee.
        assignee: Option<String>,
        /// Remove the assignee
        #[arg(long, conflicts_with = "assignee")]
        clear: bool,
        /// Preview the change without saving
        #[arg(long, short = 'n')]
        dry_run: bool,
        /// Explain validation and normalization decisions
        #[arg(long, short = 'e')]
        explain: bool,
    },

    /// Change task due date
    DueDate {
        /// Task ID (with or without project prefix)
        id: String,
        /// New due date (YYYY-MM-DD or relative like 'tomorrow' or '-1d'). If omitted, shows current due date.
        due_date: Option<String>,
        /// Remove the due date
        #[arg(long, conflicts_with = "due_date")]
        clear: bool,
        /// Preview the change without saving
        #[arg(long, short = 'n')]
        dry_run: bool,
        /// Explain parsing and normalization
        #[arg(long, short = 'e')]
        explain: bool,
    },

    /// Change or view task effort estimate
    Effort {
        /// Task ID (with or without project prefix)
        id: String,
        /// New effort value (e.g., 2d, 5h, 1w, or points as a number). If omitted, shows current effort.
        effort: Option<String>,
        /// Clear effort value
        #[arg(long, conflicts_with = "effort")]
        clear: bool,
        /// Preview the change without saving
        #[arg(long, short = 'n')]
        dry_run: bool,
        /// Explain normalization and parsing
        #[arg(long, short = 'e')]
        explain: bool,
    },

    /// Add a comment to a task (shortcut)
    #[command(alias = "c", after_help = COMMENT_EXAMPLES)]
    Comment {
        /// Task ID (with or without project prefix)
        id: String,
        /// Comment text (optional if using -m or -F)
        text: Option<String>,
        /// Comment message (useful for shell-safe multi-word input)
        #[arg(short = 'm', long = "message", allow_hyphen_values = true)]
        message: Option<String>,
        /// Read comment text from file
        #[arg(short = 'F', long = "file")]
        file: Option<String>,
        /// Preview the comment without saving
        #[arg(long, short = 'n')]
        dry_run: bool,
        /// Explain how comments are persisted
        #[arg(long, short = 'e')]
        explain: bool,
        #[command(flatten)]
        ask: crate::cli::args::task::CommentAskArgs,
        #[command(flatten)]
        report: args::CommentReportArgs,
    },

    /// Full task management (existing functionality)
    #[command(alias = "tasks")]
    Task {
        #[command(subcommand)]
        action: Option<TaskAction>,
    },

    /// Configuration management (existing functionality)
    Config {
        #[command(subcommand)]
        action: Option<ConfigAction>,
    },

    /// Initialize project configuration (shortcut for `lotar config init`)
    Init(Box<ConfigInitArgs>),

    /// Scan source files for TODO comments (existing)
    Scan(ScanArgs),

    /// Pull tasks from a configured sync remote
    Pull(SyncArgs),

    /// Push tasks to a configured sync remote
    Push(SyncArgs),

    /// Sync utilities (validation, etc.)
    Sync(SyncCommandArgs),

    /// Agent job orchestration
    Agent(AgentArgs),

    /// Automation rules management (simulate, inspect)
    Automation(AutomationArgs),

    /// Start web server (existing)
    Serve(ServeArgs),

    /// Statistics and analytics (read-only)
    Stats(StatsArgs),

    /// Sprint storage management (create/list/show commands)
    Sprint(SprintArgs),

    /// Releases: versions you plan and ship, and the tickets in them
    Release(crate::cli::args::release::ReleaseArgs),

    /// Show task changes (default: vs HEAD working tree; optionally vs a ref)
    Changelog {
        /// Compare since this git ref (e.g., HEAD~1, a tag, or a commit); if omitted, compares working tree vs HEAD
        since: Option<String>,
        /// Span all projects under .tasks instead of the current/effective project
        #[arg(long)]
        global: bool,
    },

    /// Start MCP JSON-RPC server over stdio
    Mcp,

    /// Show the resolved current user identity used for reporter/assignee
    Whoami {
        /// Explain resolution chain and sources
        #[arg(long)]
        explain: bool,
    },

    /// Allow this repository's automation commands and agent profiles to run
    /// (like `direnv allow`); needed again whenever they change
    Trust {
        /// Show whether this repository is trusted and what it would run
        #[arg(long)]
        status: bool,
        /// Stop trusting this repository
        #[arg(long, conflicts_with = "status")]
        revoke: bool,
    },

    /// Each provider's newest usage-limit reading from agent jobs: used
    /// share per window and its reset time; `--history` lists every change
    Usage {
        /// Poll installed CLIs that expose live quota (such as Antigravity's `agy usage --json`) and update `usage.json` before printing
        #[arg(long)]
        refresh: bool,
        /// Every stored change of a reading, oldest first, instead of each window's newest
        #[arg(long)]
        history: bool,
        /// With --history: only this provider's readings (`claude`, `codex`, `antigravity`, …)
        #[arg(long, requires = "history")]
        provider: Option<String>,
        /// With --history: only readings from this time on (RFC 3339, or a UTC day such as 2026-12-18)
        #[arg(long, requires = "history")]
        since: Option<String>,
    },

    /// Read-only repository check for hooks and CI: configuration,
    /// relationships and TODO comments; `--staged` checks the Git index
    Verify(crate::cli::handlers::verify::VerifyArgs),

    /// Git integration helpers (hooks, status checks)
    Git {
        #[command(subcommand)]
        action: Option<GitAction>,
    },

    /// Shell completions support
    Completions(CompletionsArgs),
}

impl Commands {
    /// Whether the process stays and answers others (web UI, REST, MCP, the
    /// job queue) instead of making one change and ending.
    pub fn serves_others(&self) -> bool {
        matches!(self, Self::Serve(_) | Self::Mcp | Self::Agent(AgentArgs { action: AgentAction::Worker(_) }))
    }

    /// What a missing `--tasks-dir` or `LOTAR_TASKS_DIR` means for the
    /// command: only one that can start a workspace creates the folder, and
    /// one that reads or changes what is there refuses it (DEV-2204).
    pub fn missing_tasks_dir(&self) -> MissingTasksDir {
        let starts = |preview: bool| if preview { MissingTasksDir::Keep } else { MissingTasksDir::Create };
        match self {
            Self::Add(args) => starts(args.dry_run),
            Self::Init(args) => starts(args.dry_run),
            Self::Config { action: Some(ConfigAction::Init(args)) } => starts(args.dry_run),
            Self::Config { action: Some(ConfigAction::Set(args)) } => starts(args.dry_run),
            Self::Scan(args) => starts(args.dry_run),
            Self::Task { action: Some(TaskAction::Add(_)) }
            | Self::Sprint(SprintArgs { action: Some(SprintAction::Create(_)) })
            | Self::Release(ReleaseArgs { action: Some(ReleaseAction::Create(_)) }) => MissingTasksDir::Create,
            // Their users add the first ticket.
            Self::Serve(_) | Self::Mcp => MissingTasksDir::Create,
            // Don't use the folder.
            Self::Usage { .. }
            | Self::Git { .. }
            | Self::Completions(_)
            | Self::Config { action: Some(ConfigAction::Templates) }
            | Self::Agent(AgentArgs { action: AgentAction::CheckLock(_) }) => MissingTasksDir::Keep,
            _ => MissingTasksDir::Refuse,
        }
    }
}

pub mod handlers;
pub mod project;
pub mod validation;

static CLI_TEMPLATE: LazyLock<clap::Command> = LazyLock::new(Cli::command);

/// Return a fresh clone of the base clap command used across runtime features.
#[inline]
pub fn base_command() -> clap::Command {
    CLI_TEMPLATE.clone()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The processes that serve others keep the short wait for a busy lock (DEV-1614).
    #[test]
    fn only_serve_mcp_and_the_queue_worker_serve_others() {
        let serves = |args: &[&str]| Cli::try_parse_from([&["lotar"], args].concat()).unwrap_or_else(|err| panic!("{err}")).command.serves_others();
        assert!(serves(&["serve"]) && serves(&["mcp"]) && serves(&["agent", "worker"]));
        assert!(!serves(&["add", "a title"]) && !serves(&["comment", "DEV-1", "text"]) && !serves(&["agent", "queue"]));
    }
}
