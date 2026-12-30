//! DEV-2170: what a push does when the remote clearly refuses a request, limits
//! the rate, or fails in a way that leaves open whether an issue was created.
//! DEV-2262: and when a ticket is deleted, archived or moved while it runs.
//! DEV-2267: or was moved before the issue it has was linked.
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU16};

use super::test_support::{MockApi, RecordedRequest, recorder, workspace};
use super::*;

const PROVIDERS: [SyncProvider; 2] = [SyncProvider::Github, SyncProvider::Jira];
const LIMIT: &str = "Remote API rate limit reached";

fn is_create(request: &RecordedRequest) -> bool {
    request.method == "POST" && matches!(request.path.as_str(), "/rest/api/3/issue" | "/repos/org/repo/issues")
}

/// What a healthy remote answers; the nth create returns issue n.
fn healthy(request: &RecordedRequest, number: u64) -> JsonValue {
    let path = request.path.as_str();
    if is_create(request) {
        json!({"number": number, "key": format!("ENG-{number}")})
    } else if path.contains("/transitions") {
        json!({"transitions": [{"id": "31", "to": {"name": "Done"}}]})
    } else if path.contains("/issuetype/project") {
        json!([{"name": "Task"}])
    } else if path.contains("/milestones") {
        json!([])
    } else {
        json!({"id": "1", "number": 7, "title": "Remote", "state": "open", "key": "ENG-7", "fields": {"summary": "Remote"}})
    }
}

/// A remote whose creates get the answer `answer` gives for the nth one, or a healthy one.
fn creating(answer: impl Fn(u64) -> Option<(u16, JsonValue)> + Send + Sync + 'static) -> MockApi {
    let count = AtomicU64::new(0);
    MockApi::start(move |request| {
        if !is_create(request) {
            return (200, healthy(request, 0));
        }
        let number = count.fetch_add(1, Ordering::SeqCst) + 1;
        answer(number).unwrap_or_else(|| (200, healthy(request, number)))
    })
}

fn fixture(provider: SyncProvider, tasks: usize) -> (tempfile::TempDir, TasksDirectoryResolver, SyncRemoteConfig) {
    let (temp, resolver, mut remote) = workspace(provider);
    let title = if provider == SyncProvider::Jira { "summary" } else { "title" };
    remote.mapping.insert("title".into(), SyncFieldMapping::Simple(title.into()));
    let mut storage = Storage::new(&resolver.path);
    for number in 1..=tasks {
        let create = TaskCreate { title: format!("Task {number}"), project: Some("TEST".into()), ..Default::default() };
        TaskService::create(&mut storage, create).unwrap();
    }
    (temp, resolver, remote)
}

struct Pushed {
    result: LoTaRResult<()>,
    summary: SyncSummary,
    entries: Vec<SyncReportEntry>,
    warnings: Vec<String>,
}

fn push(resolver: &TasksDirectoryResolver, remote: &SyncRemoteConfig, server: &MockApi, dry_run: bool) -> Pushed {
    let mut journal = SyncJournal::open(&resolver.path, dry_run).unwrap();
    let mut recorder = recorder(SyncDirection::Push, dry_run);
    let mut warnings = Vec::new();
    let result = perform_push(
        SyncTarget { resolver, remote, task_id: None, dry_run },
        Some("TEST"),
        Some(&server.client(remote.provider)),
        SyncSinks { recorder: &mut recorder, warnings: &mut warnings, journal: &mut journal },
    );
    Pushed { result, summary: recorder.summary, entries: recorder.entries, warnings }
}

fn pending(resolver: &TasksDirectoryResolver) -> usize {
    SyncJournal::open(&resolver.path, true).unwrap().links.len()
}

fn linked(resolver: &TasksDirectoryResolver, remote: &SyncRemoteConfig) -> usize {
    let tasks = TaskService::list(&Storage::new(&resolver.path), &TaskListFilter::default());
    tasks.iter().filter(|(_, task)| matches!(determine_reference_state(remote, task), ReferenceState::Matching(_))).count()
}

fn mentions(warnings: &[String], text: &str) -> usize {
    warnings.iter().map(|warning| warning.matches(text).count()).sum()
}

fn counts(pushed: &Pushed) -> (usize, usize, usize, usize) {
    let SyncSummary { created, updated, skipped, failed, .. } = pushed.summary;
    (created, updated, skipped, failed)
}

#[test]
fn a_refused_create_fails_alone_and_the_next_push_tries_it_again() {
    for provider in PROVIDERS {
        for status in [400, 401, 403, 404, 410, 422] {
            let (_temp, resolver, remote) = fixture(provider, 3);
            let server = creating(move |number| (number == 1).then(|| (status, json!({"message": "Validation Failed"}))));
            let first = push(&resolver, &remote, &server, false);
            first.result.as_ref().unwrap();
            assert_eq!(counts(&first), (2, 0, 0, 1), "{provider:?} {status}");
            assert_eq!(pending(&resolver), 0, "{provider:?} {status}");
            assert_eq!(mentions(&first.warnings, "Validation Failed"), 1, "{:?}", first.warnings);
            assert_eq!(mentions(&first.warnings, "Indeterminate"), 0, "{:?}", first.warnings);

            let second = push(&resolver, &remote, &server, false);
            assert_eq!((second.summary.created, second.summary.failed), (1, 0), "{provider:?} {status}: {:?}", second.warnings);
            assert_eq!(linked(&resolver, &remote), 3);
        }
    }
}

