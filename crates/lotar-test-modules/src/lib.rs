//! `lotar_lib_tests!()` and `lotar_agent_tests!()`: one `mod <file>;` for each
//! test file of the crate that no other test binary holds (see build.rs).

include!(concat!(env!("OUT_DIR"), "/modules.rs"));

/// The generated macros as text, for the tests that check which binary holds a test.
pub const SOURCE: &str = include_str!(concat!(env!("OUT_DIR"), "/modules.rs"));
