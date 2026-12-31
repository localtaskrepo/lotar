//! DEV-2449: `${{...}}` in custom fields, tags, sprints, releases and
//! relationships of an action was saved as written.

use lotar_agent::api_types::{TaskCreate, TaskDTO, TaskUpdate};
use lotar_agent::services::automation_service::{AutomationEvent, AutomationService, SimulateResult};
use lotar_agent::services::release_service::ReleaseService;
use lotar_agent::services::sprint_service::SprintService;
use lotar_agent::services::task_service::TaskService;
use lotar_agent::storage::manager::Storage;
use lotar_agent::utils::paths;
use std::path::PathBuf;

/// TEST-1 (`area: TEST-2`, `pair: "TEST-2,TEST-3"`, `size: 3`) with a sprint and a release, plus TEST-2 and TEST-3.
struct Workspace {
    _tmp: tempfile::TempDir,
    tasks_dir: PathBuf,
    storage: Storage,
}

impl Workspace {
    fn new() -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let tasks_dir = tmp.path().join(".tasks");
        std::fs::create_dir_all(&tasks_dir).unwrap();
        std::fs::write(
            paths::global_config_path(&tasks_dir),
            "default.project: TEST\nissue.states: [Todo, InProgress, Done]\nissue.types: [Feature, Bug]\nissue.priorities: [Low, Medium, High]\ncustom_fields: ['*']\nauto.set_reporter: false\nauto.assign_on_status: false\n",
        )
        .unwrap();
        let mut storage = Storage::new(&tasks_dir);
        for number in 1..=3 {
            let mut create = TaskCreate {
                title: "Plan, then do".to_string(),
                project: Some("TEST".to_string()),
                reporter: Some("alice".to_string()),
                tags: vec!["seed".to_string()],
                ..TaskCreate::default()
            };
            if number == 1 {
                create.custom_fields = Some(serde_yaml_ng::from_str("{ area: TEST-2, pair: 'TEST-2,TEST-3', size: 3, old: kept, one: 1 }").unwrap());
            }
            TaskService::create(&mut storage, create).expect("create task");
        }
        SprintService::create(&mut storage, serde_yaml_ng::from_str("plan: { label: One }").unwrap(), None).expect("create sprint");
        ReleaseService::create(&tasks_dir, serde_yaml_ng::from_str("version: 1.2.0").unwrap()).expect("create release");
        Self { _tmp: tmp, tasks_dir, storage }
    }

    fn rule(&self, action: &str) {
        let yaml = format!("automation:\n  rules:\n    - name: copy\n      when: {{ status: InProgress }}\n      on: {{ updated: {action} }}\n");
        AutomationService::set(&self.tasks_dir, Some("TEST"), &yaml).expect("save rule");
    }

    fn get(&self) -> TaskDTO {
        TaskService::get(&self.storage, "TEST-1", None).unwrap()
    }

    fn start(&mut self) -> TaskDTO {
        TaskService::update(&mut self.storage, "TEST-1", TaskUpdate { status: Some("InProgress".to_string()), ..TaskUpdate::default() }).expect("update");
        self.get()
    }

    /// TEST-1 after a real run of `action`.
    fn run(action: &str) -> TaskDTO {
        let mut workspace = Self::new();
        workspace.rule(action);
        workspace.start()
    }

    /// The preview of `action` on TEST-1 in progress.
    fn preview(action: &str) -> SimulateResult {
        let mut workspace = Self::new();
        workspace.start();
        workspace.rule(action);
        AutomationService::simulate(&workspace.tasks_dir, "TEST-1", AutomationEvent::Updated).expect("simulate")
    }
}

fn field(task: &TaskDTO, name: &str) -> serde_yaml_ng::Value {
    task.custom_fields.get(name).cloned().unwrap_or_default()
}

fn yaml(text: &str) -> serde_yaml_ng::Value {
    serde_yaml_ng::from_str(text).unwrap()
}

#[test]
fn a_custom_field_and_a_tag_are_filled_in() {
    let after = Workspace::run(
        "{ set: { custom_fields: { origin: '${{ticket.reporter}}', list: [a, 'was ${{previous.status}}', '${{ticket.assignee}}', 7], n: 5, yes: true } }, add: { tags: ['from-${{previous.status}}'] } }",
    );
    assert_eq!(field(&after, "origin"), yaml("alice"));
    assert_eq!(field(&after, "list"), yaml("[a, was Todo, 7]"));
    assert_eq!((field(&after, "n"), field(&after, "yes")), (yaml("5"), yaml("true")));
    assert_eq!(after.tags, ["seed", "from-Todo"]);
}

#[test]
fn set_tags_and_labels_are_filled_in_and_a_comma_makes_no_second_tag() {
    for key in ["tags", "labels"] {
        let after = Workspace::run(&format!("{{ set: {{ {key}: ['${{{{ticket.title}}}}', '${{{{ticket.assignee}}}}', x] }} }}"));
        assert_eq!(after.tags, ["Plan, then do", "x"], "{key}");
    }
    assert_eq!(Workspace::run("{ add: { labels: '${{ticket.title}}' } }").tags, ["seed", "Plan, then do"]);
    assert_eq!(Workspace::run("{ remove: { tags: ['${{ticket.tags[0]}}'] } }").tags, Vec::<String>::new());
}

