//! Tests for entry-point validation, auth setup, the Jira/GitHub HTTP helpers,
//! and single-task pulls (HTTP paths run against a local mock API).

use super::test_support::{MockApi, RecordedRequest, recorder, workspace};
use super::*;

fn ok(payload: JsonValue) -> (u16, JsonValue) {
    (200, payload)
}

fn query_param<'a>(request: &'a RecordedRequest, key: &str) -> Option<&'a str> {
    let (_, query) = request.path.split_once('?')?;
    query.split('&').find_map(|pair| pair.strip_prefix(&format!("{key}=")))
}

mod auth {
    use super::*;

    fn remote(provider: SyncProvider) -> SyncRemoteConfig {
        SyncRemoteConfig {
            provider,
            project: None,
            repo: None,
            filter: None,
            push_tags: Vec::new(),
            auth_profile: None,
            mapping: std::collections::BTreeMap::new(),
        }
    }

    fn build(provider: SyncProvider, profile: &SyncAuthProfile) -> (LoTaRResult<AuthContext>, Vec<String>) {
        let mut warnings = Vec::new();
        let result = build_auth_context(&remote(provider), "profile", profile, &mut warnings);
        (result, warnings)
    }

    fn error(provider: SyncProvider, profile: &SyncAuthProfile) -> String {
        match build(provider, profile).0 {
            Ok(_) => panic!("expected an auth error"),
            Err(err) => err.to_string(),
        }
    }

    #[test]
    fn github_defaults_to_a_bearer_token_against_the_public_api() {
        let (auth, warnings) = build(SyncProvider::Github, &SyncAuthProfile { token_env: Some("literal-token".into()), ..Default::default() });
        let auth = auth.unwrap();
        assert_eq!(auth.api_base, "https://api.github.com");
        assert_eq!(auth.auth_header.as_deref(), Some("Bearer literal-token"));
        assert!(warnings.is_empty());
    }

    #[test]
    fn jira_defaults_to_basic_auth_against_the_profile_url() {
        let (auth, _) = build(
            SyncProvider::Jira,
            &SyncAuthProfile {
                email_env: Some("me@example.com".into()),
                token_env: Some("secret".into()),
                base_url: Some("https://jira.example.com/".into()),
                ..Default::default()
            },
        );
        let auth = auth.unwrap();
        assert_eq!(auth.api_base, "https://jira.example.com");
        let expected = BASE64_STANDARD.encode("me@example.com:secret");
        assert_eq!(auth.auth_header, Some(format!("Basic {expected}")));
    }

    #[test]
    fn rejects_incomplete_or_unknown_settings() {
        let jira_basic = SyncAuthProfile { email_env: Some("me@example.com".into()), token_env: Some("secret".into()), ..Default::default() };
        assert!(error(SyncProvider::Jira, &jira_basic).contains("must set api_url or base_url"));

        let with_url = SyncAuthProfile { api_url: Some("https://jira.example.com".into()), ..jira_basic };
        let missing_email = SyncAuthProfile { email_env: None, ..with_url.clone() };
        assert!(error(SyncProvider::Jira, &missing_email).contains("must set email_env"));
        let missing_token = SyncAuthProfile { method: Some("token".into()), token_env: None, ..with_url.clone() };
        assert!(error(SyncProvider::Jira, &missing_token).contains("must set token_env"));
        let unknown = SyncAuthProfile { method: Some("OAuth".into()), ..with_url.clone() };
        assert!(error(SyncProvider::Jira, &unknown).contains("Unsupported auth method 'oauth'"));
        let blank = SyncAuthProfile { token_env: Some("  ".into()), ..with_url };
        assert!(error(SyncProvider::Jira, &blank).contains("token value is empty"));
    }

    #[test]
    fn unset_env_style_names_are_an_error_not_a_token() {
        // DEV-300: the name used to be sent as the token, earning a 401.
        let message = error(SyncProvider::Github, &SyncAuthProfile { token_env: Some("LOTAR_TEST_UNSET_TOKEN_9F2C".into()), ..Default::default() });
        assert!(message.contains("Environment variable 'LOTAR_TEST_UNSET_TOKEN_9F2C' is not set"), "{message}");
        // Other values are still used as the token itself.
        let (auth, warnings) = build(SyncProvider::Github, &SyncAuthProfile { token_env: Some("ghp_literalToken123".into()), ..Default::default() });
        assert_eq!(auth.unwrap().auth_header.as_deref(), Some("Bearer ghp_literalToken123"));
        assert!(warnings.is_empty());
    }

