//! What this build of lotar can do with agent jobs, for
//! `GET /api/capabilities` (DEV-1214).

use crate::api_types::{AgentCapabilities, AgentHoldLabel, AgentKindInfo, ServerCapabilities};
use crate::config::types::AgentRunnerKind;
use crate::services::agent_job_service::runner_is_built;
use crate::services::profile_kind::ProfileKind;

/// Each reason the queue holds work back: its kind, its name and the short name.
const HOLDS: [(&str, &str, &str); 8] = [
    ("memory", "Memory gate", "Memory"),
    ("memory-error", "Memory reading failed", "Memory reading"),
    ("disk", "Disk gate", "Disk"),
    ("load", "Load supervisor", "Load"),
    ("provider", "Provider hold", "Provider"),
    ("pause", "Queue paused", "Paused"),
    ("load-paused", "Job paused", "Job paused"),
    ("check-lock", "Check lock", "Check lock"),
];

/// This server's capabilities. Call it after the runners registered
/// (lotar-lib's `install_hooks`).
pub fn server() -> ServerCapabilities {
    ServerCapabilities { agents: agents() }
}

fn agents() -> AgentCapabilities {
    let t3 = runner_is_built(AgentRunnerKind::T3);
    let mut features = Vec::new();
    if cfg!(feature = "machine") {
        features.extend(["holds", "hosts"]);
    }
    if t3 {
        features.push("t3");
    }
    features.push("transcript");
    features.sort_unstable();
    let runners: Vec<AgentRunnerKind> = AgentRunnerKind::ALL.into_iter().filter(|kind| runner_is_built(*kind)).collect();
    AgentCapabilities {
        enabled: true,
        runner_labels: runners.iter().map(|kind| (kind.as_str().to_string(), kind.label().to_string())).collect(),
        runners: runners.iter().map(|kind| kind.as_str().to_string()).collect(),
        efforts: harnessmux::Effort::ALL.iter().map(|effort| effort.as_str().to_string()).collect(),
        kinds: ProfileKind::ALL
            .into_iter()
            .map(|kind| AgentKindInfo { name: kind.as_str().to_string(), starts_first: kind.start_rank() < ProfileKind::Fix.start_rank() })
            .collect(),
        holds: HOLDS
            .into_iter()
            .map(|(kind, label, short)| AgentHoldLabel { kind: kind.to_string(), label: label.to_string(), short_label: short.to_string() })
            .collect(),
        features: features.into_iter().map(str::to_string).collect(),
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn capabilities_list_every_runner_but_an_unregistered_t3() {
        let agents = super::server().agents;
        assert!(agents.enabled);
        assert!(agents.runners.iter().any(|runner| runner == "claude"));
        // The T3 Code runner registers from its own crate, which these tests don't load.
        assert!(!agents.runners.iter().any(|runner| runner == "t3"), "{:?}", agents.runners);
        assert!(!agents.features.iter().any(|feature| feature == "t3"));
        assert_eq!(agents.efforts, ["low", "medium", "high", "xhigh", "max"]);
        assert!(agents.features.iter().any(|feature| feature == "transcript"));
    }
}
