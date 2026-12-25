// Included via #[path] by the tests of lotar-agent and lotar-lib that start harnessmux sessions; lotar-core itself
// has no harnessmux.

/// Removes the socket directory of a test's `HARNESSMUX_HOME` on drop (DEV-1786). A home under the deep test scratch
/// has its sockets in `/tmp/harnessmux-<hash of the home>/`, and a test process exits with its sessions open, so
/// nothing else removes them: once the temp directory is gone, no `harnessmux prune` finds the hash again.
pub struct HarnessmuxSockets(std::path::PathBuf);

impl HarnessmuxSockets {
    /// For the home at `home`, spelled as in `HARNESSMUX_HOME`: the hash is of that text.
    pub fn of(home: &std::path::Path) -> Self {
        // The longest name there is puts the socket outside the home wherever harnessmux may do so.
        let socket = harnessmux::Registry::new(home.join("state")).socket_name(&"x".repeat(100));
        Self(std::path::Path::new(&socket).parent().map(std::path::Path::to_path_buf).unwrap_or_default())
    }
}

impl Drop for HarnessmuxSockets {
    fn drop(&mut self) {
        // Windows has named pipes instead, which end with their process.
        if self.0.to_string_lossy().starts_with("/tmp/harnessmux-") {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
}
