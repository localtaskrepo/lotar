//! The test hooks lotar reads from the environment, in one place.

/// `1`: tests run lotar without the developer's home config and `LOTAR_TASKS_DIR`.
pub const TEST_MODE: &str = "LOTAR_TEST_MODE";
/// `1`: tests keep expected warnings off stderr.
pub const TEST_SILENT: &str = "LOTAR_TEST_SILENT";

/// Whether `name` is `1`.
pub fn is_one(name: &str) -> bool {
    std::env::var(name).is_ok_and(|value| value == "1")
}

/// Whether tests run this process: `LOTAR_TEST_MODE=1`, or cargo test's `RUST_TEST_THREADS`.
pub fn test_mode() -> bool {
    is_one(TEST_MODE) || std::env::var_os("RUST_TEST_THREADS").is_some()
}

/// Whether tests asked to keep expected warnings off stderr.
pub fn test_silent() -> bool {
    is_one(TEST_SILENT)
}
