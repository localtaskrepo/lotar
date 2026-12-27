//! Ticket writes this process announces itself, so the file watcher can drop
//! its own echo of them (DEV-273, DEV-1492, DEV-2086).
//!
//! Whoever sends the event of a change opens an [`Announcement`] for the
//! ticket first. Until that event goes out, every write this thread makes to
//! the ticket is recorded with its exact content before the file changes. The
//! watcher drops only a change with that content: one by another process is
//! announced even when it keeps the `modified` stamp or comes right after.

use crate::storage::identity::TaskId;
use std::cell::RefCell;
use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};

const ECHO_WINDOW: Duration = Duration::from_secs(10);

/// What a file holds: a hash of its bytes, `None` when it is gone.
type Content = Option<u64>;

struct OwnWrite {
    number: u64,
    at: Instant,
    known: Known,
    /// The watcher saw it: a different content after it is another process's.
    seen: bool,
}

enum Known {
    /// This file (relative to the tasks folder) gets this content.
    File(PathBuf, Content),
    /// Announced without a recorded write: the ticket's `modified` as
    /// responses show it. The first file with it becomes a [`Known::File`].
    Stamp(String),
}

static OWN_WRITES: LazyLock<Mutex<HashMap<String, Vec<OwnWrite>>>> = LazyLock::new(|| Mutex::new(HashMap::new()));
static NEXT_NUMBER: AtomicU64 = AtomicU64::new(0);

/// An open [`Announcement`] of this thread.
struct Open {
    number: u64,
    ids: Vec<String>,
    /// Covers the next ticket this thread creates.
    next_created: bool,
    /// Recorded and not announced yet, oldest first.
    writes: Vec<(String, u64, bool)>,
}

thread_local! {
    static OPEN: RefCell<Vec<Open>> = const { RefCell::new(Vec::new()) };
}

fn next_number() -> u64 {
    NEXT_NUMBER.fetch_add(1, Ordering::Relaxed)
}

fn hash(content: Option<&[u8]>) -> Content {
    content.map(|bytes| {
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        bytes.hash(&mut hasher);
        hasher.finish()
    })
}

fn remember(id: &str, known: Known) -> u64 {
    let number = next_number();
    if let Ok(mut own) = OWN_WRITES.lock() {
        own.retain(|_, writes| {
            writes.retain(|write| write.at.elapsed() < ECHO_WINDOW);
            !writes.is_empty()
        });
        own.entry(id.to_string()).or_default().push(OwnWrite { number, at: Instant::now(), known, seen: false });
    }
    number
}

fn forget(id: &str, number: u64) {
    if let Ok(mut own) = OWN_WRITES.lock()
        && let Some(writes) = own.get_mut(id)
    {
        writes.retain(|write| write.number != number);
    }
}

/// The caller's promise to send the event of a change to a ticket, kept by
/// `api_events::emit_task_*`. Dropped without that event although something
/// was written, it sends the ID-only event the watcher held back.
#[must_use = "writes are this process's own only while the announcement is open"]
pub struct Announcement {
    number: u64,
}

impl Announcement {
    fn open(ids: Vec<String>, next_created: bool) -> Self {
        let number = next_number();
        OPEN.with(|open| open.borrow_mut().push(Open { number, ids, next_created, writes: Vec::new() }));
        Self { number }
    }

    /// For a change to the ticket `id` means today.
    pub fn of(tasks_root: &Path, id: &str) -> Self {
        Self::open(vec![crate::storage::moves::current_id(tasks_root, id)], false)
    }

    /// For the next ticket this thread creates ([`created`] names it).
    pub fn of_new() -> Self {
        Self::open(Vec::new(), true)
    }
}

impl Drop for Announcement {
    fn drop(&mut self) {
        let left = OPEN.with(|open| {
            let mut open = open.borrow_mut();
            let position = open.iter().position(|entry| entry.number == self.number)?;
            Some(open.remove(position).writes)
        });
        let mut last: Vec<(String, bool)> = Vec::new();
        for (id, number, removed) in left.unwrap_or_default() {
            forget(&id, number);
            last.retain(|(known, _)| *known != id);
            last.push((id, removed));
        }
        for (id, removed) in last {
            let kind = if removed { "task_deleted" } else { "task_updated" };
            crate::api_events::emit(&crate::api_events::ApiEvent { kind: kind.into(), data: serde_json::json!({ "id": id }) });
        }
    }
}

/// A ticket is about to be created under `id`.
pub fn created(id: &str) {
    OPEN.with(|open| {
        for entry in open.borrow_mut().iter_mut().filter(|entry| entry.next_created) {
            entry.next_created = false;
            entry.ids.push(id.to_string());
        }
    });
}

/// The ticket `from` is about to move to the ID `to`: its announcement covers both.
pub fn moved(from: &str, to: &str) {
    OPEN.with(|open| {
        for entry in open.borrow_mut().iter_mut().filter(|entry| entry.ids.iter().any(|id| id == from)) {
            entry.ids.push(to.to_string());
        }
    });
}

/// The event of ticket `id` goes out, showing `modified` when it holds the
/// whole ticket. Later writes to the ticket are not part of it.
pub(crate) fn announced(id: &str, modified: Option<&str>) {
    let recorded = OPEN.with(|open| {
        let mut recorded = false;
        for entry in open.borrow_mut().iter_mut() {
            entry.ids.retain(|known| known != id);
            let before = entry.writes.len();
            entry.writes.retain(|(known, ..)| known != id);
            recorded |= entry.writes.len() < before;
        }
        recorded
    });
    if let Some(modified) = modified.filter(|_| !recorded) {
        remember(id, Known::Stamp(modified.to_string()));
    }
}

