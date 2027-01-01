//! Where lotar-agent keeps state of this machine, outside any repository:
//! the agent queue, provider usage, automation state and the check
//! lock's line, and how it reads `~/` in a configured path.

use crate::services::agent_env;
use std::path::{Path, PathBuf};

/// lotar's machine-wide state directory: the agent queue and the providers'
/// usage readings (DEV-862). `LOTAR_AGENT_QUEUE_DIR`, else
/// `$XDG_RUNTIME_DIR/lotar`, else the user's cache folder's `lotar`.
pub fn machine() -> PathBuf {
    if let Some(dir) = agent_env::path(agent_env::QUEUE_DIR) {
        return dir;
    }
    if let Some(dir) = agent_env::path("XDG_RUNTIME_DIR") {
        return dir.join("lotar");
    }
    dirs::cache_dir().unwrap_or_else(std::env::temp_dir).join("lotar")
}

/// The folder of automation state (cooldowns, `@round_robin` turns): `LOTAR_AUTOMATION_STATE_DIR`,
/// else the user's cache folder's `lotar`; unit tests get none, so they never
/// touch the user's cache folder.
pub fn automation() -> Option<PathBuf> {
    match agent_env::path(agent_env::AUTOMATION_STATE_DIR) {
        Some(dir) => Some(dir),
        None if cfg!(test) => None,
        None => Some(dirs::cache_dir()?.join("lotar")),
    }
}

/// The folder of the notifications' state (DEV-2515): `LOTAR_PUSH_STATE_DIR`, else the user's data folder's `lotar`.
/// Not the cache folder: losing the key or a subscription ends a device's notifications without a sign.
pub fn push() -> Option<PathBuf> {
    agent_env::path(agent_env::PUSH_STATE_DIR).or_else(|| Some(dirs::data_dir()?.join("lotar")))
}

/// The machine's line of runs waiting for the check lock on `port`: a folder
/// every process sees, also `scripts/check-lock.mjs`.
pub fn check_lock_line(port: u16) -> PathBuf {
    let base = if cfg!(unix) { PathBuf::from("/tmp") } else { std::env::temp_dir() };
    base.join(format!("lotar-check-lock-{port}"))
}

/// `path` with a leading `~/` read as the user's home folder; `None` for a
/// `~/` path when there is no home folder.
pub fn expand_home(path: &str) -> Option<PathBuf> {
    match path.strip_prefix("~/") {
        Some(rest) => dirs::home_dir().map(|home| home.join(rest)),
        None => Some(Path::new(path).to_path_buf()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_home_path_reads_from_the_home_folder() {
        let home = dirs::home_dir().expect("a home folder");
        assert_eq!(expand_home("~/repos/x"), Some(home.join("repos/x")));
        assert_eq!(expand_home("/srv/x"), Some(PathBuf::from("/srv/x")));
        assert_eq!(expand_home("x/~/y"), Some(PathBuf::from("x/~/y")));
    }
}