#[test]
fn sprint_release_and_relationships_are_filled_in() {
    let fill = "{ sprint: '${{ticket.field:one}}', release: '${{ticket.field:one}}.2.0', related: ['${{ticket.field:area}}'], depends_on: 'TEST-${{ticket.field:size}}' }";
    let mut workspace = Workspace::new();
    workspace.rule(&format!("{{ add: {fill} }}"));
    let after = workspace.start();
    assert_eq!((after.sprints.clone(), after.releases.clone()), (vec![1], vec![1]));
    assert_eq!((&after.relationships.related, &after.relationships.depends_on), (&vec!["TEST-2".to_string()], &vec!["TEST-3".to_string()]));

    workspace.rule(&format!("{{ remove: {fill} }}"));
    TaskService::update(&mut workspace.storage, "TEST-1", TaskUpdate { status: Some("Todo".to_string()), ..TaskUpdate::default() }).unwrap();
    let after = workspace.start();
    assert!(after.sprints.is_empty() && after.releases.is_empty(), "{after:?}");
    assert!(after.relationships.related.is_empty() && after.relationships.depends_on.is_empty(), "{after:?}");

    assert_eq!(Workspace::run("{ add: { blocks: ['${{ticket.field:area}}'] } }").relationships.blocks, ["TEST-2"]);
    // Two IDs in one value are no ID, and never two relationships.
    assert!(Workspace::run("{ add: { related: ['${{ticket.field:pair}}'] } }").relationships.related.is_empty());
}

#[test]
fn an_empty_value_clears_the_field_and_is_skipped_elsewhere() {
    let none = "'${{ticket.assignee}}'";
    let lists = format!("{{ tags: [{none}, b], sprint: {none}, release: {none}, related: [{none}, TEST-2], depends_on: {none}, blocks: {none} }}");
    let mut workspace = Workspace::new();
    // With an active sprint, an empty reference would mean that one.
    let mut sprint = SprintService::get(&workspace.storage, 1).unwrap().sprint;
    sprint.actual = Some(serde_yaml_ng::from_str("started_at: 2026-01-01T00:00:00Z").unwrap());
    SprintService::update(&mut workspace.storage, 1, sprint).unwrap();
    workspace.rule(&format!("{{ set: {{ title: Ran, custom_fields: {{ old: {none}, area: [{none}] }} }}, add: {lists} }}"));
    let after = workspace.start();
    let cleared = Workspace::run("{ set: { custom_fields: { old: '' } } }");
    assert_eq!(field(&after, "old"), field(&cleared, "old"));
    assert_eq!(field(&after, "area"), field(&cleared, "old"));
    assert_eq!((after.title.as_str(), after.tags.clone()), ("Ran", vec!["seed".to_string(), "b".to_string()]));
    assert!(after.sprints.is_empty() && after.releases.is_empty(), "{after:?}");
    assert_eq!(after.relationships.related, ["TEST-2"]);
    assert!(after.relationships.depends_on.is_empty() && after.relationships.blocks.is_empty(), "{after:?}");
}

#[test]
fn the_preview_shows_the_filled_in_values_and_keeps_event_values() {
    let result = Workspace::preview(
        "{ set: { custom_fields: { origin: '${{ticket.reporter}}', was: '${{previous.status}}', list: ['${{ticket.reporter}}', b] } }, add: { tags: ['by-${{ticket.reporter}}', 'from-${{previous.status}}', '${{ticket.assignee}}'], sprint: '${{ticket.field:one}}', release: '${{ticket.field:one}}.2.0', related: ['${{ticket.field:area}}'], blocks: '${{ticket.assignee}}' }, remove: { tags: ['${{ticket.tags[0]}}'] } }",
    );
    let described: Vec<&str> = result.actions.iter().map(|action| action.description.as_str()).collect();
    assert_eq!(
        described,
        [
            "Set custom field 'list' to 'alice, b'",
            "Set custom field 'origin' to 'alice'",
            "Set custom field 'was' to '${{previous.status}}'",
            "Add tags: by-alice, from-${{previous.status}}",
            "Add to sprint: 1",
            "Add to release: 1.2.0",
            "Add related: TEST-2",
            "Remove tags: seed",
        ]
    );
    let unexpanded = result.warnings.iter().filter(|warning| warning.contains("'${{previous.status}}' comes from the triggering event")).count();
    assert_eq!(unexpanded, 1, "{:?}", result.warnings);
    let after = result.task_after.unwrap();
    assert_eq!(after.tags, ["by-alice", "from-${{previous.status}}"]);
    assert_eq!((field(&after, "origin"), field(&after, "list")), (yaml("alice"), yaml("[alice, b]")));
    assert_eq!((after.releases, after.relationships.related), (vec![1], vec!["TEST-2".to_string()]));
}
