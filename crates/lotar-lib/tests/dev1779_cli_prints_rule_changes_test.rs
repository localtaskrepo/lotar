//! DEV-1779: after a command, the CLI names each change an automation rule
//! made to the ticket, whether the rule ran in the command's own process or
//! in the `lotar serve` that serves the folder.

use crate::common;
use common::TestFixtures;
use common::cli::queue_lotar;
use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Read, Write};
use std::process::{Child, Command, Stdio};
use std::time::Duration;

const RULES: &str = "automation:
  rules:
    - name: tidy
      when: { tags: { any: [again] } }
      on:
        updated:
          set: { priority: High }
          remove: { tags: [again] }
    - name: greet
      when: { title: { matches: '^greeted' } }
      on:
        created:
          add: { tags: [new] }
    - name: hand over
      when: { status: Review }
      on:
        updated:
          set: { assignee: ravi }
          comment: |-
            Please look
            at it
    - name: taken
      when: { changes: { assignee: { to: ana } } }
      on:
        updated:
          set: { status: InProgress }
    - name: plan
      when: { tags: { any: [planned] } }
      on:
        updated:
          add: { sprint: '1' }
    - name: reply
      on:
        commented:
          add: { tags: [talked] }
";

struct Workspace {
    fixtures: TestFixtures,
    /// `lotar serve` and its address.
    server: Option<(Child, String)>,
}

impl Drop for Workspace {
    fn drop(&mut self) {
        if let Some((child, _)) = &mut self.server {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

impl Workspace {
    fn new(served: bool) -> Self {
        let mut ws = Self { fixtures: TestFixtures::new(), server: None };
        let tasks = &ws.fixtures.tasks_root;
        std::fs::write(tasks.join("config.yml"), "default:\n  project: TEST\nissue:\n  states: [Todo, InProgress, Review, Done]\n").unwrap();
        std::fs::write(tasks.join("automation.yml"), RULES).unwrap();
        ws.run(&["add", "plain"]);
        if served {
            let mut child = ws.lotar().args(["serve", "--port", "0"]).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().unwrap();
            let stdout = child.stdout.take().unwrap();
            let (tx, rx) = std::sync::mpsc::channel();
            std::thread::spawn(move || {
                for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                    if let Some((_, url)) = line.split_once("URL: http://") {
                        let _ = tx.send(url.trim().to_string());
                    }
                }
            });
            let address = rx.recv_timeout(Duration::from_secs(60));
            ws.server = Some((child, address.clone().unwrap_or_default()));
            address.expect("lotar serve did not start");
        }
        ws
    }

    fn lotar(&self) -> Command {
        let root = self.fixtures.get_temp_path();
        let mut cmd = queue_lotar(root, root.join("queue"));
        for name in ["LOTAR_TASKS_DIR", "LOTAR_WORKSPACE_ROOT", "LOTAR_AGENT_JOB_ID", "LOTAR_TICKET_ID", "LOTAR_AUTOMATION_EVENT"] {
            cmd.env_remove(name);
        }
        cmd
    }

    fn stdout(&self, args: &[&str]) -> String {
        let out = self.lotar().args(args).output().unwrap();
        assert!(out.status.success(), "{args:?}: {}", String::from_utf8_lossy(&out.stderr));
        String::from_utf8(out.stdout).unwrap()
    }

    /// The lines of the command's output that name a rule.
    fn run(&self, args: &[&str]) -> Vec<String> {
        self.stdout(args).lines().filter_map(|line| line.split_once("Automation rule ").map(|(_, change)| change.to_string())).collect()
    }

    fn json(&self, args: &[&str]) -> Value {
        serde_json::from_str(&self.stdout(&[&["--format", "json"], args].concat())).unwrap()
    }

    fn commands_print_what_rules_changed(&self) {
        assert_eq!(self.run(&["status", "TEST-1", "Done"]), Vec::<String>::new());
        assert_eq!(self.json(&["status", "TEST-1", "Todo"]).get("rule_changes"), None);

        assert_eq!(
            self.run(&["status", "TEST-1", "Review"]),
            ["'hand over' changed TEST-1: assignee tester → ravi", "'hand over' changed TEST-1: comment → Please look at it"]
        );
        assert_eq!(self.run(&["assignee", "TEST-1", "ana"]), ["'taken' changed TEST-1: status Review → InProgress"]);
        assert_eq!(
            self.run(&["task", "edit", "TEST-1", "--tag", "again"]),
            ["'tidy' changed TEST-1: priority Medium → High", "'tidy' changed TEST-1: tags again → (cleared)"]
        );
        assert_eq!(self.run(&["comment", "TEST-1", "hello"]), ["'reply' changed TEST-1: tags → talked"]);
        assert_eq!(self.run(&["comment", "TEST-1", "hello again"]), Vec::<String>::new());
        assert_eq!(self.run(&["add", "greeted one"]), ["'greet' changed TEST-2: tags → new"]);

        self.run(&["sprint", "create", "--label", "one"]);
        assert_eq!(self.run(&["task", "edit", "TEST-2", "--tag", "planned"]), ["'plan' changed TEST-2: sprints → 1"]);

        let greeted = json!([{"id": "TEST-3", "rule": "greet", "field": "tags", "new": "new"}]);
        assert_eq!(self.json(&["add", "greeted two"])["rule_changes"], greeted);
        let taken = json!([{"id": "TEST-3", "rule": "taken", "field": "status", "old": "Todo", "new": "InProgress"}]);
        assert_eq!(self.json(&["assignee", "TEST-3", "ana"])["rule_changes"], taken);
        let replied = json!([{"id": "TEST-3", "rule": "reply", "field": "tags", "old": "new", "new": "new, talked"}]);
        assert_eq!(self.json(&["comment", "TEST-3", "hello"])["rule_changes"], replied);
    }
}

#[test]
fn a_command_that_runs_the_rules_itself_prints_their_changes() {
    Workspace::new(false).commands_print_what_rules_changed();
}

#[test]
fn a_command_whose_rules_run_in_the_instance_prints_their_changes() {
    let ws = Workspace::new(true);
    ws.commands_print_what_rules_changed();

    let address = &ws.server.as_ref().unwrap().1;
    let mut stream = std::net::TcpStream::connect(address).unwrap();
    let body = json!({"id": "TEST-2", "status": "Review"}).to_string();
    write!(
        stream,
        "POST /api/tasks/status HTTP/1.1\r\nHost: {address}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    )
    .unwrap();
    let mut response = String::new();
    stream.read_to_string(&mut response).unwrap();
    let answer: Value = serde_json::from_str(response.split_once("\r\n\r\n").unwrap().1).unwrap();
    assert_eq!(answer["rule_changes"][0], json!({"id": "TEST-2", "rule": "hand over", "field": "assignee", "old": "tester", "new": "ravi"}));
}