#[test]
fn a_rate_limit_on_a_create_stops_the_push_and_the_next_one_goes_on() {
    for provider in PROVIDERS {
        for limit in [(429, json!({"message": "slow down"})), (403, json!({"message": "You have exceeded a secondary rate limit"}))] {
            let (_temp, resolver, remote) = fixture(provider, 6);
            let status = limit.0;
            let limited = Arc::new(AtomicU16::new(status));
            let on = limited.clone();
            let server = creating(move |number| (number > 2 && on.load(Ordering::SeqCst) != 0).then(|| limit.clone()));
            let first = push(&resolver, &remote, &server, false);
            first.result.as_ref().unwrap();
            assert_eq!(counts(&first), (2, 0, 0, 1), "{provider:?} {status}");
            assert_eq!(first.entries.len(), 3, "tickets not reached get no entry");
            assert_eq!(server.count(is_create), 3);
            assert!(server.requests().last().is_some_and(is_create), "nothing is sent after the limit");
            assert_eq!(mentions(&first.warnings, LIMIT), 1, "{:?}", first.warnings);
            assert_eq!(mentions(&first.warnings, "Indeterminate"), 0, "{:?}", first.warnings);
            assert_eq!((pending(&resolver), linked(&resolver, &remote)), (0, 2));

            limited.store(0, Ordering::SeqCst);
            let second = push(&resolver, &remote, &server, false);
            assert_eq!((second.summary.created, second.summary.failed), (4, 0), "{:?}", second.warnings);
            assert_eq!(linked(&resolver, &remote), 6);
        }
    }
}

#[test]
fn a_rate_limit_after_many_refusals_is_still_named() {
    for provider in PROVIDERS {
        let (_temp, resolver, remote) = fixture(provider, 9);
        let server = creating(|number| Some(if number <= 7 { (422, json!({"message": "Validation Failed"})) } else { (429, json!({})) }));
        let pushed = push(&resolver, &remote, &server, false);
        assert_eq!((pushed.summary.failed, server.count(is_create), pending(&resolver)), (8, 8, 0));
        assert_eq!(mentions(&pushed.warnings, LIMIT), 1, "{:?}", pushed.warnings);
    }
}

#[test]
fn an_unclear_create_failure_keeps_its_entry_and_the_push_goes_on() {
    for provider in PROVIDERS {
        // A success answer without a readable issue number is unclear too.
        for status in [200, 402, 405, 408, 409, 500, 502, 503, 504] {
            let (_temp, resolver, remote) = fixture(provider, 2);
            let server = creating(move |number| (number == 1).then(|| (status, json!({"message": "boom"}))));
            let pushed = push(&resolver, &remote, &server, false);
            assert_eq!(counts(&pushed), (1, 0, 0, 1), "{provider:?} {status}");
            assert_eq!(mentions(&pushed.warnings, "Indeterminate"), 1, "{:?}", pushed.warnings);
            let mut journal = SyncJournal::open(&resolver.path, false).unwrap();
            assert_eq!(journal.links.len(), 1, "{provider:?} {status}");
            let scope = pending_scope(&remote, &server.client(provider));
            let blocked = journal.reconcile(&resolver, &scope, Some("TEST"), None, &remote).unwrap_err();
            assert!(blocked.to_string().contains("Indeterminate"), "{blocked}");
        }
    }
}

