//! DEV-2170: what a push does when the remote clearly refuses a request, limits
//! the rate, or fails in a way that leaves open whether an issue was created.
use std::sync::Arc;
use std::sync::atomic::AtomicU16;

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
