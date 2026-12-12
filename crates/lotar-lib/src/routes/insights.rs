use super::*;
use crate::services::insights::{InsightsPeriod, compute, projects_of};
use std::collections::HashMap;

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
        // Each matched project's first configured status, from the folder that owns it in a hub.
        let hub = super::hub::unscoped();
        let configured_initial: HashMap<String, String> = projects_of(&tasks)
            .into_iter()
            .filter_map(|prefix| {
                let root = hub.as_ref().and_then(|hub| hub.project_owner(&prefix)).unwrap_or(&resolver.path);
                let config = crate::config::resolution::config_for_project(root, Some(&prefix)).ok()?;
                let first = config.issue_states.values.first()?.as_str().to_string();
                Some((prefix, first))
            })
            .collect();
        let now = jiff::Timestamp::now().as_millisecond();
        let answer = compute(&tasks, &period, &tz, now, &configured_initial);
        ok_json(200, json!({"data": answer}))
    });
}