/// The limit wins wherever a push hits it: the last request is the limited one,
/// and only that ticket is reported.
#[test]
fn a_rate_limit_on_any_other_request_stops_the_push_too() {
    let cases = [
        // (provider, tickets linked, limited method, limited path, dry run, issues created before it)
        (SyncProvider::Github, true, "GET", "/repos/org/repo/issues/", false, 0),
        (SyncProvider::Github, true, "GET", "/repos/org/repo/issues/", true, 0),
        (SyncProvider::Github, true, "PATCH", "/repos/org/repo/issues/", false, 0),
        (SyncProvider::Github, false, "PATCH", "/repos/org/repo/issues/", false, 1),
        (SyncProvider::Github, false, "GET", "/milestones", false, 0),
        (SyncProvider::Jira, true, "GET", "/rest/api/3/issue/ENG-", false, 0),
        (SyncProvider::Jira, true, "GET", "/rest/api/3/issue/ENG-", true, 0),
        (SyncProvider::Jira, true, "PUT", "/rest/api/3/issue/ENG-", false, 0),
        (SyncProvider::Jira, false, "GET", "/transitions", false, 1),
        (SyncProvider::Jira, false, "POST", "/transitions", false, 1),
        (SyncProvider::Jira, false, "GET", "/rest/api/3/project/ENG", false, 0),
        (SyncProvider::Jira, false, "GET", "/rest/api/3/project/ENG", true, 0),
    ];
    for (provider, link, method, path, dry_run, created) in cases {
        let case = format!("{provider:?} linked={link} {method} {path} dry_run={dry_run}");
        let (_temp, resolver, mut remote) = fixture(provider, 3);
        let (kind, extra) = match provider {
            SyncProvider::Github => ("github", [("status", "{field: state, set: closed}"), ("release", "{field: milestone, set: v1}")]),
            SyncProvider::Jira => ("jira", [("status", "{field: status, set: Done}"), ("release", "{field: fixVersions, set: v1}")]),
        };
        for (field, mapping) in extra {
            remote.mapping.insert(field.into(), serde_yaml_ng::from_str(mapping).unwrap());
        }
        if link {
            for number in 1..=3 {
                let reference = if provider == SyncProvider::Jira { format!("ENG-{number}") } else { format!("org/repo#{number}") };
                attach_sync_reference(&mut Storage::new(&resolver.path), &format!("TEST-{number}"), kind, &reference).unwrap();
            }
        }
        let limited = move |request: &RecordedRequest| request.method == method && request.path.contains(path);
        let server = MockApi::start(move |request| if limited(request) { (429, json!({})) } else { (200, healthy(request, 9)) });
        let pushed = push(&resolver, &remote, &server, dry_run);
        pushed.result.as_ref().unwrap();
        assert_eq!(counts(&pushed), (0, 0, 0, 1), "{case}: {:?}", pushed.warnings);
        assert_eq!(server.count(limited), 1, "{case}: {:?}", server.request_lines());
        assert!(server.requests().last().is_some_and(limited), "{case}: {:?}", server.request_lines());
        assert_eq!(server.count(is_create), created, "{case}");
        assert_eq!(mentions(&pushed.warnings, LIMIT), 1, "{case}: {:?}", pushed.warnings);
        assert!(pushed.entries[0].message.as_deref().is_some_and(|message| message.contains(LIMIT)), "{case}");
        assert_eq!(pending(&resolver), 0, "{case}");
        if !link {
            assert_eq!(linked(&resolver, &remote) as u64, created, "{case}");
        }
    }
}

/// The entry can't be removed when the tasks folder turned read-only meanwhile.
#[cfg(unix)]
#[test]
fn a_refused_create_whose_entry_cannot_be_removed_stops_the_push() {
    use std::os::unix::fs::PermissionsExt;
    for provider in PROVIDERS {
        // One ticket: a second one's entry could not be written either.
        let (_temp, resolver, remote) = fixture(provider, 1);
        let root = resolver.path.clone();
        let server = creating(move |_| {
            fs::set_permissions(&root, fs::Permissions::from_mode(0o555)).unwrap();
            Some((422, json!({"message": "Validation Failed"})))
        });
        let pushed = push(&resolver, &remote, &server, false);
        fs::set_permissions(&resolver.path, fs::Permissions::from_mode(0o755)).unwrap();
        pushed.result.unwrap_err();
        assert_eq!((server.count(is_create), pending(&resolver)), (1, 1), "{provider:?}");
    }
}

/// What happens to a ticket while the push runs.
#[derive(Clone, Copy, Debug)]
enum Meanwhile {
    Deleted,
    Archived,
    Moved,
}

impl Meanwhile {
    const ALL: [(Self, &str); 3] = [
        (Self::Deleted, "Local task is deleted; skipped"),
        (Self::Archived, "Local task is archived; skipped"),
        (Self::Moved, "Local task was moved to OPS-1; skipped"),
    ];

    fn apply(self, root: &Path, id: &str) {
        let mut storage = Storage::new(root);
        match self {
            Self::Deleted => assert!(TaskService::delete(&mut storage, id, None).unwrap()),
            Self::Archived => archive(root, id, true),
            Self::Moved => {
                let request = crate::api_types::TaskMoveRequest { id: id.into(), project: "OPS".into(), ..Default::default() };
                TaskService::move_task(&mut storage, &request).unwrap();
            }
        }
    }
}

fn archive(root: &Path, id: &str, archived: bool) {
    TaskService::archive_with_receipt(&mut Storage::new(root), id, None, archived).unwrap();
}

/// The OPS project, which tickets can be moved to.
fn add_ops(resolver: &TasksDirectoryResolver) {
    fs::create_dir_all(resolver.path.join("OPS")).unwrap();
    fs::write(resolver.path.join("OPS/config.yml"), "project:\n  name: OPS\n").unwrap();
}

/// A healthy remote that runs `change` before it answers the first request `when` picks.
fn changing(when: fn(&RecordedRequest) -> bool, change: impl Fn() + Send + Sync + 'static) -> MockApi {
    let (count, seen) = (AtomicU64::new(0), AtomicU64::new(0));
    MockApi::start(move |request| {
        if when(request) && seen.fetch_add(1, Ordering::SeqCst) == 0 {
            change();
        }
        let number = if is_create(request) { count.fetch_add(1, Ordering::SeqCst) + 1 } else { 0 };
        (200, healthy(request, number))
    })
}

