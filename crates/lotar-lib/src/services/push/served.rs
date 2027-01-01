//! The tasks folders a server serves, and what the notifications read from them.

use super::notice::{Seen, Ticket};
use super::turns::{Holder, Waiting};
use crate::config::resolution::config_for_project;
use crate::routes::hub::Hub;
use crate::services::status_feed::{TicketInWaiting, tickets_in_waiting};
use crate::services::{task_list, waiting_filter};
use crate::storage::filter::TaskFilter;
use crate::storage::layout::ArchiveFilter;
use crate::storage::manager::Storage;
use crate::utils::fuzzy_match::member_key;
use crate::utils::member::is_unassigned;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex};

/// One server: a hub, or the one tasks folder it serves.
#[derive(Clone)]
pub struct Served {
    primary: PathBuf,
    hub: Option<Arc<Hub>>,
}

impl Served {
    pub(crate) fn new(primary: PathBuf, hub: Option<Arc<Hub>>) -> Self {
        Self { primary, hub }
    }

    /// The folder that names the server.
    pub(super) fn primary(&self) -> &Path {
        &self.primary
    }

    fn roots(&self) -> Vec<&Path> {
        self.hub.as_ref().map_or_else(|| vec![self.primary.as_path()], |hub| hub.roots().collect())
    }

    pub(super) fn folder_keys(&self) -> BTreeSet<String> {
        self.roots().into_iter().map(super::server_key).collect()
    }

    /// While two folders hold one prefix, no ticket can name its folder.
    fn conflicted(&self) -> bool {
        self.hub.as_ref().is_some_and(|hub| hub.conflict().is_some())
    }

    /// The tickets in a waiting status; `None` when they can't be told now. The filter is asked only about those of
    /// the server's user that `pending` names: that reads the whole project.
    pub(super) fn waiting(&self, pending: impl Fn(&str, i64) -> bool) -> Option<Vec<Waiting>> {
        if self.conflicted() {
            return None;
        }
        let tickets = match &self.hub {
            Some(hub) => hub.tickets_in_waiting(),
            None => tickets_in_waiting([self.primary.as_path()], |_, _| true),
        };
        let mut filters = BTreeMap::new();
        let waiting = tickets.into_iter().map(|found| {
            let question = found.asked.map_or(0, jiff::Timestamp::as_microsecond);
            let holder = holder(&found);
            let (filter, matches) = if holder == Holder::Me && pending(&found.ticket.ticket_id, question) {
                let filter = filters.entry((found.folder.clone(), found.project.clone())).or_insert_with(|| Filter::read(&found));
                (filter.as_ref().map(|filter| filter.text.clone()), filter.as_ref().is_none_or(|filter| filter.ids.contains(&found.ticket.ticket_id)))
            } else {
                (None, false)
            };
            Waiting { ticket: found.ticket, holder, question, filter, matches }
        });
        Some(waiting.collect())
    }

    /// Every ticket as it is now, by ID; `None` when they can't be told now.
    pub(super) fn tickets(&self) -> Option<BTreeMap<String, Ticket>> {
        if self.conflicted() {
            return None;
        }
        let mut tickets = BTreeMap::new();
        let filter = TaskFilter { archived: ArchiveFilter::All, ..TaskFilter::default() };
        for root in self.roots() {
            let me = crate::utils::identity::resolve_current_user(Some(root)).map(|me| member_key(&me));
            for found in Storage::open_read_only(root).search_shared_located(&filter) {
                if self.hub.as_ref().is_some_and(|hub| !hub.owns_task(root, &found.id)) {
                    continue;
                }
                let row = found.task;
                let assignee = row.assignee.as_deref().map(str::trim).filter(|assignee| !assignee.is_empty());
                let ticket = Ticket {
                    title: row.title.clone(),
                    mine: !found.archived && assignee.is_some_and(|assignee| me.as_deref() == Some(member_key(assignee).as_str())),
                    seen: Seen { status: row.status.as_str().to_string(), assignee: assignee.map(str::to_string), comments: row.comment_count },
                };
                tickets.insert(found.id, ticket);
            }
        }
        Some(tickets)
    }
}

fn holder(found: &TicketInWaiting) -> Holder {
    let assignee = found.ticket.assignee.as_deref().unwrap_or_default().trim();
    let is_agent = |name: &str| config_for_project(&found.project_root, Some(&found.project)).is_ok_and(|config| config.is_agent(name));
    if found.for_you {
        Holder::Me
    } else if is_unassigned(assignee) || assignee.strip_prefix('@').is_some_and(is_agent) {
        Holder::Nobody
    } else {
        Holder::Other
    }
}

/// A project's `notifications.waiting_filter` and the tickets that match it.
struct Filter {
    text: String,
    ids: BTreeSet<String>,
}

impl Filter {
    /// `None` without a filter, and for one that can't be used: then every waiting ticket is announced, and the server
    /// says why.
    fn read(found: &TicketInWaiting) -> Option<Self> {
        let config = config_for_project(&found.project_root, Some(&found.project)).ok()?;
        let text = waiting_filter::configured(&config)?;
        match waiting_filter::resolve(text, &config, Some(&found.project), &found.project_root) {
            Ok(query) => {
                let tasks = task_list::run_shared(&Storage::open_read_only(&found.folder), &query, jiff::Timestamp::now());
                Some(Self { text: text.to_string(), ids: tasks.into_iter().map(|(id, _)| id).collect() })
            }
            Err(problem) => {
                warn_once(&format!(
                    "notifications.waiting_filter '{text}' can't be used in {}, so every waiting ticket there is announced: {problem}",
                    found.project
                ));
                None
            }
        }
    }
}

/// The problems this process reported.
static REPORTED: LazyLock<Mutex<BTreeSet<String>>> = LazyLock::new(Mutex::default);

fn warn_once(problem: &str) {
    if !REPORTED.lock().is_ok_and(|mut reported| !reported.insert(problem.to_string())) {
        super::warn(format_args!("{problem}"));
    }
}
