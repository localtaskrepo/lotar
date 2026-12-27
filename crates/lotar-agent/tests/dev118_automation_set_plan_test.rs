//! DEV-118 characterization: apply and preview (simulate) share one parsed
//! `set` plan. Apply covers every supported field and alias; preview keeps
//! the same field coverage and reports what only a real run can decide.

use lotar_agent::api_types::{TaskCreate, TaskDTO, TaskUpdate};
use lotar_agent::services::automation_service::{AutomationEvent, AutomationService};
use lotar_agent::services::task_service::TaskService;
use lotar_agent::storage::manager::Storage;
use lotar_agent::utils::{paths, time};
use std::path::{Path, PathBuf};

fn workspace() -> (tempfile::TempDir, PathBuf) {
    let tmp = tempfile::tempdir().unwrap();
    let tasks_dir = tmp.path().join(".tasks");
    std::fs::create_dir_all(&tasks_dir).unwrap();
    std::fs::write(
        paths::global_config_path(&tasks_dir),
        "default.project: TEST\nissue.states: [Todo, InProgress, Done]\nissue.types: [Feature, Bug, Chore]\nissue.priorities: [Low, Medium, High]\nauto.set_reporter: false\nauto.assign_on_status: false\n",
    )
    .unwrap();
    (tmp, tasks_dir)
}

fn set_automation(tasks_dir: &Path, rules: &str) {
    let yaml = format!("automation:\n  rules:\n{rules}");
    AutomationService::set(tasks_dir, Some("TEST"), &yaml).expect("set automation");
}

fn create_task(storage: &mut Storage, title: &str) -> TaskDTO {
    TaskService::create(
        storage,
        TaskCreate { title: title.to_string(), project: Some("TEST".to_string()), tags: vec!["seed".to_string()], ..TaskCreate::default() },
    )
    .expect("create task")
}

fn start_in_progress(storage: &mut Storage, id: &str) {
    TaskService::update(storage, id, TaskUpdate { status: Some("InProgress".to_string()), ..TaskUpdate::default() }).expect("update task");
}

const ALL_FIELDS_RULE: &str = "    - name: set-everything\n      when: {status: InProgress}\n      on:\n        updated:\n          set:\n            status: Done\n            priority: high\n            type: bug\n            title: \"Renamed ${{ticket.title}}\"\n            description: \"was ${{ticket.status}}\"\n            due_date: \"2026-12-01\"\n            effort: 3h\n            assignee: alice\n            reporter: bob\n            labels: [Alpha, beta]\n            custom_fields:\n              team: core\n";

#[test]
fn apply_sets_every_supported_field_with_templates_and_labels_alias() {
    let (_tmp, tasks_dir) = workspace();
    let mut storage = Storage::new(&tasks_dir);
    let task = create_task(&mut storage, "Plan");
    set_automation(&tasks_dir, ALL_FIELDS_RULE);

    start_in_progress(&mut storage, &task.id);

    let after = TaskService::get(&storage, &task.id, None).unwrap();
    assert_eq!(after.status.to_string(), "Done");
    assert_eq!(after.priority.to_string(), "High");
    assert_eq!(after.task_type.to_string(), "Bug");
    assert_eq!(after.title, "Renamed Plan");
    assert_eq!(after.description.as_deref(), Some("was InProgress"));
    assert!(after.due_date.as_deref().unwrap_or("").starts_with("2026-12-01"));
    assert_eq!(after.effort.as_deref(), Some("3.00h"));
    assert_eq!(after.assignee.as_deref(), Some("alice"));
    assert_eq!(after.reporter.as_deref(), Some("bob"));
    assert_eq!(after.tags, vec!["Alpha".to_string(), "beta".to_string()]);
    assert_eq!(after.custom_fields.get("team").map(lotar_agent::types::custom_value_to_string), Some("core".to_string()));
}