/// DEV-2262
#[test]
fn a_ticket_gone_during_the_push_is_skipped_and_the_others_are_sent() {
    for provider in PROVIDERS {
        for (meanwhile, reason) in Meanwhile::ALL {
            let case = format!("{provider:?} {meanwhile:?}");
            let (_temp, resolver, remote) = fixture(provider, 3);
            add_ops(&resolver);
            let root = resolver.path.clone();
            let server = changing(is_create, move || meanwhile.apply(&root, "TEST-2"));
            let pushed = push(&resolver, &remote, &server, false);
            pushed.result.as_ref().unwrap_or_else(|err| panic!("{case}: {err}"));
            assert_eq!(counts(&pushed), (2, 0, 1, 0), "{case}: {:?}", pushed.warnings);
            assert_eq!((server.count(is_create), pending(&resolver)), (2, 0), "{case}");
            let skipped = pushed.entries.iter().find(|entry| entry.status == "skipped").unwrap();
            assert_eq!((skipped.task_id.as_deref(), skipped.message.as_deref()), (Some("TEST-2"), Some(reason)), "{case}");
        }
    }
}

/// The lookups for a ticket's own fields come after the push read it.
#[test]
fn a_ticket_gone_during_its_own_lookups_gets_no_issue() {
    for (meanwhile, reason) in Meanwhile::ALL {
        let (_temp, resolver, remote) = fixture(SyncProvider::Jira, 1);
        add_ops(&resolver);
        let root = resolver.path.clone();
        let server = changing(|request| request.method == "GET", move || meanwhile.apply(&root, "TEST-1"));
        let pushed = push(&resolver, &remote, &server, false);
        pushed.result.as_ref().unwrap_or_else(|err| panic!("{meanwhile:?}: {err}"));
        assert_eq!((counts(&pushed), server.count(is_create), pending(&resolver)), ((0, 0, 1, 0), 0, 0), "{meanwhile:?}");
        assert_eq!(pushed.entries[0].message.as_deref(), Some(reason));
    }
}

/// A push as a run does it: it links what an earlier one left first.
fn run_push(resolver: &TasksDirectoryResolver, remote: &SyncRemoteConfig, server: &MockApi, task_id: Option<&str>, dry_run: bool) -> Pushed {
    run_push_of("TEST", resolver, remote, server, task_id, dry_run)
}

fn run_push_of(project: &str, resolver: &TasksDirectoryResolver, remote: &SyncRemoteConfig, server: &MockApi, task_id: Option<&str>, dry_run: bool) -> Pushed {
    let mut journal = SyncJournal::open(&resolver.path, dry_run).unwrap();
    let mut recorder = recorder(SyncDirection::Push, dry_run);
    let mut warnings = Vec::new();
    let client = server.client(remote.provider);
    let scope = pending_scope(remote, &client);
    let linked = if task_id.is_none() {
        journal.reconcile_for_push(resolver, &scope, Some(project), remote)
    } else {
        journal.reconcile(resolver, &scope, Some(project), task_id, remote)
    };
    let result = linked.and_then(|()| {
        perform_push(
            SyncTarget { resolver, remote, task_id, dry_run },
            Some(project),
            Some(&client),
            SyncSinks { recorder: &mut recorder, warnings: &mut warnings, journal: &mut journal },
        )
    });
    Pushed { result, summary: recorder.summary, entries: recorder.entries, warnings }
}

fn add_task(resolver: &TasksDirectoryResolver) {
    let create = TaskCreate { title: "Later".into(), project: Some("TEST".into()), ..Default::default() };
    TaskService::create(&mut Storage::new(&resolver.path), create).unwrap();
}

#[test]
fn an_issue_whose_ticket_was_archived_meanwhile_is_linked_once_it_is_back() {
    for provider in PROVIDERS {
        let (_temp, resolver, remote) = fixture(provider, 1);
        let root = resolver.path.clone();
        let server = changing(is_create, move || archive(&root, "TEST-1", true));
        let first = run_push(&resolver, &remote, &server, None, false);
        first.result.as_ref().unwrap();
        assert_eq!((counts(&first), pending(&resolver)), ((0, 0, 0, 1), 1), "{provider:?}");

        add_task(&resolver);
        for dry_run in [true, false] {
            let next = run_push(&resolver, &remote, &server, None, dry_run);
            next.result.as_ref().unwrap_or_else(|err| panic!("{provider:?} dry_run={dry_run}: {err}"));
            assert_eq!((counts(&next), pending(&resolver)), ((1, 0, 0, 1), 1), "{provider:?} dry_run={dry_run}: {:?}", next.warnings);
            let failed = next.entries.iter().find(|entry| entry.status == "failed").unwrap();
            let reference = if provider == SyncProvider::Jira { "ENG-1" } else { "org/repo#1" };
            assert_eq!((failed.task_id.as_deref(), failed.reference.as_deref()), (Some("TEST-1"), Some(reference)));
            assert!(failed.message.as_deref().unwrap().contains("unarchive it and push again"), "{failed:?}");
            assert_eq!(mentions(&next.warnings, "TEST-1"), 1, "{:?}", next.warnings);
        }
        assert_eq!(server.count(is_create), 2, "{provider:?}: one for each ticket");

        let named = run_push(&resolver, &remote, &server, Some("TEST-1"), false);
        assert!(named.result.unwrap_err().to_string().contains("is archived and read-only"));

        archive(&resolver.path, "TEST-1", false);
        let last = run_push(&resolver, &remote, &server, None, false);
        last.result.as_ref().unwrap();
        assert_eq!((last.summary.created, last.summary.failed, pending(&resolver)), (0, 0, 0), "{:?}", last.warnings);
        assert_eq!((linked(&resolver, &remote), server.count(is_create)), (2, 2), "{provider:?}");
    }
}

