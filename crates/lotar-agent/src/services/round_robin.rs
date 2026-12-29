//! Whose turn `@round_robin` has reached (DEV-2249), shared by every process:
//! `automation-round-robin.json` in the automation state folder, one turn
//! per tasks folder and project.

use crate::services::{locked_file, state_dir};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Mutex;
use std::time::Duration;

/// A ticket's write waits on the pick, so another process's hold of the file
/// ends in the fallback soon.
const LOCK_WAIT: Duration = Duration::from_secs(2);

/// The last pick: the member and their place in the list then.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Turn {
    member: String,
    index: usize,
}

type Turns = BTreeMap<String, Turn>;

/// The turns of this process while the state file can't be used.
static FALLBACK: Mutex<Turns> = Mutex::new(BTreeMap::new());

/// The next of `members` for `project` in `tasks_dir`; `None` only without
/// members. A turn that can't be read or written is reported on stderr and
/// kept in memory instead.
pub(crate) fn next(tasks_dir: &Path, project: &str, members: &[String]) -> Option<String> {
    let dir = tasks_dir.canonicalize().unwrap_or_else(|_| tasks_dir.to_path_buf());
    let key = format!("{}\u{1f}{project}", dir.display());
    if let Some(file) = state_dir::automation().map(|dir| dir.join("automation-round-robin.json")) {
        match locked_file::locked_json_file(&file, LOCK_WAIT, |turns| advance(turns, &key, members)) {
            Ok(picked) => return picked,
            Err(err) => eprintln!("[lotar][warn] The turn of @round_robin can't be kept in {}: {err}", file.display()),
        }
    }
    advance(&mut FALLBACK.lock().unwrap_or_else(|err| err.into_inner()), &key, members)
}

fn advance(turns: &mut Turns, key: &str, members: &[String]) -> Option<String> {
    let index = turns.get(key).map_or(0, |last| {
        if members.get(last.index) == Some(&last.member) {
            last.index + 1
        } else {
            // The list changed: go on after the last pick, or, once they
            // left, with whoever took their place.
            members.iter().position(|member| *member == last.member).map_or(last.index, |at| at + 1)
        }
    });
    let index = if index < members.len() { index } else { 0 };
    let member = members.get(index)?.clone();
    turns.insert(key.to_string(), Turn { member: member.clone(), index });
    Some(member)
}
