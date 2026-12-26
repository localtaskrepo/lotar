//! DEV-117 characterization of push orchestration for both providers.
//!
//! Each scenario runs `perform_push` against a scripted local HTTP remote and
//! renders a trace of report entries, warnings, the remote request sequence
//! and the pending-link journal. The expected traces were captured from the
//! provider-specific implementation before it was consolidated, so the shared
//! orchestration must reproduce them exactly. Since DEV-1912 a status or state
//! change the remote refused fails the entry; the Jira remote here leads only to
//! `Done`, so a push of `Todo` shows that.
use crate::utils::time::Rfc3339;
use jiff::Timestamp;

use super::test_support::MockApi;
use super::*;

/// Remote answering with canned issues; `failures` lists (method, path
/// substring) pairs that get HTTP 500.
fn scripted_remote(provider: SyncProvider, failures: Vec<(&'static str, &'static str)>) -> MockApi {
    MockApi::start(move |request| {
        let (method, path) = (request.method.as_str(), request.path.as_str());
        if failures.iter().any(|(m, p)| *m == method && path.contains(p)) { (500, json!({"message": "boom"})) } else { (200, respond(provider, method, path)) }
    })
}

fn respond(provider: SyncProvider, method: &str, path: &str) -> JsonValue {
    match provider {
        SyncProvider::Jira => {
            if method == "POST" && path == "/rest/api/3/issue" {
                json!({"key": "ENG-9"})
            } else if path.contains("/transitions") {
                json!({"transitions": [{"id": "31", "to": {"name": "Done"}}]})
            } else if path.contains("/issuetype/project") {
                json!([{"name": "Task"}])
            } else if path.contains("/project/") {
                json!({"id": "1"})
            } else {
                json!({"key": "ENG-7", "fields": {"summary": "Remote title"}})
            }
        }
        SyncProvider::Github => {
            if method == "POST" && path == "/repos/org/repo/issues" {
                json!({"number": 9})
            } else {
                json!({"number": 7, "title": "Remote title", "state": "open", "labels": []})
            }
        }
    }
}

fn fixture(provider: SyncProvider) -> (tempfile::TempDir, TasksDirectoryResolver, SyncRemoteConfig) {
    let temp = tempfile::tempdir().unwrap();
    let resolver = TasksDirectoryResolver { path: temp.path().to_path_buf(), source: crate::workspace::TasksDirectorySource::CommandLineFlag };
    fs::write(crate::utils::paths::global_config_path(temp.path()), "default.project: TEST\nauto.set_reporter: false\nauto.assign_on_status: false\n").unwrap();
    let remote = SyncRemoteConfig {
        provider,
        project: (provider == SyncProvider::Jira).then(|| "ENG".into()),
        repo: (provider == SyncProvider::Github).then(|| "org/repo".into()),
        filter: None,
        push_tags: Vec::new(),
        auth_profile: None,
        mapping: match provider {
            SyncProvider::Jira => std::collections::BTreeMap::from([
                ("title".to_string(), SyncFieldMapping::Simple("summary".into())),
                ("status".to_string(), SyncFieldMapping::Simple("status".into())),
            ]),
            SyncProvider::Github => std::collections::BTreeMap::from([("title".to_string(), SyncFieldMapping::Simple("title".into()))]),
        },
    };
    (temp, resolver, remote)
}

fn new_recorder(dry_run: bool) -> SyncReportRecorder {
    SyncReportRecorder::new(SyncRunContext {
        run_id: "characterization".into(),
        started_at: Timestamp::now().to_rfc3339(),
        direction: SyncDirection::Push,
        provider: "test".into(),
        remote: "test".into(),
        project: Some("TEST".into()),
        dry_run,
    })
}

