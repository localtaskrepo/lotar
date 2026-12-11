//! DEV-1336: project stats come from the persistent task index; a call on
//! unchanged task files parses none of them. Each check starts like a new
//! process: the in-memory parse cache is cleared first.

use lotar::services::project_service::ProjectService;
use lotar::storage::manager::Storage;
use lotar::storage::search::StorageSearch;
use lotar::storage::task::parse_count;
use std::path::PathBuf;

/// `count` tasks in project ST, even numbers Done, odd ones Todo; every
/// third tagged `ui`, all tagged `backend`. Task 5 holds the newest
/// timestamp in a comment, task 7 in its history.
fn workspace(count: u32) -> (tempfile::TempDir, PathBuf) {
    let tmp = tempfile::tempdir().unwrap();
    let tasks = tmp.path().join(".tasks");
    std::fs::create_dir_all(tasks.join("ST")).unwrap();
    std::fs::write(tasks.join("config.yml"), "default:\n  project: ST\nissue:\n  states: [Todo, InProgress, Done]\n").unwrap();
    for n in 1..=count {
        let status = if n % 2 == 0 { "Done" } else { "Todo" };
        let tags = if n % 3 == 0 { "[backend, ui]" } else { "[backend]" };
        let extra = match n {
            5 => "comments:\n  - date: 2026-12-03T09:00:00Z\n    text: latest comment\n",
            7 => "history:\n  - at: 2026-12-02T09:00:00Z\n    changes:\n      - field: status\n        old: Todo\n        new: Todo\n",
            _ => "",
        };
        std::fs::write(
            tasks.join(format!("ST/{n}.yml")),
            format!(
                "title: Task {n}\nstatus: {status}\npriority: Medium\ntype: Feature\ncreated: 2026-11-01T00:00:00Z\nmodified: 2026-11-02T00:00:00Z\ntags: {tags}\n{extra}"
            ),
        )
        .unwrap();
    }
    (tmp, tasks)
}

#[test]
fn stats_parse_no_task_file_once_indexed() {
    let (_tmp, tasks) = workspace(120);
    // Files changed less than two seconds before they are indexed are read
    // again next time.
    std::thread::sleep(std::time::Duration::from_millis(2_100));
    let storage = Storage::open_read_only(&tasks);
    let first = ProjectService::stats(&storage, "ST");

    StorageSearch::clear_parse_cache();
    let before = parse_count();
    let stats = ProjectService::stats(&storage, "ST");
    assert_eq!(parse_count() - before, 0, "stats parsed task files on a warm index");

    assert_eq!(stats.open_count, 60);
    assert_eq!(stats.done_count, 60);
    assert_eq!(stats.tags_top, vec!["backend".to_string(), "ui".to_string()]);
    let latest = lotar::utils::time::parse_rfc3339(stats.recent_modified.as_deref().unwrap()).unwrap();
    assert_eq!(latest, lotar::utils::time::parse_rfc3339("2026-12-03T09:00:00Z").unwrap());
    assert_eq!((first.open_count, first.done_count, first.recent_modified), (stats.open_count, stats.done_count, stats.recent_modified));
}

#[test]
fn stats_see_an_edit_after_indexing() {
    let (_tmp, tasks) = workspace(10);
    std::thread::sleep(std::time::Duration::from_millis(2_100));
    let storage = Storage::open_read_only(&tasks);
    assert_eq!(ProjectService::stats(&storage, "ST").done_count, 5);

    std::fs::write(
        tasks.join("ST/1.yml"),
        "title: Task 1\nstatus: Done\npriority: Medium\ntype: Feature\ncreated: 2026-11-01T00:00:00Z\nmodified: 2026-12-09T00:00:00Z\n",
    )
    .unwrap();
    let stats = ProjectService::stats(&storage, "ST");
    assert_eq!(stats.done_count, 6);
    let latest = lotar::utils::time::parse_rfc3339(stats.recent_modified.as_deref().unwrap()).unwrap();
    assert_eq!(latest, lotar::utils::time::parse_rfc3339("2026-12-09T00:00:00Z").unwrap());
}
