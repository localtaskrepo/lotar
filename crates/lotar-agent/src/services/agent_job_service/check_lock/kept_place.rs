//! The places in line the queue worker keeps for the merges that wait only
//! for the check lock (DEV-1791). The worker looks at an unchanged queue
//! every 5 to 30 s only, and one pass over many folders can take longer, so
//! a thread of its own touches the files between the looks.

use super::{STALE, merge_holder, merge_line, merge_suffix, touch};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, Once, PoisonError};
use std::time::Duration;

/// How often the kept files are touched: a late round or two leaves them fresh.
const TOUCH_EVERY: Duration = if cfg!(test) { Duration::from_millis(50) } else { Duration::from_secs(STALE.as_secs() / 4) };

/// A queued merge's place in line.
#[derive(Clone, PartialEq)]
pub(super) struct Place {
    pub path: PathBuf,
    pub ticket_id: String,
    pub line: String,
}

/// Whether a ticket's entry still waits in a tasks folder's queue.
type StillQueued = fn(&Path, &str) -> bool;

/// The place kept for each tasks folder's first waiting merge.
static KEPT: Mutex<BTreeMap<PathBuf, (Place, StillQueued)>> = Mutex::new(BTreeMap::new());

fn kept() -> MutexGuard<'static, BTreeMap<PathBuf, (Place, StillQueued)>> {
    KEPT.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Keep `place` for the queue of `tasks_dir` instead of the one kept
/// before, until the next call; `None` lets that one go stale.
pub(super) fn keep(tasks_dir: &Path, place: Option<Place>, still_queued: StillQueued) {
    static TOUCHING: Once = Once::new();
    let Some(place) = place else {
        kept().remove(tasks_dir);
        return;
    };
    kept().insert(tasks_dir.to_path_buf(), (place, still_queued));
    TOUCHING.call_once(|| {
        std::thread::spawn(|| {
            loop {
                std::thread::sleep(TOUCH_EVERY);
                touch_kept();
            }
        });
    });
}

/// Touch the kept files whose merges still wait in their queue: one that
/// started or left it goes stale, also before the worker's next look.
fn touch_kept() {
    let places = kept().clone();
    for (tasks_dir, (place, still_queued)) in places {
        // Read without the lock on the places: a look holds the queue file's while it asks for its place.
        if !still_queued(&tasks_dir, &place.ticket_id) {
            continue;
        }
        let kept = kept();
        if kept.get(&tasks_dir).is_some_and(|(now, _)| *now == place) {
            touch(&place.path, &place.line);
        }
    }
}

/// Give the merge of `ticket_id` the earliest place in `queue` that it or
/// another merge in `queued` has, and remove their other files, so a tasks
/// folder that waited keeps its place whichever of its merges goes first
/// (DEV-1800). A merge that left the queue passes nothing on: its file goes,
/// unless it is in `started`, whose jobs take their places over.
pub(super) fn pass(queue: &Path, tasks_dir: &Path, ticket_id: &str, queued: &[&str], started: &[String]) {
    // Held until the files are renamed, so no touch brings an old one back.
    let mut kept = kept();
    let mut files: Vec<PathBuf> = queued
        .iter()
        .copied()
        .filter(|queued| *queued != ticket_id)
        .chain([ticket_id])
        .filter_map(|ticket| Some(queue.join(merge_line(queue, ticket)?)))
        .collect();
    if let Some((place, _)) = kept.remove(tasks_dir).filter(|(place, _)| place.path.parent() == Some(queue)) {
        if place.ticket_id == ticket_id || queued.contains(&place.ticket_id.as_str()) {
            // Also one that went stale while the machine slept.
            files.push(place.path);
        } else if !started.contains(&place.ticket_id) {
            let _ = std::fs::remove_file(place.path);
        }
    }
    files.sort();
    files.dedup();
    let mut files = files.into_iter();
    let Some(first) = files.next() else { return };
    let Some(since) = first.file_name().and_then(|name| name.to_str()?.split('-').next()) else { return };
    let own = queue.join(format!("{since}-0000000000{}", merge_suffix(ticket_id)));
    if own != first {
        let _ = std::fs::rename(&first, &own);
        let _ = std::fs::write(&own, merge_holder(ticket_id));
    }
    touch(&own, &merge_holder(ticket_id));
    for other in files.filter(|other| *other != own) {
        let _ = std::fs::remove_file(other);
    }
}

/// The file kept for the queued merge of `ticket_id` in `queue`, also one
/// that went stale while the machine slept.
pub(super) fn of(queue: &Path, ticket_id: &str) -> Option<PathBuf> {
    kept().values().map(|(place, _)| place).find(|place| place.ticket_id == ticket_id && place.path.parent() == Some(queue)).map(|place| place.path.clone())
}
