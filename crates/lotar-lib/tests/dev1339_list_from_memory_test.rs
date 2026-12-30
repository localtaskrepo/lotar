//! DEV-1339: a long-running process (`lotar serve`) lists tasks from its
//! in-memory parse cache. A task file whose metadata (inode, size,
//! modification and change time) is unchanged is not read again; an edited
//! one is, also when it keeps its size and modification time.

use lotar::api_types::TaskListFilter;
use lotar::services::task_service::TaskService;
use lotar::storage::manager::Storage;
use lotar::storage::search::{StorageSearch, task_file_read_count};
use lotar::storage::task_index::file_key_count;
use std::path::PathBuf;

fn workspace(count: u32) -> (tempfile::TempDir, PathBuf) {
    let tmp = tempfile::tempdir().unwrap();
    let tasks = tmp.path().join(".tasks");
    std::fs::create_dir_all(tasks.join("LM")).unwrap();
    std::fs::write(tasks.join("config.yml"), "default:\n  project: LM\nissue:\n  states: [Todo, InProgress, Done]\n  types: [Feature]\n").unwrap();
    for n in 1..=count {
        std::fs::write(
            tasks.join(format!("LM/{n}.yml")),
            format!("title: Task {n}\nstatus: Todo\npriority: Medium\ntype: Feature\ncreated: 2026-11-01T00:00:00Z\n"),
        )
        .unwrap();
    }
    (tmp, tasks)
}

/// Files changed less than two seconds before they were read are read
/// again; let the fixtures age past that.
fn age_fixtures() {
    std::thread::sleep(std::time::Duration::from_millis(2_100));
}

/// The listed tasks' statuses, and how many task files the list read.
fn list(tasks: &std::path::Path) -> (usize, Vec<(String, String)>) {
    let storage = Storage::open_read_only(tasks);
    let before = task_file_read_count();
    let listed = TaskService::list_shared(&storage, &TaskListFilter::default());
    let reads = task_file_read_count() - before;
    (reads, listed.into_iter().map(|(id, task)| (id, task.status().as_str().to_string())).collect())
}

#[test]
fn a_second_list_reads_no_unchanged_task_file() {
    let (_tmp, tasks) = workspace(50);
    StorageSearch::clear_parse_cache();
    age_fixtures();
    let (first, listed) = list(&tasks);
    assert_eq!(listed.len(), 50);
    assert!(first >= 50, "the first list reads every task file, read {first}");
    let (second, again) = list(&tasks);
    assert_eq!(again, listed);
    assert_eq!(second, 0, "the second list read {second} task files");
}

/// DEV-1346: the index lookup and the parse cache share one `stat` per file.
#[test]
fn a_list_stats_each_task_file_once() {
    let (_tmp, tasks) = workspace(50);
    StorageSearch::clear_parse_cache();
    age_fixtures();
    list(&tasks);
    let before = file_key_count();
    let (_, listed) = list(&tasks);
    assert_eq!(listed.len(), 50);
    let stats = file_key_count() - before;
    assert_eq!(stats, 50, "a list of 50 task files took {stats} stats");
}

#[test]
fn an_edit_is_listed_even_with_the_same_size_and_modification_time() {
    let (_tmp, tasks) = workspace(5);
    StorageSearch::clear_parse_cache();
    age_fixtures();
    list(&tasks);

    let file = tasks.join("LM/2.yml");
    let modified = std::fs::metadata(&file).unwrap().modified().unwrap();
    let content = std::fs::read_to_string(&file).unwrap().replace("status: Todo", "status: Done");
    std::fs::write(&file, content).unwrap();
    std::fs::File::options().write(true).open(&file).unwrap().set_modified(modified).unwrap();
    // Within the racy window: read again.
    let (_, listed) = list(&tasks);
    assert_eq!(listed[1], ("LM-2".to_string(), "Done".to_string()));

    // Past it, only the change time tells the next edit apart.
    let content = std::fs::read_to_string(&file).unwrap().replace("status: Done", "status: Todo");
    std::fs::write(&file, content).unwrap();
    std::fs::File::options().write(true).open(&file).unwrap().set_modified(modified).unwrap();
    age_fixtures();
    let (reads, listed) = list(&tasks);
    assert_eq!(listed[1], ("LM-2".to_string(), "Todo".to_string()));
    assert_eq!(reads, 1, "only the edited file is read again");
}

#[test]
fn a_replaced_or_removed_file_is_not_served_from_memory() {
    let (_tmp, tasks) = workspace(3);
    StorageSearch::clear_parse_cache();
    age_fixtures();
    list(&tasks);

    // An atomic replace (new inode), as lotar's own writes do.
    let file = tasks.join("LM/1.yml");
    let temp = tasks.join("LM/.1.yml.tmp");
    std::fs::write(&temp, std::fs::read_to_string(&file).unwrap().replace("status: Todo", "status: InProgress")).unwrap();
    std::fs::rename(&temp, &file).unwrap();
    std::fs::remove_file(tasks.join("LM/3.yml")).unwrap();
    age_fixtures();

    let (_, listed) = list(&tasks);
    assert_eq!(listed, vec![("LM-1".to_string(), "InProgress".to_string()), ("LM-2".to_string(), "Todo".to_string())]);
}
