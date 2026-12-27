//! DEV-2118: `config normalize` dropped every comment of a config file, also
//! the sync example `init` had just written, without saying so.

use crate::common::cli::silent_in;
use serde_json::Value;
use std::fs;
use std::path::Path;
use std::process::Output;
use tempfile::TempDir;

const WOULD_DROP: &str = "Would drop the comments from ";
const DROPPED: &str = "Dropped the comments from ";

fn run(dir: &Path, args: &[&str]) -> Output {
    let mut cmd = silent_in(dir);
    for var in ["LOTAR_TASKS_DIR", "LOTAR_WORKSPACE_ROOT", "LOTAR_PROJECT", "LOTAR_DEFAULT_PROJECT"] {
        cmd.env_remove(var);
    }
    let output = cmd.args(args).output().unwrap();
    assert!(output.status.success(), "{args:?}: {output:?}");
    output
}

fn warnings(dir: &Path, args: &[&str]) -> String {
    String::from_utf8(run(dir, args).stderr).unwrap()
}

/// `drops_comments` of each file in the JSON preview.
fn drops_comments(dir: &Path) -> Vec<bool> {
    let json: Value = serde_json::from_slice(&run(dir, &["--format=json", "config", "normalize"]).stdout).unwrap();
    json["files"].as_array().unwrap().iter().map(|file| file["drops_comments"].as_bool().unwrap()).collect()
}

#[test]
fn the_sync_example_of_init_is_named_before_and_after_it_goes() {
    let tmp = TempDir::new().unwrap();
    let dir = tmp.path();
    run(dir, &["init", "--project=Demo", "--prefix=DEM", "--workflow=jira"]);
    let config = dir.join(".tasks/DEM/config.yml");
    assert!(fs::read_to_string(&config).unwrap().contains("# "));

    let preview = warnings(dir, &["config", "normalize"]);
    assert_eq!(preview.matches(WOULD_DROP).count(), 1, "{preview}");
    assert!(preview.contains(&format!("{WOULD_DROP}project:DEM")), "{preview}");
    assert_eq!(drops_comments(dir), [false, true]);

    let written = warnings(dir, &["config", "normalize", "--write"]);
    assert_eq!(written.matches(DROPPED).count(), 1, "{written}");
    assert!(written.contains(&format!("{DROPPED}project:DEM")), "{written}");
    assert!(!fs::read_to_string(&config).unwrap().contains('#'));

    let again = warnings(dir, &["config", "normalize", "--write"]);
    assert!(!again.contains("comments"), "{again}");
}

#[test]
fn json_output_of_a_write_stays_json() {
    let tmp = TempDir::new().unwrap();
    fs::create_dir_all(tmp.path().join(".tasks")).unwrap();
    fs::write(tmp.path().join(".tasks/config.yml"), "default_project: APP # mine\n").unwrap();
    let output = run(tmp.path(), &["--format=json", "config", "normalize", "--write"]);
    for line in String::from_utf8(output.stdout).unwrap().lines() {
        serde_json::from_str::<Value>(line).unwrap_or_else(|e| panic!("{e}: {line}"));
    }
    assert!(String::from_utf8(output.stderr).unwrap().contains(&format!("{DROPPED}global")));
}

/// Neither a `#` in a value nor the comment lotar writes itself is a loss.
#[test]
fn a_file_that_loses_no_comment_gets_no_warning() {
    let tmp = TempDir::new().unwrap();
    let dir = tmp.path();
    let config = dir.join(".tasks/config.yml");
    fs::create_dir_all(dir.join(".tasks")).unwrap();

    let color = "default_project: APP\nissue_tags: [bug, { name: ui, color: '#0ea5e9' }, \"a # b\", c#d]\n";
    fs::write(&config, color).unwrap();
    assert_eq!(drops_comments(dir), [false]);
    let written = warnings(dir, &["config", "normalize", "--write"]);
    assert!(!written.contains("comments"), "{written}");
    assert_ne!(fs::read_to_string(&config).unwrap(), color, "nothing was rewritten");

    fs::write(&config, "{}\n").unwrap();
    run(dir, &["config", "normalize", "--write"]);
    let defaults = fs::read_to_string(&config).unwrap();
    assert!(defaults.starts_with('#'), "{defaults}");
    fs::write(&config, format!("{defaults}\n")).unwrap();
    assert!(!warnings(dir, &["config", "normalize", "--write"]).contains("comments"));
    assert_eq!(fs::read_to_string(&config).unwrap(), defaults);
}