    #[test]
    fn a_token_or_email_with_characters_no_credential_holds_is_refused_without_its_value() {
        // DEV-848: a token wrapped onto a second line inside double quotes
        // (YAML folds the break into a space), curly quotes or a zero-width
        // space reached Jira and earned a bare 401.
        let jira = |email: &str, token: &str| SyncAuthProfile {
            email_env: Some(email.into()),
            token_env: Some(token.into()),
            base_url: Some("https://jira.example.com".into()),
            ..Default::default()
        };
        let cases = [
            ("ATATT3xFfGF0abc def=A1B2C3D4", "a space at character 16"),
            ("\u{201c}ATATT3xFfGF0abc=A1B2C3D4\u{201d}", "U+201C at character 1"),
            ("ATATT3xFfGF0abc\u{200b}=A1B2C3D4", "U+200B at character 16"),
            ("ATATT3xFfGF0abc\tdef", "a control character at character 16"),
        ];
        for (token, expected) in cases {
            let message = error(SyncProvider::Jira, &jira("me@example.com", token));
            assert!(message.contains("Auth profile 'profile' token in the profile holds"), "{message}");
            assert!(message.contains(expected), "{expected}: {message}");
            assert!(!message.contains("ATATT3xFfGF0"), "the error must not show the token: {message}");
        }
        let message = error(SyncProvider::Jira, &jira("me @example.com", "secret"));
        assert!(message.contains("email in the profile holds a space at character 3"), "{message}");

        // Values from the environment get the same check, naming the variable.
        let var = "LOTAR_TEST_DEV848_TOKEN";
        // SAFETY: only this test reads or writes this variable.
        unsafe { env::set_var(var, "  abc\u{a0}def  ") };
        let message = error(SyncProvider::Jira, &jira("me@example.com", var));
        unsafe { env::remove_var(var) };
        assert!(message.contains(&format!("token in ${var} holds U+00A0 at character 4")), "{message}");

        // Surrounding whitespace is trimmed and token punctuation passes.
        let (auth, _) = build(SyncProvider::Github, &SyncAuthProfile { token_env: Some("  a+b/c=-_.~  \n".into()), ..Default::default() });
        assert_eq!(auth.unwrap().auth_header.as_deref(), Some("Bearer a+b/c=-_.~"));
    }

    #[test]
    fn a_profile_for_another_provider_wins_with_a_warning() {
        let (auth, warnings) = build(
            SyncProvider::Github,
            &SyncAuthProfile {
                provider: Some(SyncProvider::Jira),
                email_env: Some("me@example.com".into()),
                token_env: Some("secret".into()),
                api_url: Some("https://jira.example.com".into()),
                ..Default::default()
            },
        );
        let auth = auth.unwrap();
        assert_eq!(auth.provider, SyncProvider::Jira);
        assert!(auth.auth_header.unwrap().starts_with("Basic "));
        assert!(warnings[0].contains("does not match remote provider"));
    }
}

mod http {
    use super::*;

    #[test]
    fn error_responses_carry_the_status_and_body() {
        let api = MockApi::start(|_| (404, json!({"message": "Not Found"})));
        let client = api.client(SyncProvider::Github);
        let err = github_fetch_issue(&client, "org/repo", 1).unwrap_err();
        assert!(err.to_string().contains("HTTP 404"));
        assert!(err.to_string().contains("Not Found"));
    }

    #[test]
    fn github_search_pages_skip_pull_requests_without_refetching_issues() {
        // DEV-286: search items are full issues; refetching each one cost up
        // to 1000 extra requests per pull.
        let api = MockApi::start(|request| {
            if request.path.starts_with("/search/issues") {
                let page = query_param(request, "page").unwrap_or("1");
                return ok(if page == "1" {
                    // A full page forces a second request.
                    let items: Vec<_> =
                        (1..=100).map(|n| if n == 3 { json!({"number": n, "pull_request": {}}) } else { json!({"number": n, "title": "search"}) }).collect();
                    json!({ "items": items })
                } else {
                    json!({"items": [{"number": 101, "title": "search"}]})
                });
            }
            (404, json!({"message": "unexpected"}))
        });
        let client = api.client(SyncProvider::Github);
        let mut warnings = Vec::new();

        let issues = github_search_issues(&client, "org/repo", "label:bug", &mut warnings).unwrap();

        assert_eq!(issues.len(), 100, "99 issues from page 1 plus 1 from page 2");
        assert!(issues.iter().all(|i| i["title"] == "search"));
        assert!(warnings.is_empty(), "{warnings:?}");
        let requests = api.requests();
        assert_eq!(requests.len(), 2, "only the two search pages");
        assert!(query_param(&requests[0], "q").unwrap().contains("repo%3Aorg%2Frepo"));
    }

    #[test]
    fn rate_limits_say_when_to_retry() {
        let api = MockApi::start(|_| (429, json!({"message": "slow down"})));
        let err = github_fetch_issue(&api.client(SyncProvider::Github), "org/repo", 1).unwrap_err();
        assert!(err.to_string().contains("rate limit"), "{err}");
    }

    #[test]
    fn github_validate_search_warns_about_search_limits() {
        let api = MockApi::start(|_| ok(json!({"items": []})));
        let mut warnings = Vec::new();
        github_validate_search(&api.client(SyncProvider::Github), "org/repo", "is:open", &mut warnings).unwrap();
        assert!(warnings[0].contains("search API"));
        assert_eq!(query_param(&api.requests()[0], "per_page"), Some("1"));
    }