#[test]
fn apply_prefers_tags_over_labels_and_skips_unknown_enums() {
    let (_tmp, tasks_dir) = workspace();
    let mut storage = Storage::new(&tasks_dir);
    let task = create_task(&mut storage, "Precedence");
    set_automation(
        &tasks_dir,
        "    - name: mixed\n      when: {status: InProgress}\n      on:\n        updated:\n          set:\n            priority: urgent\n            type: epic\n            effort: inf\n            tags: [from-tags]\n            labels: [from-labels]\n",
    );

    start_in_progress(&mut storage, &task.id);

    let after = TaskService::get(&storage, &task.id, None).unwrap();
    assert_eq!(after.tags, vec!["from-tags".to_string()]);
    assert_eq!(after.priority.to_string(), task.priority.to_string());
    assert_eq!(after.task_type.to_string(), task.task_type.to_string());
    assert_eq!(after.status.to_string(), "InProgress");
    assert_eq!(after.effort, None);
    // The ticket says what didn't change (DEV-1452).
    let comments: Vec<&str> = after.comments.iter().map(|c| c.text.as_str()).collect();
    for expected in ["didn't set priority 'urgent'", "didn't set type 'epic'", "didn't set effort 'inf'"] {
        assert!(comments.iter().any(|c| c.contains(expected) && c.contains("'mixed'")), "missing {expected:?} in {comments:?}");
    }
}

/// DEV-1789: values that would be saved as another effort than written.
#[test]
fn apply_skips_an_effort_that_would_be_saved_as_another_value() {
    for effort in ["+1h", "1 2", "0.004h", "0.001", "1h30m"] {
        let (_tmp, tasks_dir) = workspace();
        let mut storage = Storage::new(&tasks_dir);
        let task = create_task(&mut storage, "Estimate");
        TaskService::update(&mut storage, &task.id, TaskUpdate { effort: Some("1.5h".to_string()), ..TaskUpdate::default() }).unwrap();
        set_automation(
            &tasks_dir,
            &format!(
                "    - name: estimate\n      when: {{status: InProgress}}\n      on:\n        updated:\n          set:\n            effort: \"{effort}\"\n"
            ),
        );

        start_in_progress(&mut storage, &task.id);

        let after = TaskService::get(&storage, &task.id, None).unwrap();
        assert_eq!(after.effort.as_deref(), Some("1.50h"), "{effort}");
        let expected = format!("didn't set effort '{effort}'");
        assert!(after.comments.iter().any(|comment| comment.text.contains(&expected)), "{effort}: {:?}", after.comments);
    }
}

#[test]
fn preview_matches_apply_for_every_set_field() {
    // Preview on one workspace, real apply on an identical one.
    let (_preview_tmp, preview_dir) = workspace();
    let mut preview_storage = Storage::new(&preview_dir);
    let task = create_task(&mut preview_storage, "Plan");
    start_in_progress(&mut preview_storage, &task.id);
    set_automation(&preview_dir, ALL_FIELDS_RULE);
    let result = AutomationService::simulate(&preview_dir, &task.id, AutomationEvent::Updated).expect("simulate");
    assert!(result.matched);
    // The rule's status condition is the only thing that is not certain (DEV-362).
    assert_eq!(result.warnings, vec!["Matches only when status changes in the same update.".to_string()]);
    let preview = result.task_after.expect("preview task");

    let (_apply_tmp, apply_dir) = workspace();
    let mut apply_storage = Storage::new(&apply_dir);
    let applied_task = create_task(&mut apply_storage, "Plan");
    set_automation(&apply_dir, ALL_FIELDS_RULE);
    start_in_progress(&mut apply_storage, &applied_task.id);
    let applied = TaskService::get(&apply_storage, &applied_task.id, None).unwrap();

    assert_eq!(preview.status, applied.status);
    assert_eq!(preview.priority, applied.priority);
    assert_eq!(preview.task_type, applied.task_type);
    assert_eq!(preview.title, applied.title);
    assert_eq!(preview.title, "Renamed Plan");
    assert_eq!(preview.description, applied.description);
    assert_eq!(preview.due_date, applied.due_date);
    assert_eq!(preview.effort, applied.effort);
    assert_eq!(preview.assignee, applied.assignee);
    assert_eq!(preview.reporter, applied.reporter);
    assert_eq!(preview.tags, applied.tags);
    assert_eq!(preview.custom_fields, applied.custom_fields);

    let described: Vec<&str> = result.actions.iter().map(|a| a.action.as_str()).collect();
    for expected in [
        "set_status",
        "set_priority",
        "set_type",
        "set_assignee",
        "set_reporter",
        "set_title",
        "set_description",
        "set_due_date",
        "set_effort",
        "set_tags",
        "set_custom_field",
    ] {
        assert!(described.contains(&expected), "missing {expected} in {described:?}");
    }
    assert!(result.actions.iter().any(|a| a.description == "Set title to 'Renamed Plan'"));

    // Preview never writes.
    let stored = TaskService::get(&preview_storage, &task.id, None).unwrap();
    assert_eq!(stored.status.to_string(), "InProgress");
    assert_eq!(stored.title, "Plan");
}