/// Files about to be written. Dropped before [`Self::done`], the write
/// failed and nothing of it is remembered.
#[must_use = "a write is remembered only once it is done"]
#[derive(Default)]
pub struct Expected(Vec<(String, u64)>);

impl Expected {
    /// The file at `relative` under the tasks folder is about to get
    /// `content`, or to go. A sprint file counts for every announced ticket:
    /// the event shows the ticket's sprints.
    pub fn add(&mut self, relative: &Path, content: Option<&[u8]>) {
        let covered = OPEN.with(|open| {
            let open = open.borrow();
            if open.iter().all(|entry| entry.ids.is_empty()) {
                return Vec::new();
            }
            let mut ids: Vec<String> = open.iter().flat_map(|entry| entry.ids.iter().cloned()).collect();
            if !relative.starts_with("@sprints") {
                let id = crate::storage::layout::parse_relative(relative).map(|task| task.id());
                ids.retain(|known| Some(known) == id.as_ref());
            }
            ids.sort();
            ids.dedup();
            ids
        });
        for id in covered {
            let number = remember(&id, Known::File(relative.to_path_buf(), hash(content)));
            OPEN.with(|open| {
                for entry in open.borrow_mut().iter_mut().filter(|entry| entry.ids.contains(&id)) {
                    entry.writes.push((id.clone(), number, content.is_none()));
                }
            });
            self.0.push((id, number));
        }
    }

    /// One file, named by its path under `root`.
    pub fn one(root: &Path, file: &Path, content: Option<&[u8]>) -> Self {
        let mut expected = Self::default();
        if let Ok(relative) = file.strip_prefix(root) {
            expected.add(relative, content);
        }
        expected
    }

    pub fn done(mut self) {
        self.0.clear();
    }
}

impl Drop for Expected {
    fn drop(&mut self) {
        for (id, number) in self.0.drain(..) {
            forget(&id, number);
            OPEN.with(|open| {
                for entry in open.borrow_mut().iter_mut() {
                    entry.writes.retain(|(_, known, _)| *known != number);
                }
            });
        }
    }
}

/// Whether the watcher finding `content` in the file at `relative` (`None`:
/// it is gone) is the echo of a change to ticket `id` this process announces.
/// `modified` is the ticket's stamp in it, as responses show it.
pub fn is_echo(id: &str, relative: &Path, content: Option<&[u8]>, modified: Option<&str>) -> bool {
    let id = TaskId::parse(id).map(|parsed| parsed.canonical()).unwrap_or_else(|_| id.to_string());
    let Ok(mut own) = OWN_WRITES.lock() else { return false };
    let Some(writes) = own.get_mut(&id) else { return false };
    writes.retain(|write| write.at.elapsed() < ECHO_WINDOW);
    let content = hash(content);
    let same_file = |write: &OwnWrite| matches!(&write.known, Known::File(file, _) if file == relative);
    let found = writes
        .iter()
        .rposition(|write| matches!(&write.known, Known::File(file, known) if file == relative && *known == content))
        .or_else(|| writes.iter().rposition(|write| matches!(&write.known, Known::Stamp(stamp) if Some(stamp.as_str()) == modified)));
    let Some(found) = found else {
        // Another process changed the file: going back to what this one
        // wrote before is a change too.
        writes.retain(|write| !(write.seen && same_file(write)));
        return false;
    };
    writes[found].seen = true;
    writes[found].known = Known::File(relative.to_path_buf(), content);
    let number = writes[found].number;
    writes.retain(|write| write.number >= number || !same_file(write));
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    const FILE: &str = "OWNW/1.yml";

    fn echo(content: &str, modified: &str) -> bool {
        is_echo("OWNW-1", Path::new(FILE), Some(content.as_bytes()), Some(modified))
    }

    #[test]
    fn an_announced_stamp_stands_for_the_first_content_with_it() {
        announced("OWNW-1", Some("now"));
        assert!(!echo("other", "earlier"));
        assert!(echo("written", "now"));
        assert!(echo("written", "now"), "a second watcher sees it too");
        assert!(!echo("edited", "now"));
        assert!(!echo("written", "now"), "changed back by another process");
    }

    #[test]
    fn writes_nobody_announces_send_an_event_when_the_announcement_ends() {
        let events = crate::api_events::subscribe();
        let sent = || -> Vec<String> { events.try_iter().filter(|event| event.data["id"] == "OWNW-1").map(|event| event.kind).collect() };
        let root = Path::new("/nowhere");

        let announcement = Announcement::of(root, "OWNW-1");
        drop(Expected::one(root, &root.join(FILE), Some(b"failed")));
        drop(announcement);
        assert_eq!(sent(), Vec::<String>::new(), "nothing was written");
        assert!(!echo("failed", ""));

        let announcement = Announcement::of(root, "OWNW-1");
        Expected::one(root, &root.join(FILE), Some(b"written")).done();
        assert!(echo("written", ""));
        drop(announcement);
        assert_eq!(sent(), ["task_updated"]);

        Expected::one(root, &root.join(FILE), Some(b"unannounced")).done();
        assert!(!echo("unannounced", ""));
    }
}