    #[test]
    fn jira_search_follows_next_page_tokens_and_requests_mapped_fields() {
        // DEV-262: the enhanced search has no `total` and ignores startAt;
        // pulls stopped after the first page.
        let api = MockApi::start(|request| {
            let issues = |range: std::ops::RangeInclusive<u32>| -> Vec<JsonValue> { range.map(|n| json!({"key": format!("ENG-{n}")})).collect() };
            ok(match query_param(request, "nextPageToken") {
                None => json!({"issues": issues(1..=100), "nextPageToken": "p2", "isLast": false}),
                Some("p2") => json!({"issues": issues(101..=120), "isLast": true}),
                Some(_) => json!({"issues": []}),
            })
        });
        let remote = SyncRemoteConfig {
            provider: SyncProvider::Jira,
            project: Some("ENG".into()),
            repo: None,
            filter: None,
            push_tags: Vec::new(),
            auth_profile: None,
            mapping: std::collections::BTreeMap::from([("points".to_string(), serde_yaml_ng::from_str("{field: customfield_10016}").unwrap())]),
        };
        let issues = jira_search_issues(&api.client(SyncProvider::Jira), &remote).unwrap();
        assert_eq!(issues.len(), 120);
        let requests = api.requests();
        assert_eq!(requests.len(), 2);
        let fields = query_param(&requests[0], "fields").unwrap();
        assert!(fields.contains("customfield_10016"), "{fields}");
        assert!(query_param(&requests[0], "startAt").is_none());
    }

    #[test]
    fn jira_transition_posts_the_matching_transition_id() {
        let api = MockApi::start(|request| {
            if request.method == "GET" {
                ok(json!({"transitions": [
                    {"id": "11", "name": "In Progress"},
                    {"id": "31", "name": "Done"},
                ]}))
            } else {
                ok(json!({}))
            }
        });
        let client = api.client(SyncProvider::Jira);

        jira_transition_issue(&client, "ENG-1", "done").unwrap();
        let err = jira_transition_issue(&client, "ENG-1", "Archived").unwrap_err();

        assert!(err.to_string().contains("No Jira transition named 'Archived'"));
        let posts: Vec<_> = api.requests().into_iter().filter(|r| r.method == "POST").collect();
        assert_eq!(posts.len(), 1);
        assert_eq!(posts[0].path, "/rest/api/3/issue/ENG-1/transitions");
        let body: JsonValue = serde_json::from_str(&posts[0].body).unwrap();
        assert_eq!(body, json!({"transition": {"id": "31"}}));
    }

    #[test]
    fn jira_user_lookup_resolves_once_and_reports_failures() {
        let api = MockApi::start(|request| match query_param(request, "query") {
            Some("ada") => ok(json!([
                {"accountId": "557058:adam", "displayName": "Adam"},
                {"accountId": "557058:ada", "displayName": "Ada"},
            ])),
            Some("jane") => ok(json!([
                {"accountId": "557058:jane1", "displayName": "Jane"},
                {"accountId": "557058:jane2", "displayName": "jane"},
            ])),
            Some("nobody") => ok(json!([{"accountId": "557058:nob", "displayName": "Nobody Else"}])),
            _ => (500, json!({"message": "down"})),
        });
        let client = api.client(SyncProvider::Jira);
        let mut cache = LookupCache::default();
        let mut warnings = Vec::new();
        let mut lookup = |value: &str, warnings: &mut Vec<String>| jira_user_value(value, "assignee", Some(&client), &mut cache, warnings);

        let expected = Some(json!({"accountId": "557058:ada"}));
        assert_eq!(lookup("ada", &mut warnings), expected);
        assert_eq!(lookup("ADA", &mut warnings), expected, "cached, case-insensitive");
        assert_eq!(
            lookup("accountId:5b10ac8d82e05b22cc7d4ef5", &mut warnings),
            Some(json!({"accountId": "5b10ac8d82e05b22cc7d4ef5"})),
            "account ids skip the lookup"
        );
        assert_eq!(lookup("nobody", &mut warnings), None, "fuzzy hits don't count");
        assert_eq!(lookup("jane", &mut warnings), None, "two exact matches");
        assert_eq!(lookup("broken", &mut warnings), None);
        assert_eq!(lookup("  ", &mut warnings), None);

        assert_eq!(api.requests().len(), 4, "ada, nobody, jane, broken");
        assert!(warnings.iter().any(|w| w.contains("'jane' is ambiguous")));
        assert!(warnings.iter().any(|w| w.contains("Failed to resolve Jira user 'broken'")));
        assert!(warnings.iter().any(|w| w.contains("value 'nobody' is not an accountId")));
    }
}

mod jira_values {
    use super::*;

    #[test]
    fn adf_round_trips_plain_text() {
        let adf = jira_text_to_adf("Hello world");
        assert_eq!(jira_adf_to_text(&adf), "Hello world");
        assert_eq!(jira_text_to_adf("   "), JsonValue::Null);

        let nested = json!({"content": [
            {"type": "paragraph", "content": [{"type": "text", "text": "First "}, {"type": "text", "text": "line"}]},
            {"type": "paragraph", "content": [{"type": "text", "text": "  "}]},
            {"type": "paragraph", "content": [{"type": "text", "text": "Second"}]},
        ]});
        assert_eq!(jira_adf_to_text(&nested), "First line\n\nSecond");
    }

