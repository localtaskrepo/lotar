//! Machine state files that several processes change (DEV-1193): each
//! change holds the file's exclusive lock, and a wait for another
//! process's hold ends after a limit instead of hanging.

use fs2::FileExt;
use serde::Serialize;
use serde::de::DeserializeOwned;
use std::fs::{File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::Path;
use std::time::{Duration, Instant};

/// How long a change waits for another process's hold of a state file.
pub(crate) const STATE_LOCK_WAIT: Duration = Duration::from_secs(30);

/// `path`, created with its folder when missing, opened and locked
/// exclusively until the file is dropped. Waits up to `wait` (`None`:
/// without a limit) for another holder, then fails with `TimedOut`.
pub(crate) fn lock_file(path: &Path, wait: Option<Duration>) -> std::io::Result<File> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let file = OpenOptions::new().read(true).write(true).create(true).truncate(false).open(path)?;
    let Some(wait) = wait else {
        file.lock_exclusive()?;
        return Ok(file);
    };
    let deadline = Instant::now() + wait;
    loop {
        match file.try_lock_exclusive() {
            Ok(()) => return Ok(file),
            Err(err) if err.raw_os_error() != fs2::lock_contended_error().raw_os_error() => return Err(err),
            Err(_) if Instant::now() >= deadline => {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::TimedOut,
                    format!("{} stayed locked by another process for {}s", path.display(), wait.as_secs()),
                ));
            }
            Err(_) => std::thread::sleep(Duration::from_millis(20)),
        }
    }
}

/// Changes the JSON value in `path` under its lock ([`lock_file`] with
/// `wait`): a missing, empty or unreadable file reads as the default, and
/// the value is written back only when `change` changed it.
pub(crate) fn locked_json_file<T, R>(path: &Path, wait: Duration, change: impl FnOnce(&mut T) -> R) -> std::io::Result<R>
where
    T: Serialize + DeserializeOwned + Default + PartialEq + Clone,
{
    let mut file = lock_file(path, Some(wait))?;
    let mut text = String::new();
    file.read_to_string(&mut text)?;
    let before: T = serde_json::from_str(&text).unwrap_or_default();
    let mut value = before.clone();
    let result = change(&mut value);
    if value != before {
        let json = serde_json::to_string_pretty(&value).map_err(std::io::Error::other)?;
        file.set_len(0)?;
        file.seek(SeekFrom::Start(0))?;
        file.write_all(json.as_bytes())?;
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    #[test]
    fn a_change_is_written_back_and_an_unreadable_file_reads_as_default() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("nested").join("state.json");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, "{not json").unwrap();
        let seen = locked_json_file(&path, STATE_LOCK_WAIT, |state: &mut BTreeMap<String, u32>| {
            let seen = state.len();
            state.insert("a".into(), 1);
            seen
        })
        .unwrap();
        assert_eq!(seen, 0);
        let read: BTreeMap<String, u32> = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(read.get("a"), Some(&1));
    }

    #[test]
    fn a_wait_for_a_held_lock_ends_at_its_limit() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("state.lock");
        let _held = lock_file(&path, None).unwrap();
        let other = OpenOptions::new().read(true).write(true).open(&path).unwrap();
        assert!(other.try_lock_exclusive().is_err(), "the first hold excludes another handle");
        let err = lock_file(&path, Some(Duration::from_millis(100))).unwrap_err();
        assert_eq!(err.kind(), std::io::ErrorKind::TimedOut);
    }
}