fn task_with_reference(resolver: &TasksDirectoryResolver, title: &str, kind: &str, reference: Option<&str>) -> String {
    let mut storage = Storage::new(&resolver.path);
    let task = TaskService::create(&mut storage, TaskCreate { title: title.into(), project: Some("TEST".into()), ..Default::default() }).unwrap();
    if let Some(reference) = reference {
        attach_sync_reference(&mut storage, &task.id, kind, reference).unwrap();
    }
    task.id
}

struct Outcome {
    entries: Vec<String>,
    warnings: Vec<String>,
    requests: Vec<String>,
    journal: String,
}

fn run_push(resolver: &TasksDirectoryResolver, remote: &SyncRemoteConfig, server: Option<&MockApi>, task_id: Option<&str>, dry_run: bool) -> Outcome {
    let client = server.map(|s| s.client(remote.provider));
    let mut journal = SyncJournal::open(&resolver.path, dry_run).unwrap();
    let mut recorder = new_recorder(dry_run);
    let mut warnings = Vec::new();
    perform_push(
        SyncTarget { resolver, remote, task_id, dry_run },
        Some("TEST"),
        client.as_ref(),
        SyncSinks { recorder: &mut recorder, warnings: &mut warnings, journal: &mut journal },
    )
    .unwrap();
    let host = server.map(|s| s.address().to_string()).unwrap_or_default();
    let root = resolver.path.display().to_string();
    let scrub = |text: &str| {
        let text = text.replace(&root, "ROOT");
        if host.is_empty() { text } else { text.replace(&host, "HOST") }
    };
    let entries = recorder
        .entries
        .iter()
        .map(|entry| {
            scrub(&format!(
                "{} task={} ref={} msg={} fields={}",
                entry.status,
                entry.task_id.as_deref().unwrap_or("-"),
                entry.reference.as_deref().unwrap_or("-"),
                entry.message.as_deref().unwrap_or("-"),
                entry.fields.join(",")
            ))
        })
        .collect();
    let journal_state = format!(
        "pending={} refs=[{}]",
        journal.links.len(),
        journal.links.iter().map(|link| link.reference.clone().unwrap_or_else(|| "-".into())).collect::<Vec<_>>().join(",")
    );
    Outcome {
        entries,
        warnings: warnings.iter().map(|w| scrub(w)).collect(),
        requests: server.map(MockApi::request_lines).unwrap_or_default(),
        journal: journal_state,
    }
}

fn reference_for(provider: SyncProvider, number: u32) -> (&'static str, String) {
    match provider {
        SyncProvider::Jira => ("jira", format!("ENG-{number}")),
        SyncProvider::Github => ("github", format!("org/repo#{number}")),
    }
}

fn stored_references(resolver: &TasksDirectoryResolver, id: &str) -> Vec<String> {
    TaskService::get(&Storage::new(&resolver.path), id, None).unwrap().references.iter().filter_map(|r| r.jira.clone().or_else(|| r.github.clone())).collect()
}

#[test]
fn push_update_with_changes_both_providers() {
    for provider in [SyncProvider::Jira, SyncProvider::Github] {
        let (_temp, resolver, remote) = fixture(provider);
        let (kind, reference) = reference_for(provider, 7);
        let id = task_with_reference(&resolver, "Local title", kind, Some(&reference));
        let server = scripted_remote(provider, vec![]);
        let out = run_push(&resolver, &remote, Some(&server), Some(&id), false);
        insta_like(provider, "update", &out);
    }
}

#[test]
fn push_update_skips_when_remote_already_matches() {
    for provider in [SyncProvider::Jira, SyncProvider::Github] {
        let (_temp, resolver, remote) = fixture(provider);
        let (kind, reference) = reference_for(provider, 7);
        let id = task_with_reference(&resolver, "Remote title", kind, Some(&reference));
        let server = scripted_remote(provider, vec![]);
        let out = run_push(&resolver, &remote, Some(&server), Some(&id), false);
        insta_like(provider, "update-no-diff", &out);
    }
}