    #[test]
    fn account_ids_need_a_plausible_shape() {
        assert_eq!(normalize_jira_account_id(" accountId: 712020:abc-def "), Some("712020:abc-def".into()));
        assert_eq!(normalize_jira_account_id("short"), None);
        assert_eq!(normalize_jira_account_id("someone@example.com"), None);
        assert_eq!(normalize_jira_account_id(""), None);
    }

    #[test]
    fn issue_types_match_case_insensitively_then_fall_back() {
        let mut warnings = Vec::new();
        let unknown = LookupCache::default();
        assert_eq!(resolve_jira_issue_type("Bug", &unknown, &mut warnings), "Bug");

        let known = LookupCache { issue_types: Some(vec!["Story".into(), "Task".into(), "Bug".into()]), ..Default::default() };
        assert_eq!(resolve_jira_issue_type("bug", &known, &mut warnings), "Bug");
        assert!(warnings.is_empty());
        assert_eq!(resolve_jira_issue_type("Epic", &known, &mut warnings), "Task");
        assert!(warnings[0].contains("falling back to 'Task'"));

        let no_task = LookupCache { issue_types: Some(vec!["Story".into()]), ..Default::default() };
        assert_eq!(resolve_jira_issue_type("Epic", &no_task, &mut warnings), "Story");
    }
}

mod targeted_pull {
    use super::*;

    fn github_issue_route(request: &RecordedRequest) -> (u16, JsonValue) {
        if request.path == "/repos/org/repo/issues/7" {
            ok(json!({"number": 7, "title": "Remote title", "state": "open"}))
        } else {
            (404, json!({"message": "unexpected"}))
        }
    }

    /// GitHub remote that maps the issue title onto the task title.
    fn titled_remote(mut remote: SyncRemoteConfig) -> SyncRemoteConfig {
        remote.mapping.insert("title".into(), SyncFieldMapping::Simple("title".into()));
        remote
    }

    fn task_with_reference(resolver: &TasksDirectoryResolver, reference: Option<&str>) -> TaskDTO {
        let mut storage = Storage::new(&resolver.path);
        let task = TaskService::create(&mut storage, TaskCreate { title: "Local title".into(), project: Some("TEST".into()), ..Default::default() }).unwrap();
        match reference {
            Some(reference) => attach_sync_reference(&mut storage, &task.id, "github", reference).unwrap().0,
            None => task,
        }
    }

    fn pull_one(
        resolver: &TasksDirectoryResolver,
        remote: &SyncRemoteConfig,
        api: &MockApi,
        task_id: &str,
        dry_run: bool,
    ) -> (LoTaRResult<()>, SyncReportRecorder) {
        let mut recorder = recorder(SyncDirection::Pull, dry_run);
        let mut journal = SyncJournal::open(&resolver.path, dry_run).unwrap();
        let result = perform_pull(
            SyncTarget { resolver, remote, task_id: Some(task_id), dry_run },
            "TEST",
            None,
            &api.client(SyncProvider::Github),
            SyncSinks { recorder: &mut recorder, warnings: &mut Vec::new(), journal: &mut journal },
        );
        (result, recorder)
    }

    fn title(resolver: &TasksDirectoryResolver, id: &str) -> String {
        TaskService::get(&Storage::new(&resolver.path), id, None).unwrap().title
    }

    #[test]
    fn dry_run_reports_the_update_without_writing() {
        let (_temp, resolver, remote) = workspace(SyncProvider::Github);
        let remote = titled_remote(remote);
        let task = task_with_reference(&resolver, Some("org/repo#7"));
        let api = MockApi::start(github_issue_route);

        let (result, recorder) = pull_one(&resolver, &remote, &api, &task.id, true);

        result.unwrap();
        assert_eq!(recorder.summary.updated, 1);
        let entry = &recorder.entries[0];
        assert_eq!(entry.reference.as_deref(), Some("org/repo#7"));
        assert!(entry.fields.contains(&"title".to_string()));
        assert_eq!(entry.message.as_deref(), Some("Dry run: would update"));
        assert_eq!(title(&resolver, &task.id), "Local title");
    }