/// Linked, but its entry still there: archiving the ticket then changes nothing about the link.
#[test]
fn the_entry_of_an_archived_ticket_that_is_linked_already_is_removed() {
    let (_temp, resolver, remote) = fixture(SyncProvider::Github, 1);
    let server = creating(|_| None);
    let link = PendingLink {
        scope: pending_scope(&remote, &server.client(SyncProvider::Github)),
        project: "TEST".into(),
        task_id: Some("TEST-1".into()),
        reference: Some("org/repo#1".into()),
    };
    SyncJournal::open(&resolver.path, false).unwrap().begin(link).unwrap();
    attach_sync_reference(&mut Storage::new(&resolver.path), "TEST-1", "github", "org/repo#1").unwrap();
    archive(&resolver.path, "TEST-1", true);
    let pushed = run_push(&resolver, &remote, &server, None, false);
    pushed.result.as_ref().unwrap();
    assert_eq!((counts(&pushed), pending(&resolver)), ((0, 0, 0, 0), 0), "{:?}", pushed.warnings);
}

#[test]
fn an_entry_without_a_reference_or_a_ticket_still_stops_the_push() {
    for (task_id, reference) in [(Some("TEST-1"), None), (None, Some("org/repo#1"))] {
        let (_temp, resolver, remote) = fixture(SyncProvider::Github, 2);
        let server = creating(|_| None);
        let link = PendingLink {
            scope: pending_scope(&remote, &server.client(SyncProvider::Github)),
            project: "TEST".into(),
            task_id: task_id.map(str::to_string),
            reference: reference.map(str::to_string),
        };
        SyncJournal::open(&resolver.path, false).unwrap().begin(link).unwrap();
        archive(&resolver.path, "TEST-1", true);
        let stopped = run_push(&resolver, &remote, &server, None, false).result.unwrap_err();
        assert!(stopped.to_string().contains("Indeterminate"), "{stopped}");
        assert_eq!((server.write_count(), pending(&resolver)), (0, 1));
    }
}

/// TEST-1, moved to OPS-1 while the issue a push created for it has an entry and no link.
fn moved_with_entry(provider: SyncProvider, server: &MockApi, known: bool) -> (tempfile::TempDir, TasksDirectoryResolver, SyncRemoteConfig) {
    let (temp, resolver, remote) = fixture(provider, 1);
    add_ops(&resolver);
    let reference = if provider == SyncProvider::Jira { "ENG-9" } else { "org/repo#9" };
    let link = PendingLink {
        scope: pending_scope(&remote, &server.client(provider)),
        project: "TEST".into(),
        task_id: Some("TEST-1".into()),
        reference: known.then(|| reference.to_string()),
    };
    SyncJournal::open(&resolver.path, false).unwrap().begin(link).unwrap();
    Meanwhile::Moved.apply(&resolver.path, "TEST-1");
    (temp, resolver, remote)
}

fn is_linked(resolver: &TasksDirectoryResolver, remote: &SyncRemoteConfig, id: &str) -> bool {
    let task = TaskService::get(&Storage::new(&resolver.path), id, None).unwrap();
    matches!(determine_reference_state(remote, &task), ReferenceState::Matching(reference) if reference.ends_with('9'))
}

/// DEV-2267: the push of either project links the moved ticket to the issue it has.
#[test]
fn a_moved_ticket_is_linked_to_the_issue_created_before_the_move() {
    for provider in PROVIDERS {
        for (project, task_id) in [("OPS", None), ("OPS", Some("OPS-1")), ("TEST", None)] {
            let case = format!("{provider:?} {project} {task_id:?}");
            let server = creating(|_| None);
            let (_temp, resolver, remote) = moved_with_entry(provider, &server, true);
            for dry_run in [true, false] {
                let pushed = run_push_of(project, &resolver, &remote, &server, task_id, dry_run);
                pushed.result.as_ref().unwrap_or_else(|err| panic!("{case}: {err}"));
                assert_eq!((pushed.summary.created, pushed.summary.failed), (0, 0), "{case} dry_run={dry_run}: {:?}", pushed.warnings);
                assert_eq!((pending(&resolver), is_linked(&resolver, &remote, "OPS-1")), (usize::from(dry_run), !dry_run), "{case}");
            }
            assert_eq!(server.count(is_create), 0, "{case}");
        }
    }
}