#[test]
fn push_update_fetch_failure_warns_and_still_updates() {
    for provider in [SyncProvider::Jira, SyncProvider::Github] {
        let (_temp, resolver, remote) = fixture(provider);
        let (kind, reference) = reference_for(provider, 7);
        let id = task_with_reference(&resolver, "Local title", kind, Some(&reference));
        let fetch = match provider {
            SyncProvider::Jira => ("GET", "/rest/api/3/issue/ENG-7"),
            SyncProvider::Github => ("GET", "/repos/org/repo/issues/7"),
        };
        let server = scripted_remote(provider, vec![fetch]);
        let out = run_push(&resolver, &remote, Some(&server), Some(&id), false);
        insta_like(provider, "update-fetch-fails", &out);
    }
}

#[test]
fn push_update_failure_is_per_issue_and_later_tasks_continue() {
    for provider in [SyncProvider::Jira, SyncProvider::Github] {
        let (_temp, resolver, remote) = fixture(provider);
        let (kind, first) = reference_for(provider, 7);
        let (_, second) = reference_for(provider, 8);
        task_with_reference(&resolver, "First", kind, Some(&first));
        task_with_reference(&resolver, "Second", kind, Some(&second));
        let update = match provider {
            SyncProvider::Jira => ("PUT", "/rest/api/3/issue/ENG-7"),
            SyncProvider::Github => ("PATCH", "/repos/org/repo/issues/7"),
        };
        let server = scripted_remote(provider, vec![update]);
        let mut out = run_push(&resolver, &remote, Some(&server), None, false);
        // Task iteration order is not part of the contract; per-task results are.
        out.entries.sort();
        out.requests.sort();
        insta_like(provider, "update-partial-failure", &out);
    }
}

#[test]
fn push_dry_run_update_create_and_foreign_reference_make_no_requests() {
    for provider in [SyncProvider::Jira, SyncProvider::Github] {
        let (_temp, resolver, remote) = fixture(provider);
        let (kind, reference) = reference_for(provider, 7);
        let foreign = match provider {
            SyncProvider::Jira => "OTHER-3".to_string(),
            SyncProvider::Github => "other/repo#3".to_string(),
        };
        task_with_reference(&resolver, "Linked", kind, Some(&reference));
        task_with_reference(&resolver, "Unlinked", kind, None);
        task_with_reference(&resolver, "Foreign", kind, Some(&foreign));
        let mut out = run_push(&resolver, &remote, None, None, true);
        out.entries.sort();
        insta_like(provider, "dry-run", &out);
    }
}

#[test]
fn push_create_follows_journal_order_and_links_reference() {
    for provider in [SyncProvider::Jira, SyncProvider::Github] {
        let (_temp, resolver, remote) = fixture(provider);
        let id = task_with_reference(&resolver, "New work", "", None);
        let server = scripted_remote(provider, vec![]);
        let out = run_push(&resolver, &remote, Some(&server), Some(&id), false);
        insta_like(provider, "create", &out);
        let (_, expected) = reference_for(provider, 9);
        assert_eq!(stored_references(&resolver, &id), vec![expected]);
    }
}

#[test]
fn push_create_failure_leaves_indeterminate_pending_link() {
    for provider in [SyncProvider::Jira, SyncProvider::Github] {
        let (_temp, resolver, remote) = fixture(provider);
        let id = task_with_reference(&resolver, "New work", "", None);
        let create = match provider {
            SyncProvider::Jira => ("POST", "/rest/api/3/issue"),
            SyncProvider::Github => ("POST", "/repos/org/repo/issues"),
        };
        let server = scripted_remote(provider, vec![create]);
        let out = run_push(&resolver, &remote, Some(&server), Some(&id), false);
        insta_like(provider, "create-fails", &out);
        assert!(stored_references(&resolver, &id).is_empty());
    }
}