    /// DEV-1653: a remote system's names are saved as they are.
    #[test]
    fn a_name_the_task_service_would_refuse_is_pulled() {
        let (_temp, resolver, remote) = workspace(SyncProvider::Jira);
        let mut remote = titled_remote(remote);
        remote.mapping.insert("assignee".into(), SyncFieldMapping::Simple("assignee".into()));
        let mut storage = Storage::new(&resolver.path);
        let task = task_with_reference(&resolver, None);
        attach_sync_reference(&mut storage, &task.id, "jira", "ENG-7").unwrap();
        let issue = |key: &str| json!({"id": key, "key": key, "fields": {"summary": "Remote", "assignee": {"accountId": "557058:ada", "displayName": "Ada (ex-staff)"}}});
        let api = MockApi::start(move |request| {
            if request.path.contains("search") { ok(json!({"issues": [issue("ENG-7"), issue("ENG-8")], "isLast": true})) } else { ok(issue("ENG-7")) }
        });
        let mut recorder = recorder(SyncDirection::Pull, false);
        let mut journal = SyncJournal::open(&resolver.path, false).unwrap();
        perform_pull(
            SyncTarget { resolver: &resolver, remote: &remote, task_id: None, dry_run: false },
            "TEST",
            None,
            &api.client(SyncProvider::Jira),
            SyncSinks { recorder: &mut recorder, warnings: &mut Vec::new(), journal: &mut journal },
        )
        .unwrap();

        drop(journal);
        assert_eq!((recorder.summary.updated, recorder.summary.created, recorder.summary.failed), (1, 1, 0));
        for id in ["TEST-1", "TEST-2"] {
            assert_eq!(TaskService::get(&storage, id, None).unwrap().assignee.as_deref(), Some("Ada (ex-staff)"), "{id}");
        }

        std::fs::write(resolver.path.join("TEST/1.yml"), std::fs::read_to_string(resolver.path.join("TEST/1.yml")).unwrap().replace("Ada (ex-staff)", "ada"))
            .unwrap();
        let mut one = self::recorder(SyncDirection::Pull, false);
        let mut journal = SyncJournal::open(&resolver.path, false).unwrap();
        perform_pull(
            SyncTarget { resolver: &resolver, remote: &remote, task_id: Some("TEST-1"), dry_run: false },
            "TEST",
            None,
            &api.client(SyncProvider::Jira),
            SyncSinks { recorder: &mut one, warnings: &mut Vec::new(), journal: &mut journal },
        )
        .unwrap();
        assert_eq!(one.summary.updated, 1);
    }

    /// DEV-1694: the next pull finds the project by the same name.
    #[test]
    fn a_pull_records_the_name_of_the_project_it_starts() {
        let (_temp, resolver, remote) = workspace(SyncProvider::Jira);
        let mut remote = titled_remote(remote);
        remote.mapping.insert("assignee".into(), SyncFieldMapping::Simple("assignee".into()));
        let api = MockApi::start(|_| {
            let fields = json!({"summary": "Remote", "assignee": {"accountId": "1", "displayName": "Ada"}});
            ok(json!({"issues": [{"id": "ENG-8", "key": "ENG-8", "fields": fields}], "isLast": true}))
        });
        let mut recorder = recorder(SyncDirection::Pull, false);
        let mut journal = SyncJournal::open(&resolver.path, false).unwrap();
        perform_pull(
            SyncTarget { resolver: &resolver, remote: &remote, task_id: None, dry_run: false },
            "AUTH",
            Some("AUTHOR"),
            &api.client(SyncProvider::Jira),
            SyncSinks { recorder: &mut recorder, warnings: &mut Vec::new(), journal: &mut journal },
        )
        .unwrap();
        assert_eq!(recorder.summary.created, 1);
        assert_eq!(crate::utils::project::find_project("AUTHOR", &resolver.path).as_deref(), Some("AUTH"));
    }

    #[test]
    fn a_multi_line_remote_title_is_pulled_once_as_one_line() {
        let (_temp, resolver, remote) = workspace(SyncProvider::Github);
        let remote = titled_remote(remote);
        let task = task_with_reference(&resolver, Some("org/repo#7"));
        let api = MockApi::start(|_| ok(json!({"number": 7, "title": "Remote\r\ntitle", "state": "open"})));

        let (result, recorder) = pull_one(&resolver, &remote, &api, &task.id, false);
        result.unwrap();
        assert_eq!(recorder.summary.updated, 1);
        assert_eq!(title(&resolver, &task.id), "Remote title");

        let (result, recorder) = pull_one(&resolver, &remote, &api, &task.id, false);
        result.unwrap();
        assert_eq!(recorder.summary.updated, 0);
    }

    #[test]
    fn applies_the_remote_issue_and_then_has_nothing_to_do() {
        let (_temp, resolver, remote) = workspace(SyncProvider::Github);
        let remote = titled_remote(remote);
        let task = task_with_reference(&resolver, Some("org/repo#7"));
        let api = MockApi::start(github_issue_route);

        pull_one(&resolver, &remote, &api, &task.id, false).0.unwrap();
        assert_eq!(title(&resolver, &task.id), "Remote title");

        let (result, recorder) = pull_one(&resolver, &remote, &api, &task.id, false);
        result.unwrap();
        assert_eq!(recorder.summary.skipped, 1);
        assert_eq!(recorder.entries[0].message.as_deref(), Some("No changes to apply"));
    }

    #[test]
    fn rejects_tasks_without_a_usable_reference() {
        let (_temp, resolver, remote) = workspace(SyncProvider::Github);
        let remote = titled_remote(remote);
        let api = MockApi::start(github_issue_route);

        let unlinked = task_with_reference(&resolver, None);
        let err = pull_one(&resolver, &remote, &api, &unlinked.id, false).0.unwrap_err();
        assert!(err.to_string().contains("missing a remote reference"));

        let other_repo = task_with_reference(&resolver, Some("other/repo#7"));
        let err = pull_one(&resolver, &remote, &api, &other_repo.id, false).0.unwrap_err();
        assert!(err.to_string().contains("does not match this remote"));

        let err = pull_one(&resolver, &remote, &api, "  ", false).0.unwrap_err();
        assert!(err.to_string().contains("Task id cannot be empty"));
        assert!(api.requests().is_empty());
    }
}

