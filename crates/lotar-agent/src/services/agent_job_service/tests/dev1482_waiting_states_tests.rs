use super::ticket_waits_for_a_person;

fn workspace(waiting: &str) -> tempfile::TempDir {
    let tmp = tempfile::tempdir().unwrap();
    let tasks = tmp.path().join(".tasks");
    std::fs::create_dir_all(tasks.join("PX")).unwrap();
    std::fs::write(tasks.join("config.yml"), format!("issue:\n  states: [Todo, NeedsAnswer, HelpNeeded, Done]\n{waiting}")).unwrap();
    for (num, status) in [(1, "NeedsAnswer"), (2, "HelpNeeded")] {
        std::fs::write(
            tasks.join("PX").join(format!("{num}.yml")),
            format!("title: t{num}\nstatus: {status}\npriority: medium\ntype: task\ncreated: 2026-01-01T00:00:00Z\nmodified: 2026-01-01T00:00:00Z\n"),
        )
        .unwrap();
    }
    tmp
}

/// DEV-1482: a ticket waits for a person in the statuses its project's
/// `issue.waiting_states` lists, not in one named HelpNeeded.
#[test]
fn a_ticket_waits_for_a_person_in_its_configured_waiting_states() {
    let tmp = workspace("  waiting_states: [NeedsAnswer]\n");
    let tasks = tmp.path().join(".tasks");
    assert_eq!(ticket_waits_for_a_person(&tasks, "PX-1").as_deref(), Some("is NeedsAnswer"));
    assert_eq!(ticket_waits_for_a_person(&tasks, "PX-2"), None, "HelpNeeded isn't configured as waiting");

    let unset = workspace("");
    assert_eq!(ticket_waits_for_a_person(&unset.path().join(".tasks"), "PX-1"), None, "nothing waits without waiting_states");
}