/// Map `status` on the remote: Jira's `status` or GitHub's `state`, always to `value`.
fn map_status(remote: &mut SyncRemoteConfig, value: &str) {
    let field = match remote.provider {
        SyncProvider::Jira => "status",
        SyncProvider::Github => "state",
    };
    remote.mapping.insert("status".into(), serde_yaml_ng::from_str(&format!("{{field: {field}, set: {value}}}")).unwrap());
}

#[test]
fn push_applies_the_status_of_a_new_or_linked_issue() {
    let (_temp, resolver, mut remote) = fixture(SyncProvider::Jira);
    map_status(&mut remote, "Done");
    let id = task_with_reference(&resolver, "Local title", "jira", Some("ENG-7"));
    let server = scripted_remote(SyncProvider::Jira, vec![]);
    insta_like(SyncProvider::Jira, "update-status", &run_push(&resolver, &remote, Some(&server), Some(&id), false));

    let (_temp, resolver, mut remote) = fixture(SyncProvider::Github);
    map_status(&mut remote, "closed");
    remote.mapping.insert("reason".into(), serde_yaml_ng::from_str("{field: state_reason, set: not_planned}").unwrap());
    let id = task_with_reference(&resolver, "New work", "", None);
    let server = scripted_remote(SyncProvider::Github, vec![]);
    insta_like(SyncProvider::Github, "create-closed", &run_push(&resolver, &remote, Some(&server), Some(&id), false));
    let close = server.requests().into_iter().find(|request| request.method == "PATCH").unwrap();
    assert_eq!(serde_json::from_str::<JsonValue>(&close.body).unwrap(), json!({"state": "closed", "state_reason": "not_planned"}));
}

/// Jira offers no transition to the status an issue already has.
#[test]
fn push_create_succeeds_when_the_new_jira_issue_starts_in_the_wanted_status() {
    let (_temp, resolver, remote) = fixture(SyncProvider::Jira);
    let id = task_with_reference(&resolver, "New work", "", None);
    let server = MockApi::start(|request| {
        if request.method == "GET" && request.path.starts_with("/rest/api/3/issue/ENG-9?") {
            return (200, json!({"key": "ENG-9", "fields": {"status": {"name": "TODO"}}}));
        }
        (200, respond(SyncProvider::Jira, &request.method, &request.path))
    });
    insta_like(SyncProvider::Jira, "create-in-status", &run_push(&resolver, &remote, Some(&server), Some(&id), false));
}

#[test]
fn push_create_with_a_refused_status_fails_but_keeps_the_link() {
    for provider in [SyncProvider::Jira, SyncProvider::Github] {
        let (_temp, resolver, mut remote) = fixture(provider);
        let refused = match provider {
            SyncProvider::Jira => {
                map_status(&mut remote, "Done");
                ("POST", "/rest/api/3/issue/ENG-9/transitions")
            }
            SyncProvider::Github => {
                map_status(&mut remote, "closed");
                ("PATCH", "/repos/org/repo/issues/9")
            }
        };
        let id = task_with_reference(&resolver, "New work", "", None);
        let server = scripted_remote(provider, vec![refused]);
        let out = run_push(&resolver, &remote, Some(&server), Some(&id), false);
        insta_like(provider, "create-status-fails", &out);
        let (_, expected) = reference_for(provider, 9);
        assert_eq!(stored_references(&resolver, &id), vec![expected]);

        // The next push updates that issue instead of creating a second one.
        let server = scripted_remote(provider, vec![]);
        let out = run_push(&resolver, &remote, Some(&server), Some(&id), false);
        assert!(out.entries.len() == 1 && out.entries[0].starts_with("updated "), "{:?}", out.entries);
        assert!(!out.requests.iter().any(|line| line == "POST /rest/api/3/issue" || line == "POST /repos/org/repo/issues"), "{:?}", out.requests);
    }
}

