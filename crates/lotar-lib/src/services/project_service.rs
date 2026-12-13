use crate::api_types::{ProjectDTO, ProjectStatsDTO, TaskValuesDTO};
use crate::storage::manager::Storage;
use crate::utils::time;
use crate::utils::time::Rfc3339;
use jiff::Timestamp;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::PathBuf;

pub struct ProjectService;

impl ProjectService {
    pub fn list(storage: &Storage) -> Vec<ProjectDTO> {
        let tasks_root = &storage.root_path;

        crate::utils::filesystem::list_visible_subdirs(tasks_root)
            .into_iter()
            .map(|(prefix, _)| {
                let name = match crate::config::persistence::load_project_config_from_dir(&prefix, tasks_root) {
                    Ok(cfg) => {
                        let trimmed = cfg.project_name.trim();
                        if trimmed.is_empty() { prefix.clone() } else { trimmed.to_string() }
                    }
                    Err(_) => prefix.clone(),
                };

                ProjectDTO { prefix: prefix.clone(), name }
            })
            .collect()
    }

    /// Open and done counts, the latest activity and the ten most used tags
    /// of a project's active tasks, from the task index: unchanged task
    /// files are not parsed (DEV-1336).
    pub fn stats(storage: &Storage, name: &str) -> ProjectStatsDTO {
        // DEV-21: each task classifies with its own project's completion
        // policy, resolved once per (tasks root, project folder).
        let mut done_sets: HashMap<(PathBuf, String), HashSet<String>> = HashMap::new();
        let (mut open, mut done) = (0_u64, 0_u64);
        let mut latest: Option<Timestamp> = None;
        let mut tag_counts: HashMap<String, usize> = HashMap::new();

        for (id, summary, root) in storage.project_summaries_located(name) {
            let prefix = crate::storage::TaskId::parse(&id).map(|parsed| parsed.project).unwrap_or_default();
            let done_set = done_sets.entry((root, prefix)).or_insert_with_key(|(root, prefix)| {
                crate::config::resolution::config_for_project(root, Some(prefix))
                    .map(|config| crate::services::completion::effective_done_statuses(&config))
                    .unwrap_or_default()
            });
            if done_set.contains(&summary.status.as_str().to_ascii_lowercase()) {
                done += 1;
            } else {
                open += 1;
            }

            if let Some(at) = summary.latest.as_deref().and_then(|raw| time::parse_rfc3339(raw).ok())
                && latest.is_none_or(|current| at > current)
            {
                latest = Some(at);
            }

            for tag in summary.tags.iter() {
                let trimmed = tag.trim();
                if trimmed.is_empty() {
                    continue;
                }
                *tag_counts.entry(trimmed.to_string()).or_insert(0) += 1;
            }
        }

        let mut tags_top: Vec<(String, usize)> = tag_counts.into_iter().collect();
        tags_top.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
        let tags_top: Vec<String> = tags_top.into_iter().take(10).map(|(tag, _)| tag).collect();

        ProjectStatsDTO { name: name.to_string(), open_count: open, done_count: done, recent_modified: latest.map(|dt| dt.to_rfc3339()), tags_top }
    }

    /// The distinct values of every active task of `project` (all projects
    /// when `None`): trimmed, without empties, sorted (DEV-545).
    pub fn values(storage: &Storage, project: Option<&str>) -> TaskValuesDTO {
        let filter = crate::storage::TaskFilter { project: project.map(str::to_string), ..Default::default() };
        let mut people = BTreeSet::new();
        let mut tags = BTreeSet::new();
        let mut fields: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
        let keep = |set: &mut BTreeSet<String>, value: &str| {
            let trimmed = value.trim();
            if !trimmed.is_empty() {
                set.insert(trimmed.to_string());
            }
        };
        for (_, task) in storage.search_shared(&filter) {
            for person in [&task.assignee, &task.reporter].into_iter().flatten() {
                keep(&mut people, person);
            }
            for tag in &task.tags {
                keep(&mut tags, tag);
            }
            for (name, value) in &task.custom_fields {
                // Through JSON, so both custom field value representations
                // read the same; only strings and numbers are offered.
                let value = serde_json::to_value(value).unwrap_or_default();
                let entries = match value {
                    serde_json::Value::Array(items) => items,
                    other => vec![other],
                };
                for entry in entries {
                    let text = match entry {
                        serde_json::Value::String(text) => text,
                        serde_json::Value::Number(number) => number.to_string(),
                        _ => continue,
                    };
                    keep(fields.entry(name.clone()).or_default(), &text);
                }
            }
        }
        fields.retain(|_, values| !values.is_empty());
        TaskValuesDTO {
            people: people.into_iter().collect(),
            tags: tags.into_iter().collect(),
            custom_fields: fields.into_iter().map(|(name, values)| (name, values.into_iter().collect())).collect(),
        }
    }
}
