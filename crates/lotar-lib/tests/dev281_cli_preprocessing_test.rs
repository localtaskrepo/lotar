//! DEV-281: help/version words and dash-leading values are data, not
//! commands or global flags.

use crate::common;
use common::TestFixtures;
use common::cli::{Run, lotar_in};

fn text(out: &std::process::Output) -> String {
    format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr))
}

#[test]
fn help_and_version_words_are_values() {
    let fixtures = TestFixtures::new();
    for args in [&["add", "version", "-p", "ALPH"][..], &["add", "Bump", "--tag", "version"], &["add", "help"]] {
        let out = lotar_in(fixtures.get_temp_path()).output_of(args);
        assert!(text(&out).contains("Created task"), "{args:?}: {}", text(&out));
    }
    let out = lotar_in(fixtures.get_temp_path()).output_of(&["comment", "ALPH-1", "-m", "help"]);
    assert!(text(&out).contains("Comment added"), "{}", text(&out));
    let out = lotar_in(fixtures.get_temp_path()).output_of(&["edit", "ALPH-1", "--description", "help"]);
    assert!(out.status.success(), "{}", text(&out));
    let shown = text(&lotar_in(fixtures.get_temp_path()).output_of(&["show", "ALPH-1"]));
    assert!(shown.contains("help"), "{shown}");

    // Real requests still work, also after global options.
    assert!(text(&lotar_in(fixtures.get_temp_path()).output_of(&["--version"])).contains("lotar "));
    assert!(text(&lotar_in(fixtures.get_temp_path()).output_of(&["-p", "ALPH", "list", "--help"])).contains("lotar list"));
    assert!(text(&lotar_in(fixtures.get_temp_path()).output_of(&["ls", "--help"])).contains("lotar list"));
    assert!(text(&lotar_in(fixtures.get_temp_path()).output_of(&["help", "add"])).contains("lotar add"));
    let stats = lotar_in(fixtures.get_temp_path()).output_of(&["stats"]);
    assert!(stats.status.success() && text(&stats).contains("lotar stats"));
}

#[test]
fn dash_leading_values_are_not_global_flags() {
    let fixtures = TestFixtures::new();
    assert!(lotar_in(fixtures.get_temp_path()).output_of(&["add", "one", "-p", "ALPH"]).status.success());
    for args in [
        &["comment", "ALPH-1", "-m", "-lower the timeout"][..],
        &["comment", "ALPH-1", "-m", "-fix: flaky test"],
        &["add", "Title", "--description", "-f flag broken"],
        &["edit", "ALPH-1", "--title", "-fix title"],
    ] {
        let out = lotar_in(fixtures.get_temp_path()).output_of(args);
        assert!(out.status.success(), "{args:?}: {}", text(&out));
    }
    let out = lotar_in(fixtures.get_temp_path()).output_of(&["-fjson", "list"]);
    assert!(String::from_utf8_lossy(&out.stdout).trim_start().starts_with('{'));
}

#[test]
fn help_flag_asks_clap_which_commands_exist() {
    // DEV-1181: `<command> --help` shows that command's page when clap knows
    // the command or alias, else the overview; `help <unknown>` still errors.
    let fixtures = TestFixtures::new();
    for (args, expected) in [(&["ls", "--help"][..], "lotar list"), (&["usage", "--help"], "lotar usage"), (&["nosuchcmd", "--help"], "LoTaR Overview")] {
        let out = lotar_in(fixtures.get_temp_path()).output_of(args);
        assert!(text(&out).contains(expected), "{args:?}: {}", text(&out));
    }
    let out = lotar_in(fixtures.get_temp_path()).output_of(&["help", "nosuchcmd"]);
    assert!(text(&out).contains("No help available for command 'nosuchcmd'"), "{}", text(&out));
}