/// Compare a scenario trace with its recorded expectation.
fn insta_like(provider: SyncProvider, scenario: &str, out: &Outcome) {
    let mut actual = String::new();
    for line in &out.entries {
        actual.push_str(&format!("entry {line}\n"));
    }
    for line in &out.warnings {
        actual.push_str(&format!("warning {line}\n"));
    }
    for line in &out.requests {
        actual.push_str(&format!("request {line}\n"));
    }
    actual.push_str(&format!("journal {}\n", out.journal));
    let key = format!("{}:{scenario}", provider.as_str_for_tests());
    if let Ok(dir) = std::env::var("RECORD_SYNC_TRACES") {
        fs::write(format!("{dir}/{key}.trace"), &actual).unwrap();
        return;
    }
    let expected = expected_trace(&key);
    assert_eq!(actual, expected, "trace mismatch for {key}");
}

trait ProviderName {
    fn as_str_for_tests(&self) -> &'static str;
}

impl ProviderName for SyncProvider {
    fn as_str_for_tests(&self) -> &'static str {
        match self {
            SyncProvider::Jira => "jira",
            SyncProvider::Github => "github",
        }
    }
}

fn expected_trace(key: &str) -> String {
    let trace = match key {
        "github:create-closed" => {
            r#"entry created task=TEST-1 ref=org/repo#9 msg=Created fields: state, title fields=
request POST /repos/org/repo/issues
request PATCH /repos/org/repo/issues/9
journal pending=0 refs=[]
"#
        }
        "github:create-fails" => {
            r#"entry failed task=TEST-1 ref=- msg=Failed to create GitHub issue: Validation error: Remote API error (HTTP 500): {"message":"boom"} fields=
warning Failed to create GitHub issue for TEST-1: Validation error: Remote API error (HTTP 500): {"message":"boom"}; Validation error: Indeterminate sync creation in ROOT/.sync-pending.json. Creation will not be retried. Inspect the remote issues and local tasks, fill the missing task_id/reference in this journal with the verified identity, then retry the same project/remote. Remove an intent only after verifying creation did not occur.
request POST /repos/org/repo/issues
journal pending=1 refs=[-]
"#
        }
        "github:create-status-fails" => {
            r#"entry failed task=TEST-1 ref=org/repo#9 msg=org/repo#9 created, state not set: Validation error: Remote API error (HTTP 500): {"message":"boom"} fields=title
warning org/repo#9 created, state not set: Validation error: Remote API error (HTTP 500): {"message":"boom"}
request POST /repos/org/repo/issues
request PATCH /repos/org/repo/issues/9
journal pending=0 refs=[]
"#
        }
        "github:create" => {
            r#"entry created task=TEST-1 ref=org/repo#9 msg=Created fields: title fields=
request POST /repos/org/repo/issues
journal pending=0 refs=[]
"#
        }
        "github:dry-run" => {
            r#"entry created task=TEST-2 ref=- msg=Dry run: would create title fields=
entry skipped task=TEST-3 ref=other/repo#3 msg=Reference does not match remote fields=
entry updated task=TEST-1 ref=org/repo#7 msg=Dry run: would update fields=title
journal pending=0 refs=[]
"#
        }
        "github:update-fetch-fails" => {
            r#"entry updated task=TEST-1 ref=org/repo#7 msg=- fields=title
warning GitHub issue org/repo#7 fetch failed; skipping diff: Validation error: Remote API error (HTTP 500): {"message":"boom"}
request GET /repos/org/repo/issues/7
request PATCH /repos/org/repo/issues/7
journal pending=0 refs=[]
"#
        }
        "github:update-no-diff" => {
            r#"entry skipped task=TEST-1 ref=org/repo#7 msg=No changes to push fields=
request GET /repos/org/repo/issues/7
journal pending=0 refs=[]
"#
        }
        "github:update-partial-failure" => {
            r#"entry failed task=TEST-1 ref=org/repo#7 msg=Failed to update GitHub issue: Validation error: Remote API error (HTTP 500): {"message":"boom"} fields=
entry updated task=TEST-2 ref=org/repo#8 msg=- fields=title
warning Failed to update GitHub issue org/repo#7: Validation error: Remote API error (HTTP 500): {"message":"boom"}
request GET /repos/org/repo/issues/7
request GET /repos/org/repo/issues/8
request PATCH /repos/org/repo/issues/7
request PATCH /repos/org/repo/issues/8
journal pending=0 refs=[]
"#
        }
        "github:update" => {
            r#"entry updated task=TEST-1 ref=org/repo#7 msg=- fields=title
request GET /repos/org/repo/issues/7
request PATCH /repos/org/repo/issues/7
journal pending=0 refs=[]
"#
        }
        "jira:create-fails" => {
            r#"entry failed task=TEST-1 ref=- msg=Failed to create Jira issue: Validation error: Remote API error (HTTP 500): {"message":"boom"} fields=
warning Failed to create Jira issue for TEST-1: Validation error: Remote API error (HTTP 500): {"message":"boom"}; Validation error: Indeterminate sync creation in ROOT/.sync-pending.json. Creation will not be retried. Inspect the remote issues and local tasks, fill the missing task_id/reference in this journal with the verified identity, then retry the same project/remote. Remove an intent only after verifying creation did not occur.
request GET /rest/api/3/project/ENG
request GET /rest/api/3/issuetype/project?projectId=1
request POST /rest/api/3/issue
journal pending=1 refs=[-]
"#
        }
        "jira:create-in-status" => {
            r#"entry created task=TEST-1 ref=ENG-9 msg=Created fields: issuetype, project, status, summary fields=
request GET /rest/api/3/project/ENG
request GET /rest/api/3/issuetype/project?projectId=1
request POST /rest/api/3/issue
request GET /rest/api/3/issue/ENG-9/transitions
request GET /rest/api/3/issue/ENG-9?fields=status
journal pending=0 refs=[]
"#
        }
        "jira:create-status-fails" => {
            r#"entry failed task=TEST-1 ref=ENG-9 msg=ENG-9 created, status not set: Validation error: Remote API error (HTTP 500): {"message":"boom"} fields=summary,project,issuetype
warning ENG-9 created, status not set: Validation error: Remote API error (HTTP 500): {"message":"boom"}
request GET /rest/api/3/project/ENG
request GET /rest/api/3/issuetype/project?projectId=1
request POST /rest/api/3/issue
request GET /rest/api/3/issue/ENG-9/transitions
request POST /rest/api/3/issue/ENG-9/transitions
journal pending=0 refs=[]
"#
        }
        "jira:create" => {
            r#"entry failed task=TEST-1 ref=ENG-9 msg=ENG-9 created, status not set: Validation error: No Jira transition leads to status 'Todo'; available from here: Done fields=summary,project,issuetype
warning ENG-9 created, status not set: Validation error: No Jira transition leads to status 'Todo'; available from here: Done
request GET /rest/api/3/project/ENG
request GET /rest/api/3/issuetype/project?projectId=1
request POST /rest/api/3/issue
request GET /rest/api/3/issue/ENG-9/transitions
request GET /rest/api/3/issue/ENG-9?fields=status
journal pending=0 refs=[]
"#
        }
        "jira:dry-run" => {
            r#"entry created task=TEST-2 ref=- msg=Dry run: would create issuetype, project, status, summary fields=
entry skipped task=TEST-3 ref=OTHER-3 msg=Reference does not match remote fields=
entry updated task=TEST-1 ref=ENG-7 msg=Dry run: would update fields=summary,status
journal pending=0 refs=[]
"#
        }
        "jira:update-fetch-fails" => {
            r#"entry failed task=TEST-1 ref=ENG-7 msg=ENG-7 updated, status not set: Validation error: Remote API error (HTTP 500): {"message":"boom"} fields=summary
warning Jira issue ENG-7 fetch failed; skipping diff: Validation error: Remote API error (HTTP 500): {"message":"boom"}
warning ENG-7 updated, status not set: Validation error: Remote API error (HTTP 500): {"message":"boom"}
request GET /rest/api/3/project/ENG
request GET /rest/api/3/issuetype/project?projectId=1
request GET /rest/api/3/issue/ENG-7?fields=summary%2Cstatus
request PUT /rest/api/3/issue/ENG-7
request GET /rest/api/3/issue/ENG-7/transitions
journal pending=0 refs=[]
"#
        }
        "jira:update-no-diff" => {
            r#"entry failed task=TEST-1 ref=ENG-7 msg=ENG-7 not changed, status not set: Validation error: No Jira transition leads to status 'Todo'; available from here: Done fields=
warning ENG-7 not changed, status not set: Validation error: No Jira transition leads to status 'Todo'; available from here: Done
request GET /rest/api/3/project/ENG
request GET /rest/api/3/issuetype/project?projectId=1
request GET /rest/api/3/issue/ENG-7?fields=summary%2Cstatus
request GET /rest/api/3/issue/ENG-7/transitions
request GET /rest/api/3/issue/ENG-7?fields=status
journal pending=0 refs=[]
"#
        }
        "jira:update-partial-failure" => {
            r#"entry failed task=TEST-1 ref=ENG-7 msg=Failed to update Jira issue: Validation error: Remote API error (HTTP 500): {"message":"boom"} fields=
entry failed task=TEST-2 ref=ENG-8 msg=ENG-8 updated, status not set: Validation error: No Jira transition leads to status 'Todo'; available from here: Done fields=summary
warning Failed to update Jira issue ENG-7: Validation error: Remote API error (HTTP 500): {"message":"boom"}
warning ENG-8 updated, status not set: Validation error: No Jira transition leads to status 'Todo'; available from here: Done
request GET /rest/api/3/issue/ENG-7?fields=summary%2Cstatus
request GET /rest/api/3/issue/ENG-8/transitions
request GET /rest/api/3/issue/ENG-8?fields=status
request GET /rest/api/3/issue/ENG-8?fields=summary%2Cstatus
request GET /rest/api/3/issuetype/project?projectId=1
request GET /rest/api/3/project/ENG
request PUT /rest/api/3/issue/ENG-7
request PUT /rest/api/3/issue/ENG-8
journal pending=0 refs=[]
"#
        }
        "jira:update-status" => {
            r#"entry updated task=TEST-1 ref=ENG-7 msg=- fields=summary,status
request GET /rest/api/3/project/ENG
request GET /rest/api/3/issuetype/project?projectId=1
request GET /rest/api/3/issue/ENG-7?fields=summary%2Cstatus
request PUT /rest/api/3/issue/ENG-7
request GET /rest/api/3/issue/ENG-7/transitions
request POST /rest/api/3/issue/ENG-7/transitions
journal pending=0 refs=[]
"#
        }
        "jira:update" => {
            r#"entry failed task=TEST-1 ref=ENG-7 msg=ENG-7 updated, status not set: Validation error: No Jira transition leads to status 'Todo'; available from here: Done fields=summary
warning ENG-7 updated, status not set: Validation error: No Jira transition leads to status 'Todo'; available from here: Done
request GET /rest/api/3/project/ENG
request GET /rest/api/3/issuetype/project?projectId=1
request GET /rest/api/3/issue/ENG-7?fields=summary%2Cstatus
request PUT /rest/api/3/issue/ENG-7
request GET /rest/api/3/issue/ENG-7/transitions
request GET /rest/api/3/issue/ENG-7?fields=status
journal pending=0 refs=[]
"#
        }
        _ => return format!("<no expectation recorded for {key}>"),
    };
    trace.to_string()
}
