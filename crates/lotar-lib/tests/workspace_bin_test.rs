//! `common::stale_bin_reason`: a `lotar` binary older than its sources fails
//! the tests that run it instead of running old code (DEV-1255).

use crate::common::stale_bin_reason;
use std::fs::{self, File};
use std::path::Path;
use std::time::{Duration, SystemTime};

fn set_mtime(path: &Path, time: SystemTime) {
    File::options().write(true).open(path).unwrap().set_modified(time).unwrap();
}

/// A fake `lotar` with dep-info naming `output` as the built file, and one
/// source input changed at `source_time`, the binary built at `built`.
fn fake_build(dir: &Path, output: &Path, built: SystemTime, source_time: SystemTime) -> std::path::PathBuf {
    let bin = dir.join("lotar");
    let source = dir.join("src dir").join("main.rs");
    fs::create_dir_all(source.parent().unwrap()).unwrap();
    fs::write(&source, "fn main() {}").unwrap();
    fs::write(&bin, "binary").unwrap();
    let escape = |path: &Path| path.display().to_string().replace(' ', "\\ ");
    fs::write(bin.with_extension("d"), format!("{}: {}\n", escape(output), escape(&source))).unwrap();
    set_mtime(&source, source_time);
    set_mtime(&bin, built);
    bin
}

#[test]
fn a_binary_built_after_its_sources_is_current() {
    let dir = tempfile::tempdir().unwrap();
    let now = SystemTime::now();
    let bin = fake_build(dir.path(), &dir.path().join("lotar"), now, now - Duration::from_secs(60));
    assert_eq!(stale_bin_reason(&bin, dir.path()), None);
}

#[test]
fn a_source_changed_after_the_build_makes_the_binary_stale() {
    let dir = tempfile::tempdir().unwrap();
    let now = SystemTime::now();
    let bin = fake_build(dir.path(), &dir.path().join("lotar"), now - Duration::from_secs(60), now);
    let reason = stale_bin_reason(&bin, dir.path()).expect("stale");
    assert!(reason.contains("main.rs changed after it was built"), "{reason}");
}

/// A checkout whose `target/` was cloned from `main`: the dep-info next to its
/// `lotar` still names `main`'s files, which a test build doesn't rewrite.
fn cloned_target(dir: &Path, built: SystemTime, source_time: SystemTime) -> std::path::PathBuf {
    let main = dir.join("main");
    let job = dir.join("job");
    let main_bin = fake_build(&main, &main.join("lotar"), built, built - Duration::from_secs(60));
    let job_bin = fake_build(&job, &job.join("lotar"), built, source_time);
    fs::copy(main_bin.with_extension("d"), job_bin.with_extension("d")).unwrap();
    job_bin
}

#[test]
fn a_binary_built_here_next_to_cloned_dep_info_is_current() {
    let dir = tempfile::tempdir().unwrap();
    let now = SystemTime::now();
    let bin = cloned_target(dir.path(), now, now - Duration::from_secs(60));
    assert_eq!(stale_bin_reason(&bin, &dir.path().join("job")), None);
}

#[test]
fn a_cloned_binary_older_than_this_checkout_is_stale() {
    let dir = tempfile::tempdir().unwrap();
    let now = SystemTime::now();
    let bin = cloned_target(dir.path(), now - Duration::from_secs(60), now);
    let job = dir.path().join("job");
    let reason = stale_bin_reason(&bin, &job).expect("stale");
    let source = job.join("src dir").join("main.rs");
    assert_eq!(reason, format!("{} changed after it was built", source.display()));
}

#[test]
fn a_binary_built_from_files_this_checkout_lacks_is_stale() {
    let dir = tempfile::tempdir().unwrap();
    let now = SystemTime::now();
    let bin = cloned_target(dir.path(), now, now - Duration::from_secs(60));
    let reason = stale_bin_reason(&bin, &dir.path().join("empty")).expect("stale");
    assert!(reason.contains("in another checkout"), "{reason}");
}

#[test]
fn a_binary_without_dep_info_is_not_judged() {
    let dir = tempfile::tempdir().unwrap();
    let bin = dir.path().join("lotar");
    fs::write(&bin, "binary").unwrap();
    assert_eq!(stale_bin_reason(&bin, dir.path()), None);
}
