//! DEV-1025: a comment lotar's automation repeats within a day is left out,
//! so a loop that runs every few minutes can't grow a ticket without limit.
//! Included from `task_service.rs` via `#[path]`.

use super::*;

const WAITS: &str = "The @fix job waits for its open prerequisites: SC-2. It starts once they are done.";

/// SC-1 with `comments` (YAML list items) in a fresh workspace.
fn workspace(comments: &str) -> (tempfile::TempDir, std::path::PathBuf) {
    let tmp = tempfile::tempdir().unwrap();
    let tasks = tmp.path().join(".tasks");
    std::fs::create_dir_all(tasks.join("SC")).unwrap();
    std::fs::write(tasks.join("config.yml"), "default:\n  project: SC\nissue:\n  states: [Todo, InProgress, Done]\n").unwrap();
    std::fs::write(tasks.join("SC/1.yml"), format!("title: One\nstatus: Todo\npriority: Medium\ntype: Feature\ncreated: 2026-07-01T00:00:00Z\n{comments}"))
        .unwrap();
    (tmp, tasks)
}

/// An `automation` comment with `WAITS` dated `date`.
fn earlier(date: &str) -> String {
    format!("comments:\n- date: '{date}'\n  author: automation\n  text: '{WAITS}'\n")
}

fn count(storage: &Storage) -> usize {
    TaskService::get(storage, "SC-1", None).unwrap().comments.len()
}

#[test]
fn a_repeat_within_a_day_writes_nothing() {
    let (_tmp, tasks) = workspace("");
    let file = tasks.join("SC/1.yml");
    let mut storage = Storage::new(&tasks);
    TaskService::add_comment_with_context(&mut storage, "SC-1", WAITS, CommentContext::automation()).unwrap();
    TaskService::add_comment_with_context(&mut storage, "SC-1", "Answer: retry", CommentContext::default()).unwrap();
    let before = std::fs::read_to_string(&file).unwrap();

    let dto = TaskService::add_comment_with_context(&mut storage, "SC-1", WAITS, CommentContext::automation()).unwrap();
    assert_eq!(dto.comments.len(), 2);
    assert_eq!(std::fs::read_to_string(&file).unwrap(), before, "no comment, history entry or modified time");

    TaskService::add_comment_with_context(&mut storage, "SC-1", "The @fix job waits for its open prerequisites: SC-3.", CommentContext::automation()).unwrap();
    assert_eq!(count(&storage), 3, "different text is added");
}

#[test]
fn old_future_unreadable_and_deleted_copies_dont_count() {
    let future = time::Rfc3339::to_rfc3339(&Timestamp::now().checked_add(time::days(30)).unwrap());
    for date in ["2026-07-02T00:00:00Z", future.as_str(), "not a date"] {
        let (_tmp, tasks) = workspace(&earlier(date));
        let mut storage = Storage::new(&tasks);
        TaskService::add_comment_with_context(&mut storage, "SC-1", WAITS, CommentContext::automation()).unwrap();
        assert_eq!(count(&storage), 2, "an earlier copy dated {date} doesn't count");
    }

    let (_tmp, tasks) = workspace("");
    let mut storage = Storage::new(&tasks);
    TaskService::add_comment_with_context(&mut storage, "SC-1", WAITS, CommentContext::automation()).unwrap();
    TaskService::delete_comment_with_receipt(&mut storage, "SC-1", 0).unwrap();
    TaskService::add_comment_with_context(&mut storage, "SC-1", WAITS, CommentContext::automation()).unwrap();
    assert_eq!(count(&storage), 2, "a deleted copy doesn't count");
}

#[test]
fn other_authors_and_scripts_always_comment() {
    let (_tmp, tasks) = workspace("");
    let mut storage = Storage::new(&tasks);
    TaskService::add_comment_with_context(&mut storage, "SC-1", WAITS, CommentContext::automation()).unwrap();
    // Scripts comment as automation through the CLI, and people repeat themselves on purpose.
    let script = CommentContext { actor_override: Some("automation".into()), ..CommentContext::default() };
    TaskService::add_comment_with_context(&mut storage, "SC-1", WAITS, script).unwrap();
    let person = || CommentContext { actor_override: Some("mallox".into()), ..CommentContext::default() };
    TaskService::add_comment_with_context(&mut storage, "SC-1", "retry", person()).unwrap();
    TaskService::add_comment_with_context(&mut storage, "SC-1", "retry", person()).unwrap();
    assert_eq!(count(&storage), 4);
}
