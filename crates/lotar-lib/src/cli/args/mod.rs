pub mod agent;
pub mod automation;
pub mod common;
pub mod completions;
pub mod config;
pub mod git;
pub mod release;
pub mod scan;
pub mod serve;
pub mod sprint;
pub mod stats;
pub mod sync;
pub mod task;

// Re-exports for ergonomic imports from crate::cli::args
pub use agent::{
    AgentAction, AgentArgs, AgentCheckArgs, AgentCheckLockArgs, AgentListJobsArgs, AgentListRunningArgs, AgentPlanArgs, AgentQueueAction, AgentQueueArgs,
    AgentQueueMoveArgs, AgentRunArgs, AgentUsageArgs, AgentWorkerArgs, WorktreeAction, WorktreeArgs, WorktreeCleanupArgs, WorktreeRunArgs,
};
pub use automation::{AutomationAction, AutomationArgs, AutomationRunArgs, AutomationSimulateArgs};
pub use common::parse_key_value;
pub use completions::{CompletionShell, CompletionsAction, CompletionsArgs};
pub use config::{ConfigAction, ConfigInitArgs, ConfigNormalizeArgs, ConfigSetArgs, ConfigShowArgs, ConfigValidateArgs};
pub use git::{GitAction, GitHooksAction, GitHooksInstallArgs};
pub use scan::ScanArgs;
pub use serve::ServeArgs;
pub use sprint::{SprintAction, SprintArgs, SprintCloseArgs, SprintCreateArgs, SprintListArgs, SprintShowArgs, SprintStartArgs, SprintUpdateArgs};
pub use stats::{StatsAction, StatsArgs};
pub use sync::{SyncArgs, SyncCheckArgs, SyncCommandAction, SyncCommandArgs};
pub use task::{
    AddArgs, AddRelationshipArgs, CommentNumbers, CommentReportArgs, RelationshipKind, SortField, TaskAction, TaskAddArgs, TaskArchiveArgs, TaskDeleteArgs,
    TaskEditArgs, TaskMoveArgs, TaskReferenceAction, TaskReferenceAddArgs, TaskReferenceArgs, TaskReferenceKind, TaskReferenceKindAdd, TaskReferenceKindRemove,
    TaskReferenceListArgs, TaskReferenceRemoveArgs, TaskRelationshipsArgs, TaskRenumberArgs, TaskRestoreArgs, TaskSearchArgs, TaskShowArgs, TaskStatusArgs,
};
