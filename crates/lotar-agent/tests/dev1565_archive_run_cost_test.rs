//! DEV-1565: a manual run that archives tickets listed the whole project about
//! ten times per ticket, so each ticket cost more the larger the project.

use lotar_agent::services::automation_service::AutomationService;
use lotar_agent::storage::layout::entries_read;
use lotar_agent::storage::manager::Storage;
use lotar_agent::storage::task_index::file_key_count;

use crate::common;
use common::env_mutex::EnvVarGuard;

const PROJECT_SIZE: u64 = 300;

/// Folder entries read and task files `stat`ed by a run that archives the
/// first `finished` of the project's tickets.
fn archive_cost(finished: u64) -> (u64, u64) {
    let tmp = tempfile::tempdir().unwrap();
    let tasks = tmp.path().join(".tasks");
    std::fs::create_dir_all(tasks.join("SC")).unwrap();
    std::fs::write(tasks.join("config.yml"), "default:\n  project: SC\nissue:\n  states: [Todo, Done]\n").unwrap();
    std::fs::write(
        tasks.join("automation.yml"),
        "automation:\n  rules:\n    - name: Archive\n      when: { current: { status: Done } }\n      on:\n        manual:\n          archive: true\n",
    )
    .unwrap();
    for number in 1..=PROJECT_SIZE {
        let status = if number <= finished { "Done" } else { "Todo" };
        std::fs::write(tasks.join(format!("SC/{number}.yml")), format!("title: T\nstatus: {status}\ncreated: 2026-07-01T00:00:00Z\n")).unwrap();
    }
    let mut storage = Storage::new(&tasks);
    let before = (entries_read(), file_key_count());
    let report = AutomationService::run_manual(&mut storage, &["Archive".to_string()], None, false, |_| Ok(())).unwrap();
    let cost = (entries_read() - before.0, file_key_count() - before.1);

    assert!(report.entries.iter().all(|entry| entry.error.is_none()), "{:?}", report.entries);
    assert_eq!(report.entries.len() as u64, finished);
    for number in 1..=PROJECT_SIZE {
        let archived = tasks.join(format!("SC/@archive/{number}.yml"));
        assert_eq!(archived.is_file(), number <= finished, "SC-{number}");
        assert_ne!(archived.is_file(), tasks.join(format!("SC/{number}.yml")).is_file(), "SC-{number} is stored once");
        if number <= finished {
            assert!(std::fs::read_to_string(&archived).unwrap().contains("field: archived"), "SC-{number} notes the archive");
        }
    }
    cost
}

#[test]
fn archiving_more_tickets_lists_the_project_no_more_often() {
    let _env = [EnvVarGuard::set("LOTAR_IGNORE_HOME_CONFIG", "1"), EnvVarGuard::clear("LOTAR_PROJECT")];
    let one = archive_cost(1);
    let twenty = archive_cost(20);
    // Nineteen more tickets cost less than one more listing of the project.
    assert!(twenty.0 < one.0 + PROJECT_SIZE, "folder entries read: {one:?} for 1 ticket, {twenty:?} for 20");
    assert!(twenty.1 < one.1 + PROJECT_SIZE, "files checked: {one:?} for 1 ticket, {twenty:?} for 20");
}
