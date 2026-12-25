use predicates::prelude::*;
use std::fs;
use std::io::Read;
use std::process::Stdio;

use crate::common;

#[test]
fn completions_generate_can_write_file_and_print() {
    let fixtures = common::TestFixtures::new();
    let target_path = fixtures.temp_dir.path().join("generated-completions").join("lotar.bash");

    let mut cmd = common::cargo_bin_in(&fixtures);
    cmd.args(["completions", "generate", "--shell", "bash", "--output", target_path.to_str().expect("valid utf-8 path"), "--print"])
        .assert()
        .success()
        .stdout(predicate::str::contains("✅").and(predicate::str::contains("complete -F")));

    let generated = fs::read_to_string(&target_path).expect("completion file created");
    assert!(generated.contains("complete -F"), "generated completion should contain bash function registration");
}

#[test]
fn completions_install_honors_xdg_paths() {
    let fixtures = common::TestFixtures::new();
    let home = fixtures.temp_dir.path().join("home");
    let xdg_home = home.join("xdg");
    fs::create_dir_all(&xdg_home).expect("create xdg directory");

    let expected_path = xdg_home.join("bash-completion/completions/lotar");

    let mut cmd = common::cargo_bin_in(&fixtures);
    cmd.env("HOME", &home)
        .env("XDG_DATA_HOME", &xdg_home)
        .args(["completions", "install", "--shell", "bash"])
        .assert()
        .success()
        .stdout(predicate::str::contains("Installed bash completion"));

    let contents = fs::read_to_string(&expected_path).unwrap_or_else(|_| panic!("expected completion at {}", expected_path.display()));
    assert!(contents.contains("complete -F"), "installed completion should contain bash function registration");
}

#[test]
fn completions_without_subcommand_lists_actions() {
    let fixtures = common::TestFixtures::new();

    let mut cmd = common::cargo_bin_in(&fixtures);
    cmd.args(["completions"]) // no subcommand
        .assert()
        .success()
        .stdout(
            predicate::str::contains("Available completions subcommands").and(predicate::str::contains("generate")).and(predicate::str::contains("install")),
        )
        .stderr(predicate::str::is_empty());
}

#[test]
fn completions_generate_ends_quietly_when_the_reader_closes_the_pipe() {
    let fixtures = common::TestFixtures::new();

    for shell in ["bash", "zsh", "fish", "powershell", "elvish"] {
        let mut child = std::process::Command::new(common::lotar_bin())
            .current_dir(fixtures.temp_dir.path())
            .args(["completions", "generate", "--shell", shell])
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("start lotar");

        // The scripts are larger than a pipe's buffer, so lotar is still writing when the reader goes away.
        let mut stdout = child.stdout.take().expect("piped stdout");
        stdout.read_exact(&mut [0; 16]).expect("first bytes of the script");
        drop(stdout);

        let output = child.wait_with_output().expect("wait for lotar");
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert_eq!(output.status.code(), Some(0), "{shell}: {stderr}");
        assert_eq!(stderr, "", "{shell}");
    }
}

/// Runs lotar with a file size limit of one block, so that writing a completion script fails part way.
#[cfg(unix)]
fn run_with_file_size_limit(fixtures: &common::TestFixtures, args: &[&str]) -> std::process::Output {
    std::process::Command::new("sh")
        .args(["-c", "trap '' XFSZ; ulimit -f 1; exec \"$0\" \"$@\""])
        .arg(common::lotar_bin())
        .args(args)
        .current_dir(fixtures.temp_dir.path())
        .env("HOME", fixtures.temp_dir.path())
        .env("XDG_DATA_HOME", fixtures.temp_dir.path().join("xdg"))
        .output()
        .expect("run lotar")
}

#[cfg(unix)]
#[test]
fn completions_report_a_failed_file_write_as_an_error() {
    let fixtures = common::TestFixtures::new();
    let file = fixtures.temp_dir.path().join("lotar.bash");
    let directory = fixtures.temp_dir.path().join("scripts");
    fs::create_dir_all(&directory).expect("create output directory");
    let file = file.to_str().expect("valid utf-8 path");
    let directory = directory.to_str().expect("valid utf-8 path");

    for (args, message) in [
        (vec!["completions", "generate", "--shell", "bash", "--output", file], "Failed to write completion: "),
        (vec!["completions", "generate", "--shell", "bash", "--output", directory], "Failed to write completion: "),
        (vec!["completions", "install", "--shell", "bash"], "Failed to install bash completion: "),
    ] {
        let output = run_with_file_size_limit(&fixtures, &args);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert_eq!(output.status.code(), Some(1), "{args:?}: {stderr}");
        assert!(stderr.contains(message), "{args:?}: {stderr}");
        assert!(!stderr.contains("panicked"), "{args:?}: {stderr}");
    }
}