#[test]
fn an_entry_without_a_reference_stops_the_push_of_the_project_its_ticket_moved_to() {
    for provider in PROVIDERS {
        for (project, task_id) in [("OPS", None), ("OPS", Some("OPS-1")), ("TEST", None)] {
            let server = creating(|_| None);
            let (_temp, resolver, remote) = moved_with_entry(provider, &server, false);
            for dry_run in [true, false] {
                let stopped = run_push_of(project, &resolver, &remote, &server, task_id, dry_run).result.unwrap_err();
                assert!(stopped.to_string().contains("Indeterminate"), "{stopped}");
            }
            assert_eq!((server.write_count(), pending(&resolver)), (0, 1), "{provider:?} {project} {task_id:?}");
        }
    }
}

/// Archived after the move: its new project's push reports it and sends the others.
#[test]
fn a_moved_ticket_that_cannot_be_linked_gets_no_second_issue() {
    let server = creating(|_| None);
    let (_temp, resolver, remote) = moved_with_entry(SyncProvider::Github, &server, true);
    archive(&resolver.path, "OPS-1", true);
    let pushed = run_push_of("OPS", &resolver, &remote, &server, None, false);
    pushed.result.as_ref().unwrap();
    assert_eq!((counts(&pushed), server.count(is_create), pending(&resolver)), ((0, 0, 0, 1), 0, 1), "{:?}", pushed.warnings);
    assert_eq!(pushed.entries[0].task_id.as_deref(), Some("OPS-1"));
}

/// The new project can have another remote; the entry's issue isn't there.
#[test]
fn an_entry_for_another_remote_stops_the_push_of_the_new_project() {
    let server = creating(|_| None);
    let (_temp, resolver, mut remote) = moved_with_entry(SyncProvider::Github, &server, true);
    remote.repo = Some("org/other".into());
    let stopped = run_push_of("OPS", &resolver, &remote, &server, None, false).result.unwrap_err();
    assert!(stopped.to_string().contains("different remote identity"), "{stopped}");
    assert_eq!((server.write_count(), pending(&resolver)), (0, 1));
}

/// A pull of the new project links it first too, instead of importing the issue as a new ticket.
#[test]
fn a_pull_of_the_new_project_does_not_import_the_issue_of_a_moved_ticket() {
    for dry_run in [true, false] {
        let server = MockApi::start(|_| (200, json!([{"number": 9, "title": "Task 1", "state": "open"}])));
        let (_temp, resolver, remote) = moved_with_entry(SyncProvider::Github, &server, true);
        let client = server.client(SyncProvider::Github);
        let mut journal = SyncJournal::open(&resolver.path, dry_run).unwrap();
        journal.reconcile(&resolver, &pending_scope(&remote, &client), Some("OPS"), None, &remote).unwrap();
        let mut recorder = recorder(SyncDirection::Pull, dry_run);
        perform_pull(
            SyncTarget { resolver: &resolver, remote: &remote, task_id: None, dry_run },
            "OPS",
            None,
            &client,
            SyncSinks { recorder: &mut recorder, warnings: &mut Vec::new(), journal: &mut journal },
        )
        .unwrap();
        assert_eq!((recorder.summary.created, recorder.entries[0].task_id.as_deref()), (0, Some("OPS-1")), "dry_run={dry_run}");
    }
}

/// DEV-2432: what a push does when the server answers with a redirect.
mod redirects {
    use super::*;

    const ELSEWHERE: &str = "The server redirects to https://new.example/";

    /// One ticket, linked to issue 7 when `link` says so, with a title and a status to push.
    fn one_ticket(provider: SyncProvider, link: bool) -> (tempfile::TempDir, TasksDirectoryResolver, SyncRemoteConfig) {
        let (temp, resolver, mut remote) = fixture(provider, 1);
        let (kind, reference, field) = match provider {
            SyncProvider::Github => ("github", "org/repo#7", "{field: state, set: closed}"),
            SyncProvider::Jira => ("jira", "ENG-7", "{field: status, set: Done}"),
        };
        remote.mapping.insert("status".into(), serde_yaml_ng::from_str(field).unwrap());
        if link {
            attach_sync_reference(&mut Storage::new(&resolver.path), "TEST-1", kind, reference).unwrap();
        }
        (temp, resolver, remote)
    }

    fn is_write(request: &RecordedRequest) -> bool {
        request.method != "GET"
    }

    fn elsewhere(request: &RecordedRequest, status: u16) -> (u16, JsonValue) {
        (status, json!({"location": format!("https://new.example{}?token=secret", request.path)}))
    }

    /// GitHub after a rename: reads and writes of the old name are redirected to the repository's number.
    fn renamed(request: &RecordedRequest) -> (u16, JsonValue) {
        if let Some(rest) = request.path.strip_prefix("/repos/org/repo") {
            let status = if is_write(request) { 307 } else { 301 };
            return (status, json!({"location": format!("/repositories/42{rest}")}));
        }
        (200, healthy(request, 9))
    }

