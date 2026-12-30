//! DEV-2432: `sync check` said OK for a server that had moved. It fails for a
//! redirect to another server, and warns when GitHub renamed the repository.
#![cfg(unix)]

use crate::common::cli::{Run, silent_in};
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::fs::PermissionsExt;
use tempfile::TempDir;

const JIRA: &str = "    provider: jira\n    project: ENG\n";
const GITHUB: &str = "    provider: github\n    repo: org/old\n    filter: is:open\n";

/// Answers each request with the status, `Location` and JSON body `answer` gives for its path.
fn server(answer: impl Fn(&str) -> (u16, String, String) + Send + 'static) -> String {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let mut reader = BufReader::new(stream);
            let mut first = String::new();
            let _ = reader.read_line(&mut first);
            let mut line = String::new();
            while reader.read_line(&mut line).unwrap_or(0) > 2 {
                line.clear();
            }
            let (status, location, body) = answer(first.split(' ').nth(1).unwrap_or_default());
            let length = body.len();
            let _ = write!(
                reader.into_inner(),
                "HTTP/1.1 {status} X\r\nLocation: {location}\r\nContent-Type: application/json\r\nContent-Length: {length}\r\nConnection: close\r\n\r\n{body}"
            );
        }
    });
    url
}

/// The exit code and output of `lotar sync check` for a remote whose auth profile has `address`.
fn check(remote: &str, address: &str) -> (Option<i32>, String) {
    let tmp = TempDir::new().unwrap();
    fs::create_dir_all(tmp.path().join(".tasks/APP")).unwrap();
    let config = format!("default:\n  project: APP\nremotes:\n  it:\n    auth_profile: fixture\n{remote}");
    fs::write(tmp.path().join(".tasks/config.yml"), config).unwrap();
    let home = tmp.path().join(".lotar");
    let provider = if remote == JIRA { "jira" } else { "github" };
    let profile = format!("auth_profiles:\n  fixture:\n    provider: {provider}\n    method: token\n    token_env: dev2432-fake-token\n    {address}\n");
    fs::write(&home, profile).unwrap();
    fs::set_permissions(&home, fs::Permissions::from_mode(0o600)).unwrap();
    let mut cmd = silent_in(tmp.path());
    for var in ["LOTAR_TASKS_DIR", "LOTAR_WORKSPACE_ROOT", "LOTAR_PROJECT", "LOTAR_DEFAULT_PROJECT"] {
        cmd.env_remove(var);
    }
    cmd.env("HOME", tmp.path()).env("LOTAR_IGNORE_HOME_CONFIG", "0");
    let out = cmd.output_of(&["sync", "check", "it"]);
    (out.status.code(), format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr)))
}

#[test]
fn sync_check_fails_when_the_server_redirects_elsewhere() {
    for (remote, setting) in [(JIRA, "base_url"), (JIRA, "api_url"), (GITHUB, "api_url")] {
        let moved = server(|path| (301, format!("https://new.example{path}"), "{}".into()));
        let (code, out) = check(remote, &format!("{setting}: {moved}"));
        assert_eq!(code, Some(1), "{out}");
        assert!(out.contains("The server redirects to https://new.example/"), "{out}");
        assert!(out.contains(&format!("set {setting} to https://new.example")), "{out}");
    }
}

#[test]
fn sync_check_does_not_take_a_sign_in_page_for_the_new_address() {
    let moved = server(|_| (302, "https://login.example/start?token=secret".into(), String::new()));
    let (code, out) = check(JIRA, &format!("base_url: {moved}"));
    assert_eq!(code, Some(1), "{out}");
    assert!(out.contains("Check base_url in the auth profile"), "{out}");
    assert!(!out.contains("secret"), "{out}");
}

#[test]
fn sync_check_names_a_renamed_repository() {
    // GitHub's search refuses the old name.
    let github = |name: &'static str| {
        server(move |path| match path {
            "/repos/org/old" => (301, "/repositories/42".into(), "{}".into()),
            "/repositories/42" => (200, String::new(), format!("{{\"full_name\": \"{name}\"}}")),
            path if path.contains("org%2Fold") && name == "Org/New" => (422, String::new(), "{}".into()),
            _ => (200, String::new(), "{\"items\": [], \"total_count\": 0}".into()),
        })
    };
    let (code, out) = check(GITHUB, &format!("api_url: {}", github("Org/New")));
    assert_eq!(code, Some(0), "{out}");
    assert!(out.contains("GitHub repository 'org/old' is now 'Org/New'"), "{out}");

    let (code, out) = check(GITHUB, &format!("api_url: {}", github("Org/Old")));
    assert_eq!(code, Some(0), "{out}");
    assert!(!out.contains("is now"), "{out}");
}
