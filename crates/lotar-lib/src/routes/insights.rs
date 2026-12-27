use super::*;
use crate::config::AgentConfigExt;
use crate::services::insights::{InsightsPeriod, ProjectRoles, compute, projects_of};
use std::collections::{HashMap, HashSet};

pub(super) fn register(api_server: &mut ApiServer) {
    // GET /api/insights: the Insights page's numbers (DEV-1364). Takes the /api/tasks/list filters plus `period`
    // or `from`/`to`, and `tz`.
    api_server.register_handler("GET", "/api/insights", |req: &HttpRequest| {
        let resolver = try_response!(resolve_tasks_dir());
        let mut params = req.query.clone();
        // A supplied empty value is kept, so it fails validation instead of meaning "not given".
        let text = |value: Option<String>| value.map(|value| value.trim().to_string());
        let (period, from, to, tz) = (text(params.remove("period")), text(params.remove("from")), text(params.remove("to")), text(params.remove("tz")));
        let period = match InsightsPeriod::parse(period.as_deref(), from.as_deref(), to.as_deref()) {
            Ok(period) => period,
            Err(msg) => return bad_request(msg),
        };
        let tz = match tz {
            Some(name) => match jiff::tz::TimeZone::get(&name) {
                Ok(tz) => tz,
                Err(_) => return bad_request(format!("tz '{name}' is not a known time zone")),
            },
            None => jiff::tz::TimeZone::system(),
        };
        // Sorting costs time and changes nothing here.
        params.remove("sort_by");
        params.remove("order");
        let tasks: Vec<_> = try_response!(super::tasks::query_tasks(&params, &resolver)).into_iter().map(|(_, task)| task).collect();
        // Each matched project's first configured status and its waiting, blocked and won't-do statuses, and its bug types
        // and value lists, from the folder that owns it in a hub.
        let hub = super::hub::unscoped();
        // Agent runners and every matched project's agent profiles tell agents from people (DEV-1466).
        let mut agents: HashSet<String> = crate::config::types::AgentRunnerKind::NAMES.iter().map(|runner| runner.to_string()).collect();
        let mut configured: HashMap<String, ProjectRoles> = HashMap::new();
        for prefix in projects_of(&tasks) {
            let root = hub.as_ref().and_then(|hub| hub.project_owner(&prefix)).unwrap_or(&resolver.path);
            let Ok(config) = crate::config::resolution::config_for_project(root, Some(&prefix)) else { continue };
            agents.extend(config.agent().agent_profiles.keys().map(|name| name.to_lowercase()));
            let waiting = config.issue_waiting_states.iter().chain(&config.issue_blocked_states).flat_map(|list| &list.values);
            configured.insert(
                prefix,
                ProjectRoles {
                    initial: config.issue_states.values.first().map(|first| first.as_str().to_string()),
                    waiting: waiting.map(|status| status.as_str().to_string()).collect(),
                    wont_do: config.issue_wont_do_states.iter().flat_map(|list| &list.values).map(|status| status.as_str().to_string()).collect(),
                    bug_types: config.bug_types(),
                    members: config.members,
                    statuses: config.issue_states.values.iter().map(ToString::to_string).collect(),
                    priorities: config.issue_priorities.values.iter().map(ToString::to_string).collect(),
                    types: config.issue_types.values.iter().map(ToString::to_string).collect(),
                    tags: config.tags.values,
                },
            );
        }
        let now = jiff::Timestamp::now().as_millisecond();
        let answer = compute(&tasks, &period, &tz, now, &configured, &agents);
        ok_json(200, json!({"data": answer}))
    });
}
