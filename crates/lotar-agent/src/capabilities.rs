//! What this build of lotar can do with agent jobs, for
//! `GET /api/capabilities` (DEV-1214).

use crate::api_types::{AgentCapabilities, ServerCapabilities};
use crate::config::types::AgentRunnerKind;
use crate::services::agent_job_service::runner_is_built;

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
    AgentCapabilities {
        enabled: true,
        runners: AgentRunnerKind::ALL.iter().copied().filter(|kind| runner_is_built(*kind)).map(|kind| kind.as_str().to_string()).collect(),
        efforts: harnessmux::Effort::ALL.iter().map(|effort| effort.as_str().to_string()).collect(),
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