mod entry_points {
    use super::*;

    /// Workspace whose global config defines `origin` (GitHub) and, when
    /// `with_remotes` is false, no remotes at all.
    fn configured(with_remotes: bool) -> (tempfile::TempDir, TasksDirectoryResolver) {
        let (temp, resolver, _) = workspace(SyncProvider::Github);
        if with_remotes {
            let path = crate::utils::paths::global_config_path(temp.path());
            let mut config = fs::read_to_string(&path).unwrap();
            config.push_str("remotes:\n  origin:\n    provider: github\n    repo: org/repo\n");
            fs::write(path, config).unwrap();
        }
        (temp, resolver)
    }

    fn run_error(resolver: &TasksDirectoryResolver, direction: SyncDirection, options: SyncOptions<'_>) -> String {
        SyncService::run(resolver, direction, options).unwrap_err().to_string()
    }

    #[test]
    fn run_rejects_missing_unknown_and_unconfigured_remotes() {
        let (_temp, resolver) = configured(true);
        let blank = SyncOptions { remote: "  ", ..Default::default() };
        assert!(run_error(&resolver, SyncDirection::Push, blank).contains("remote name is required"));
        let unknown = SyncOptions { remote: "upstream", ..Default::default() };
        assert!(run_error(&resolver, SyncDirection::Push, unknown).contains("Unknown sync remote 'upstream'. Available: origin"));

        let (_temp, bare) = configured(false);
        let origin = SyncOptions { remote: "origin", ..Default::default() };
        assert!(run_error(&bare, SyncDirection::Push, origin).contains("No remotes are configured"));
    }

    #[test]
    fn run_keeps_targeted_tasks_inside_the_project() {
        let (_temp, resolver) = configured(true);
        let options = SyncOptions { remote: "origin", project: Some("TEST"), task_id: Some("OTHER-1"), dry_run: true, ..Default::default() };
        assert!(run_error(&resolver, SyncDirection::Push, options).contains("Task 'OTHER-1' does not belong to project 'TEST'"));
    }

    #[test]
    fn pull_needs_an_auth_profile_even_when_dry() {
        let (_temp, resolver) = configured(true);
        let options = SyncOptions { remote: "origin", dry_run: true, ..Default::default() };
        assert!(run_error(&resolver, SyncDirection::Pull, options).contains("Auth profile is required for sync operations"));
    }

    #[test]
    fn validate_requires_a_remote_and_an_auth_profile() {
        let (_temp, resolver) = configured(true);
        let err = |result: LoTaRResult<SyncValidateResponse>| result.unwrap_err().to_string();

        assert!(err(SyncService::validate(&resolver, None, None, None, None)).contains("remote name is required"));
        assert!(err(SyncService::validate(&resolver, None, Some("upstream"), None, None)).contains("Unknown sync remote 'upstream'"));
        let override_config = SyncRemoteConfig {
            provider: SyncProvider::Github,
            project: None,
            repo: Some("org/repo".into()),
            filter: None,
            push_tags: Vec::new(),
            auth_profile: None,
            mapping: std::collections::BTreeMap::new(),
        };
        let response = SyncService::validate(&resolver, None, None, Some(override_config), None);
        assert!(err(response).contains("Auth profile is required for sync validation"));
    }
}

mod versions {
    use super::*;

    // Recorded shapes: Jira's `fixVersions` is a list of version objects,
    // a GitHub issue's `milestone` an object (DEV-392).
    fn jira_issue() -> JsonValue {
        json!({"key": "ENG-7", "fields": {"summary": "Crash", "fixVersions": [
            {"self": "https://jira.example.com/rest/api/3/version/10001", "id": "10001", "name": "0.15.0", "archived": false, "released": false},
        ]}})
    }

    fn github_issue() -> JsonValue {
        json!({"number": 7, "title": "Crash", "state": "open", "milestone": {
            "url": "https://api.github.com/repos/org/repo/milestones/3", "number": 3, "title": "v0.15.0", "state": "open",
        }})
    }

    fn github_milestones() -> JsonValue {
        json!([{"number": 2, "title": "v0.14.0", "state": "closed"}, {"number": 3, "title": "v0.15.0", "state": "open"}])
    }

    /// Workspace whose `fixed_in` field holds versions, with a remote that
    /// maps it to `remote_field`.
    fn versioned(provider: SyncProvider, remote_field: &str) -> (tempfile::TempDir, TasksDirectoryResolver, SyncRemoteConfig) {
        let (temp, resolver, mut remote) = workspace(provider);
        let path = crate::utils::paths::global_config_path(temp.path());
        let mut config = fs::read_to_string(&path).unwrap();
        config.push_str("custom:\n  fields:\n    - { name: fixed_in, type: version }\n");
        fs::write(path, config).unwrap();
        remote.mapping.insert("fixed_in".into(), SyncFieldMapping::Simple(remote_field.into()));
        (temp, resolver, remote)
    }