#[test]
fn preview_warns_about_values_only_known_at_run_time() {
    let (_tmp, tasks_dir) = workspace();
    std::fs::write(
        paths::global_config_path(&tasks_dir),
        "default.project: TEST\nissue.states: [Todo, InProgress, Done]\nissue.types: [Feature, Bug, Chore]\nissue.priorities: [Low, Medium, High]\nauto.set_reporter: false\nauto.assign_on_status: false\nmembers: [alice, bob]\n",
    )
    .unwrap();
    let mut storage = Storage::new(&tasks_dir);
    let task = create_task(&mut storage, "Runtime");
    start_in_progress(&mut storage, &task.id);
    set_automation(
        &tasks_dir,
        "    - name: runtime\n      when: {status: InProgress}\n      on:\n        updated:\n          set:\n            assignee: \"@round_robin\"\n            priority: urgent\n            description: \"from ${{previous.status}} for ${{ticket.id}}\"\n            effort: \"${{comment.text}}\"\n          add:\n            tags: [Seed, Extra]\n            sprint: active\n          comment: \"moved by ${{comment.text}}\"\n",
    );

    let first = AutomationService::simulate(&tasks_dir, &task.id, AutomationEvent::Updated).expect("simulate");
    let second = AutomationService::simulate(&tasks_dir, &task.id, AutomationEvent::Updated).expect("simulate again");
    let preview = first.task_after.clone().expect("preview");

    // Runtime assignee stays a token and previewing twice is stable (no rotation).
    assert_eq!(preview.assignee.as_deref(), Some("@round_robin"));
    assert_eq!(second.task_after.unwrap().assignee.as_deref(), Some("@round_robin"));
    // Ticket values expand; event-only values stay literal.
    assert_eq!(preview.description.as_deref(), Some(format!("from ${{{{previous.status}}}} for {}", task.id).as_str()));
    assert_eq!(preview.effort.as_deref(), Some("${{comment.text}}"));
    assert!(!first.warnings.iter().any(|warning| warning.contains("effort")), "{:?}", first.warnings);
    // Case-insensitive add keeps the existing `seed` tag once, like apply.
    assert_eq!(preview.tags, vec!["seed".to_string(), "Extra".to_string()]);
    assert_eq!(preview.priority, task.priority);

    let warnings = first.warnings.join("\n");
    for expected in [
        "Assignee '@round_robin' is chosen when the rule runs",
        "Unknown priority 'urgent' would be skipped",
        "Sprint membership changes are listed in actions but not reflected in task_after",
        "'${{previous.status}}' comes from the triggering event",
        "'${{comment.text}}' comes from the triggering event",
    ] {
        assert!(warnings.contains(expected), "missing {expected:?} in {warnings}");
    }
    assert!(first.actions.iter().any(|a| a.action == "add_comment" && a.description == "Add comment: moved by ${{comment.text}}"));
}

#[test]
fn validation_warns_for_each_unknown_set_enum() {
    let (_tmp, tasks_dir) = workspace();
    let yaml = "automation:\n  rules:\n    - name: bad\n      when: {status: Todo}\n      on:\n        updated:\n          set: {status: Nope, priority: urgent, type: epic}\n";
    let warnings: Vec<String> = AutomationService::set(&tasks_dir, Some("TEST"), yaml)
        .expect("unknown enums are warnings, not errors")
        .validation
        .warnings
        .into_iter()
        .map(|w| w.message)
        .collect();
    for expected in
        ["Automation action sets unknown status 'Nope'.", "Automation action sets unknown priority 'urgent'.", "Automation action sets unknown type 'epic'."]
    {
        assert!(warnings.iter().any(|w| w.contains(expected)), "missing warning {expected:?} in {warnings:?}");
    }
}

