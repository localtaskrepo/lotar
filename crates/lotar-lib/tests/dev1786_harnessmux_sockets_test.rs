//! DEV-1786: a fixture takes the harnessmux sockets of its `harnessmux` home with it, also those harnessmux puts in
//! `/tmp/harnessmux-<hash>/` because the home's path is too long for a socket.
#![cfg(unix)]

use crate::common::TestFixtures;

#[test]
fn a_fixture_removes_the_socket_directory_outside_its_home() {
    let fixtures = TestFixtures::new();
    let state = fixtures.temp_dir.path().join("harnessmux/state");
    let socket = std::path::PathBuf::from(harnessmux::Registry::new(state).socket_name(&"long-session-name-".repeat(5)));
    let dir = socket.parent().unwrap().to_path_buf();
    assert!(dir.starts_with("/tmp") && !dir.starts_with(fixtures.temp_dir.path()), "{}", dir.display());
    std::fs::create_dir(&dir).unwrap();
    std::fs::write(&socket, "").unwrap();
    drop(fixtures);
    assert!(!dir.exists(), "{} is left", dir.display());
}