    fn task(resolver: &TasksDirectoryResolver, provider: &str, reference: &str, fixed_in: Option<&str>) -> TaskDTO {
        let mut storage = Storage::new(&resolver.path);
        let mut create = TaskCreate { title: "Crash".into(), project: Some("TEST".into()), ..Default::default() };
        if let Some(version) = fixed_in {
            create.custom_fields = Some(CustomFields::from_iter([("fixed_in".to_string(), crate::types::custom_value_string(version))]));
        }
        let task = TaskService::create(&mut storage, create).unwrap();
        attach_sync_reference(&mut storage, &task.id, provider, reference).unwrap().0
    }

    fn pull(resolver: &TasksDirectoryResolver, remote: &SyncRemoteConfig, api: &MockApi, task_id: &str) -> SyncReportRecorder {
        let mut recorder = recorder(SyncDirection::Pull, false);
        let mut journal = SyncJournal::open(&resolver.path, false).unwrap();
        perform_pull(
            SyncTarget { resolver, remote, task_id: Some(task_id), dry_run: false },
            "TEST",
            None,
            &api.client(remote.provider),
            SyncSinks { recorder: &mut recorder, warnings: &mut Vec::new(), journal: &mut journal },
        )
        .unwrap();
        recorder
    }

    fn fixed_in(resolver: &TasksDirectoryResolver, id: &str) -> Option<Vec<String>> {
        let task = TaskService::get(&Storage::new(&resolver.path), id, None).unwrap();
        crate::utils::custom_fields::find_value(&task.custom_fields, "fixed_in").map(crate::utils::version::value_strings)
    }

    #[test]
    fn jira_fix_versions_pull_by_name() {
        let (_temp, resolver, remote) = versioned(SyncProvider::Jira, "fixVersions");
        let task = task(&resolver, "jira", "ENG-7", None);
        let api = MockApi::start(|_| ok(jira_issue()));

        pull(&resolver, &remote, &api, &task.id);
        assert_eq!(fixed_in(&resolver, &task.id), Some(vec!["0.15.0".to_string()]));
        assert!(query_param(&api.requests()[0], "fields").unwrap().contains("fixVersions"));

        let again = pull(&resolver, &remote, &api, &task.id);
        assert_eq!(again.entries[0].message.as_deref(), Some("No changes to apply"));
    }

    #[test]
    fn github_milestone_pulls_its_title_as_a_version() {
        let (_temp, resolver, remote) = versioned(SyncProvider::Github, "milestone");
        let task = task(&resolver, "github", "org/repo#7", None);
        let api = MockApi::start(|_| ok(github_issue()));

        pull(&resolver, &remote, &api, &task.id);
        assert_eq!(fixed_in(&resolver, &task.id), Some(vec!["0.15.0".to_string()]), "the leading v is dropped");

        let again = pull(&resolver, &remote, &api, &task.id);
        assert_eq!(again.entries[0].message.as_deref(), Some("No changes to apply"), "v0.15.0 is the stored 0.15.0");
    }

    #[test]
    fn jira_push_sends_version_names_and_skips_an_unchanged_issue() {
        let (_temp, resolver, remote) = versioned(SyncProvider::Jira, "fixVersions");
        let task = task(&resolver, "jira", "ENG-7", Some("0.15.0"));

        let mut payload = build_jira_payload(&remote, &task, SyncOperation::Update, None, &mut LookupCache::default(), &mut Vec::new());
        assert_eq!(payload.fields.get("fixVersions"), Some(&json!([{"name": "0.15.0"}])));
        assert!(filter_jira_payload_against_issue(&jira_issue(), &mut payload).is_empty(), "already fixed in 0.15.0");

        let mut payload = build_jira_payload(&remote, &task, SyncOperation::Update, None, &mut LookupCache::default(), &mut Vec::new());
        let other = json!({"fields": {"fixVersions": [{"id": "10000", "name": "0.14.0"}]}});
        assert_eq!(filter_jira_payload_against_issue(&other, &mut payload), vec!["fixVersions".to_string()]);
    }

    #[test]
    fn jira_push_uses_the_projects_v_named_version() {
        let (_temp, resolver, remote) = versioned(SyncProvider::Jira, "fixVersions");
        let task = task(&resolver, "jira", "ENG-7", Some("0.15.0"));
        let api = MockApi::start(|request| {
            if request.path == "/rest/api/3/project/ENG/versions" {
                ok(json!([{"id": "10000", "name": "v0.14.0"}, {"id": "10001", "name": "v0.15.0"}]))
            } else {
                (404, json!({"errorMessages": ["unexpected"]}))
            }
        });
        let client = api.client(SyncProvider::Jira);
        let mut lookup = LookupCache::default();
        let mut warnings = Vec::new();

        let mut payload = build_jira_payload(&remote, &task, SyncOperation::Update, Some(&client), &mut lookup, &mut warnings);
        assert_eq!(payload.fields.get("fixVersions"), Some(&json!([{"name": "v0.15.0"}])), "0.15.0 is the project's v0.15.0");
        let unchanged = json!({"fields": {"fixVersions": [{"id": "10001", "name": "v0.15.0"}]}});
        assert!(filter_jira_payload_against_issue(&unchanged, &mut payload).is_empty(), "already fixed in v0.15.0");

        let mut payload = build_jira_payload(&remote, &task, SyncOperation::Update, None, &mut LookupCache::default(), &mut Vec::new());
        assert!(filter_jira_payload_against_issue(&unchanged, &mut payload).is_empty(), "a stored 0.15.0 matches v0.15.0");

        let mut payload = build_jira_payload(&remote, &task, SyncOperation::Update, Some(&client), &mut lookup, &mut warnings);
        let older = json!({"fields": {"fixVersions": [{"id": "10000", "name": "v0.14.0"}]}});
        assert_eq!(filter_jira_payload_against_issue(&older, &mut payload), vec!["fixVersions".to_string()]);
        assert_eq!(payload.fields.get("fixVersions"), Some(&json!([{"name": "v0.15.0"}])));
        assert_eq!(api.requests().len(), 1, "versions are listed once per push");
        assert!(warnings.is_empty(), "{warnings:?}");
    }