    #[test]
    fn a_write_redirected_to_another_server_fails_and_is_not_followed() {
        for provider in PROVIDERS {
            for status in [301, 302, 307, 308] {
                let (_temp, resolver, remote) = one_ticket(provider, true);
                let server = MockApi::start(move |request| if is_write(request) { elsewhere(request, status) } else { (200, healthy(request, 0)) });
                let pushed = push(&resolver, &remote, &server, false);
                pushed.result.as_ref().unwrap();
                assert_eq!(counts(&pushed), (0, 0, 0, 1), "{provider:?} {status}: {:?}", pushed.warnings);
                assert!(server.requests().last().is_some_and(is_write), "{:?}", server.request_lines());
                assert_eq!(server.write_count(), 1);
                assert_eq!(mentions(&pushed.warnings, ELSEWHERE), 1, "{:?}", pushed.warnings);
                let setting = if provider == SyncProvider::Jira { "base_url" } else { "api_url" };
                assert_eq!(mentions(&pushed.warnings, &format!("set {setting} to https://new.example")), 1, "{:?}", pushed.warnings);
                assert_eq!(mentions(&pushed.warnings, "secret"), 0, "{:?}", pushed.warnings);
            }
        }
    }

    #[test]
    fn a_status_change_redirected_to_another_server_is_not_reported_as_set() {
        let (_temp, resolver, remote) = one_ticket(SyncProvider::Jira, true);
        let server = MockApi::start(|request| if request.method == "POST" { elsewhere(request, 301) } else { (200, healthy(request, 0)) });
        let pushed = push(&resolver, &remote, &server, false);
        assert_eq!(counts(&pushed), (0, 0, 0, 1), "{:?}", pushed.warnings);
        assert_eq!(pushed.entries[0].fields, ["summary"]);
        assert_eq!(mentions(&pushed.warnings, "status not set: "), 1, "{:?}", pushed.warnings);
        assert_eq!(mentions(&pushed.warnings, ELSEWHERE), 1, "{:?}", pushed.warnings);
    }

    /// Also in a dry run, and without a write: nothing is known about the issue.
    #[test]
    fn a_read_redirected_to_another_server_fails_the_ticket() {
        for provider in PROVIDERS {
            for dry_run in [true, false] {
                let (_temp, resolver, remote) = one_ticket(provider, true);
                let server = MockApi::start(|request| elsewhere(request, 301));
                let pushed = push(&resolver, &remote, &server, dry_run);
                assert_eq!((counts(&pushed), server.requests().len()), ((0, 0, 0, 1), 1), "{provider:?} dry_run={dry_run}: {:?}", pushed.warnings);
                assert_eq!(mentions(&pushed.warnings, ELSEWHERE), 1, "{:?}", pushed.warnings);
            }
        }
    }

    #[test]
    fn a_renamed_github_repository_is_updated_under_its_old_name() {
        let (_temp, resolver, remote) = one_ticket(SyncProvider::Github, true);
        let server = MockApi::start(renamed);
        let pushed = push(&resolver, &remote, &server, false);
        assert_eq!(counts(&pushed), (0, 1, 0, 0), "{:?}", pushed.warnings);
        let requests = server.requests();
        let [.., first, repeated] = requests.as_slice() else { panic!("{requests:?}") };
        assert_eq!((repeated.method.as_str(), repeated.path.as_str()), ("PATCH", "/repositories/42/issues/7"));
        assert!(repeated.signed_in);
        assert_eq!(repeated.body, first.body);
        assert!(repeated.body.contains("Task 1"), "{}", repeated.body);
    }

    #[test]
    fn a_renamed_github_repository_gets_one_new_issue() {
        let (_temp, resolver, remote) = fixture(SyncProvider::Github, 1);
        let server = MockApi::start(renamed);
        let pushed = push(&resolver, &remote, &server, false);
        assert_eq!(counts(&pushed), (1, 0, 0, 0), "{:?}", pushed.warnings);
        assert_eq!((pending(&resolver), linked(&resolver, &remote)), (0, 1));
        assert_eq!(server.count(|request| request.method == "POST" && request.path == "/repositories/42/issues"), 1);
    }