fn due_rule(due_date: &str) -> String {
    format!(
        "    - name: dates\n      when: {{status: InProgress}}\n      on:\n        updated:\n          set:\n            due_date: \"{due_date}\"\n            priority: High\n"
    )
}

/// DEV-1629: a rule's `due_date` is read as every other due date is.
#[test]
fn set_due_date_saves_the_date_a_relative_value_means() {
    let (_tmp, tasks_dir) = workspace();
    let mut storage = Storage::new(&tasks_dir);
    let task = create_task(&mut storage, "Relative");
    set_automation(&tasks_dir, &due_rule("+3d"));
    let expected = (time::local_today() + time::days(3)).to_string();

    start_in_progress(&mut storage, &task.id);
    let preview = AutomationService::simulate(&tasks_dir, &task.id, AutomationEvent::Updated).expect("simulate");

    let after = TaskService::get(&storage, &task.id, None).unwrap();
    assert_eq!(after.due_date.as_deref(), Some(expected.as_str()));
    assert_eq!(preview.task_after.unwrap().due_date.as_deref(), Some(expected.as_str()));

    // An empty value clears it.
    set_automation(&tasks_dir, &due_rule(""));
    TaskService::update(&mut storage, &task.id, TaskUpdate { status: Some("Todo".to_string()), ..TaskUpdate::default() }).unwrap();
    start_in_progress(&mut storage, &task.id);
    assert_eq!(TaskService::get(&storage, &task.id, None).unwrap().due_date, None);
}

#[test]
fn set_due_date_skips_an_unreadable_value_and_says_so() {
    for bad in ["garbage", "2026-02-30", "${{ticket.title}}"] {
        let value = if bad.starts_with("${{") { "Unreadable" } else { bad };
        let (_tmp, tasks_dir) = workspace();
        let mut storage = Storage::new(&tasks_dir);
        let task = create_task(&mut storage, "Unreadable");
        TaskService::update(&mut storage, &task.id, TaskUpdate { due_date: Some("2026-12-01".to_string()), ..TaskUpdate::default() }).unwrap();
        set_automation(&tasks_dir, &due_rule(bad));

        start_in_progress(&mut storage, &task.id);
        let preview = AutomationService::simulate(&tasks_dir, &task.id, AutomationEvent::Updated).expect("simulate");
        assert!(preview.warnings.iter().any(|w| w.contains(&format!("due_date '{value}'"))), "{:?}", preview.warnings);
        assert_eq!(preview.task_after.unwrap().due_date.as_deref(), Some("2026-12-01"));

        let after = TaskService::get(&storage, &task.id, None).unwrap();
        assert_eq!(after.due_date.as_deref(), Some("2026-12-01"), "{bad}");
        assert_eq!(after.priority.to_string(), "High", "the rule's other fields still apply");
        let comments: Vec<&str> = after.comments.iter().map(|c| c.text.as_str()).collect();
        assert!(
            comments.iter().any(|c| c.contains("'dates'") && c.contains(&format!("didn't set due_date '{value}'")) && c.contains("Invalid date format")),
            "{bad}: {comments:?}"
        );
    }
}

#[test]
fn validation_warns_about_an_unreadable_due_date_but_not_a_template() {
    let (_tmp, tasks_dir) = workspace();
    let warnings = |due_date: &str| {
        let yaml = format!("automation:\n  rules:\n{}", due_rule(due_date));
        let result = AutomationService::set(&tasks_dir, Some("TEST"), &yaml).expect("a bad date is a warning, not an error");
        result.validation.warnings.iter().filter(|w| w.message.contains("due_date")).count()
    };
    assert_eq!(warnings("garbage"), 1);
    for fine in ["", "+3d", "2026-12-01", "${{comment.text}}"] {
        assert_eq!(warnings(fine), 0, "{fine:?}");
    }
}

