//! DEV-1670: `effort <ID> <VALUE> --clear` is a usage error, as in `due-date`
//! and `assignee`, instead of dropping the value and clearing the effort.

use crate::common::TestFixtures;
use crate::common::cli::{Run, lotar_in};

#[test]
fn a_value_with_clear_is_refused_and_each_alone_works() {
    let fixtures = TestFixtures::new();
    let root = fixtures.get_temp_path();
    lotar_in(root).succeeds(&["add", "one", "-p", "ALPH", "--effort", "2"]);
    let file = fixtures.tasks_root.join("ALPH/1.yml");
    let stored = || std::fs::read_to_string(&file).unwrap();

    for command in [&["effort"][..], &["task", "effort"]] {
        let before = stored();
        for mix in [&["ALPH-1", "8", "--clear"][..], &["ALPH-1", "--clear", "8"], &["ALPH-1", "garbage", "--clear"], &["ALPH-1", "8", "--clear", "--dry-run"]] {
            let args = [command, mix].concat();
            let out = lotar_in(root).output_of(&args);
            let err = String::from_utf8_lossy(&out.stderr);
            assert_eq!(out.status.code(), Some(1), "{args:?}: {err}");
            assert!(err.contains("cannot be used with") && err.contains("--clear") && err.contains("[EFFORT]"), "{args:?}: {err}");
            assert_eq!(stored(), before, "{args:?} must not write");
        }

        lotar_in(root).succeeds(&[command, &["ALPH-1", "--clear"]].concat());
        assert!(!stored().contains("effort: "), "{command:?}: {}", stored());
        lotar_in(root).succeeds(&[command, &["ALPH-1", "2"]].concat());
        assert!(stored().contains("effort: 2pt"), "{command:?}: {}", stored());
    }
}