    #[test]
    fn a_create_whose_redirect_is_not_followed_is_tried_again_by_the_next_push() {
        // Another server, the same server without end, and no address at all.
        for location in [json!({"location": "https://new.example/repos/org/repo/issues"}), json!({"location": "/repos/org/repo/issues"}), json!({})] {
            for provider in PROVIDERS {
                let (_temp, resolver, remote) = fixture(provider, 1);
                let answer = match (&location["location"], provider) {
                    (JsonValue::String(path), SyncProvider::Jira) if path.starts_with('/') => json!({"location": "/rest/api/3/issue"}),
                    _ => location.clone(),
                };
                let redirecting = Arc::new(AtomicBool::new(true));
                let on = redirecting.clone();
                let server = creating(move |_| on.load(Ordering::SeqCst).then(|| (307, answer.clone())));
                let first = push(&resolver, &remote, &server, false);
                first.result.as_ref().unwrap();
                assert_eq!((counts(&first), pending(&resolver)), ((0, 0, 0, 1), 0), "{location}: {:?}", first.warnings);
                assert_eq!(mentions(&first.warnings, "The server redirects"), 1, "{:?}", first.warnings);
                assert!(server.count(is_create) <= 6, "{:?}", server.request_lines());

                redirecting.store(false, Ordering::SeqCst);
                let second = push(&resolver, &remote, &server, false);
                assert_eq!((counts(&second), pending(&resolver)), ((1, 0, 0, 0), 0), "{location}: {:?}", second.warnings);
            }
        }
    }

    /// A 303 answers a request that was carried out: whether an issue exists is open.
    #[test]
    fn a_see_other_answer_to_a_create_keeps_its_entry() {
        let (_temp, resolver, remote) = fixture(SyncProvider::Github, 1);
        let server = creating(|_| Some((303, json!({"location": "/repos/org/repo/issues/7"}))));
        let pushed = push(&resolver, &remote, &server, false);
        assert_eq!((counts(&pushed), pending(&resolver), server.count(is_create)), ((0, 0, 0, 1), 1, 1), "{:?}", pushed.warnings);
    }

    #[test]
    fn a_redirect_loop_fails_the_update() {
        let (_temp, resolver, remote) = one_ticket(SyncProvider::Github, true);
        let server = MockApi::start(|request| if is_write(request) { (307, json!({"location": request.path})) } else { (200, healthy(request, 0)) });
        let pushed = push(&resolver, &remote, &server, false);
        assert_eq!((counts(&pushed), server.write_count()), ((0, 0, 0, 1), 6), "{:?}", pushed.warnings);
        assert_eq!(mentions(&pushed.warnings, "more than 5 times"), 1, "{:?}", pushed.warnings);
    }

    #[test]
    fn a_redirect_is_followed_only_on_the_same_scheme_host_and_port() {
        let port = |server: &MockApi| server.address().port();
        let same: [fn(u16) -> String; 4] = [
            |port| format!("http://127.0.0.1:{port}/new?a=1"),
            |port| format!("HTTP://127.0.0.1:{port}/new?a=1#top"),
            |port| format!("//127.0.0.1:{port}/new?a=1"),
            |_| "../new?a=1".into(),
        ];
        let other: [fn(u16) -> String; 4] = [
            |port| format!("https://127.0.0.1:{port}/new"),
            |port| format!("http://localhost:{port}/new"),
            |_| "http://127.0.0.1/new".into(),
            |_| "//new.example/new".into(),
        ];
        for (addresses, followed) in [(same, true), (other, false)] {
            for address in addresses {
                let server = MockApi::start(move |request| {
                    if request.path.contains("new") {
                        return (200, json!({"number": 7}));
                    }
                    let here = request.path.rsplit_once('=').and_then(|(_, port)| port.parse().ok()).unwrap_or(0);
                    (301, json!({"location": address(here)}))
                });
                let client = server.client(SyncProvider::Github);
                let url = format!("{}/repos/org?port={}", client.auth.api_base, port(&server));
                let answer = send_json_request(&client, client.agent.get(&url).force_send_body(), None);
                assert_eq!(answer.is_ok(), followed, "{}: {answer:?}", address(port(&server)));
                assert_eq!(server.requests().len(), if followed { 2 } else { 1 });
                assert!(server.requests().iter().all(|request| request.signed_in));
                assert_eq!(client.rate_limit().is_none(), followed);
            }
        }
    }

    /// GitHub's search refuses the old name with a 422 instead of a redirect.
    #[test]
    fn a_filtered_pull_of_a_renamed_repository_searches_under_the_new_name() {
        let server = MockApi::start(|request| {
            if request.path.starts_with("/search/issues") {
                let new = request.path.contains("repo%3Aorg%2Fnew");
                return if new { (200, json!({"items": [{"number": 7, "title": "Found"}]})) } else { (422, json!({"message": "Validation Failed"})) };
            }
            if request.path == "/repositories/42" { (200, json!({"full_name": "Org/New"})) } else { renamed(request) }
        });
        let issues = github_search_issues(&server.client(SyncProvider::Github), "org/repo", "is:open", &mut Vec::new()).unwrap();
        assert_eq!(issues.len(), 1);

        // A repository that kept its name: the 422 is about the filter.
        let server = MockApi::start(|request| {
            if request.path.starts_with("/search/issues") { (422, json!({"message": "Validation Failed"})) } else { (200, json!({"full_name": "Org/Repo"})) }
        });
        let err = github_search_issues(&server.client(SyncProvider::Github), "org/repo", "is:open", &mut Vec::new()).unwrap_err();
        assert!(err.to_string().contains("422"), "{err}");
        assert_eq!(server.requests().len(), 2);
    }
}
