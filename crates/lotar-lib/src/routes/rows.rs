//! Tickets as list rows, the shape every endpoint that lists tickets answers
//! with (DEV-2512): without description, comments and history, which no list
//! shows and which are about 90 % of a ticket (DEV-692). `include=history`
//! adds the history, and `ids` asks only where the named tickets stand.

use super::*;
use crate::api_types::TaskListRow;
use crate::services::task_service::ListedTask;
use std::collections::{BTreeMap, HashMap};

/// Most tickets one `ids` parameter names.
const MAX_IDS: usize = 100;

/// The parameters that shape the rows. They are no filters.
#[derive(Default)]
pub(super) struct RowShape {
    with_history: bool,
    pub ids: Option<Vec<String>>,
}

impl RowShape {
    /// Take `include` and `ids` out of a request's parameters.
    pub fn take(params: &mut HashMap<String, String>) -> Result<Self, HttpResponse> {
        let include = params.remove("include").unwrap_or_default();
        let parts = || include.split(',').map(str::trim).filter(|part| !part.is_empty());
        if let Some(part) = parts().find(|part| *part != "history") {
            return Err(bad_request(format!("Unknown include '{part}': only history can be included")));
        }
        let ids: Option<Vec<String>> = params.remove("ids").map(|raw| raw.split(',').map(str::trim).filter(|id| !id.is_empty()).map(str::to_string).collect());
        if let Some(ids) = ids.as_ref().filter(|ids| ids.len() > MAX_IDS) {
            return Err(bad_request(format!("ids lists {} tasks; at most {MAX_IDS} at a time", ids.len())));
        }
        Ok(Self { with_history: parts().next().is_some(), ids })
    }

    /// The rows of a page of tickets, with the links of the served instance.
    pub fn rows(&self, page: Vec<(String, ListedTask)>) -> Vec<TaskListRow> {
        with_urls(crate::services::task_service::TaskService::list_rows(page, self.with_history))
    }

    /// A ticket read on its own, as a row.
    pub fn row(&self, task: crate::api_types::TaskDTO) -> TaskListRow {
        with_urls(vec![TaskListRow::from_task(task, self.with_history)]).remove(0)
    }
}

fn with_urls(mut rows: Vec<TaskListRow>) -> Vec<TaskListRow> {
    if let Some(config) = hub::primary_config() {
        for row in &mut rows {
            row.url = config.task_url(&row.id);
        }
    }
    rows
}

/// The tickets `ids` names, and the index in the whole list of each.
pub(super) fn named(tasks: Vec<(String, ListedTask)>, ids: &[String]) -> (Vec<(String, ListedTask)>, BTreeMap<String, usize>) {
    let mut positions = BTreeMap::new();
    let mut found = Vec::new();
    for (index, (id, task)) in tasks.into_iter().enumerate() {
        if ids.iter().any(|named| named.eq_ignore_ascii_case(&id)) {
            positions.insert(id.clone(), index);
            found.push((id, task));
        }
    }
    (found, positions)
}

/// One page of a list.
pub(super) fn page<T>(tasks: Vec<T>, offset: usize, limit: usize) -> Vec<T> {
    tasks.into_iter().skip(offset).take(limit).collect()
}
