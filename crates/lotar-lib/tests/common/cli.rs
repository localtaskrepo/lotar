//! Start the `lotar` binary from a test and check what it did (DEV-1219).
//!
//! A test file builds the command with the env it needs (`lotar_in`,
//! `queue_lotar`, plus its own `.env(...)`), then runs it through [`Run`].

use serde_json::Value;
use std::path::Path;
use std::process::Output;

/// `lotar` with the child defaults of [`super::lotar_cmd`], started in `dir`.
pub fn lotar_in(dir: impl AsRef<Path>) -> assert_cmd::Command {
    let mut cmd = super::lotar_cmd().expect("binary 'lotar' not found");
    cmd.current_dir(dir);
    cmd
}

/// [`lotar_in`] with `LOTAR_TEST_SILENT=1`: no non-essential warnings.
pub fn silent_in(dir: impl AsRef<Path>) -> assert_cmd::Command {
    let mut cmd = lotar_in(dir);
    cmd.env("LOTAR_TEST_SILENT", "1");
    cmd
}

/// `lotar` in `root` as the queue tests start it: jobs queue in `queue`,
/// comments come from `tester`, no warnings. The test process disables the
/// queue worker; a test that needs one removes
/// `LOTAR_AGENT_QUEUE_DISABLE_WORKER` from the command.
pub fn queue_lotar(root: impl AsRef<Path>, queue: impl AsRef<Path>) -> std::process::Command {
    let mut cmd = std::process::Command::new(super::lotar_bin());
    cmd.current_dir(root)
        .env_remove("RUST_TEST_THREADS")
        .env("LOTAR_IGNORE_HOME_CONFIG", "1")
        .env("LOTAR_AGENT_QUEUE_DIR", queue.as_ref())
        .env("LOTAR_DEFAULT_REPORTER", "tester")
        .env("LOTAR_TEST_SILENT", "1");
    cmd
}

fn text_of(out: &Output) -> String {
    format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr))
}

/// Run a prepared command with `args` and check the result. Each method
/// panics with the args and what the command printed when it fails.
pub trait Run {
    /// The output, whether the command succeeded or not.
    fn output_of(&mut self, args: &[&str]) -> Output;

    /// Stdout of a successful run.
    fn stdout_ok(&mut self, args: &[&str]) -> String {
        let out = self.output_of(args);
        assert!(out.status.success(), "lotar {args:?} failed:\n{}", text_of(&out));
        String::from_utf8_lossy(&out.stdout).into_owned()
    }

    /// Whether the run succeeded, and its stdout followed by its stderr.
    fn text(&mut self, args: &[&str]) -> (bool, String) {
        let out = self.output_of(args);
        (out.status.success(), text_of(&out))
    }

    /// Stdout followed by stderr of a successful run.
    fn text_ok(&mut self, args: &[&str]) -> String {
        let (ok, text) = self.text(args);
        assert!(ok, "lotar {args:?} failed:\n{text}");
        text
    }

    /// The output of a successful run.
    fn succeeds(&mut self, args: &[&str]) -> Output {
        let out = self.output_of(args);
        assert!(out.status.success(), "lotar {args:?} failed:\n{}", text_of(&out));
        out
    }

    /// Stdout of a successful run, parsed as JSON.
    fn json_ok(&mut self, args: &[&str]) -> Value {
        let stdout = self.stdout_ok(args);
        serde_json::from_str(&stdout).unwrap_or_else(|err| panic!("lotar {args:?} printed no JSON: {err}; raw: {stdout}"))
    }
}

impl Run for assert_cmd::Command {
    fn output_of(&mut self, args: &[&str]) -> Output {
        self.args(args).output().expect("run lotar")
    }
}

impl Run for std::process::Command {
    fn output_of(&mut self, args: &[&str]) -> Output {
        self.args(args).output().expect("run lotar")
    }
}
