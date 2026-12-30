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
        let query = query_param(&requests[0], "q").unwrap();
        assert!(query.contains("repo%3Aorg%2Frepo"));
        assert!(!query.contains("state"), "DEV-1736: {query}");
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
        let requests = api.requests();
        assert_eq!(query_param(&requests[0], "per_page"), Some("1"));
        let query = query_param(&requests[0], "q").unwrap();
        assert!(query.contains("is%3Aopen") && !query.contains("state"), "DEV-1736: {query}");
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

        assert!(err.to_string().contains("No Jira transition leads to status 'Archived'; available from here: In Progress, Done"), "{err}");
        let posts: Vec<_> = api.requests().into_iter().filter(|r| r.method == "POST").collect();
        assert_eq!(posts.len(), 1);
        assert_eq!(posts[0].path, "/rest/api/3/issue/ENG-1/transitions");
        let body: JsonValue = serde_json::from_str(&posts[0].body).unwrap();
        assert_eq!(body, json!({"transition": {"id": "31"}}));
    }

    /// The transition id a push of `status` posts, or its error.
    fn transition_for(transitions: JsonValue, status: &str) -> Result<String, String> {
        let api = MockApi::start(move |request| ok(if request.method == "GET" { json!({"transitions": transitions}) } else { json!({}) }));
        jira_transition_issue(&api.client(SyncProvider::Jira), "ENG-1", status).map_err(|err| err.to_string())?;
        let post = api.requests().into_iter().find(|r| r.method == "POST").expect("a transition was posted");
        let body: JsonValue = serde_json::from_str(&post.body).unwrap();
        Ok(body["transition"]["id"].as_str().unwrap().to_string())
    }

    #[test]
    fn jira_transition_is_found_by_the_status_it_leads_to() {
        let transitions = json!([
            {"id": "11", "name": "Close", "to": {"name": "Done"}},
            {"id": "21", "name": "Start Progress", "to": {"name": "In Progress"}},
        ]);
        assert_eq!(transition_for(transitions.clone(), "in progress").unwrap(), "21");
        // Mappings that list the transition's own name keep working.
        assert_eq!(transition_for(transitions, "start progress").unwrap(), "21");
    }

    #[test]
    fn jira_transition_target_status_wins_over_the_transition_name() {
        let transitions = json!([
            {"id": "11", "name": "Review", "to": {"name": "Closed"}},
            {"id": "21", "name": "Submit", "to": {"name": "Review"}},
        ]);
        assert_eq!(transition_for(transitions, "Review").unwrap(), "21");
    }

    #[test]
    fn jira_transition_with_the_status_name_wins_among_those_leading_to_it() {
        let mut transitions = vec![
            json!({"id": "11", "name": "Reject", "to": {"name": "Done"}}),
            json!({"id": "21", "name": "Resolve", "to": {"name": "Done"}}),
            json!({"id": "31", "name": "done", "to": {"name": "Done"}}),
        ];
        assert_eq!(transition_for(json!(transitions), "Done").unwrap(), "31");
        transitions.pop();
        assert_eq!(transition_for(json!(transitions), "Done").unwrap(), "11");
    }

    #[test]
    fn jira_transition_error_lists_each_available_status_once() {
        let transitions = json!([
            {"id": "11", "name": "Reject", "to": {"name": "Done"}},
            {"id": "21", "name": "Resolve", "to": {"name": "Done"}},
            {"id": "31", "name": "Start Progress", "to": {"name": "In Progress"}},
        ]);
        let err = transition_for(transitions, "Archived").unwrap_err();
        assert!(err.ends_with("No Jira transition leads to status 'Archived'; available from here: Done, In Progress"), "{err}");
        let err = transition_for(json!([]), "Archived").unwrap_err();
        assert!(err.ends_with("No Jira transition leads to status 'Archived'; available from here: none"), "{err}");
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
    fn jira_update_looks_up_one_word_names_and_skips_only_unmatched_users() {
        let api = MockApi::start(|request| match query_param(request, "query") {
            Some("Jonathan") => ok(json!([{"accountId": "712020:abc-def", "displayName": "Jonathan"}])),
            Some("jonathan-smith") => ok(json!([])),
            _ => ok(json!({})),
        });
        let client = api.client(SyncProvider::Jira);
        let mut payload = JiraIssuePayload::default();
        let mut cache = LookupCache::default();
        let mut warnings = Vec::new();
        for (field, text) in [("assignee", "Jonathan"), ("reporter", "jonathan-smith"), ("summary", "Updated")] {
            apply_jira_field(&mut payload.fields, "TEST-1", field, &FieldValue::String(text.into()), Some(&client), &mut cache, &mut warnings);
        }
        jira_update_issue(&client, "ENG-7", &payload).unwrap();

        let requests = api.requests();
        let put = requests.iter().find(|r| r.method == "PUT").unwrap();
        let body: JsonValue = serde_json::from_str(&put.body).unwrap();
        assert_eq!(body["fields"], json!({"assignee": {"accountId": "712020:abc-def"}, "summary": "Updated"}));
        assert_eq!(warnings, ["Skipping Jira reporter assignment; value 'jonathan-smith' is not an accountId"]);
        assert_eq!(requests.iter().filter_map(|r| query_param(r, "query")).collect::<Vec<_>>(), ["Jonathan", "jonathan-smith"]);
    }

    #[test]
    fn account_ids_need_a_plausible_shape() {
        assert_eq!(normalize_jira_account_id(" accountId: 712020:abc-def "), Some("712020:abc-def".into()));
        assert_eq!(normalize_jira_account_id("accountId:x_y"), Some("x_y".into()));
        for id in ["5b10ac8d82e05b22cc7d4ef5", "5b10a2844c20165700ede21g", "712020:abc-def", "1:x"] {
            assert_eq!(normalize_jira_account_id(id).as_deref(), Some(id));
        }
        for name in ["short", "abcdefghijklmnopqrstuvwx", "Jonathan1", "team:someone", "712020:", ":someone", "accountId:"] {
            assert_eq!(normalize_jira_account_id(name), None, "{name}");
        }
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
        let issue = |key: &str| {
            let name = if key == "ENG-8" { "none" } else { "Ada (ex-staff)" };
            json!({"id": key, "key": key, "fields": {"summary": "Remote", "assignee": {"accountId": "557058:ada", "displayName": name}}})
        };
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
        for (id, name) in [("TEST-1", "Ada (ex-staff)"), ("TEST-2", "none")] {
            assert_eq!(TaskService::get(&storage, id, None).unwrap().assignee.as_deref(), Some(name), "{id}");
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

    /// DEV-1713: a remote's labels are saved whatever `issue.tags` lists.
    #[test]
    fn a_label_outside_the_tag_list_is_pulled() {
        let (_temp, resolver, remote) = workspace(SyncProvider::Jira);
        let mut remote = titled_remote(remote);
        remote.mapping.insert("tags".into(), SyncFieldMapping::Simple("labels".into()));
        std::fs::create_dir_all(resolver.path.join("TEST")).unwrap();
        std::fs::write(resolver.path.join("TEST/config.yml"), "project:\n  name: TEST\nissue:\n  tags: [ui]\n").unwrap();
        let mut storage = Storage::new(&resolver.path);
        let task = task_with_reference(&resolver, None);
        attach_sync_reference(&mut storage, &task.id, "jira", "ENG-7").unwrap();
        let issue = |key: &str| json!({"id": key, "key": key, "fields": {"summary": "Remote", "labels": ["remote-only"]}});
        let api = MockApi::start(move |_| ok(json!({"issues": [issue("ENG-7"), issue("ENG-8")], "isLast": true})));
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

        assert_eq!((recorder.summary.updated, recorder.summary.created, recorder.summary.failed), (1, 1, 0));
        for id in ["TEST-1", "TEST-2"] {
            assert_eq!(TaskService::get(&storage, id, None).unwrap().tags, ["remote-only"], "{id}");
        }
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

mod shared_references {
    use super::*;

    #[derive(Clone, Copy, Debug, PartialEq)]
    enum Local {
        Live,
        Deleted,
        Archived,
    }

    /// Pulls issue 7 into a workspace with one task per entry of `locals`, all linked to that
    /// issue. Returns the report and the title of every task after the pull.
    fn pull_with_tasks(provider: SyncProvider, locals: &[Local], dry_run: bool) -> (SyncReportRecorder, Vec<String>) {
        let (_temp, resolver, mut remote) = workspace(provider);
        let (kind, reference, remote_title) = match provider {
            SyncProvider::Jira => ("jira", "ENG-7", "summary"),
            SyncProvider::Github => ("github", "org/repo#7", "title"),
        };
        remote.mapping.insert("title".into(), SyncFieldMapping::Simple(remote_title.into()));
        let mut storage = Storage::new(&resolver.path);
        for local in locals {
            let create = TaskCreate { title: "Local title".into(), project: Some("TEST".into()), ..Default::default() };
            let id = TaskService::create(&mut storage, create).unwrap().id;
            attach_sync_reference(&mut storage, &id, kind, reference).unwrap();
            match local {
                Local::Live => {}
                Local::Deleted => {
                    TaskService::delete_with_options(&mut storage, &id, None, false).unwrap();
                }
                Local::Archived => {
                    TaskService::archive_with_receipt(&mut storage, &id, None, true).unwrap();
                }
            }
        }
        let api = MockApi::start(move |_| {
            ok(match provider {
                SyncProvider::Jira => json!({"issues": [{"key": "ENG-7", "fields": {"summary": "Remote title"}}], "isLast": true}),
                SyncProvider::Github => json!([{"number": 7, "title": "Remote title", "state": "open"}]),
            })
        });
        let mut recorder = recorder(SyncDirection::Pull, dry_run);
        let mut journal = SyncJournal::open(&resolver.path, dry_run).unwrap();
        perform_pull(
            SyncTarget { resolver: &resolver, remote: &remote, task_id: None, dry_run },
            "TEST",
            None,
            &api.client(provider),
            SyncSinks { recorder: &mut recorder, warnings: &mut Vec::new(), journal: &mut journal },
        )
        .unwrap();
        let storage = Storage::new(&resolver.path);
        let every =
            TaskListFilter { deletion: crate::api_types::DeletionFilter::All, archived: crate::storage::layout::ArchiveFilter::All, ..Default::default() };
        let mut tasks = TaskService::list(&storage, &every);
        tasks.sort_by(|(a, _), (b, _)| a.cmp(b));
        let titles = tasks.into_iter().map(|(_, task)| task.title).collect();
        (recorder, titles)
    }

    /// DEV-1850, DEV-1878: a deleted or archived task listed after the live one took its place.
    #[test]
    fn a_pull_updates_the_live_task_whichever_was_created_first() {
        for provider in [SyncProvider::Github, SyncProvider::Jira] {
            for other in [Local::Deleted, Local::Archived] {
                for locals in [[Local::Live, other], [other, Local::Live]] {
                    let (recorder, titles) = pull_with_tasks(provider, &locals, false);
                    let expected = locals.map(|local| if local == Local::Live { "Remote title" } else { "Local title" });
                    assert_eq!(titles, expected, "{provider:?}, {locals:?}");
                    assert_eq!((recorder.summary.updated, recorder.summary.skipped, recorder.summary.created), (1, 0, 0), "{provider:?}, {locals:?}");
                }
            }
        }
    }

    /// DEV-92, DEV-1878: the issue is not imported again, and a dry run says so too.
    #[test]
    fn a_pull_skips_an_issue_linked_only_to_a_deleted_or_archived_task() {
        for provider in [SyncProvider::Github, SyncProvider::Jira] {
            for (local, message) in [(Local::Deleted, "Local task is deleted; skipped"), (Local::Archived, "Local task is archived; skipped")] {
                for dry_run in [false, true] {
                    let case = format!("{provider:?}, {local:?}, dry run: {dry_run}");
                    let (recorder, titles) = pull_with_tasks(provider, &[local], dry_run);
                    assert_eq!((recorder.summary.updated, recorder.summary.skipped, recorder.summary.created), (0, 1, 0), "{case}");
                    assert_eq!(titles, ["Local title"], "{case}");
                    assert_eq!(recorder.entries[0].message.as_deref(), Some(message), "{case}");
                }
            }
        }
    }
}

/// DEV-2140: a pull listed the project and checked every task file again for each of its tasks.
mod read_cost {
    use super::*;
    use crate::storage::layout::entries_read;
    use crate::storage::task_index::file_key_count;

    const TASKS: u64 = 150;

    #[test]
    fn a_pull_reads_the_project_a_fixed_number_of_times() {
        let (_temp, resolver, remote) = workspace(SyncProvider::Github);
        let project = resolver.path.join("TEST");
        fs::create_dir_all(project.join("@archive")).unwrap();
        for number in 1..=TASKS {
            let (folder, extra) = match number % 5 {
                0 => ("@archive/", ""),
                1 => ("", "deleted_at: 2026-07-02T00:00:00Z\n"),
                2 => ("", "deleted_at: 2026-07-02T00:00:00Z\nmoved_to: OPS-1\n"),
                _ => ("", ""),
            };
            let task = format!("title: T\nstatus: Todo\ncreated: 2026-07-01T00:00:00Z\n{extra}references:\n  - github: org/repo#{number}\n");
            fs::write(project.join(format!("{folder}{number}.yml")), task).unwrap();
        }
        fs::create_dir_all(resolver.path.join("OPS")).unwrap();
        fs::write(resolver.path.join("OPS/1.yml"), "title: Moved\nstatus: Todo\ncreated: 2026-07-01T00:00:00Z\n").unwrap();
        // One archived, one deleted, one moved and one live task, each linked to an issue.
        let api = MockApi::start(|_| ok(json!([5, 1, 2, 3].map(|number| json!({"number": number, "title": "T", "state": "open"})))));
        let mut recorder = recorder(SyncDirection::Pull, true);
        let mut journal = SyncJournal::open(&resolver.path, true).unwrap();

        let before = (entries_read(), file_key_count());
        perform_pull(
            SyncTarget { resolver: &resolver, remote: &remote, task_id: None, dry_run: true },
            "TEST",
            None,
            &api.client(SyncProvider::Github),
            SyncSinks { recorder: &mut recorder, warnings: &mut Vec::new(), journal: &mut journal },
        )
        .unwrap();
        let (entries, files) = (entries_read() - before.0, file_key_count() - before.1);

        let matched: Vec<_> = recorder.entries.iter().map(|entry| (entry.task_id.as_deref(), entry.message.as_deref())).collect();
        let expected = [
            (Some("TEST-5"), Some("Local task is archived; skipped")),
            (Some("TEST-1"), Some("Local task is deleted; skipped")),
            (Some("TEST-2"), Some("Local task is deleted; skipped")),
            (Some("TEST-3"), Some("No changes to apply")),
        ];
        assert_eq!(matched, expected);
        assert!(entries < 10 * TASKS, "{entries} folder entries read for {TASKS} tasks");
        assert!(files < 10 * TASKS, "{files} task files checked for {TASKS} tasks");
    }

    /// DEV-183: a moved ticket whose chain leads nowhere stops the pull before it writes.
    #[test]
    fn a_pull_stops_at_a_broken_or_looping_move() {
        const STUB: &str = "title: T\nstatus: Todo\ncreated: 2026-07-01T00:00:00Z\ndeleted_at: 2026-07-02T00:00:00Z\n";
        for (target, expected) in [(None, "which no longer exists"), (Some("TEST-2"), "loop")] {
            let (_temp, resolver, mut remote) = workspace(SyncProvider::Github);
            remote.mapping.insert("title".into(), SyncFieldMapping::Simple("title".into()));
            for project in ["TEST", "OPS"] {
                fs::create_dir_all(resolver.path.join(project)).unwrap();
            }
            let live = "title: Local title\nstatus: Todo\ncreated: 2026-07-01T00:00:00Z\nreferences:\n  - github: org/repo#1\n";
            fs::write(resolver.path.join("TEST/1.yml"), live).unwrap();
            fs::write(resolver.path.join("TEST/2.yml"), format!("{STUB}moved_to: OPS-1\nreferences:\n  - github: org/repo#2\n")).unwrap();
            if let Some(target) = target {
                fs::write(resolver.path.join("OPS/1.yml"), format!("{STUB}moved_to: {target}\n")).unwrap();
            }
            let api = MockApi::start(|_| ok(json!([1, 2, 3].map(|number| json!({"number": number, "title": "Remote title", "state": "open"})))));
            let mut recorder = recorder(SyncDirection::Pull, false);
            let mut journal = SyncJournal::open(&resolver.path, false).unwrap();
            let error = perform_pull(
                SyncTarget { resolver: &resolver, remote: &remote, task_id: None, dry_run: false },
                "TEST",
                None,
                &api.client(SyncProvider::Github),
                SyncSinks { recorder: &mut recorder, warnings: &mut Vec::new(), journal: &mut journal },
            )
            .unwrap_err()
            .to_string();
            assert!(error.contains("TEST-2") && error.contains(expected), "{error}");
            assert!(recorder.entries.is_empty(), "{expected}");
            assert_eq!(fs::read_to_string(resolver.path.join("TEST/1.yml")).unwrap(), live);
            assert!(!resolver.path.join("TEST/3.yml").exists(), "{expected}");
        }
    }

    /// Neither copy can be told to be the issue's task, so the pull changes none.
    #[test]
    fn a_pull_refuses_an_id_stored_in_two_workspace_roots() {
        let (temp, mut resolver, remote) = workspace(SyncProvider::Github);
        let config = fs::read(crate::utils::paths::global_config_path(temp.path())).unwrap();
        for root in [".tasks", "nested/.tasks"].map(|root| temp.path().join(root)) {
            fs::create_dir_all(root.join("TEST")).unwrap();
            fs::write(crate::utils::paths::global_config_path(&root), &config).unwrap();
            fs::write(root.join("TEST/1.yml"), "title: T\nstatus: Todo\ncreated: 2026-07-01T00:00:00Z\n").unwrap();
        }
        resolver.path = temp.path().join(".tasks");
        let api = MockApi::start(|_| ok(json!([])));
        let mut journal = SyncJournal::open(&resolver.path, true).unwrap();
        let error = perform_pull(
            SyncTarget { resolver: &resolver, remote: &remote, task_id: None, dry_run: true },
            "TEST",
            None,
            &api.client(SyncProvider::Github),
            SyncSinks { recorder: &mut recorder(SyncDirection::Pull, true), warnings: &mut Vec::new(), journal: &mut journal },
        )
        .unwrap_err()
        .to_string();
        assert!(error.contains("TEST-1") && error.contains("multiple storage locations"), "{error}");
    }
}

/// DEV-2269: a pull of the old project imported an issue its ticket was linked to after the move.
mod linked_after_a_move {
    use super::*;
    use crate::api_types::TaskMoveRequest;

    /// The issue every route answers with; a push of a new ticket creates it.
    fn server(provider: SyncProvider) -> MockApi {
        MockApi::start(move |request| {
            let issue = match provider {
                SyncProvider::Jira => json!({"id": "9", "key": "ENG-9", "fields": {"summary": "Remote title"}}),
                SyncProvider::Github => json!({"number": 9, "title": "Remote title", "state": "open"}),
            };
            ok(match (request.method.as_str(), provider) {
                ("POST", _) if !request.path.contains("/search") => issue,
                (_, SyncProvider::Jira) => json!({"issues": [issue], "isLast": true}),
                (_, SyncProvider::Github) => json!([issue]),
            })
        })
    }

    fn move_to(resolver: &TasksDirectoryResolver, id: &str, project: &str) -> String {
        let request = TaskMoveRequest { id: id.into(), project: project.into(), ..Default::default() };
        TaskService::move_task(&mut Storage::new(&resolver.path), &request).unwrap().to
    }

    fn pull(resolver: &TasksDirectoryResolver, remote: &SyncRemoteConfig, api: &MockApi, project: &str, dry_run: bool) -> LoTaRResult<SyncReportRecorder> {
        let mut recorder = recorder(SyncDirection::Pull, dry_run);
        let mut journal = SyncJournal::open(&resolver.path, dry_run).unwrap();
        perform_pull(
            SyncTarget { resolver, remote, task_id: None, dry_run },
            project,
            None,
            &api.client(remote.provider),
            SyncSinks { recorder: &mut recorder, warnings: &mut Vec::new(), journal: &mut journal },
        )?;
        Ok(recorder)
    }

    /// A ticket created as TEST-1 and moved to OPS, before any issue is linked to it.
    fn moved(provider: SyncProvider) -> (tempfile::TempDir, TasksDirectoryResolver, SyncRemoteConfig, String) {
        let (temp, resolver, mut remote) = workspace(provider);
        let title = if provider == SyncProvider::Jira { "summary" } else { "title" };
        remote.mapping.insert("title".into(), SyncFieldMapping::Simple(title.into()));
        fs::create_dir_all(resolver.path.join("OPS")).unwrap();
        let create = TaskCreate { title: "Local title".into(), project: Some("TEST".into()), ..Default::default() };
        let id = TaskService::create(&mut Storage::new(&resolver.path), create).unwrap().id;
        let id = move_to(&resolver, &id, "OPS");
        (temp, resolver, remote, id)
    }

    fn link_by_push(resolver: &TasksDirectoryResolver, remote: &SyncRemoteConfig, api: &MockApi) {
        let mut journal = SyncJournal::open(&resolver.path, false).unwrap();
        perform_push(
            SyncTarget { resolver, remote, task_id: None, dry_run: false },
            Some("OPS"),
            Some(&api.client(remote.provider)),
            SyncSinks { recorder: &mut recorder(SyncDirection::Push, false), warnings: &mut Vec::new(), journal: &mut journal },
        )
        .unwrap();
    }

    fn link_by_hand(resolver: &TasksDirectoryResolver, remote: &SyncRemoteConfig, id: &str) {
        let (provider, reference) = if remote.provider == SyncProvider::Jira { ("jira", "ENG-9") } else { ("github", "org/repo#9") };
        attach_sync_reference(&mut Storage::new(&resolver.path), id, provider, reference).unwrap();
    }

    /// The dry run and the pull of TEST both skip the issue and write no ticket.
    fn assert_skipped(resolver: &TasksDirectoryResolver, remote: &SyncRemoteConfig, api: &MockApi, case: &str) {
        for dry_run in [true, false] {
            let report = pull(resolver, remote, api, "TEST", dry_run).unwrap();
            assert_eq!((report.summary.created, report.summary.updated, report.summary.skipped), (0, 0, 1), "{case}, dry run: {dry_run}");
            assert_eq!(report.entries[0].task_id.as_deref(), Some("TEST-1"), "{case}, dry run: {dry_run}");
            assert!(!resolver.path.join("TEST/2.yml").exists(), "{case}, dry run: {dry_run}");
        }
    }

    #[test]
    fn a_pull_of_the_old_project_skips_the_issue_and_one_of_the_new_updates_the_ticket() {
        for provider in [SyncProvider::Github, SyncProvider::Jira] {
            for by_hand in [false, true] {
                let case = format!("{provider:?}, by hand: {by_hand}");
                let (_temp, resolver, remote, id) = moved(provider);
                let api = server(provider);
                if by_hand {
                    link_by_hand(&resolver, &remote, &id);
                } else {
                    link_by_push(&resolver, &remote, &api);
                }
                let title = || TaskService::get(&Storage::new(&resolver.path), &id, None).unwrap().title;
                assert_skipped(&resolver, &remote, &api, &case);
                assert_eq!(title(), "Local title", "{case}");

                for dry_run in [true, false] {
                    let report = pull(&resolver, &remote, &api, "OPS", dry_run).unwrap();
                    assert_eq!((report.summary.created, report.summary.updated), (0, 1), "{case}, dry run: {dry_run}");
                }
                assert_eq!(title(), "Remote title", "{case}");
            }
        }
    }

    #[test]
    fn a_ticket_moved_twice_archived_or_deleted_still_counts() {
        type Change = fn(&TasksDirectoryResolver, &str);
        let changes: [(&str, Change); 3] = [
            ("moved on", |resolver, id| {
                fs::create_dir_all(resolver.path.join("WEB")).unwrap();
                move_to(resolver, id, "WEB");
            }),
            ("archived", |resolver, id| {
                TaskService::archive_with_receipt(&mut Storage::new(&resolver.path), id, None, true).unwrap();
            }),
            ("deleted", |resolver, id| {
                TaskService::delete_with_options(&mut Storage::new(&resolver.path), id, None, false).unwrap();
            }),
        ];
        for (case, change) in changes {
            let (_temp, resolver, remote, id) = moved(SyncProvider::Github);
            link_by_hand(&resolver, &remote, &id);
            change(&resolver, &id);
            assert_skipped(&resolver, &remote, &server(SyncProvider::Github), case);
        }
    }

    /// A live ticket of the pulled project linked to the same issue is updated, not hidden by the moved one.
    #[test]
    fn a_live_ticket_of_the_old_project_wins() {
        let (_temp, resolver, remote, id) = moved(SyncProvider::Github);
        link_by_hand(&resolver, &remote, &id);
        let create = TaskCreate { title: "Local title".into(), project: Some("TEST".into()), ..Default::default() };
        let live = TaskService::create(&mut Storage::new(&resolver.path), create).unwrap().id;
        link_by_hand(&resolver, &remote, &live);
        let report = pull(&resolver, &remote, &server(SyncProvider::Github), "TEST", false).unwrap();
        assert_eq!((report.summary.updated, report.entries[0].task_id.as_deref()), (1, Some(live.as_str())));
    }

    /// Its references are unknown, so the pull can't tell which issue it has.
    #[test]
    fn a_moved_ticket_that_cannot_be_read_stops_the_pull() {
        let (_temp, resolver, remote, id) = moved(SyncProvider::Github);
        fs::write(resolver.path.join("OPS/1.yml"), "title: [broken\n").unwrap();
        for dry_run in [true, false] {
            let error = pull(&resolver, &remote, &server(SyncProvider::Github), "TEST", dry_run).err().expect("the pull stops").to_string();
            assert!(error.contains("TEST-1") && error.contains(&id), "{error}");
            assert!(!resolver.path.join("TEST/2.yml").exists());
        }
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

/// DEV-1738: what a push sends when the local field is empty.
mod empty_fields {
    use super::*;

    const PROVIDERS: [SyncProvider; 2] = [SyncProvider::Github, SyncProvider::Jira];

    fn detail(field: &str, when_empty: Option<SyncWhenEmpty>, add: &[&str]) -> SyncFieldMappingDetail {
        SyncFieldMappingDetail { field: Some(field.into()), when_empty, add: add.iter().map(|item| item.to_string()).collect(), ..Default::default() }
    }

    /// Workspace whose remote has the given mapping.
    fn mapped(provider: SyncProvider, mapping: Vec<(&str, SyncFieldMappingDetail)>) -> (tempfile::TempDir, TasksDirectoryResolver, SyncRemoteConfig) {
        let (temp, resolver, mut remote) = workspace(provider);
        for (local, detail) in mapping {
            remote.mapping.insert(local.into(), SyncFieldMapping::Detailed(detail));
        }
        (temp, resolver, remote)
    }

    fn description_field(provider: SyncProvider) -> &'static str {
        if provider == SyncProvider::Github { "body" } else { "description" }
    }

    /// Remote with one issue. Writes change it, so a later pull reads what was pushed.
    fn issue_api(provider: SyncProvider, text: &str, labels: &[&str]) -> MockApi {
        let issue = match provider {
            SyncProvider::Github => {
                json!({"number": 7, "title": "T", "body": text, "state": "open", "labels": labels.iter().map(|name| json!({"name": name})).collect::<Vec<_>>()})
            }
            SyncProvider::Jira => {
                json!({"key": "ENG-7", "fields": {"summary": "T", "description": jira_text_to_adf(text), "labels": labels, "assignee": null, "customfield_1": null}})
            }
        };
        let issue = std::sync::Mutex::new(issue);
        MockApi::start(move |request| {
            // Not the query: a pull of the issue lists `issuetype` in `fields`.
            let path = request.path.split('?').next().unwrap_or_default();
            if path.contains("issuetype") || path.contains("/project/") {
                return ok(json!({"id": "1", "issueTypes": []}));
            }
            let mut issue = issue.lock().unwrap();
            if request.method != "GET" {
                let sent: JsonValue = serde_json::from_str(&request.body).unwrap();
                match provider {
                    // GitHub answers an emptied body as null.
                    SyncProvider::Github => {
                        for (field, value) in sent.as_object().unwrap() {
                            issue[field] = if value == "" { JsonValue::Null } else { value.clone() };
                        }
                    }
                    SyncProvider::Jira => {
                        for (field, value) in sent["fields"].as_object().unwrap() {
                            issue["fields"][field] = value.clone();
                        }
                    }
                }
            }
            ok(issue.clone())
        })
    }

    fn task(resolver: &TasksDirectoryResolver, provider: SyncProvider, linked: bool, create: TaskCreate) -> String {
        let mut storage = Storage::new(&resolver.path);
        let create = TaskCreate { title: "T".into(), project: Some("TEST".into()), ..create };
        let id = TaskService::create(&mut storage, create).unwrap().id;
        if linked {
            let reference = if provider == SyncProvider::Jira { "ENG-7" } else { "org/repo#7" };
            attach_sync_reference(&mut storage, &id, provider_label(&provider), reference).unwrap();
        }
        id
    }

    /// Pushes the task; returns the fields of each write so far.
    fn push(resolver: &TasksDirectoryResolver, remote: &SyncRemoteConfig, api: &MockApi, id: &str) -> Vec<JsonValue> {
        let mut recorder = recorder(SyncDirection::Push, false);
        let mut journal = SyncJournal::open(&resolver.path, false).unwrap();
        perform_push(
            SyncTarget { resolver, remote, task_id: Some(id), dry_run: false },
            Some("TEST"),
            Some(&api.client(remote.provider)),
            SyncSinks { recorder: &mut recorder, warnings: &mut Vec::new(), journal: &mut journal },
        )
        .unwrap();
        let writes = api.requests().into_iter().filter(|request| request.method != "GET");
        writes
            .map(|request| {
                let sent: JsonValue = serde_json::from_str(&request.body).unwrap();
                if remote.provider == SyncProvider::Jira { sent["fields"].clone() } else { sent }
            })
            .collect()
    }

    /// Pulls one task, or all issues without `id`; returns the report.
    fn pull_report(resolver: &TasksDirectoryResolver, remote: &SyncRemoteConfig, api: &MockApi, id: Option<&str>, dry_run: bool) -> SyncReportRecorder {
        let mut recorder = recorder(SyncDirection::Pull, dry_run);
        let mut journal = SyncJournal::open(&resolver.path, dry_run).unwrap();
        perform_pull(
            SyncTarget { resolver, remote, task_id: id, dry_run },
            "TEST",
            None,
            &api.client(remote.provider),
            SyncSinks { recorder: &mut recorder, warnings: &mut Vec::new(), journal: &mut journal },
        )
        .unwrap();
        recorder
    }

    fn pull(resolver: &TasksDirectoryResolver, remote: &SyncRemoteConfig, api: &MockApi, id: &str) -> TaskDTO {
        pull_report(resolver, remote, api, Some(id), false);
        TaskService::get(&Storage::new(&resolver.path), id, None).unwrap()
    }

    fn pulled_description(resolver: &TasksDirectoryResolver, remote: &SyncRemoteConfig, api: &MockApi, id: &str) -> Option<String> {
        pull(resolver, remote, api, id).description.filter(|text| !text.is_empty())
    }

    #[test]
    fn clear_empties_the_remote_description_once_and_a_pull_leaves_it_empty() {
        for provider in PROVIDERS {
            let field = description_field(provider);
            let (_temp, resolver, remote) = mapped(provider, vec![("description", detail(field, Some(SyncWhenEmpty::Clear), &[]))]);
            let id = task(&resolver, provider, true, TaskCreate { description: Some("Old text".into()), ..Default::default() });
            TaskService::update(&mut Storage::new(&resolver.path), &id, TaskUpdate { description: Some(String::new()), ..Default::default() }).unwrap();
            let api = issue_api(provider, "Old text", &[]);

            let empty = if provider == SyncProvider::Jira { jira_text_to_adf("") } else { json!("") };
            assert_eq!(push(&resolver, &remote, &api, &id), vec![json!({ field: empty })], "{provider:?}");
            assert_eq!(pulled_description(&resolver, &remote, &api, &id), None, "{provider:?}");
            assert_eq!(push(&resolver, &remote, &api, &id).len(), 1, "{provider:?}: already empty");
        }
    }

    /// DEV-2364: the first line's indent is part of a code block.
    #[test]
    fn a_code_block_at_the_start_of_a_description_survives_a_push_and_a_pull() {
        let text = "    code first\n    second\n\npara";
        let document = json!({"type": "doc", "version": 1, "content": [
            {"type": "codeBlock", "content": [{"type": "text", "text": "code first\nsecond"}]},
            {"type": "paragraph", "content": [{"type": "text", "text": "para"}]},
        ]});
        for (provider, sent, pulled) in [(SyncProvider::Github, json!(text), text), (SyncProvider::Jira, document, "```\ncode first\nsecond\n```\n\npara")] {
            let field = description_field(provider);
            for (before, after) in [("", ""), (" \n\r\n", "  \n\n")] {
                let (_temp, resolver, remote) = mapped(provider, vec![("description", detail(field, None, &[]))]);
                let create = TaskCreate { description: Some(format!("{before}{text}{after}")), ..Default::default() };
                let id = task(&resolver, provider, true, create);
                let api = issue_api(provider, "old", &[]);
                let writes = vec![json!({field: sent})];
                assert_eq!(push(&resolver, &remote, &api, &id), writes, "{provider:?}");
                assert_eq!(pulled_description(&resolver, &remote, &api, &id).as_deref(), Some(pulled), "{provider:?}");
                assert_eq!(push(&resolver, &remote, &api, &id), writes, "{provider:?}: nothing to send after the pull");
            }
        }
    }

    #[test]
    fn a_push_sends_an_edit_of_only_the_first_lines_indent() {
        let (plain, code) = ("code first\n\npara", "    code first\n\npara");
        for provider in PROVIDERS {
            for (old, new) in [(plain, code), (code, plain)] {
                let field = description_field(provider);
                let (_temp, resolver, remote) = mapped(provider, vec![("description", detail(field, None, &[]))]);
                let id = task(&resolver, provider, true, TaskCreate::default());
                let api = issue_api(provider, old, &[]);
                pull(&resolver, &remote, &api, &id);
                assert_eq!(push(&resolver, &remote, &api, &id), Vec::<JsonValue>::new(), "{provider:?} {old:?}: right after the pull");

                let update = TaskUpdate { description: Some(new.into()), ..Default::default() };
                TaskService::update(&mut Storage::new(&resolver.path), &id, update).unwrap();
                let sent = if provider == SyncProvider::Jira { jira_text_to_adf(new) } else { json!(new) };
                assert_eq!(push(&resolver, &remote, &api, &id), vec![json!({field: sent})], "{provider:?} {new:?}");
            }
        }
    }

    #[test]
    fn skip_leaves_the_remote_description() {
        for provider in PROVIDERS {
            for when_empty in [None, Some(SyncWhenEmpty::Skip)] {
                let (_temp, resolver, remote) = mapped(provider, vec![("description", detail(description_field(provider), when_empty, &[]))]);
                let id = task(&resolver, provider, true, TaskCreate::default());
                let api = issue_api(provider, "Old text", &[]);
                assert!(push(&resolver, &remote, &api, &id).is_empty(), "{provider:?}");
            }
        }
    }

    #[test]
    fn clear_sends_nothing_for_a_jira_field_that_is_already_empty() {
        let clear = Some(SyncWhenEmpty::Clear);
        let (_temp, resolver, remote) =
            mapped(SyncProvider::Jira, vec![("assignee", detail("assignee", clear.clone(), &[])), ("description", detail("customfield_1", clear, &[]))]);
        let id = task(&resolver, SyncProvider::Jira, true, TaskCreate::default());
        let api = issue_api(SyncProvider::Jira, "", &[]);
        assert_eq!(push(&resolver, &remote, &api, &id), Vec::<JsonValue>::new());
    }

    #[test]
    fn a_new_issue_gets_the_add_labels_without_tags() {
        for provider in PROVIDERS {
            for when_empty in [None, Some(SyncWhenEmpty::Skip), Some(SyncWhenEmpty::Clear)] {
                let (_temp, resolver, remote) = mapped(provider, vec![("tags", detail("labels", when_empty, &["lotar"]))]);
                let id = task(&resolver, provider, false, TaskCreate::default());
                let api = issue_api(provider, "", &[]);
                assert_eq!(push(&resolver, &remote, &api, &id)[0]["labels"], json!(["lotar"]), "{provider:?}");
            }
        }
    }

    /// DEV-2060: `Closed` left a new issue open, as only `closed` sent the closing PATCH.
    #[test]
    fn a_github_state_is_pushed_in_any_letter_case() {
        for (state, sent) in [("closed", "closed"), ("Closed", "closed"), (" CLOSED ", "closed"), ("open", "open"), ("Open", "open"), ("OPEN", "open")] {
            let by_value = SyncFieldMappingDetail { values: [("Done".to_string(), state.to_string())].into(), ..detail("state", None, &[]) };
            let fixed = SyncFieldMappingDetail { set: Some(state.into()), ..detail("status", None, &[]) };
            for status in [by_value, fixed] {
                let (_temp, resolver, remote) = mapped(SyncProvider::Github, vec![("status", status)]);
                let done = || TaskCreate { status: Some("Done".into()), ..Default::default() };

                let new = task(&resolver, SyncProvider::Github, false, done());
                let api = issue_api(SyncProvider::Github, "", &[]);
                let mut writes = vec![json!({"title": "T"})];
                if sent == "closed" {
                    writes.push(json!({"state": "closed"}));
                }
                assert_eq!(push(&resolver, &remote, &api, &new), writes, "create with {state:?}");
                let writes = api.request_lines().into_iter().filter(|line| !line.starts_with("GET")).collect::<Vec<_>>();
                let lines = ["POST /repos/org/repo/issues", "PATCH /repos/org/repo/issues/7"];
                assert_eq!(writes, lines[..writes.len()], "create with {state:?}");

                let linked = task(&resolver, SyncProvider::Github, true, done());
                let other = if sent == "closed" { "open" } else { "closed" };
                let issue = json!({"number": 7, "title": "T", "state": other});
                let api = MockApi::start(move |_| ok(issue.clone()));
                assert_eq!(push(&resolver, &remote, &api, &linked), vec![json!({"state": sent})], "update with {state:?}");
            }
        }
    }

    #[test]
    fn an_update_without_tags_keeps_remote_labels_unless_cleared() {
        for provider in PROVIDERS {
            for (when_empty, sent) in [(None, vec![]), (Some(SyncWhenEmpty::Skip), vec![]), (Some(SyncWhenEmpty::Clear), vec![json!({"labels": ["lotar"]})])] {
                let (_temp, resolver, remote) = mapped(provider, vec![("tags", detail("labels", when_empty, &["lotar"]))]);
                let id = task(&resolver, provider, true, TaskCreate::default());
                let api = issue_api(provider, "", &["ui", "lotar"]);
                assert_eq!(push(&resolver, &remote, &api, &id), sent, "{provider:?}");
            }
        }
    }

    fn priority_labels() -> SyncFieldMappingDetail {
        let values = [("Low", "p:low"), ("Medium", "p:medium"), ("High", "p:high")];
        SyncFieldMappingDetail { values: values.into_iter().map(|(local, label)| (local.into(), label.into())).collect(), ..detail("labels", None, &[]) }
    }

    /// The priority label changes; labels no mapping knows stay.
    #[test]
    fn another_field_mapped_to_labels_keeps_the_labels_of_skipped_tags() {
        for provider in PROVIDERS {
            let (_temp, resolver, remote) = mapped(provider, vec![("priority", priority_labels()), ("tags", detail("labels", None, &["lotar"]))]);
            let id = task(&resolver, provider, true, TaskCreate { priority: Some("High".into()), ..Default::default() });
            let api = issue_api(provider, "", &["ui", "P:Low"]);
            assert_eq!(push(&resolver, &remote, &api, &id), vec![json!({"labels": ["p:high", "ui"]})], "{provider:?}");
            assert_eq!(push(&resolver, &remote, &api, &id).len(), 1, "{provider:?}: nothing left to push");
        }
    }

    /// DEV-1742: no mapping owns the label list when `tags` is unmapped or maps elsewhere.
    #[test]
    fn a_priority_label_keeps_the_other_labels_without_a_tags_mapping() {
        for provider in PROVIDERS {
            for tags in [None, Some(("tags", detail("customfield_2", None, &[])))] {
                let mapping = [("priority", priority_labels())].into_iter().chain(tags).collect();
                let (_temp, resolver, remote) = mapped(provider, mapping);
                let id = task(&resolver, provider, true, TaskCreate { priority: Some("High".into()), ..Default::default() });
                let api = issue_api(provider, "", &["ui", "P:Low"]);
                assert_eq!(push(&resolver, &remote, &api, &id), vec![json!({"labels": ["p:high", "ui"]})], "{provider:?}");
                assert_eq!(push(&resolver, &remote, &api, &id).len(), 1, "{provider:?}: nothing left to push");
            }
        }
    }

    /// DEV-1752: a configured name that `values` leaves out is pushed as it is, so the old one is the field's label.
    #[test]
    fn a_field_without_values_replaces_its_old_configured_name() {
        let update = |key: &str| match key {
            "priority" => (TaskCreate { priority: Some("High".into()), ..Default::default() }, "High", "low"),
            "status" => (TaskCreate { status: Some("Done".into()), ..Default::default() }, "Done", "todo"),
            _ => (TaskCreate { task_type: Some("Bug".into()), ..Default::default() }, "Bug", "feature"),
        };
        for provider in PROVIDERS {
            for key in ["priority", "type", "task_type", "status"] {
                let partial = SyncFieldMappingDetail { values: [("Other".to_string(), "x:other".to_string())].into(), ..detail("labels", None, &[]) };
                for mapping in [detail("labels", None, &[]), partial] {
                    let (_temp, resolver, remote) = mapped(provider, vec![(key, mapping), ("tags", detail("labels", None, &[]))]);
                    let (create, new, old) = update(key);
                    let id = task(&resolver, provider, true, create);
                    let api = issue_api(provider, "", &["ui", old]);
                    assert_eq!(push(&resolver, &remote, &api, &id), vec![json!({"labels": [new, "ui"]})], "{provider:?} {key}");
                    assert_eq!(push(&resolver, &remote, &api, &id).len(), 1, "{provider:?} {key}: nothing left to push");
                }
            }
        }
    }

    /// `set` sends one fixed label, so a configured name on the issue isn't this field's.
    #[test]
    fn a_fixed_label_leaves_configured_names_on_the_issue() {
        for provider in PROVIDERS {
            let fixed = SyncFieldMappingDetail { set: Some("lotar".into()), ..detail("labels", None, &[]) };
            let (_temp, resolver, remote) = mapped(provider, vec![("priority", fixed)]);
            let id = task(&resolver, provider, true, TaskCreate::default());
            let api = issue_api(provider, "", &["ui", "Low"]);
            assert_eq!(push(&resolver, &remote, &api, &id), vec![json!({"labels": ["lotar", "ui", "Low"]})], "{provider:?}");
        }
    }

    /// The value of a field in a pulled task.
    fn field_of(task: &TaskDTO, key: &str) -> String {
        match key {
            "priority" => task.priority.to_string(),
            "status" => task.status.to_string(),
            _ => task.task_type.to_string(),
        }
    }

    /// DEV-1758: not the first label, but the one that is a configured name, sets the field.
    #[test]
    fn a_pull_without_values_takes_the_label_that_is_a_configured_name() {
        for provider in PROVIDERS {
            for (key, label, value) in [("priority", "high", "High"), ("status", "Done", "Done"), ("type", "Bug", "Bug"), ("task_type", "Bug", "Bug")] {
                let partial = SyncFieldMappingDetail { values: [("Other".to_string(), "x:other".to_string())].into(), ..detail("labels", None, &[]) };
                for mapping in [detail("labels", None, &[]), partial] {
                    let (_temp, resolver, remote) = mapped(provider, vec![(key, mapping), ("tags", detail("labels", None, &[]))]);
                    let id = task(&resolver, provider, true, TaskCreate::default());
                    let pulled = pull(&resolver, &remote, &issue_api(provider, "", &["ui", label]), &id);
                    assert_eq!(field_of(&pulled, key), value, "{provider:?} {key}");
                    assert_eq!(pulled.tags, ["ui"], "{provider:?} {key}: its label is no tag");
                }
            }
        }
    }

    #[test]
    fn a_pull_without_a_configured_label_keeps_the_value() {
        let create = || TaskCreate { priority: Some("High".into()), status: Some("Done".into()), task_type: Some("Bug".into()), ..Default::default() };
        for provider in PROVIDERS {
            for key in ["priority", "status", "type", "task_type"] {
                let (_temp, resolver, remote) = mapped(provider, vec![(key, detail("labels", None, &[])), ("tags", detail("labels", None, &[]))]);
                let id = task(&resolver, provider, true, create());
                let before = field_of(&TaskService::get(&Storage::new(&resolver.path), &id, None).unwrap(), key);
                let pulled = pull(&resolver, &remote, &issue_api(provider, "", &["ui", "api"]), &id);
                assert_eq!(field_of(&pulled, key), before, "{provider:?} {key}");
                assert_eq!(pulled.tags, ["ui", "api"], "{provider:?} {key}");
            }
        }
    }

    /// A push of such a field never sends the task's value, so no configured name is its label.
    #[test]
    fn a_pull_with_a_fixed_label_keeps_the_value_and_the_tag() {
        for provider in PROVIDERS {
            let fixed = SyncFieldMappingDetail { set: Some("lotar".into()), ..detail("labels", None, &[]) };
            let (_temp, resolver, remote) = mapped(provider, vec![("priority", fixed), ("tags", detail("labels", None, &[]))]);
            let id = task(&resolver, provider, true, TaskCreate { priority: Some("High".into()), ..Default::default() });
            let pulled = pull(&resolver, &remote, &issue_api(provider, "", &["ui", "Low"]), &id);
            assert_eq!(field_of(&pulled, "priority"), "High", "{provider:?}");
            assert_eq!(pulled.tags, ["ui", "Low"], "{provider:?}");
        }
    }

    /// Only a field that is pushed replaces its labels: an empty assignee is skipped.
    #[test]
    fn a_skipped_scalar_field_keeps_its_label() {
        for provider in PROVIDERS {
            let assignee = SyncFieldMappingDetail { values: [("ana".to_string(), "team:ana".to_string())].into(), ..detail("labels", None, &[]) };
            let (_temp, resolver, remote) = mapped(provider, vec![("priority", priority_labels()), ("assignee", assignee)]);
            let id = task(&resolver, provider, true, TaskCreate { priority: Some("High".into()), ..Default::default() });
            let api = issue_api(provider, "", &["team:ana", "p:low"]);
            assert_eq!(push(&resolver, &remote, &api, &id), vec![json!({"labels": ["p:high", "team:ana"]})], "{provider:?}");
        }
    }

    /// A custom field mapped to `labels` holds the whole list, as tags do.
    #[test]
    fn a_custom_field_mapped_to_labels_replaces_the_list() {
        for provider in PROVIDERS {
            let (_temp, resolver, remote) = mapped(provider, vec![("priority", priority_labels()), ("areas", detail("labels", None, &[]))]);
            let mut areas = crate::types::CustomFields::new();
            areas.insert("areas".into(), crate::types::custom_value_string("api"));
            let task_dto = TaskService::get(&Storage::new(&resolver.path), &task(&resolver, provider, true, TaskCreate::default()), None).unwrap();
            assert!(replaceable_labels(&remote, &task_dto, None).is_some(), "{provider:?}: empty field is skipped");
            let task_dto = TaskDTO { custom_fields: areas, ..task_dto };
            assert_eq!(replaceable_labels(&remote, &task_dto, None), None, "{provider:?}");
        }
    }

    /// A task whose custom field `teams` holds `items`, mapped to the labels of an issue that has `labels`.
    fn teams(
        provider: SyncProvider,
        when_empty: Option<SyncWhenEmpty>,
        items: &JsonValue,
        labels: &[&str],
    ) -> (tempfile::TempDir, TasksDirectoryResolver, SyncRemoteConfig, MockApi, String) {
        let (temp, resolver, remote) = mapped(provider, vec![("teams", detail("labels", when_empty, &[]))]);
        let fields = crate::types::CustomFields::from_iter([("teams".to_string(), serde_yaml_ng::to_value(items).unwrap())]);
        let id = task(&resolver, provider, true, TaskCreate { custom_fields: Some(fields), ..Default::default() });
        (temp, resolver, remote, issue_api(provider, "", labels), id)
    }

    fn teams_of(resolver: &TasksDirectoryResolver, id: &str) -> JsonValue {
        serde_json::to_value(TaskService::get(&Storage::new(&resolver.path), id, None).unwrap().custom_fields.get("teams")).unwrap()
    }

    /// DEV-2408: a push left out the numbers and true/false values of a list, and the next pull deleted them.
    #[test]
    fn a_list_with_numbers_and_booleans_is_pushed_whole_and_a_pull_leaves_it() {
        for provider in PROVIDERS {
            for (items, sent) in [
                (json!([7, 12, "core"]), json!(["7", "12", "core"])),
                (json!([7, 12]), json!(["7", "12"])),
                (json!([true, "x"]), json!(["true", "x"])),
                (json!([1.5, null, "x"]), json!(["1.5", "x"])),
            ] {
                let case = format!("{provider:?} {items}");
                let (_temp, resolver, remote, api, id) = teams(provider, None, &items, &["old"]);
                assert_eq!(push(&resolver, &remote, &api, &id), [json!({"labels": sent})], "{case}");
                assert_report(&pull_report(&resolver, &remote, &api, Some(&id), false), &[], &case);
                assert_eq!(teams_of(&resolver, &id), items, "{case}");
                assert_eq!(push(&resolver, &remote, &api, &id).len(), 1, "{case}: nothing more to push");
            }
        }
    }

    #[test]
    fn a_pulled_label_change_keeps_the_other_items_as_written() {
        for provider in PROVIDERS {
            for (items, labels, expected) in [
                (json!([7, true, "core"]), vec!["core", "7", "true", "new"], json!(["core", 7, true, "new"])),
                (json!([7, 12, "core"]), vec!["7", "core"], json!([7, "core"])),
                (json!([7, ["a"]]), vec!["7", "8"], json!([7, "8", ["a"]])),
                (json!(7), vec!["7", "8"], json!([7, "8"])),
            ] {
                let case = format!("{provider:?} {items}");
                let (_temp, resolver, remote, api, id) = teams(provider, None, &items, &labels);
                assert_report(&pull_report(&resolver, &remote, &api, Some(&id), false), &["custom_fields"], &case);
                assert_eq!(teams_of(&resolver, &id), expected, "{case}");
                assert_report(&pull_report(&resolver, &remote, &api, Some(&id), false), &[], &case);
            }
            let (_temp, resolver, remote, api, id) = teams(provider, None, &json!(7), &["7"]);
            assert_report(&pull_report(&resolver, &remote, &api, Some(&id), false), &[], "a single number");
        }
    }

    /// A nested list or map has no text to send: the push says so, and a pull doesn't delete it.
    #[test]
    fn a_nested_list_item_is_not_pushed_with_a_warning_and_a_pull_keeps_it() {
        for provider in PROVIDERS {
            for (when_empty, items, warned) in [(None, json!(["core", ["a"], {"b": 1}]), "2 items"), (Some(SyncWhenEmpty::Clear), json!([["a"]]), "1 item ")] {
                let case = format!("{provider:?} {items}");
                let (_temp, resolver, mut remote, api, id) = teams(provider, when_empty, &items, &["old"]);
                let task = TaskService::get(&Storage::new(&resolver.path), &id, None).unwrap();
                let warnings = |remote: &SyncRemoteConfig| {
                    let mut warnings = Vec::new();
                    PushPayload::build(remote, &task, SyncOperation::Update, None, &mut LookupCache::default(), &mut warnings);
                    warnings
                };
                let given = warnings(&remote);
                assert_eq!(given.len(), 1, "{case}: {given:?}");
                assert!(given[0].starts_with(&format!("{id}: ")) && given[0].contains("'teams'") && given[0].contains(warned), "{case}: {given:?}");

                push(&resolver, &remote, &api, &id);
                assert_report(&pull_report(&resolver, &remote, &api, Some(&id), false), &[], &case);
                assert_eq!(teams_of(&resolver, &id), items, "{case}");

                let fixed = SyncFieldMappingDetail { set: Some("fixed".into()), ..detail("labels", None, &[]) };
                remote.mapping.insert("teams".into(), SyncFieldMapping::Detailed(fixed));
                assert_eq!(warnings(&remote), Vec::<String>::new(), "{case}: `set` never sends the task's value");
            }
        }
    }

    /// DEV-2126: `backend` and `server` both map to the label `area`.
    #[test]
    fn a_pull_keeps_the_tags_that_map_to_a_label_the_issue_has() {
        let mut tags = detail("labels", None, &[]);
        tags.values = [("backend", "area"), ("server", "area")].map(|(tag, label)| (tag.into(), label.into())).into();
        // The ticket's tags, the issue's labels, the tags after a pull, and whether a push has nothing to send.
        type Names = &'static [&'static str];
        let cases: [(Names, Names, Names, bool); 9] = [
            (&["server", "keep"], &["area", "keep"], &["server", "keep"], true),
            (&["Server", "keep"], &["AREA", "keep"], &["Server", "keep"], true),
            (&["server", "backend"], &["area"], &["server", "backend"], true),
            // A push compares the lists in any order, and so does a pull.
            (&["backend", "keep", "server"], &["area", "keep"], &["backend", "keep", "server"], true),
            (&["keep", "server"], &["area", "keep", "new"], &["server", "keep", "new"], false),
            (&["keep"], &["area", "keep"], &["backend", "keep"], false),
            (&["backend", "keep", "server"], &["keep"], &["keep"], false),
            (&["server"], &["area", "Other"], &["server", "Other"], false),
            (&["server", "old"], &["area"], &["server"], false),
        ];
        for provider in PROVIDERS {
            for (held, labels, expected, in_sync) in cases {
                let case = format!("{provider:?}: {held:?} with {labels:?}");
                let (_temp, resolver, remote) = mapped(provider, vec![("tags", tags.clone())]);
                let held = held.iter().map(ToString::to_string).collect();
                let id = task(&resolver, provider, true, TaskCreate { tags: held, ..Default::default() });
                let before = TaskService::get(&Storage::new(&resolver.path), &id, None).unwrap();
                let api = issue_api(provider, "", labels);
                if in_sync {
                    assert_eq!(push(&resolver, &remote, &api, &id), Vec::<JsonValue>::new(), "{case}");
                    assert_report(&pull_report(&resolver, &remote, &api, Some(&id), false), &[], &case);
                }
                let pulled = pull(&resolver, &remote, &api, &id);
                assert_eq!(pulled.tags, expected, "{case}");
                if in_sync {
                    assert_eq!(pulled.history.len(), before.history.len(), "{case}");
                }
                assert_report(&pull_report(&resolver, &remote, &api, Some(&id), false), &[], &case);
            }
            let (_temp, _resolver, remote) = mapped(provider, vec![("tags", tags.clone())]);
            let issue = match provider {
                SyncProvider::Github => json!({"title": "New", "labels": [{"name": "area"}]}),
                SyncProvider::Jira => json!({"fields": {"summary": "New", "labels": ["area"]}}),
            };
            let create = build_task_create_from_issue(provider, &remote, &issue, "TEST", None, &mut Vec::new()).unwrap();
            assert_eq!(create.tags, ["backend"], "{provider:?}: new ticket");
        }
    }

    /// Without the issue's labels, a push can't tell which it would remove.
    #[test]
    fn labels_are_left_out_when_the_issue_cannot_be_read() {
        for provider in PROVIDERS {
            let title = if provider == SyncProvider::Jira { "summary" } else { "title" };
            let mapping = vec![("title", detail(title, None, &[])), ("priority", priority_labels()), ("tags", detail("labels", None, &[]))];
            let (_temp, resolver, remote) = mapped(provider, mapping);
            let id = task(&resolver, provider, true, TaskCreate::default());
            let api = MockApi::start(|request| if request.method == "GET" { (500, json!({"message": "down"})) } else { ok(json!({})) });
            assert_eq!(push(&resolver, &remote, &api, &id), vec![json!({ title: "T" })], "{provider:?}");
        }
    }

    /// Remote whose one issue has no text, people, labels or custom value, alone and in a list.
    fn empty_issue_api(provider: SyncProvider) -> MockApi {
        MockApi::start(move |request| {
            let path = request.path.split('?').next().unwrap_or_default();
            ok(match provider {
                SyncProvider::Github => {
                    let issue = json!({"number": 7, "title": "T", "body": null, "state": "closed", "labels": [], "assignees": [], "milestone": null});
                    if path.ends_with("/issues") { json!([issue]) } else { issue }
                }
                SyncProvider::Jira => {
                    let fields = json!({"summary": "T", "description": null, "labels": [], "assignee": null, "reporter": null, "customfield_1": null, "status": {"name": "closed"}});
                    let issue = json!({"key": "ENG-7", "fields": fields});
                    if path.contains("/search") { json!({"issues": [issue], "isLast": true}) } else { issue }
                }
            })
        })
    }

    fn assignee_field(provider: SyncProvider) -> &'static str {
        if provider == SyncProvider::Github { "assignees" } else { "assignee" }
    }

    /// Each local field a pull can clear, with the remote field it maps to.
    fn clearable(provider: SyncProvider) -> Vec<(&'static str, &'static str)> {
        // GitHub has no reporter field, so its assignees stand in.
        let reporter = if provider == SyncProvider::Github { "assignees" } else { "reporter" };
        vec![("assignee", assignee_field(provider)), ("reporter", reporter), ("description", description_field(provider)), ("tags", "labels")]
    }

    fn filled() -> TaskCreate {
        let text = |value: &str| Some(value.to_string());
        TaskCreate { assignee: text("bob"), reporter: text("ana"), description: text("Old text"), tags: vec!["ui".into()], ..Default::default() }
    }

    /// Whether the task has no value for the field.
    fn is_unset(resolver: &TasksDirectoryResolver, id: &str, key: &str) -> bool {
        let task = TaskService::get(&Storage::new(&resolver.path), id, None).unwrap();
        local_value_for_field(&task, key).is_none_or(|value| value.is_empty())
    }

    /// Asserts a report of one entry: an update of `fields`, or a skip without any.
    #[track_caller]
    fn assert_report(report: &SyncReportRecorder, fields: &[&str], case: &str) {
        let updated = usize::from(!fields.is_empty());
        assert_eq!((report.summary.updated, report.summary.skipped, report.summary.failed), (updated, 1 - updated, 0), "{case}");
        assert_eq!(report.entries.len(), 1, "{case}");
        assert_eq!(report.entries[0].fields, fields, "{case}");
        if fields.is_empty() {
            assert_eq!(report.entries[0].message.as_deref(), Some("No changes to apply"), "{case}");
        }
    }

    /// DEV-1989: the pull clears the field once; then both sides are empty and nothing changes.
    #[test]
    fn a_pull_with_clear_empties_a_field_once() {
        for provider in PROVIDERS {
            for (key, field) in clearable(provider) {
                for one in [true, false] {
                    let (_temp, resolver, remote) = mapped(provider, vec![(key, detail(field, Some(SyncWhenEmpty::Clear), &[]))]);
                    let id = task(&resolver, provider, true, filled());
                    let api = empty_issue_api(provider);
                    let target = one.then_some(id.as_str());
                    let case = format!("{provider:?} {key}, one task: {one}");

                    assert_report(&pull_report(&resolver, &remote, &api, target, true), &[key], &case);
                    assert!(!is_unset(&resolver, &id, key), "{case}: a dry run writes nothing");
                    assert_report(&pull_report(&resolver, &remote, &api, target, false), &[key], &case);
                    assert!(is_unset(&resolver, &id, key), "{case}");
                    for dry_run in [true, false] {
                        assert_report(&pull_report(&resolver, &remote, &api, target, dry_run), &[], &case);
                    }
                }
            }
        }
    }

    #[test]
    fn a_pull_without_clear_keeps_the_field() {
        for provider in PROVIDERS {
            for (key, field) in clearable(provider) {
                for when_empty in [None, Some(SyncWhenEmpty::Skip)] {
                    let (_temp, resolver, remote) = mapped(provider, vec![(key, detail(field, when_empty, &[]))]);
                    let id = task(&resolver, provider, true, filled());
                    for target in [Some(id.as_str()), None] {
                        let case = format!("{provider:?} {key}");
                        assert_report(&pull_report(&resolver, &remote, &empty_issue_api(provider), target, false), &[], &case);
                        assert!(!is_unset(&resolver, &id, key), "{case}");
                    }
                }
            }
        }
    }

    /// A pulled status change must not assign the person who pulls: the issue has no assignee.
    #[test]
    fn a_pulled_status_leaves_the_task_unassigned_and_reports_only_the_status() {
        for provider in PROVIDERS {
            let status_field = if provider == SyncProvider::Github { "state" } else { "status" };
            let status = SyncFieldMappingDetail { values: [("Done".to_string(), "closed".to_string())].into(), ..detail(status_field, None, &[]) };
            let assignee = detail(assignee_field(provider), Some(SyncWhenEmpty::Clear), &[]);
            for one in [true, false] {
                let (_temp, resolver, remote) = mapped(provider, vec![("status", status.clone()), ("assignee", assignee.clone())]);
                let config = "default.project: TEST\ndefault.reporter: ana\nauto.assign_on_status: true\n";
                std::fs::write(crate::utils::paths::global_config_path(&resolver.path), config).unwrap();
                let id = task(&resolver, provider, true, TaskCreate::default());
                let case = format!("{provider:?}, one task: {one}");
                for dry_run in [true, false] {
                    let report = pull_report(&resolver, &remote, &empty_issue_api(provider), one.then_some(id.as_str()), dry_run);
                    assert_report(&report, &["status"], &case);
                }
                assert!(is_unset(&resolver, &id, "assignee"), "{case}");
            }
        }
    }

    #[test]
    fn a_pull_with_clear_empties_a_custom_field_once() {
        for (provider, field) in [(SyncProvider::Github, "milestone"), (SyncProvider::Jira, "customfield_1")] {
            let (_temp, resolver, remote) = mapped(provider, vec![("area", detail(field, Some(SyncWhenEmpty::Clear), &[]))]);
            let mut fields = crate::types::CustomFields::new();
            fields.insert("area".into(), crate::types::custom_value_string("api"));
            let id = task(&resolver, provider, true, TaskCreate { custom_fields: Some(fields), ..Default::default() });
            let api = empty_issue_api(provider);
            assert_report(&pull_report(&resolver, &remote, &api, Some(&id), false), &["custom_fields"], "first");
            assert!(is_unset(&resolver, &id, "area"), "{provider:?}");
            assert_report(&pull_report(&resolver, &remote, &api, Some(&id), false), &[], "second");
        }
    }

    fn custom(fields: &[(&str, &str)]) -> crate::types::CustomFields {
        fields.iter().map(|(name, value)| ((*name).to_string(), crate::types::custom_value_string(*value))).collect()
    }

    /// `component` takes the milestone, `area` is cleared by an empty one of its own.
    fn milestone_remote() -> (tempfile::TempDir, TasksDirectoryResolver, SyncRemoteConfig, String) {
        let provider = SyncProvider::Github;
        let mapping = vec![("component", detail("milestone", None, &[])), ("area", detail("body", Some(SyncWhenEmpty::Clear), &[]))];
        let (temp, resolver, remote) = mapped(provider, mapping);
        let fields = custom(&[("component", "M1"), ("area", "api"), ("team", "red"), ("gone", "x")]);
        let id = task(&resolver, provider, true, TaskCreate { custom_fields: Some(fields), ..Default::default() });
        (temp, resolver, remote, id)
    }

    fn milestone_reply(request: &RecordedRequest) -> (u16, JsonValue) {
        let issue = json!({"number": 7, "title": "T", "body": null, "state": "open", "labels": [], "assignees": [], "milestone": {"title": "M2"}});
        ok(if request.path.split('?').next().unwrap_or_default().ends_with("/issues") { json!([issue]) } else { issue })
    }

    /// Someone changes `team` and `component`, adds `late` and removes `gone`.
    const EDITED: [(&str, &str); 4] = [("component", "M3"), ("area", "api"), ("team", "blue"), ("late", "new")];

    /// DEV-2336: the pull put back the custom fields it had read before.
    #[test]
    fn a_pull_keeps_custom_fields_edited_while_the_remote_answers() {
        for one in [true, false] {
            let (_temp, resolver, remote, id) = milestone_remote();
            let (path, edited) = (resolver.path.clone(), id.clone());
            let api = MockApi::start(move |request| {
                let update = TaskUpdate { custom_fields: Some(custom(&EDITED)), ..Default::default() };
                TaskService::update(&mut Storage::new(&path), &edited, update).unwrap();
                milestone_reply(request)
            });
            assert_report(&pull_report(&resolver, &remote, &api, one.then_some(id.as_str()), false), &["custom_fields"], "edited");
            let saved = TaskService::get(&Storage::new(&resolver.path), &id, None).unwrap().custom_fields;
            assert_eq!(saved, custom(&[("component", "M2"), ("team", "blue"), ("late", "new")]), "one task: {one}");
        }
    }

    /// DEV-2336: a pull of all tickets reads them once, after the remote
    /// answered, and then writes one by one.
    #[test]
    fn a_pull_of_all_tickets_keeps_custom_fields_edited_before_it_writes() {
        let (_temp, resolver, remote, id) = milestone_remote();
        let api = MockApi::start(milestone_reply);
        let file = resolver.path.join("TEST/1.yml");
        let before = fs::read_to_string(&file).unwrap();
        TaskService::update(&mut Storage::new(&resolver.path), &id, TaskUpdate { custom_fields: Some(custom(&EDITED)), ..Default::default() }).unwrap();
        let after = fs::read_to_string(&file).unwrap();
        fs::write(&file, before).unwrap();

        // The pull reads the ticket, then waits for the lock to write it.
        let lock = crate::storage::safety::acquire_storage_lock(&resolver.path.join("TEST"), "task").unwrap();
        std::thread::scope(|scope| {
            let pull = scope.spawn(|| pull_report(&resolver, &remote, &api, None, false));
            std::thread::sleep(Duration::from_millis(700));
            fs::write(&file, after).unwrap();
            drop(lock);
            assert_report(&pull.join().unwrap(), &["custom_fields"], "edited");
        });
        let saved = TaskService::get(&Storage::new(&resolver.path), &id, None).unwrap().custom_fields;
        assert_eq!(saved, custom(&[("component", "M2"), ("team", "blue"), ("late", "new")]));
    }

    #[test]
    fn a_pull_without_changes_leaves_the_file_alone() {
        let (_temp, resolver, remote, id) = milestone_remote();
        let api = MockApi::start(milestone_reply);
        assert_report(&pull_report(&resolver, &remote, &api, Some(&id), false), &["custom_fields"], "first");
        let file = resolver.path.join("TEST/1.yml");
        let before = fs::read_to_string(&file).unwrap();
        for target in [Some(id.as_str()), None] {
            assert_report(&pull_report(&resolver, &remote, &api, target, false), &[], "second");
        }
        assert_eq!(fs::read_to_string(&file).unwrap(), before);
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

/// DEV-2145: a push listed the project and read every ticket again for each of its tasks.
mod push_read_cost {
    use super::*;
    use crate::storage::layout::entries_read;
    use crate::storage::task_index::file_key_count;

    const TASKS: u64 = 150;

    fn add_task(resolver: &TasksDirectoryResolver, number: u64, title: &str, extra: &str) {
        let task = format!("title: {title}\nstatus: Todo\ncreated: 2026-07-01T00:00:00Z\n{extra}");
        fs::write(resolver.path.join(format!("TEST/{number}.yml")), task).unwrap();
    }

    fn push(resolver: &TasksDirectoryResolver, remote: &SyncRemoteConfig, client: Option<&SyncClient>) -> SyncReportRecorder {
        let dry_run = client.is_none();
        let mut recorder = recorder(SyncDirection::Push, dry_run);
        let mut journal = SyncJournal::open(&resolver.path, dry_run).unwrap();
        perform_push(
            SyncTarget { resolver, remote, task_id: None, dry_run },
            Some("TEST"),
            client,
            SyncSinks { recorder: &mut recorder, warnings: &mut Vec::new(), journal: &mut journal },
        )
        .unwrap();
        recorder
    }

    #[test]
    fn a_push_reads_the_project_a_fixed_number_of_times() {
        let (_temp, resolver, mut remote) = workspace(SyncProvider::Github);
        fs::create_dir_all(resolver.path.join("TEST")).unwrap();
        for number in 1..=TASKS {
            add_task(&resolver, number, "T", if number % 50 == 0 { "tags: [public]\n" } else { "" });
        }
        for (push_tags, sent) in [(vec!["public".to_string()], 3), (Vec::new(), TASKS)] {
            remote.push_tags = push_tags;
            let before = (entries_read(), file_key_count());
            let recorder = push(&resolver, &remote, None);
            let (entries, files) = (entries_read() - before.0, file_key_count() - before.1);
            assert_eq!(recorder.entries.len() as u64, sent);
            assert!(entries < 10 * TASKS, "{entries} folder entries read for {TASKS} tasks, {sent} sent");
            assert!(files < 10 * TASKS, "{files} task files checked for {TASKS} tasks, {sent} sent");
        }
    }

    /// A long push sends a task as it is when its turn comes, or no more once it lost its push tag.
    /// A task without that tag can go away meanwhile.
    #[test]
    fn a_task_edited_during_the_push_is_sent_as_it_is_then() {
        let (_temp, resolver, mut remote) = workspace(SyncProvider::Github);
        remote.push_tags = vec!["public".into()];
        remote.mapping.insert("title".into(), crate::config::types::SyncFieldMapping::Simple("title".into()));
        fs::create_dir_all(resolver.path.join("TEST")).unwrap();
        let linked = |number: u64| format!("tags: [public]\nreferences:\n  - github: org/repo#{number}\n");
        for number in 1..=3 {
            add_task(&resolver, number, "Before", &linked(number));
        }
        add_task(&resolver, 4, "Private", "");
        add_task(&resolver, 5, "Last", &linked(5));
        let editor = TasksDirectoryResolver { path: resolver.path.clone(), source: resolver.source.clone() };
        let api = MockApi::start(move |request| {
            // The first task is on its way: edit two that wait, delete the private one.
            if request.method == "PATCH" && request.path.ends_with("/1") {
                add_task(&editor, 2, "Edited meanwhile", &linked(2));
                add_task(&editor, 3, "Private meanwhile", &linked(3).replace("public", "private"));
                fs::remove_file(editor.path.join("TEST/4.yml")).unwrap();
            }
            ok(json!({"number": 1, "title": "Remote", "state": "open"}))
        });
        push(&resolver, &remote, Some(&api.client(SyncProvider::Github)));
        let sent: Vec<_> = api
            .requests()
            .iter()
            .filter(|request| request.method == "PATCH")
            .map(|request| (request.path.clone(), serde_json::from_str::<JsonValue>(&request.body).unwrap()["title"].clone()))
            .collect();
        let expected = [(1, "Before"), (2, "Edited meanwhile"), (5, "Last")];
        assert_eq!(sent, expected.map(|(number, title)| (format!("/repos/org/repo/issues/{number}"), json!(title))));
    }
}

/// DEV-1737: free text compares with its case, names without.
mod text_case {
    use super::*;

    fn mapped(provider: SyncProvider, fields: &[(&str, &str)]) -> (tempfile::TempDir, TasksDirectoryResolver, SyncRemoteConfig) {
        let (temp, resolver, mut remote) = workspace(provider);
        let path = crate::utils::paths::global_config_path(temp.path());
        let mut config = fs::read_to_string(&path).unwrap();
        config.push_str("custom:\n  fields: [notes]\n");
        fs::write(path, config).unwrap();
        for (local, field) in fields {
            remote.mapping.insert((*local).into(), SyncFieldMapping::Simple((*field).into()));
        }
        (temp, resolver, remote)
    }

    fn github() -> (tempfile::TempDir, TasksDirectoryResolver, SyncRemoteConfig) {
        mapped(SyncProvider::Github, &[("title", "title"), ("description", "body"), ("tags", "labels"), ("assignee", "assignees")])
    }

    fn jira() -> (tempfile::TempDir, TasksDirectoryResolver, SyncRemoteConfig) {
        mapped(
            SyncProvider::Jira,
            &[("title", "summary"), ("description", "description"), ("tags", "labels"), ("notes", "customfield_1"), ("priority", "customfield_2")],
        )
    }

    fn github_issue(title: &str, body: &str) -> JsonValue {
        json!({"number": 7, "title": title, "body": body, "state": "open", "labels": [{"name": "Backend"}], "assignees": [{"login": "Ada"}]})
    }

    fn jira_issue(summary: &str, description: &JsonValue) -> JsonValue {
        json!({"key": "ENG-7", "fields": {
            "summary": summary, "description": description, "labels": ["Backend"], "customfield_1": "some notes", "customfield_2": "high",
        }})
    }

    fn jira_fields() -> JsonValue {
        json!([{"id": "customfield_1", "schema": {"type": "string"}}, {"id": "customfield_2", "schema": {"type": "string"}}])
    }

    fn linked_task(resolver: &TasksDirectoryResolver, provider: SyncProvider) -> String {
        let mut storage = Storage::new(&resolver.path);
        let task = TaskService::create(&mut storage, TaskCreate { title: "Local".into(), project: Some("TEST".into()), ..Default::default() }).unwrap();
        let reference = if provider == SyncProvider::Jira { "ENG-7" } else { "org/repo#7" };
        attach_sync_reference(&mut storage, &task.id, provider_label(&provider), reference).unwrap();
        task.id
    }

    fn pull(resolver: &TasksDirectoryResolver, remote: &SyncRemoteConfig, api: &MockApi, id: &str) {
        let mut recorder = recorder(SyncDirection::Pull, false);
        let mut journal = SyncJournal::open(&resolver.path, false).unwrap();
        perform_pull(
            SyncTarget { resolver, remote, task_id: Some(id), dry_run: false },
            "TEST",
            None,
            &api.client(remote.provider),
            SyncSinks { recorder: &mut recorder, warnings: &mut Vec::new(), journal: &mut journal },
        )
        .unwrap();
    }

    /// Pushes the task; returns the JSON body of each write.
    fn push(resolver: &TasksDirectoryResolver, remote: &SyncRemoteConfig, api: &MockApi, id: &str) -> Vec<JsonValue> {
        let mut recorder = recorder(SyncDirection::Push, false);
        let mut journal = SyncJournal::open(&resolver.path, false).unwrap();
        perform_push(
            SyncTarget { resolver, remote, task_id: Some(id), dry_run: false },
            Some("TEST"),
            Some(&api.client(remote.provider)),
            SyncSinks { recorder: &mut recorder, warnings: &mut Vec::new(), journal: &mut journal },
        )
        .unwrap();
        api.requests().iter().filter(|request| request.method != "GET").map(|request| serde_json::from_str(&request.body).unwrap()).collect()
    }

    fn edit(resolver: &TasksDirectoryResolver, id: &str, update: TaskUpdate) {
        TaskService::update(&mut Storage::new(&resolver.path), id, update).unwrap();
    }

    #[test]
    fn github_push_sends_a_case_only_title_and_body_edit() {
        let (_temp, resolver, remote) = github();
        let id = linked_task(&resolver, SyncProvider::Github);
        let api = MockApi::start(|_| ok(github_issue("fix login", "old text")));
        pull(&resolver, &remote, &api, &id);

        edit(
            &resolver,
            &id,
            TaskUpdate {
                title: Some("Fix Login".into()),
                description: Some("Old Text".into()),
                tags: Some(vec!["backend".into()]),
                assignee: Some("ada".into()),
                ..Default::default()
            },
        );
        assert_eq!(push(&resolver, &remote, &api, &id), vec![json!({"title": "Fix Login", "body": "Old Text"})], "labels and assignees differ only in case");
    }

    #[test]
    fn jira_push_sends_a_case_only_text_edit() {
        let (_temp, resolver, remote) = jira();
        let id = linked_task(&resolver, SyncProvider::Jira);
        let api = MockApi::start(|request| {
            ok(if request.path == "/rest/api/3/field" { jira_fields() } else { jira_issue("fix login", &jira_text_to_adf("old text")) })
        });
        pull(&resolver, &remote, &api, &id);

        edit(
            &resolver,
            &id,
            TaskUpdate {
                title: Some("Fix Login".into()),
                description: Some("Old Text".into()),
                tags: Some(vec!["backend".into()]),
                custom_fields: Some(CustomFields::from_iter([("notes".to_string(), crate::types::custom_value_string("Some Notes"))])),
                ..Default::default()
            },
        );
        let sent = json!({"fields": {"summary": "Fix Login", "description": jira_text_to_adf("Old Text"), "customfield_1": "Some Notes"}});
        assert_eq!(push(&resolver, &remote, &api, &id), vec![sent], "labels and the priority differ only in case");
    }

    #[test]
    fn a_push_right_after_a_pull_sends_nothing() {
        let text = "\r\nFirst Line\r\nsecond line  \r\n\r\n- Item\r\n\r\n\r\n";
        let code = json!({"type": "doc", "version": 1, "content": [
            {"type": "codeBlock", "content": [{"type": "text", "text": "Let a\r\nlet B\r\n"}]},
            {"type": "paragraph", "content": []},
        ]});
        let issues = [
            (SyncProvider::Github, github_issue(" Fix\tLogin ", text)),
            (SyncProvider::Jira, jira_issue(" Fix\tLogin ", &json!(text))),
            (SyncProvider::Jira, jira_issue("Fix Login", &code)),
        ];
        for (provider, issue) in issues {
            let (_temp, resolver, remote) = if provider == SyncProvider::Jira { jira() } else { github() };
            let id = linked_task(&resolver, provider);
            let api = MockApi::start(move |request| ok(if request.path == "/rest/api/3/field" { jira_fields() } else { issue.clone() }));
            pull(&resolver, &remote, &api, &id);
            assert_eq!(push(&resolver, &remote, &api, &id), Vec::<JsonValue>::new(), "{provider:?}");
        }
    }
}

/// DEV-1988: Jira fields whose JSON is not plain text.
mod jira_field_kinds {
    use super::*;
    use std::sync::{Arc, Mutex};

    const LOCAL: [(&str, &str); 7] = [
        ("tier", "customfield_1"),
        ("areas", "customfield_2"),
        ("points", "customfield_3"),
        ("comps", "components"),
        ("notes", "customfield_4"),
        ("owner", "customfield_5"),
        ("marks", "customfield_6"),
    ];

    fn field_list() -> JsonValue {
        json!([
            {"id": "customfield_1", "name": "Tier", "schema": {"type": "option", "custom": "com.atlassian.jira.plugin.system.customfieldtypes:select"}},
            {"id": "customfield_2", "name": "Areas", "schema": {"type": "array", "items": "option"}},
            {"id": "customfield_3", "name": "Points", "schema": {"type": "number"}},
            {"id": "customfield_4", "name": "Notes", "schema": {"type": "string"}},
            {"id": "customfield_5", "name": "Owner", "schema": {"type": "user"}},
            {"id": "customfield_6", "name": "Marks", "schema": {"type": "array", "items": "string"}},
            {"id": "customfield_7", "name": "Start", "schema": {"type": "date"}},
            {"id": "customfield_8", "name": "Epic Link", "schema": {"type": "any", "custom": "com.pyxis.greenhopper.jira:gh-epic-link"}},
            {"id": "customfield_10", "name": "When", "schema": {"type": "datetime"}},
            {"id": "customfield_9", "name": "Story", "schema": {"type": "string", "custom": "com.atlassian.jira.plugin.system.customfieldtypes:textarea"}},
            {"id": "environment", "name": "Environment", "schema": {"type": "string", "system": "environment"}},
            {"id": "components", "name": "Components", "schema": {"type": "array", "items": "component", "system": "components"}},
        ])
    }

    /// A Jira site with issue ENG-7, which keeps what a push writes.
    fn site(fields: JsonValue, field_list: (u16, JsonValue)) -> MockApi {
        let issue = Arc::new(Mutex::new(fields));
        MockApi::start(move |request| {
            if request.path.starts_with("/rest/api/3/field") {
                return field_list.clone();
            }
            if request.path.starts_with("/rest/api/3/issuetype/project") {
                return ok(json!([{"name": "Task"}]));
            }
            if request.path.starts_with("/rest/api/3/project/ENG") {
                return ok(json!({"id": "10000"}));
            }
            let mut issue = issue.lock().unwrap();
            if request.method == "PUT" {
                let sent: JsonValue = serde_json::from_str(&request.body).unwrap();
                for (field, value) in sent["fields"].as_object().unwrap() {
                    issue[field] = value.clone();
                }
            }
            ok(json!({"key": "ENG-7", "fields": issue.clone()}))
        })
    }

    struct Setup {
        _temp: tempfile::TempDir,
        resolver: TasksDirectoryResolver,
        remote: SyncRemoteConfig,
        id: String,
    }

    impl Setup {
        /// Maps every field of `LOCAL`; the task is linked to ENG-7 and has `values`.
        fn new(when_empty: Option<&SyncWhenEmpty>, values: &[(&str, JsonValue)]) -> Self {
            let (temp, resolver, mut remote) = workspace(SyncProvider::Jira);
            let path = crate::utils::paths::global_config_path(temp.path());
            let mut config = fs::read_to_string(&path).unwrap();
            config.push_str("custom:\n  fields: [tier, areas, points, comps, notes, owner, marks]\n");
            fs::write(path, config).unwrap();
            for (local, field) in LOCAL {
                let detail = SyncFieldMappingDetail { field: Some(field.into()), when_empty: when_empty.cloned(), ..Default::default() };
                remote.mapping.insert(local.into(), SyncFieldMapping::Detailed(detail));
            }
            let mut storage = Storage::new(&resolver.path);
            let custom = values.iter().map(|(key, value)| ((*key).to_string(), serde_yaml_ng::to_value(value).unwrap()));
            let create =
                TaskCreate { title: "T".into(), project: Some("TEST".into()), custom_fields: Some(CustomFields::from_iter(custom)), ..Default::default() };
            let id = TaskService::create(&mut storage, create).unwrap().id;
            attach_sync_reference(&mut storage, &id, "jira", "ENG-7").unwrap();
            Self { _temp: temp, resolver, remote, id }
        }

        fn detail(&mut self, local: &str) -> &mut SyncFieldMappingDetail {
            match self.remote.mapping.get_mut(local) {
                Some(SyncFieldMapping::Detailed(detail)) => detail,
                _ => panic!("{local} is not mapped"),
            }
        }

        fn run(&self, api: &MockApi, direction: SyncDirection) -> (String, Vec<String>) {
            let mut recorder = recorder(direction, false);
            let mut journal = SyncJournal::open(&self.resolver.path, false).unwrap();
            let mut warnings = Vec::new();
            let target = SyncTarget { resolver: &self.resolver, remote: &self.remote, task_id: Some(&self.id), dry_run: false };
            let sinks = SyncSinks { recorder: &mut recorder, warnings: &mut warnings, journal: &mut journal };
            let client = api.client(SyncProvider::Jira);
            match direction {
                SyncDirection::Push => perform_push(target, Some("TEST"), Some(&client), sinks),
                SyncDirection::Pull => perform_pull(target, "TEST", None, &client, sinks),
            }
            .unwrap();
            (recorder.entries[0].message.clone().unwrap_or_default(), warnings)
        }

        /// The task's custom fields after a pull, and the pull's warnings.
        fn pull(&self, api: &MockApi) -> (JsonValue, Vec<String>) {
            let (_, warnings) = self.run(api, SyncDirection::Pull);
            let task = TaskService::get(&Storage::new(&self.resolver.path), &self.id, None).unwrap();
            (serde_json::to_value(&task.custom_fields).unwrap(), warnings)
        }

        /// The fields one push writes (null for none), and its warnings.
        fn push(&self, api: &MockApi) -> (JsonValue, Vec<String>) {
            let before = api.write_count() as usize;
            let (_, warnings) = self.run(api, SyncDirection::Push);
            let written = api.requests().into_iter().filter(|request| request.method == "PUT").nth(before);
            let sent = written.map_or(JsonValue::Null, |request| serde_json::from_str::<JsonValue>(&request.body).unwrap()["fields"].clone());
            (sent, warnings)
        }

        fn assert_push_has_nothing_to_send(&self, api: &MockApi) {
            assert_eq!(self.run(api, SyncDirection::Push), ("No changes to push".to_string(), Vec::new()));
        }
    }

    fn local_values() -> Vec<(&'static str, JsonValue)> {
        vec![
            ("tier", json!("Silver")),
            ("areas", json!(["Mobile"])),
            ("points", json!("3")),
            ("comps", json!(["UI"])),
            ("notes", json!("3")),
            ("marks", json!("one")),
        ]
    }

    fn jira_values() -> JsonValue {
        json!({
            "customfield_1": {"id": "1", "value": "Gold"},
            "customfield_2": [{"id": "2", "value": "Web"}, {"id": "3", "value": "API"}],
            "customfield_3": 5.0,
            "components": [{"id": "4", "name": "Core"}],
            "customfield_4": "text",
            "customfield_6": ["two"],
        })
    }

    #[test]
    fn a_pull_reads_each_kind_and_a_push_then_has_nothing_to_send() {
        for when_empty in [None, Some(&SyncWhenEmpty::Clear)] {
            let mut setup = Setup::new(when_empty, &local_values());
            setup.remote.mapping.remove("owner");
            let api = site(jira_values(), ok(field_list()));
            let expected = json!({"tier": "Gold", "areas": ["Web", "API"], "points": "5", "comps": ["Core"], "notes": "text", "marks": ["two"]});
            assert_eq!(setup.pull(&api), (expected, Vec::new()));
            assert_eq!(setup.run(&api, SyncDirection::Pull).0, "No changes to apply");
            setup.assert_push_has_nothing_to_send(&api);
        }
    }

    #[test]
    fn a_push_sends_the_format_jira_names_for_the_field() {
        let setup = Setup::new(None, &local_values());
        let api = site(jira_values(), ok(field_list()));
        let expected = json!({
            "customfield_1": {"value": "Silver"},
            "customfield_2": [{"value": "Mobile"}],
            "customfield_3": 3,
            "components": [{"name": "UI"}],
            "customfield_4": "3",
            "customfield_6": ["one"],
        });
        assert_eq!(setup.push(&api), (expected, Vec::new()));
        assert_eq!(api.count(|request| request.path.starts_with("/rest/api/3/field")), 1, "one request for all fields");
        setup.assert_push_has_nothing_to_send(&api);
    }

    /// DEV-2408: `areas` is a multi-select, `marks` a custom labels field.
    #[test]
    fn a_push_sends_the_numbers_and_booleans_of_a_list_and_a_pull_leaves_it() {
        let setup = Setup::new(None, &[("areas", json!([7, 12, "core"])), ("comps", json!([7, 12])), ("marks", json!([true, "x"]))]);
        let expected = json!({
            "customfield_2": [{"value": "7"}, {"value": "12"}, {"value": "core"}],
            "components": [{"name": "7"}, {"name": "12"}],
            "customfield_6": ["true", "x"],
        });
        let api = site(json!({"customfield_2": [{"value": "core"}]}), ok(field_list()));
        assert_eq!(setup.push(&api), (expected, Vec::new()));
        assert_eq!(setup.run(&api, SyncDirection::Pull).0, "No changes to apply");
        setup.assert_push_has_nothing_to_send(&api);
    }

    #[test]
    fn five_and_five_point_zero_are_the_same_number() {
        for local in [json!(5), json!("5.0"), json!("5")] {
            let setup = Setup::new(None, &[("points", local.clone())]);
            for remote in [json!(5), json!(5.0)] {
                let api = site(json!({"customfield_3": remote}), ok(field_list()));
                setup.assert_push_has_nothing_to_send(&api);
                assert_eq!(setup.pull(&api).0, json!({"points": local}), "the local spelling stays");
            }
        }
        let setup = Setup::new(None, &[("points", json!("2.5"))]);
        assert_eq!(setup.push(&site(json!({"customfield_3": 5}), ok(field_list()))).0, json!({"customfield_3": 2.5}));
    }

    /// A task whose `notes` holds `local`, mapped to the field `field` of an issue that has `remote` there.
    fn notes_in(field: &str, local: &JsonValue, remote: &str) -> (Setup, MockApi) {
        let mut setup = Setup::new(None, &[("notes", local.clone())]);
        setup.detail("notes").field = Some(field.into());
        (setup, site(json!({field: remote}), ok(field_list())))
    }

    /// DEV-2410: Jira returns a date and time with the site's UTC offset.
    #[test]
    fn the_same_moment_with_another_offset_is_no_change() {
        let remote = "2026-12-26T11:00:00.000+0100";
        for local in ["2026-12-26T10:00:00.000+0000", "2026-12-26T10:00:00Z", "2026-12-26T11:00:00+01:00", "2026-12-26T05:00:00-0500"] {
            let (setup, api) = notes_in("customfield_10", &json!(local), remote);
            setup.assert_push_has_nothing_to_send(&api);
            assert_eq!(setup.run(&api, SyncDirection::Pull), ("No changes to apply".to_string(), Vec::new()), "{local}");
            assert_eq!(setup.pull(&api).0, json!({"notes": local}), "the local spelling stays");
        }

        let (mut setup, api) = notes_in("customfield_10", &json!("kickoff"), remote);
        setup.detail("notes").values.insert("kickoff".into(), "2026-12-26T10:00:00Z".into());
        setup.assert_push_has_nothing_to_send(&api);
        assert_eq!(setup.pull(&api).0, json!({"notes": "kickoff"}), "a name in `values` stays too");
    }

    #[test]
    fn another_moment_is_a_change() {
        let remote = "2026-12-26T10:00:00.000+0100";
        for local in ["2026-12-26T10:00:00.000+0000", "2026-12-26T09:00:00.001Z"] {
            let (setup, api) = notes_in("customfield_10", &json!(local), remote);
            assert_eq!(setup.pull(&api), (json!({"notes": remote}), Vec::new()));
            let (setup, api) = notes_in("customfield_10", &json!(local), remote);
            assert_eq!(setup.push(&api), (json!({"customfield_10": local}), Vec::new()));
        }
    }

    /// Only a full date and time in a field of that kind is compared as a moment.
    #[test]
    fn other_dates_and_texts_are_compared_as_text() {
        for (field, local, remote) in [
            ("customfield_4", "2026-12-26T10:00:00Z", "2026-12-26T11:00:00.000+0100"),
            ("customfield_7", "2026-12-26", "2026-12-27"),
            ("customfield_10", "2026-12-26", "2026-12-26T00:00:00.000+0000"),
            ("customfield_10", "2026-12-26T10:00:00", "2026-12-26T10:00:00.000+0000"),
        ] {
            let (setup, api) = notes_in(field, &json!(local), remote);
            assert_eq!(setup.push(&api), (json!({field: local}), Vec::new()), "{field} {local}");
            let (setup, api) = notes_in(field, &json!(local), remote);
            assert_eq!(setup.pull(&api), (json!({"notes": remote}), Vec::new()), "{field} {local}");
        }
        let (setup, api) = notes_in("customfield_7", &json!("2026-12-26"), "2026-12-26");
        setup.assert_push_has_nothing_to_send(&api);
        assert_eq!(setup.run(&api, SyncDirection::Pull).0, "No changes to apply");
    }

    /// A pull asks for the kinds only when the same moment is written in two ways.
    #[test]
    fn a_pull_lists_the_jira_fields_only_to_tell_a_moment_from_text() {
        let remote = "2026-12-26T11:00:00.000+0100";
        for (local, listings) in [(remote, 0), ("2026-12-26T11:00:00Z", 0), ("2026-12-26T10:00:00Z", 1)] {
            let (setup, api) = notes_in("customfield_10", &json!(local), remote);
            setup.pull(&api);
            assert_eq!(api.count(|request| request.path.starts_with("/rest/api/3/field")), listings, "{local}");
        }

        // Without the kinds, a pull takes Jira's text.
        let setup = Setup::new(None, &[("notes", json!("2026-12-26T10:00:00Z"))]);
        let api = site(json!({"customfield_4": remote}), (500, json!({"message": "down"})));
        assert_eq!(setup.pull(&api), (json!({"notes": remote}), Vec::new()));
    }

    /// A lower-case `t` is the same moment, but another text.
    #[test]
    fn a_moment_that_differs_only_in_case_keeps_the_local_spelling() {
        let (local, remote) = ("2026-12-26t11:00:00.000+0100", "2026-12-26T11:00:00.000+0100");
        let (setup, api) = notes_in("customfield_10", &json!(local), remote);
        setup.assert_push_has_nothing_to_send(&api);
        assert_eq!(setup.run(&api, SyncDirection::Pull).0, "No changes to apply");
        assert_eq!(setup.pull(&api).0, json!({"notes": local}));

        let (setup, api) = notes_in("customfield_4", &json!(local), remote);
        assert_eq!(setup.pull(&api).0, json!({"notes": remote}), "a text field takes Jira's text");
    }

    #[test]
    fn a_rate_limit_on_the_field_list_stops_the_pull_before_it_saves() {
        let local = "2026-12-26T10:00:00Z";
        let (setup, _) = notes_in("customfield_10", &json!(local), "");
        let mut storage = Storage::new(&setup.resolver.path);
        let custom = CustomFields::from_iter([("notes".to_string(), serde_yaml_ng::to_value("old").unwrap())]);
        let create = TaskCreate { title: "T".into(), project: Some("TEST".into()), custom_fields: Some(custom), ..Default::default() };
        let later = TaskService::create(&mut storage, create).unwrap().id;
        attach_sync_reference(&mut storage, &later, "jira", "ENG-8").unwrap();

        let limited = json!({"key": "ENG-7", "fields": {"customfield_10": "2026-12-26T11:00:00.000+0100"}});
        let api = MockApi::start(move |request| {
            if request.path.starts_with("/rest/api/3/field") {
                (429, json!({"message": "slow down"}))
            } else if request.path.starts_with("/rest/api/3/search") {
                ok(json!({"issues": [limited.clone(), {"key": "ENG-8", "fields": {"customfield_10": "new"}}]}))
            } else {
                ok(limited.clone())
            }
        });
        for task_id in [Some(setup.id.as_str()), None] {
            for dry_run in [true, false] {
                let mut recorder = recorder(SyncDirection::Pull, dry_run);
                let mut journal = SyncJournal::open(&setup.resolver.path, dry_run).unwrap();
                let target = SyncTarget { resolver: &setup.resolver, remote: &setup.remote, task_id, dry_run };
                let sinks = SyncSinks { recorder: &mut recorder, warnings: &mut Vec::new(), journal: &mut journal };
                let err = perform_pull(target, "TEST", None, &api.client(SyncProvider::Jira), sinks).unwrap_err();
                assert!(err.to_string().contains("rate limit"), "{task_id:?} {dry_run}: {err}");
                assert!(recorder.entries.is_empty(), "{task_id:?} {dry_run}");
                for (id, notes) in [(&setup.id, local), (&later, "old")] {
                    let task = TaskService::get(&Storage::new(&setup.resolver.path), id, None).unwrap();
                    assert_eq!(serde_json::to_value(&task.custom_fields).unwrap(), json!({"notes": notes}), "{task_id:?} {dry_run}");
                }
            }
        }
    }

    #[test]
    fn an_empty_jira_field_clears_the_local_value_only_with_clear() {
        let empty = json!({"customfield_1": null, "customfield_2": [], "customfield_3": null, "components": [], "customfield_4": null, "customfield_6": []});
        let kept = JsonValue::Object(local_values().into_iter().map(|(key, value)| (key.to_string(), value)).collect());
        for (when_empty, expected) in [(Some(&SyncWhenEmpty::Clear), json!({})), (None, kept)] {
            let setup = Setup::new(when_empty, &local_values());
            assert_eq!(setup.pull(&site(empty.clone(), ok(field_list()))), (expected, Vec::new()));
        }
    }

    #[test]
    fn an_empty_local_field_clears_the_jira_field_only_with_clear() {
        let mut setup = Setup::new(Some(&SyncWhenEmpty::Clear), &[]);
        setup.remote.mapping.remove("owner");
        let api = site(jira_values(), ok(field_list()));
        let cleared = json!({"customfield_1": null, "customfield_2": [], "customfield_3": null, "components": [], "customfield_4": "", "customfield_6": []});
        assert_eq!(setup.push(&api), (cleared, Vec::new()));
        setup.assert_push_has_nothing_to_send(&api);

        Setup::new(None, &[]).assert_push_has_nothing_to_send(&site(jira_values(), ok(field_list())));
    }

    #[test]
    fn a_pull_leaves_a_value_it_cannot_read_alone_and_names_the_field() {
        let unreadable = [json!({"accountId": "1", "displayName": "Ada"}), json!([{"accountId": "1"}]), json!({"value": "A", "child": {"value": "B"}})];
        for value in unreadable {
            for when_empty in [None, Some(&SyncWhenEmpty::Clear)] {
                let setup = Setup::new(when_empty, &[("owner", json!("Bob"))]);
                let (fields, warnings) = setup.pull(&site(json!({"customfield_5": value}), ok(field_list())));
                assert_eq!(fields, json!({"owner": "Bob"}));
                assert_eq!(warnings.len(), 1, "{warnings:?}");
                assert!(warnings[0].contains("'customfield_5'") && warnings[0].contains("'owner'"), "{warnings:?}");
            }
        }
    }

    #[test]
    fn a_push_leaves_out_what_does_not_fit_and_sends_the_rest() {
        let misfits = [
            ("points", json!("abc"), "customfield_3"),
            ("points", json!("NaN"), "customfield_3"),
            ("tier", json!(["Gold", "Silver"]), "customfield_1"),
            ("owner", json!("Ada"), "customfield_5"),
        ];
        for (local, value, field) in misfits {
            let setup = Setup::new(None, &[(local, value), ("comps", json!(["UI"])), ("notes", json!("new"))]);
            let (sent, warnings) = setup.push(&site(jira_values(), ok(field_list())));
            assert_eq!(sent, json!({"components": [{"name": "UI"}], "customfield_4": "new"}), "{local}");
            // The kind is the same for every task, a value is one task's.
            assert_eq!(warnings[0].contains(&setup.id), local != "owner", "{warnings:?}");
            assert_eq!(warnings.len(), 1, "{warnings:?}");
            assert!(warnings[0].contains(field), "{warnings:?}");
        }
    }

    #[test]
    fn a_push_leaves_out_fields_of_an_unknown_kind() {
        for (answer, reason) in [(ok(json!([])), "does not list it"), ((500, json!({"message": "down"})), "500")] {
            let setup = Setup::new(None, &[("tier", json!("Silver")), ("comps", json!(["UI"]))]);
            let (sent, warnings) = setup.push(&site(jira_values(), answer));
            assert_eq!(sent, json!({"components": [{"name": "UI"}]}));
            assert_eq!(warnings.len(), 1, "{warnings:?}");
            assert!(warnings[0].contains("customfield_1") && warnings[0].contains(reason), "{warnings:?}");
        }
    }

    #[test]
    fn values_translate_names_in_both_directions() {
        let mut setup = Setup::new(None, &[("tier", json!("top")), ("areas", json!(["site"])), ("comps", json!(["front"]))]);
        for (local, from, to) in [("tier", "top", "Gold"), ("areas", "site", "Web"), ("comps", "front", "UI")] {
            setup.detail(local).values.insert(from.into(), to.into());
        }
        let api = site(json!({}), ok(field_list()));
        let sent = json!({"customfield_1": {"value": "Gold"}, "customfield_2": [{"value": "Web"}], "components": [{"name": "UI"}]});
        assert_eq!(setup.push(&api).0, sent);
        assert_eq!(setup.run(&api, SyncDirection::Pull).0, "No changes to apply");

        let changed = json!({"customfield_1": {"value": "gold"}, "customfield_2": [{"value": "Web"}, {"value": "API"}], "components": [{"name": "UI"}]});
        assert_eq!(setup.pull(&site(changed, ok(field_list()))).0, json!({"tier": "top", "areas": ["site", "API"], "comps": ["front"]}));
    }

    /// DEV-2126: `api` and `site` both map to the option `Web`.
    #[test]
    fn a_pull_keeps_the_list_items_that_map_to_an_option_the_issue_has() {
        let web = json!([{"value": "Web"}, {"value": "Docs"}]);
        for (held, options, expected, in_sync) in [
            (json!(["site", "Docs"]), &web, json!(["site", "Docs"]), true),
            (json!(["Docs", "Site"]), &web, json!(["Docs", "Site"]), true),
            (json!(["site", "Docs", "api"]), &web, json!(["site", "Docs", "api"]), true),
            (json!("site"), &json!([{"value": "web"}]), json!("site"), true),
            (json!(["Docs"]), &web, json!(["api", "Docs"]), false),
            (json!(["site", "Docs", "api"]), &json!([{"value": "Docs"}]), json!(["Docs"]), false),
        ] {
            let mut setup = Setup::new(None, &[("areas", held.clone())]);
            setup.detail("areas").values = [("api", "Web"), ("site", "Web")].map(|(item, option)| (item.into(), option.into())).into();
            let api = site(json!({"customfield_2": options}), ok(field_list()));
            if in_sync {
                setup.assert_push_has_nothing_to_send(&api);
                assert_eq!(setup.run(&api, SyncDirection::Pull).0, "No changes to apply", "{held}");
            }
            assert_eq!(setup.pull(&api).0, json!({"areas": expected}), "{held}");
            assert_eq!(setup.run(&api, SyncDirection::Pull).0, "No changes to apply", "{held}: second pull");
        }
    }

    #[test]
    fn add_items_reach_every_list_field() {
        let mut setup = Setup::new(None, &[("areas", json!(["Web"])), ("comps", json!(["UI"]))]);
        for local in ["areas", "comps"] {
            setup.detail(local).add = vec!["Extra".into()];
        }
        let sent = json!({"customfield_2": [{"value": "Web"}, {"value": "Extra"}], "components": [{"name": "UI"}, {"name": "Extra"}]});
        assert_eq!(setup.push(&site(json!({}), ok(field_list()))), (sent, Vec::new()));
    }

    #[test]
    fn dates_and_epic_links_are_still_sent_as_text() {
        let mut setup = Setup::new(None, &[("tier", json!("2026-12-26")), ("notes", json!("ENG-1"))]);
        setup.detail("tier").field = Some("customfield_7".into());
        setup.detail("notes").field = Some("customfield_8".into());
        let sent = json!({"customfield_7": "2026-12-26", "customfield_8": "ENG-1"});
        assert_eq!(setup.push(&site(json!({}), ok(field_list()))), (sent, Vec::new()));
    }

    const PARAGRAPHS: [(&str, &str); 2] = [("notes", "customfield_9"), ("owner", "environment")];

    /// `notes` maps to a paragraph custom field, `owner` to `environment`; both hold `text`.
    fn paragraphs(when_empty: Option<&SyncWhenEmpty>, text: Option<&str>) -> Setup {
        let values: Vec<_> = PARAGRAPHS.iter().filter_map(|(local, _)| Some((*local, json!(text?)))).collect();
        let mut setup = Setup::new(when_empty, &values);
        for (local, field) in PARAGRAPHS {
            setup.detail(local).field = Some(field.into());
        }
        setup
    }

    fn both(value: &JsonValue) -> JsonValue {
        json!({"customfield_9": value, "environment": value})
    }

    /// DEV-1993: Jira takes and returns its document format for these.
    #[test]
    fn a_push_sends_paragraph_text_as_a_document() {
        let text = "Intro\n\n- one\n- two";
        let setup = paragraphs(None, Some(text));
        let api = site(both(&JsonValue::Null), ok(field_list()));
        let paragraph = |text: &str| json!({"type": "paragraph", "content": [{"type": "text", "text": text}]});
        let item = |text: &str| json!({"type": "listItem", "content": [paragraph(text)]});
        let document = json!({"type": "doc", "version": 1, "content": [
            paragraph("Intro"), {"type": "bulletList", "content": [item("one"), item("two")]},
        ]});
        assert_eq!(setup.push(&api), (both(&document), Vec::new()));
        setup.assert_push_has_nothing_to_send(&api);
        assert_eq!(setup.run(&api, SyncDirection::Pull).0, "No changes to apply");

        let api = site(both(&jira_text_to_adf(&text.to_uppercase())), ok(field_list()));
        assert_eq!(setup.push(&api).0, both(&document), "a change of case counts, as in a description");
    }

    #[test]
    fn paragraph_text_that_starts_with_a_code_block_stays_one() {
        let setup = paragraphs(None, Some("    code first\n    second"));
        let api = site(both(&jira_text_to_adf("code first\n    second")), ok(field_list()));
        let code = json!({"type": "codeBlock", "content": [{"type": "text", "text": "code first\nsecond"}]});
        assert_eq!(setup.push(&api), (both(&json!({"type": "doc", "version": 1, "content": [code]})), Vec::new()));
        let fenced = "```\ncode first\nsecond\n```";
        assert_eq!(setup.pull(&api), (json!({"notes": fenced, "owner": fenced}), Vec::new()));
        setup.assert_push_has_nothing_to_send(&api);
    }

    #[test]
    fn a_pull_reads_paragraph_text_and_a_push_then_has_nothing_to_send() {
        // The trailing blanks and the empty paragraph don't survive the way through text.
        let document = json!({"type": "doc", "version": 1, "content": [
            {"type": "heading", "attrs": {"level": 2}, "content": [{"type": "text", "text": "Steps"}]},
            {"type": "paragraph", "content": []},
            {"type": "paragraph", "content": [
                {"type": "text", "text": "Open ", "marks": [{"type": "strong"}]}, {"type": "text", "text": "it  "}, {"type": "hardBreak"}, {"type": "text", "text": "now"},
            ]},
        ]});
        let text = jira_adf_to_text(&document);
        for (when_empty, local) in [(None, None), (Some(&SyncWhenEmpty::Clear), Some("old"))] {
            let setup = paragraphs(when_empty, local);
            let api = site(both(&document), ok(field_list()));
            assert_eq!(setup.pull(&api), (json!({"notes": text, "owner": text}), Vec::new()));
            assert_eq!(setup.run(&api, SyncDirection::Pull).0, "No changes to apply");
            setup.assert_push_has_nothing_to_send(&api);
        }
    }

    #[test]
    fn empty_paragraph_text_clears_the_other_side_only_with_clear() {
        let clear = Some(&SyncWhenEmpty::Clear);
        let blank = json!({"type": "doc", "version": 1, "content": [{"type": "paragraph", "content": []}]});
        let spaces =
            json!({"type": "doc", "version": 1, "content": [{"type": "paragraph", "content": [{"type": "text", "text": " "}, {"type": "hardBreak"}]}]});
        for empty in [JsonValue::Null, blank, spaces] {
            let api = site(both(&empty), ok(field_list()));
            assert_eq!(paragraphs(clear, Some("old")).pull(&api), (json!({}), Vec::new()));
            assert_eq!(paragraphs(None, Some("old")).pull(&api), (json!({"notes": "old", "owner": "old"}), Vec::new()));
            paragraphs(clear, None).assert_push_has_nothing_to_send(&api);
        }

        let api = site(both(&jira_text_to_adf("old")), ok(field_list()));
        paragraphs(None, None).assert_push_has_nothing_to_send(&api);
        let setup = paragraphs(clear, None);
        assert_eq!(setup.push(&api), (both(&JsonValue::Null), Vec::new()));
        setup.assert_push_has_nothing_to_send(&api);
    }

    #[test]
    fn a_document_with_only_media_is_not_empty() {
        let image = json!({"type": "mediaSingle", "content": [{"type": "media", "attrs": {"id": "1"}}]});
        let attachment = json!({"type": "paragraph", "content": [{"type": "mediaInline", "attrs": {"id": "1"}}, {"type": "text", "text": " "}]});
        for block in [image, attachment] {
            let document = json!({"type": "doc", "version": 1, "content": [block]});
            for when_empty in [None, Some(&SyncWhenEmpty::Clear)] {
                let (fields, warnings) = paragraphs(when_empty, Some("old")).pull(&site(both(&document), ok(field_list())));
                assert_eq!(fields, json!({"notes": "old", "owner": "old"}), "{document}");
                assert_eq!(warnings.len(), 2, "{document}: {warnings:?}");
            }
        }
    }
}

/// DEV-2125: a ticket has one assignee, a GitHub issue can have several.
mod several_assignees {
    use super::*;

    struct Setup {
        _temp: tempfile::TempDir,
        resolver: TasksDirectoryResolver,
        remote: SyncRemoteConfig,
        id: String,
    }

    fn to_assignees() -> SyncFieldMappingDetail {
        SyncFieldMappingDetail { field: Some("assignees".into()), ..Default::default() }
    }

    impl Setup {
        /// A task linked to issue 7, with `assignee` mapped as given.
        fn new(assignee: Option<&str>, detail: SyncFieldMappingDetail) -> Self {
            let (temp, resolver, mut remote) = workspace(SyncProvider::Github);
            remote.mapping.insert("title".into(), SyncFieldMapping::Simple("title".into()));
            remote.mapping.insert("assignee".into(), SyncFieldMapping::Detailed(detail));
            let mut storage = Storage::new(&resolver.path);
            let create = TaskCreate { title: "T".into(), project: Some("TEST".into()), assignee: assignee.map(str::to_string), ..Default::default() };
            let id = TaskService::create(&mut storage, create).unwrap().id;
            attach_sync_reference(&mut storage, &id, "github", "org/repo#7").unwrap();
            Self { _temp: temp, resolver, remote, id }
        }

        fn run(&self, api: &MockApi, direction: SyncDirection, dry_run: bool) -> (SyncReportRecorder, Vec<String>) {
            let mut recorder = recorder(direction, dry_run);
            let mut warnings = Vec::new();
            let mut journal = SyncJournal::open(&self.resolver.path, dry_run).unwrap();
            let target = SyncTarget { resolver: &self.resolver, remote: &self.remote, task_id: Some(&self.id), dry_run };
            let sinks = SyncSinks { recorder: &mut recorder, warnings: &mut warnings, journal: &mut journal };
            let client = api.client(SyncProvider::Github);
            match direction {
                SyncDirection::Push => perform_push(target, Some("TEST"), Some(&client), sinks),
                SyncDirection::Pull => perform_pull(target, "TEST", None, &client, sinks),
            }
            .unwrap();
            (recorder, warnings)
        }

        /// The assignees a push sends, or `None` when it skips the task. The
        /// dry run before it must report the same.
        #[track_caller]
        fn pushed(&self, current: &[&str]) -> Option<JsonValue> {
            let api = issue_with(current);
            let (preview, _) = self.run(&api, SyncDirection::Push, true);
            assert_eq!(api.write_count(), 0, "a dry run writes nothing");
            let (report, warnings) = self.run(&api, SyncDirection::Push, false);
            assert_eq!(warnings, Vec::<String>::new());
            let counts = |report: &SyncReportRecorder| (report.summary.updated, report.summary.skipped, report.entries[0].fields.clone());
            assert_eq!(counts(&preview), counts(&report), "the dry run says what the push does");
            let write = api.requests().into_iter().find(|request| request.method != "GET");
            assert_eq!(report.summary.skipped, usize::from(write.is_none()));
            write.map(|request| {
                let sent: JsonValue = serde_json::from_str(&request.body).unwrap();
                assert_eq!(sent.as_object().unwrap().len(), 1, "only the assignees: {sent}");
                sent["assignees"].clone()
            })
        }

        /// The task's assignee after a pull.
        fn pulled(&self, current: &[&str]) -> Option<String> {
            self.run(&issue_with(current), SyncDirection::Pull, false);
            TaskService::get(&Storage::new(&self.resolver.path), &self.id, None).unwrap().assignee
        }

        fn assign(&self, assignee: &str) {
            let update = TaskUpdate { assignee: Some(assignee.into()), ..Default::default() };
            TaskService::update(&mut Storage::new(&self.resolver.path), &self.id, update).unwrap();
        }
    }

    fn issue_with(assignees: &[&str]) -> MockApi {
        let assignees: Vec<_> = assignees.iter().map(|login| json!({ "login": login })).collect();
        MockApi::start(move |_| ok(json!({"number": 7, "title": "T", "assignees": assignees})))
    }

    #[test]
    fn a_push_right_after_a_pull_sends_nothing() {
        let setup = Setup::new(None, to_assignees());
        assert_eq!(setup.pulled(&["ann", "bob"]).as_deref(), Some("ann"));
        assert_eq!(setup.pushed(&["ann", "bob"]), None);
    }

    #[test]
    fn an_assignee_the_issue_has_is_not_sent() {
        for current in [&["ann", "bob"][..], &["bob", "ANN"], &["Ann"]] {
            assert_eq!(Setup::new(Some("ann"), to_assignees()).pushed(current), None, "{current:?}");
        }
    }

    #[test]
    fn a_changed_assignee_replaces_the_first_and_keeps_the_others() {
        let setup = Setup::new(None, to_assignees());
        setup.pulled(&["ann", "bob", "cy"]);
        setup.assign("dan");
        assert_eq!(setup.pushed(&["ann", "bob", "cy"]), Some(json!(["dan", "bob", "cy"])));
        assert_eq!(setup.pushed(&[]), Some(json!(["dan"])));
    }

    #[test]
    fn a_pull_keeps_an_assignee_the_issue_still_has() {
        let setup = Setup::new(Some("ann"), to_assignees());
        assert_eq!(setup.pulled(&["bob", "Ann"]).as_deref(), Some("ann"));
        assert_eq!(setup.pulled(&["bob", "cy"]).as_deref(), Some("bob"));
    }

    #[test]
    fn translated_names_follow_the_same_rules() {
        let values = [("Ann", "ann-gh"), ("Bob", "bob-gh")].map(|(local, remote)| (local.to_string(), remote.to_string())).into();
        let setup = Setup::new(Some("Ann"), SyncFieldMappingDetail { values, ..to_assignees() });
        assert_eq!(setup.pulled(&["bob-gh", "ann-gh"]).as_deref(), Some("Ann"));
        assert_eq!(setup.pushed(&["bob-gh", "ann-gh"]), None);
        assert_eq!(setup.pushed(&["bob-gh", "cy"]), Some(json!(["ann-gh", "cy"])));
        assert_eq!(setup.pulled(&["bob-gh", "cy"]).as_deref(), Some("Bob"));
        // Someone `values` doesn't name: kept as Bob, the next push would remove them.
        assert_eq!(setup.pulled(&["cy", "ann-gh"]).as_deref(), Some("cy"));
        assert_eq!(setup.pushed(&["cy", "ann-gh"]), None);
    }

    #[test]
    fn an_empty_assignee_removes_everybody_only_with_clear() {
        let clear = SyncFieldMappingDetail { when_empty: Some(SyncWhenEmpty::Clear), ..to_assignees() };
        assert_eq!(Setup::new(None, clear.clone()).pushed(&["ann", "bob"]), Some(json!([])));
        assert_eq!(Setup::new(None, clear.clone()).pushed(&[]), None);
        let clear_and_add = SyncFieldMappingDetail { add: vec!["lead".into()], ..clear };
        assert_eq!(Setup::new(None, clear_and_add).pushed(&["ann", "bob"]), Some(json!(["lead"])));
        assert_eq!(Setup::new(None, to_assignees()).pushed(&["ann", "bob"]), None);
    }

    #[test]
    fn add_items_remove_nobody() {
        let add = SyncFieldMappingDetail { add: vec!["lead".into()], ..to_assignees() };
        let setup = Setup::new(Some("ann"), add);
        assert_eq!(setup.pushed(&["bob", "ann"]), Some(json!(["ann", "lead", "bob"])), "only the added one is missing");
        assert_eq!(setup.pushed(&["bob", "Lead", "ann"]), None);
        assert_eq!(setup.pushed(&["bob", "cy"]), Some(json!(["ann", "lead", "cy"])));
        assert_eq!(setup.pushed(&["lead", "bob"]), Some(json!(["ann", "lead", "bob"])), "the first one is an added one and stays");
    }

    #[test]
    fn two_people_fields_keep_each_others_person() {
        let mut setup = Setup::new(Some("ann"), to_assignees());
        setup.remote.mapping.insert("reporter".into(), SyncFieldMapping::Simple("assignees".into()));
        let update = TaskUpdate { reporter: Some("rae".into()), ..Default::default() };
        TaskService::update(&mut Storage::new(&setup.resolver.path), &setup.id, update).unwrap();
        assert_eq!(setup.pushed(&["rae", "bob", "ann"]), None);
        assert_eq!(setup.pushed(&["rae", "bob"]), Some(json!(["ann", "rae", "bob"])));
        setup.pulled(&["rae", "ann"]);
        let task = TaskService::get(&Storage::new(&setup.resolver.path), &setup.id, None).unwrap();
        assert_eq!((task.assignee.as_deref(), task.reporter.as_deref()), (Some("ann"), Some("rae")));
    }

    #[test]
    fn a_custom_field_replaces_the_whole_list() {
        let mut setup = Setup::new(None, to_assignees());
        setup.remote.mapping.remove("assignee");
        setup.remote.mapping.insert("people".into(), SyncFieldMapping::Simple("assignees".into()));
        let mut fields = crate::types::CustomFields::new();
        fields.insert("people".into(), serde_yaml_ng::from_str("[cy, bob]").unwrap());
        let update = TaskUpdate { custom_fields: Some(fields), ..Default::default() };
        TaskService::update(&mut Storage::new(&setup.resolver.path), &setup.id, update).unwrap();
        assert_eq!(setup.pushed(&["ann", "bob"]), Some(json!(["cy", "bob"])));
        assert_eq!(setup.pushed(&["bob", "cy"]), None);
    }

    /// Without the issue's assignees, a push can't tell whom it would remove.
    #[test]
    fn assignees_are_left_out_when_the_issue_cannot_be_read() {
        let setup = Setup::new(Some("ann"), to_assignees());
        let api = MockApi::start(|request| if request.method == "GET" { (500, json!({"message": "down"})) } else { ok(json!({})) });
        for dry_run in [true, false] {
            let (report, warnings) = setup.run(&api, SyncDirection::Push, dry_run);
            assert_eq!(report.entries[0].fields, ["title"], "dry run: {dry_run}");
            assert!(warnings.iter().any(|warning| warning.contains("org/repo#7: assignees not pushed")), "{warnings:?}");
        }
        // Clearing removes everybody whoever they are, so it needs no reading.
        let clear = Setup::new(None, SyncFieldMappingDetail { when_empty: Some(SyncWhenEmpty::Clear), ..to_assignees() });
        clear.run(&api, SyncDirection::Push, false);
        let writes: Vec<JsonValue> =
            api.requests().iter().filter(|request| request.method != "GET").map(|request| serde_json::from_str(&request.body).unwrap()).collect();
        assert_eq!(writes, [json!({"title": "T"}), json!({"title": "T", "assignees": []})]);
    }
}

/// DEV-2365: a warning that names no task is given once per push.
mod repeated_warnings {
    use super::*;

    fn jira_with_types() -> (tempfile::TempDir, TasksDirectoryResolver, SyncRemoteConfig) {
        let (temp, resolver, mut remote) = workspace(SyncProvider::Jira);
        for (local, field) in [("type", "issuetype"), ("assignee", "assignee"), ("reporter", "reporter")] {
            remote.mapping.insert(local.into(), SyncFieldMapping::Simple(field.into()));
        }
        (temp, resolver, remote)
    }

    fn task(resolver: &TasksDirectoryResolver, number: usize, task_type: &str, assignee: &str, reporter: &str) {
        let create = TaskCreate {
            title: format!("T{number}"),
            project: Some("TEST".into()),
            task_type: Some(task_type.into()),
            assignee: Some(assignee.into()),
            reporter: Some(reporter.into()),
            ..Default::default()
        };
        let mut storage = Storage::new(&resolver.path);
        let id = TaskService::create(&mut storage, create).unwrap().id;
        attach_sync_reference(&mut storage, &id, "jira", &format!("ENG-{number}")).unwrap();
    }

    /// A project with the types Bug and Task. `users` answers a user search by its query and how often that was asked before.
    fn jira(users: impl Fn(&str, usize) -> (u16, JsonValue) + Send + Sync + 'static) -> MockApi {
        let asked = std::sync::Mutex::new(HashMap::<String, usize>::new());
        MockApi::start(move |request| match request.path.split('?').next().unwrap() {
            "/rest/api/3/project/ENG" => ok(json!({"id": "1"})),
            "/rest/api/3/issuetype/project" => ok(json!([{"name": "Task"}, {"name": "Bug"}])),
            "/rest/api/3/user/search" => {
                let query = query_param(request, "query").unwrap();
                let mut asked = asked.lock().unwrap();
                let before = asked.entry(query.to_string()).or_default();
                *before += 1;
                users(query, *before - 1)
            }
            _ => ok(json!({"fields": {}})),
        })
    }

    fn push(resolver: &TasksDirectoryResolver, remote: &SyncRemoteConfig, api: &MockApi) -> (Vec<String>, SyncReportRecorder) {
        let mut recorder = recorder(SyncDirection::Push, false);
        let mut warnings = Vec::new();
        let mut journal = SyncJournal::open(&resolver.path, false).unwrap();
        perform_push(
            SyncTarget { resolver, remote, task_id: None, dry_run: false },
            Some("TEST"),
            Some(&api.client(SyncProvider::Jira)),
            SyncSinks { recorder: &mut recorder, warnings: &mut warnings, journal: &mut journal },
        )
        .unwrap();
        warnings.sort();
        (warnings, recorder)
    }

    fn sent(api: &MockApi, field: &str) -> Vec<JsonValue> {
        let writes = api.requests().into_iter().filter(|request| request.method == "PUT");
        writes.map(|request| serde_json::from_str::<JsonValue>(&request.body).unwrap()["fields"][field].clone()).collect()
    }

    #[test]
    fn a_missing_issue_type_is_reported_once_per_type() {
        let (_temp, resolver, remote) = jira_with_types();
        for (number, task_type) in ["Feature", "Chore", "Feature", "Chore", "Feature"].into_iter().enumerate() {
            task(&resolver, number, task_type, "5b10ac8d82e05b22cc7d4ef5", "5b10ac8d82e05b22cc7d4ef5");
        }
        let api = jira(|_, _| ok(json!([])));

        let (warnings, recorder) = push(&resolver, &remote, &api);
        assert_eq!(warnings, ["Jira issue type 'Chore' not found; falling back to 'Task'", "Jira issue type 'Feature' not found; falling back to 'Task'"]);
        assert_eq!(sent(&api, "issuetype"), vec![json!({"name": "Task"}); 5], "every task is still sent with the fallback");
        assert_eq!(recorder.summary.updated, 5);
    }

    #[test]
    fn a_person_without_a_single_match_is_searched_and_reported_once() {
        let (_temp, resolver, remote) = jira_with_types();
        for number in 0..3 {
            task(&resolver, number, "Bug", "nobody", "jane");
        }
        task(&resolver, 3, "Bug", "jane", "nobody");
        let api = jira(|query, _| match query {
            "jane" => ok(json!([{"accountId": "1:a", "displayName": "Jane"}, {"accountId": "1:b", "displayName": "jane"}])),
            _ => ok(json!([])),
        });

        let (warnings, recorder) = push(&resolver, &remote, &api);
        assert_eq!(
            warnings,
            [
                "Jira user 'jane' is ambiguous (2 accounts match); use an accountId",
                "Skipping Jira assignee assignment; value 'jane' is not an accountId",
                "Skipping Jira assignee assignment; value 'nobody' is not an accountId",
                "Skipping Jira reporter assignment; value 'jane' is not an accountId",
                "Skipping Jira reporter assignment; value 'nobody' is not an accountId",
            ]
        );
        assert_eq!(api.count(|request| request.path.starts_with("/rest/api/3/user/search")), 2, "one search per person");
        assert_eq!(recorder.summary.updated, 4);
    }

    #[test]
    fn a_failed_person_lookup_is_tried_again_for_the_next_task() {
        let (_temp, resolver, remote) = jira_with_types();
        for number in 0..4 {
            task(&resolver, number, "Bug", "ada", "5b10ac8d82e05b22cc7d4ef5");
        }
        let api = jira(|_, before| if before < 2 { (400, json!({"message": "down"})) } else { ok(json!([{"accountId": "1:ada", "displayName": "Ada"}])) });

        let (warnings, _) = push(&resolver, &remote, &api);
        assert_eq!(warnings.len(), 2, "{warnings:?}");
        assert!(warnings[0].starts_with("Failed to resolve Jira user 'ada'"), "{warnings:?}");
        assert_eq!(warnings[1], "Skipping Jira assignee assignment; value 'ada' is not an accountId");
        assert_eq!(api.count(|request| request.path.starts_with("/rest/api/3/user/search")), 3, "two failures, then found and kept");
        assert_eq!(sent(&api, "assignee").iter().filter(|value| **value == json!({"accountId": "1:ada"})).count(), 2);
    }
}

/// DEV-2411: names compare without case for every letter, not only A to Z.
mod names_with_other_letters {
    use super::*;

    struct Setup {
        _temp: tempfile::TempDir,
        resolver: TasksDirectoryResolver,
        remote: SyncRemoteConfig,
        id: String,
    }

    fn mapped(field: &str, values: &[(&str, &str)]) -> SyncFieldMapping {
        let values = values.iter().map(|(local, remote)| ((*local).to_string(), (*remote).to_string())).collect();
        SyncFieldMapping::Detailed(SyncFieldMappingDetail { field: Some(field.into()), values, ..Default::default() })
    }

    impl Setup {
        /// A task linked to issue 7.
        fn new(provider: SyncProvider, mapping: Vec<(&str, SyncFieldMapping)>, create: TaskCreate) -> Self {
            let (temp, resolver, mut remote) = workspace(provider);
            remote.mapping.extend(mapping.into_iter().map(|(local, mapping)| (local.to_string(), mapping)));
            let mut storage = Storage::new(&resolver.path);
            let id = TaskService::create(&mut storage, TaskCreate { title: "T".into(), project: Some("TEST".into()), ..create }).unwrap().id;
            let reference = if provider == SyncProvider::Jira { "ENG-7" } else { "org/repo#7" };
            attach_sync_reference(&mut storage, &id, provider_label(&provider), reference).unwrap();
            Self { _temp: temp, resolver, remote, id }
        }

        /// The run's report and warnings.
        fn run(&self, api: &MockApi, direction: SyncDirection) -> (SyncReportRecorder, Vec<String>) {
            let mut recorder = recorder(direction, false);
            let mut warnings = Vec::new();
            let mut journal = SyncJournal::open(&self.resolver.path, false).unwrap();
            let target = SyncTarget { resolver: &self.resolver, remote: &self.remote, task_id: Some(&self.id), dry_run: false };
            let sinks = SyncSinks { recorder: &mut recorder, warnings: &mut warnings, journal: &mut journal };
            let client = api.client(self.remote.provider);
            match direction {
                SyncDirection::Push => perform_push(target, Some("TEST"), Some(&client), sinks),
                SyncDirection::Pull => perform_pull(target, "TEST", None, &client, sinks),
            }
            .unwrap();
            (recorder, warnings)
        }

        /// The JSON body of each write a push makes.
        #[track_caller]
        fn pushed(&self, api: &MockApi) -> Vec<JsonValue> {
            let (report, warnings) = self.run(api, SyncDirection::Push);
            assert_eq!((report.summary.failed, warnings), (0, Vec::new()), "{:?}", report.entries);
            api.requests().iter().filter(|request| request.method != "GET").map(|request| serde_json::from_str(&request.body).unwrap()).collect()
        }

        #[track_caller]
        fn pulled(&self, api: &MockApi) -> TaskDTO {
            let (report, warnings) = self.run(api, SyncDirection::Pull);
            assert_eq!((report.summary.failed, warnings), (0, Vec::new()), "{:?}", report.entries);
            TaskService::get(&Storage::new(&self.resolver.path), &self.id, None).unwrap()
        }
    }

    /// Jira with one issue in `status`, and a transition to `Überprüfung`.
    fn jira(status: &'static str) -> MockApi {
        MockApi::start(move |request| {
            if request.path.contains("/issuetype/project") {
                ok(json!([{"name": "Task"}]))
            } else if request.path.contains("/project/ENG") {
                ok(json!({"id": "1"}))
            } else if request.path.contains("/transitions") {
                ok(json!({"transitions": [{"id": "11", "name": "Prüfen", "to": {"name": "Überprüfung"}}]}))
            } else {
                ok(json!({"key": "ENG-7", "fields": {"summary": "T", "status": {"name": status}, "assignee": null}}))
            }
        })
    }

    fn with_status(status: &str) -> Setup {
        let values = [("Todo", "To Do"), ("InProgress", "überprüfung"), ("Done", "Done")];
        Setup::new(SyncProvider::Jira, vec![("status", mapped("status", &values))], TaskCreate { status: Some(status.into()), ..Default::default() })
    }

    #[test]
    fn a_status_is_pushed() {
        assert_eq!(with_status("InProgress").pushed(&jira("To Do")), [json!({"transition": {"id": "11"}})]);
        assert_eq!(with_status("InProgress").pushed(&jira("Überprüfung")), Vec::<JsonValue>::new(), "the issue has that status");
    }

    #[test]
    fn a_status_is_pulled() {
        assert_eq!(with_status("Todo").pulled(&jira("Überprüfung")).status.as_str(), "InProgress");
    }

    /// Jira whose user search finds these display names.
    fn jira_people(names: &'static [&'static str]) -> MockApi {
        MockApi::start(move |request| {
            if request.path.contains("/issuetype/project") {
                return ok(json!([{"name": "Task"}]));
            }
            if request.path.contains("/project/ENG") {
                return ok(json!({"id": "1"}));
            }
            if request.path.contains("/user/search") {
                let users: Vec<_> = names.iter().enumerate().map(|(i, name)| json!({"accountId": format!("557058:{i}"), "displayName": name})).collect();
                return ok(json!(users));
            }
            ok(json!({"key": "ENG-7", "fields": {"summary": "T", "assignee": null}}))
        })
    }

    /// A task of `ann`, whom the remote knows as `person`.
    fn assigned(provider: SyncProvider, field: &str, person: &str) -> Setup {
        Setup::new(provider, vec![("assignee", mapped(field, &[("ann", person)]))], TaskCreate { assignee: Some("ann".into()), ..Default::default() })
    }

    #[test]
    fn a_jira_person_is_found() {
        let sent = assigned(SyncProvider::Jira, "assignee", "zoë ånder").pushed(&jira_people(&["Zoë Ånders", "Zoë Ånder"]));
        assert_eq!(sent, [json!({"fields": {"assignee": {"accountId": "557058:1"}}})]);
    }

    #[test]
    fn two_jira_people_with_the_name_are_ambiguous() {
        let api = jira_people(&["Zoë Ånder", "ZOË ÅNDER"]);
        let (_, warnings) = assigned(SyncProvider::Jira, "assignee", "zoë ånder").run(&api, SyncDirection::Push);
        assert!(warnings.iter().any(|warning| warning.contains("'zoë ånder' is ambiguous (2 accounts match)")), "{warnings:?}");
        assert_eq!(api.write_count(), 0, "no assignee is sent");
    }

    #[test]
    fn a_github_person_the_issue_has_is_kept() {
        let api = MockApi::start(|_| ok(json!({"number": 7, "title": "T", "assignees": [{"login": "bob"}, {"login": "Ånder"}]})));
        let setup = assigned(SyncProvider::Github, "assignees", "ånder");
        assert_eq!(setup.pushed(&api), Vec::<JsonValue>::new());
        assert_eq!(setup.pulled(&api).assignee.as_deref(), Some("ann"));
    }

    fn github_labels(labels: &'static [&'static str]) -> MockApi {
        let labels: Vec<_> = labels.iter().map(|name| json!({ "name": name })).collect();
        MockApi::start(move |_| ok(json!({"number": 7, "title": "T", "labels": labels})))
    }

    #[test]
    fn labels_and_values_match_in_both_directions() {
        let tags = |tag: &str| {
            let mapping = vec![("tags", mapped("labels", &[("Öffentlich", "Für alle")]))];
            Setup::new(SyncProvider::Github, mapping, TaskCreate { tags: vec![tag.into()], ..Default::default() })
        };
        assert_eq!(tags("über").pushed(&github_labels(&["Über"])), Vec::<JsonValue>::new());
        assert_eq!(tags("öffentlich").pushed(&github_labels(&["other"])), [json!({"labels": ["Für alle"]})]);
        assert_eq!(tags("other").pulled(&github_labels(&["FÜR ALLE", "über", "Über"])).tags, ["Öffentlich", "über"]);
    }

    #[test]
    fn a_priority_label_replaces_its_old_one_and_is_no_tag() {
        let priority = || ("priority", mapped("labels", &[("High", "dringend"), ("Low", "später")]));
        let create = || TaskCreate { priority: Some("High".into()), ..Default::default() };
        let sent = Setup::new(SyncProvider::Github, vec![priority()], create()).pushed(&github_labels(&["SPÄTER", "bug"]));
        assert_eq!(sent, [json!({"labels": ["dringend", "bug"]})]);

        let both = Setup::new(SyncProvider::Github, vec![priority(), ("tags", mapped("labels", &[]))], create());
        let task = both.pulled(&github_labels(&["SPÄTER", "bug"]));
        assert_eq!((task.priority.as_str(), task.tags), ("Low", vec!["bug".to_string()]));
    }

    #[test]
    fn push_tags_select_the_task() {
        let mut setup =
            Setup::new(SyncProvider::Github, vec![("title", mapped("title", &[]))], TaskCreate { tags: vec!["Öffentlich".into()], ..Default::default() });
        setup.remote.push_tags = vec!["öffentlich".into()];
        TaskService::update(&mut Storage::new(&setup.resolver.path), &setup.id, TaskUpdate { title: Some("New".into()), ..Default::default() }).unwrap();
        assert_eq!(setup.pushed(&github_labels(&[])), [json!({"title": "New"})]);
    }

    #[test]
    fn issue_types_versions_and_milestones_are_found() {
        let mut warnings = Vec::new();
        let mut lookup = LookupCache {
            issue_types: Some(vec!["Task".into(), "Änderung".into()]),
            jira_versions: Some(Ok(vec!["Frühling".into()])),
            github_milestones: Some(Ok(vec![("Frühling".into(), 3)])),
            ..Default::default()
        };
        assert_eq!(resolve_jira_issue_type("änderung", &lookup, &mut warnings), "Änderung");
        let api = MockApi::start(|_| (404, json!({})));
        assert_eq!(resolve_jira_version(&api.client(SyncProvider::Jira), "ENG", "FRÜHLING", &mut lookup, &mut warnings), "Frühling");
        assert_eq!(resolve_github_milestone(&api.client(SyncProvider::Github), "org/repo", "FRÜHLING", &mut lookup), Ok(3));
        assert_eq!(warnings, Vec::<String>::new());
    }

    /// A pull that finds only another letter case skips the task and leaves its file as it was.
    #[track_caller]
    fn assert_pull_changes_nothing(setup: &Setup, api: &MockApi) {
        let file = || fs::read_to_string(setup.resolver.path.join("TEST/1.yml")).unwrap();
        let before = file();
        let (report, warnings) = setup.run(api, SyncDirection::Pull);
        assert_eq!((report.summary.skipped, warnings), (1, Vec::new()), "{:?}", report.entries);
        assert_eq!(file(), before);
    }

    #[test]
    fn a_pull_of_only_another_letter_case_changes_nothing() {
        let plain = |fields: &[(&'static str, &str)]| fields.iter().map(|(local, field)| (*local, mapped(field, &[]))).collect::<Vec<_>>();
        let create = || TaskCreate { tags: vec!["über".into()], assignee: Some("ånder".into()), reporter: Some("ann".into()), ..Default::default() };

        let github = Setup::new(SyncProvider::Github, plain(&[("tags", "labels"), ("assignee", "assignees")]), create());
        assert_pull_changes_nothing(
            &github,
            &MockApi::start(|_| ok(json!({"number": 7, "title": "T", "labels": [{"name": "Über"}], "assignees": [{"login": "Ånder"}]}))),
        );

        let fields =
            [("tags", "labels"), ("assignee", "assignee"), ("reporter", "reporter"), ("status", "status"), ("priority", "priority"), ("type", "issuetype")];
        let jira = Setup::new(SyncProvider::Jira, plain(&fields), create());
        let api = MockApi::start(|_| {
            ok(json!({"key": "ENG-7", "fields": {
                "labels": ["Über"], "assignee": {"displayName": "Ånder"}, "reporter": {"displayName": "ANN"},
                "status": {"name": "TODO"}, "priority": {"name": "MEDIUM"}, "issuetype": {"name": "FEATURE"},
            }}))
        });
        assert_pull_changes_nothing(&jira, &api);
    }

    #[test]
    fn a_pull_keeps_the_spelling_of_a_tag_when_another_one_is_new() {
        let create = TaskCreate { tags: vec!["über".into(), "alt".into()], ..Default::default() };
        let setup = Setup::new(SyncProvider::Github, vec![("tags", mapped("labels", &[]))], create);
        assert_eq!(setup.pulled(&github_labels(&["Über", "Neu"])).tags, ["über", "Neu"]);
    }

    /// A task linked to issue 7 that holds `held`, if any, in its custom field `team`, mapped to `field`.
    fn with_team(provider: SyncProvider, field: &str, values: &[(&str, &str)], held: impl Into<Option<CustomFieldValue>>) -> Setup {
        let (temp, resolver, mut remote) = workspace(provider);
        let path = crate::utils::paths::global_config_path(temp.path());
        let config = fs::read_to_string(&path).unwrap();
        fs::write(path, format!("{config}custom:\n  fields: [team]\n")).unwrap();
        remote.mapping.insert("team".into(), mapped(field, values));
        let mut storage = Storage::new(&resolver.path);
        let custom_fields = held.into().map(|held| CustomFields::from_iter([("team".to_string(), held)]));
        let create = TaskCreate { title: "T".into(), project: Some("TEST".into()), custom_fields, ..Default::default() };
        let id = TaskService::create(&mut storage, create).unwrap().id;
        let reference = if provider == SyncProvider::Jira { "ENG-7" } else { "org/repo#7" };
        attach_sync_reference(&mut storage, &id, provider_label(&provider), reference).unwrap();
        Setup { _temp: temp, resolver, remote, id }
    }

    #[test]
    fn a_pull_stores_a_custom_list_item_once_when_labels_differ_only_in_case() {
        let pulled = |held: JsonValue, labels: &[&str]| {
            let labels = json!(labels);
            let api = MockApi::start(move |_| ok(json!({"key": "ENG-7", "fields": {"labels": labels}})));
            let task = with_team(SyncProvider::Jira, "labels", &[], serde_json::from_value::<CustomFieldValue>(held).unwrap()).pulled(&api);
            serde_json::to_value(&task.custom_fields["team"]).unwrap()
        };
        assert_eq!(pulled(json!([7, "über"]), &["Über", "über", "Neu"]), json!(["über", "Neu"]));
        assert_eq!(pulled(json!(["über", "Über"]), &["Über", "über", "Neu"]), json!(["über", "Über", "Neu"]), "the task holds both");
        assert_eq!(pulled(json!(["alt"]), &["Neu", "neu"]), json!(["Neu", "neu"]), "the task holds neither");
    }

    #[test]
    fn a_first_pull_stores_a_translated_custom_list_item_once() {
        let pulled = |values: &[(&str, &str)], held: Option<CustomFieldValue>, labels: &[&str]| {
            let labels = json!(labels);
            let api = MockApi::start(move |_| ok(json!({"key": "ENG-7", "fields": {"labels": labels}})));
            let task = with_team(SyncProvider::Jira, "labels", values, held).pulled(&api);
            serde_json::to_value(&task.custom_fields["team"]).unwrap()
        };
        let backend = [("be", "Backend")];
        assert_eq!(pulled(&backend, None, &["Backend", "backend", "x"]), json!(["be", "x"]));
        assert_eq!(pulled(&backend, None, &["Backend", "be"]), json!(["be"]), "a label spelled as the item");
        assert_eq!(pulled(&backend, Some(custom_value_list(vec!["old".into()])), &["Backend", "backend", "x"]), json!(["be", "x"]));
        assert_eq!(pulled(&[], None, &["Neu", "neu"]), json!(["Neu", "neu"]), "nothing translates them to one item");
    }

    #[test]
    fn a_pull_compares_custom_names_without_case_and_custom_text_with_it() {
        let text = |value: &str| crate::types::custom_value_string(value);
        let jira = |value: JsonValue| MockApi::start(move |_| ok(json!({"key": "ENG-7", "fields": {"customfield_1": value}})));

        let list = custom_value_list(vec!["über".into()]);
        assert_pull_changes_nothing(&with_team(SyncProvider::Github, "labels", &[], list), &github_labels(&["Über"]));
        let milestone = MockApi::start(|_| ok(json!({"number": 7, "title": "T", "milestone": {"number": 3, "title": "Frühling"}})));
        assert_pull_changes_nothing(&with_team(SyncProvider::Github, "milestone", &[], text("FRÜHLING")), &milestone);
        assert_pull_changes_nothing(&with_team(SyncProvider::Jira, "customfield_1", &[], text("süd")), &jira(json!({"value": "SÜD"})));
        assert_pull_changes_nothing(&with_team(SyncProvider::Jira, "customfield_1", &[("Süd", "South")], text("süd")), &jira(json!("south")));

        let notes = with_team(SyncProvider::Jira, "customfield_1", &[], text("süd"));
        assert_eq!(notes.pulled(&jira(json!("SÜD"))).custom_fields["team"], text("SÜD"));
        let title = with_team(SyncProvider::Github, "title", &[], text("süd"));
        assert_eq!(title.pulled(&MockApi::start(|_| ok(json!({"number": 7, "title": "SÜD"})))).custom_fields["team"], text("SÜD"));
    }

    #[test]
    fn a_title_still_counts_a_change_of_case() {
        let setup = Setup::new(SyncProvider::Github, vec![("title", mapped("title", &[]))], TaskCreate::default());
        TaskService::update(&mut Storage::new(&setup.resolver.path), &setup.id, TaskUpdate { title: Some("Über".into()), ..Default::default() }).unwrap();
        let api = MockApi::start(|_| ok(json!({"number": 7, "title": "über"})));
        assert_eq!(setup.pushed(&api), [json!({"title": "Über"})]);
    }
}
