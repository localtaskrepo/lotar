//! The tasks folders a server serves, and what the notifications read from them.

use super::notice::{Seen, Ticket};
use crate::api_types::StatusWaitingTicket;
use crate::routes::hub::Hub;
use crate::storage::filter::TaskFilter;
use crate::storage::layout::ArchiveFilter;
use crate::storage::manager::Storage;
use crate::utils::fuzzy_match::member_key;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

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

    /// The tickets waiting for the server's user; `None` when they can't be told now.
    pub(super) fn waiting(&self) -> Option<Vec<StatusWaitingTicket>> {
        if self.conflicted() {
            return None;
        }
        Some(match &self.hub {
            Some(hub) => hub.tickets_waiting_for_you(),
            None => crate::services::status_feed::tickets_waiting_for_you([self.primary.as_path()], |_, _| true),
        })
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