/// DEV-1653: a rule can't set a name no other surface accepts. The ticket says
/// so and the rule's other fields still apply; names the ticket holds work.
#[test]
fn an_unusual_name_is_skipped_and_reported() {
    let (_tmp, tasks_dir) = workspace();
    let mut storage = Storage::new(&tasks_dir);
    let task = create_task(&mut storage, "People");
    let file = tasks_dir.join("TEST/1.yml");
    let seeded = std::fs::read_to_string(&file).unwrap() + "reporter: Sam Example\n";
    std::fs::write(&file, seeded).unwrap();
    set_automation(
        &tasks_dir,
        "    - name: People\n      when: {status: InProgress}\n      on:\n        updated:\n          set:\n            priority: High\n            assignee: \"not a person!!\"\n            reporter: \"${{ticket.reporter}}\"\n    - name: Back\n      when: {status: Done}\n      on:\n        updated:\n          set: {assignee: \"@reporter\"}\n",
    );

    start_in_progress(&mut storage, &task.id);
    let after = TaskService::get(&storage, &task.id, None).unwrap();
    assert_eq!((after.priority.to_string().as_str(), after.assignee.as_deref(), after.reporter.as_deref()), ("High", None, Some("Sam Example")));
    let said: Vec<_> = after.comments.iter().map(|comment| comment.text.as_str()).collect();
    assert_eq!(said.len(), 1, "{said:?}");
    assert!(said[0].contains("didn't set assignee 'not a person!!'") && said[0].contains("must be a username"), "{said:?}");

    let preview = AutomationService::simulate(&tasks_dir, &task.id, AutomationEvent::Updated).expect("simulate");
    assert!(preview.warnings.iter().any(|warning| warning.contains("assignee 'not a person!!' would be skipped")), "{:?}", preview.warnings);
    assert_eq!(preview.task_after.expect("preview task").assignee, None);

    TaskService::update(&mut storage, &task.id, TaskUpdate { status: Some("Done".into()), ..TaskUpdate::default() }).unwrap();
    assert_eq!(TaskService::get(&storage, &task.id, None).unwrap().assignee.as_deref(), Some("Sam Example"));
}

/// DEV-1954: a rule can't assign "no one" by a name, whether it writes the
/// word, picks it from the members or copies it from an old ticket.
#[test]
fn a_word_for_no_one_is_never_assigned() {
    let (_tmp, tasks_dir) = workspace();
    let config = tasks_dir.join("TEST/config.yml");
    std::fs::create_dir_all(tasks_dir.join("TEST")).unwrap();
    let before = std::fs::read_to_string(&config).unwrap_or_default();
    std::fs::write(&config, before + "members: [none, alice, Unassigned]\n").unwrap();
    let mut storage = Storage::new(&tasks_dir);
    let task = create_task(&mut storage, "People");
    let file = tasks_dir.join("TEST/1.yml");
    let seeded = std::fs::read_to_string(&file).unwrap() + "reporter: none\n";
    let mut run = |assignee: &str| {
        std::fs::write(&file, &seeded).unwrap();
        set_automation(
            &tasks_dir,
            &format!(
                "    - name: People\n      when: {{status: InProgress}}\n      on:\n        updated:\n          set: {{priority: High, assignee: \"{assignee}\"}}\n"
            ),
        );
        start_in_progress(&mut storage, &task.id);
        let after = TaskService::get(&storage, &task.id, None).unwrap();
        assert_eq!(after.priority.to_string(), "High", "{assignee}: the rule's other fields apply");
        (after.assignee, after.comments.into_iter().map(|comment| comment.text).collect::<Vec<_>>())
    };

    let (assignee, said) = run("none");
    assert_eq!(assignee, None);
    assert!(said.len() == 1 && said[0].contains("didn't set assignee 'none'") && said[0].contains("means no one"), "{said:?}");
    for _ in 0..3 {
        assert_eq!(run("@round_robin"), (Some("alice".to_string()), vec![]));
    }
    assert_eq!(run("@reporter"), (None, vec![]));
}