    #[test]
    fn github_push_sends_the_milestone_number() {
        let (_temp, resolver, remote) = versioned(SyncProvider::Github, "milestone");
        let task = task(&resolver, "github", "org/repo#7", Some("0.15.0"));
        let api = MockApi::start(|request| {
            if request.path.starts_with("/repos/org/repo/milestones") { ok(github_milestones()) } else { (404, json!({"message": "unexpected"})) }
        });
        let client = api.client(SyncProvider::Github);
        let mut lookup = LookupCache::default();
        let mut warnings = Vec::new();

        let mut payload = build_github_payload(&remote, &task, SyncOperation::Update, Some(&client), &mut lookup, &mut warnings);
        assert_eq!(payload.to_json(true)["milestone"], json!(3), "0.15.0 is milestone v0.15.0");
        assert_eq!(github_payload_field_names(&payload), vec!["milestone".to_string()]);
        assert!(filter_github_payload_against_issue(&github_issue(), &mut payload).is_empty(), "already on milestone 3");

        build_github_payload(&remote, &task, SyncOperation::Update, Some(&client), &mut lookup, &mut warnings);
        assert_eq!(api.requests().len(), 1, "milestones are listed once per push");
        assert_eq!(query_param(&api.requests()[0], "state"), Some("all"));
        assert!(warnings.is_empty(), "{warnings:?}");
    }

    #[test]
    fn github_push_refuses_a_milestone_that_does_not_exist() {
        let (_temp, resolver, remote) = versioned(SyncProvider::Github, "milestone");
        let task = task(&resolver, "github", "org/repo#7", Some("0.16.0"));
        let api = MockApi::start(|_| ok(github_milestones()));
        let mut warnings = Vec::new();

        let payload =
            build_github_payload(&remote, &task, SyncOperation::Update, Some(&api.client(SyncProvider::Github)), &mut LookupCache::default(), &mut warnings);
        assert!(payload.to_json(true).get("milestone").is_none());
        assert!(payload.is_empty(true));
        assert_eq!(warnings, vec![format!("{}: GitHub milestone '0.16.0' does not exist in org/repo; create it on GitHub first", task.id)]);
    }
}

mod push_tags {
    use super::*;

    fn push(resolver: &TasksDirectoryResolver, remote: &SyncRemoteConfig, task_id: Option<&str>) -> SyncReportRecorder {
        let mut recorder = recorder(SyncDirection::Push, true);
        let mut journal = SyncJournal::open(&resolver.path, true).unwrap();
        perform_push(
            SyncTarget { resolver, remote, task_id, dry_run: true },
            Some("TEST"),
            None,
            SyncSinks { recorder: &mut recorder, warnings: &mut Vec::new(), journal: &mut journal },
        )
        .unwrap();
        recorder
    }

    fn create(resolver: &TasksDirectoryResolver, title: &str, tags: &[&str]) -> String {
        let create =
            TaskCreate { title: title.into(), project: Some("TEST".into()), tags: tags.iter().map(|tag| tag.to_string()).collect(), ..Default::default() };
        TaskService::create(&mut Storage::new(&resolver.path), create).unwrap().id
    }

    // GitHub as public intake: only tasks tagged for it become issues (DEV-182).
    #[test]
    fn push_selects_only_tasks_with_a_push_tag() {
        let (_temp, resolver, mut remote) = workspace(SyncProvider::Github);
        remote.push_tags = vec!["public".into()];
        let public = create(&resolver, "Shown", &["Public"]);
        let private = create(&resolver, "Internal", &["agent"]);

        let run = push(&resolver, &remote, None);
        let ids: Vec<_> = run.entries.iter().map(|entry| entry.task_id.clone()).collect();
        assert_eq!(ids, vec![Some(public.clone())], "the untagged task is left out");
        assert_eq!(run.entries[0].status, "created");

        let named = push(&resolver, &remote, Some(&private));
        assert_eq!(named.entries[0].status, "skipped");
        assert_eq!(named.entries[0].message.as_deref(), Some("Not tagged for push (push_tags: public)"));

        remote.push_tags.clear();
        assert_eq!(push(&resolver, &remote, None).entries.len(), 2, "no push_tags pushes every task");
    }
}
