//! DEV-1332: reading one task, or listing by status, parses only the task
//! files it returns; the fields it needs of the others (who names a parent,
//! a child's status) come from the persistent task index. Each check starts
//! like a new process: the in-memory parse cache is cleared first.

use lotar::api_types::TaskListFilter;
use lotar::services::task_service::TaskService;
use lotar::storage::manager::Storage;
use lotar::storage::search::StorageSearch;
use lotar::storage::task::parse_count;
use lotar::types::TaskStatus;
use std::path::{Path, PathBuf};

/// `count` tasks in project EP: EP-1 an Epic listing EP-2 as its child,
/// EP-2 and EP-3 naming EP-1 as their parent, the rest alternating Todo and
/// Done (even numbers Done).
fn workspace(count: u32) -> (tempfile::TempDir, PathBuf) {
    let tmp = tempfile::tempdir().unwrap();
    let tasks = tmp.path().join(".tasks");
    std::fs::create_dir_all(tasks.join("EP")).unwrap();
    std::fs::write(tasks.join("config.yml"), "default:\n  project: EP\nissue:\n  states: [Todo, InProgress, Done]\n  types: [Feature, Epic]\n").unwrap();
    for n in 1..=count {
        let (kind, status, rel) = match n {
            1 => ("Epic", "Todo", "relationships:\n  children: [EP-2]\n"),
            2 | 3 => ("Feature", "Todo", "relationships:\n  parent: EP-1\n"),
            _ if n % 2 == 0 => ("Feature", "Done", ""),
            _ => ("Feature", "Todo", ""),
        };
        std::fs::write(
            tasks.join(format!("EP/{n}.yml")),
            format!("title: Task {n}\nstatus: {status}\npriority: Medium\ntype: {kind}\ncreated: 2026-11-01T00:00:00Z\n{rel}"),
        )
        .unwrap();
    }
    (tmp, tasks)
}

/// Files changed less than two seconds before they are indexed are read
/// again next time; let the fixtures age past that.
fn age_fixtures() {
    std::thread::sleep(std::time::Duration::from_millis(2_100));
}

/// Task files parsed by `read`, after forgetting every earlier parse.
fn parses<T>(read: impl FnOnce() -> T) -> (usize, T) {
    StorageSearch::clear_parse_cache();
    let before = parse_count();
    let out = read();
    (parse_count() - before, out)
}

fn children(tasks: &Path) -> Vec<(String, String)> {
    let storage = Storage::open_read_only(tasks);
    let epic = TaskService::get(&storage, "EP-1", None).unwrap();
    let progress = epic.child_progress.expect("EP-1 has children");
    progress.children.into_iter().map(|child| (child.id, child.status.as_str().to_string())).collect()
}

#[test]
fn show_parses_as_many_tasks_at_300_as_at_30() {
    let (_small, small) = workspace(30);
    let (_large, large) = workspace(300);
    age_fixtures();
    let mut counts = Vec::new();
    for tasks in [&small, &large] {
        children(tasks); // builds the index
        let (parsed, listed) = parses(|| children(tasks));
        assert_eq!(listed, vec![("EP-2".to_string(), "Todo".to_string()), ("EP-3".to_string(), "Todo".to_string())]);
        counts.push(parsed);
    }
    assert_eq!(counts[0], counts[1], "parses at 30 and 300 tasks");
    assert!(counts[0] <= 2, "show parsed {} task files", counts[0]);
}

#[test]
fn an_edit_is_seen_even_with_the_same_size_and_modification_time() {
    let (_tmp, tasks) = workspace(10);
    age_fixtures();
    children(&tasks);
    let file = tasks.join("EP/2.yml");
    let modified = std::fs::metadata(&file).unwrap().modified().unwrap();
    let content = std::fs::read_to_string(&file).unwrap().replace("status: Todo", "status: Done");
    std::fs::write(&file, content).unwrap();
    std::fs::File::options().write(true).open(&file).unwrap().set_modified(modified).unwrap();
    // Past the racy window, only the change time tells the edit apart.
    age_fixtures();

    let (_, listed) = parses(|| children(&tasks));
    assert_eq!(listed[0], ("EP-2".to_string(), "Done".to_string()));

    // A corrupt index is rebuilt, not trusted.
    let index_dir = PathBuf::from(std::env::var("LOTAR_TASK_INDEX_DIR").unwrap());
    for entry in std::fs::read_dir(&index_dir).unwrap().flatten() {
        if entry.path().extension().is_some_and(|ext| ext == "json") {
            std::fs::write(entry.path(), b"{not json").unwrap();
        }
    }
    let (_, listed) = parses(|| children(&tasks));
    assert_eq!(listed, vec![("EP-2".to_string(), "Done".to_string()), ("EP-3".to_string(), "Todo".to_string())]);
}

#[test]
fn a_status_filter_parses_only_the_matching_tasks() {
    let (_tmp, tasks) = workspace(100);
    age_fixtures();
    let storage = Storage::open_read_only(&tasks);
    let filter = TaskListFilter { status: vec![TaskStatus::new("Done")], ..TaskListFilter::default() };
    TaskService::list(&storage, &filter);
    let (parsed, done) = parses(|| TaskService::list(&storage, &filter));
    assert_eq!(done.len(), 49, "EP-4 to EP-100, even numbers");
    assert!(done.iter().all(|(_, task)| task.status.as_str() == "Done"));
    assert_eq!(parsed, done.len());
}
