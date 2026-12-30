//! DEV-1973: the wizard's questions follow the project being set up.

use super::builder::InitOverrides;
use super::scaffolds::ScaffoldPlan;
use super::{ConfigHandler, Terminal, WizardInputs, wizard as wizard_module};
use crate::cli::ConfigInitArgs;
use crate::cli::handlers::config::{PRESETS, TEMPLATES};
use crate::config::types::GlobalConfig;
use crate::output::{LogLevel, OutputFormat, OutputRenderer};
use crate::workspace::{TasksDirectoryResolver, TasksDirectorySource};
use clap::Parser;
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::io::{BufReader, Read, Write};
use std::path::Path;
use std::rc::Rc;
use tempfile::TempDir;

#[derive(Parser)]
struct Init {
    #[command(flatten)]
    args: ConfigInitArgs,
}

/// Answers the question on screen: the first entry its text starts with, else Enter.
#[derive(Clone)]
struct Script {
    screen: Rc<RefCell<String>>,
    answers: Vec<(&'static str, String)>,
}

impl Write for Script {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.screen.borrow_mut().push_str(&String::from_utf8_lossy(buf));
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl Read for Script {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let mut screen = self.screen.borrow_mut();
        let question = screen.lines().last().unwrap_or_default();
        let answer = self.answers.iter().find(|(start, _)| question.starts_with(start)).map_or("", |(_, answer)| answer);
        let line = format!("{answer}\n");
        screen.push('\n');
        buf[..line.len()].copy_from_slice(line.as_bytes());
        Ok(line.len())
    }
}

struct Run {
    result: Result<(), String>,
    screen: String,
    files: BTreeMap<String, String>,
}

impl Run {
    fn question(&self, start: &str) -> &str {
        self.screen.lines().find(|line| line.starts_with(start)).unwrap_or_default()
    }

    fn project(&self) -> &str {
        assert_eq!(self.result, Ok(()), "{}", self.screen);
        &self.files["DEMO/config.yml"]
    }

    fn refused(&self, parts: &[&str]) {
        let error = self.result.as_ref().expect_err("refused");
        assert!(parts.iter().all(|part| error.contains(part)), "{error}");
        assert!(self.files.is_empty(), "{:?}", self.files);
    }
}

fn files(root: &Path, dir: &Path, found: &mut BTreeMap<String, String>) {
    for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let path = entry.path();
        if path.is_dir() {
            files(root, &path, found);
        } else {
            let name = path.strip_prefix(root).expect("below root").to_string_lossy().replace('\\', "/");
            found.insert(name, std::fs::read_to_string(&path).expect("text"));
        }
    }
}

fn init_in(root: &Path, flags: &[&str], answers: Option<&[(&'static str, &str)]>) -> Run {
    let args = Init::parse_from([&["init"], flags].concat()).args;
    let resolver = TasksDirectoryResolver { path: root.to_path_buf(), source: TasksDirectorySource::CurrentDirectory };
    let renderer = OutputRenderer::new(OutputFormat::Text, LogLevel::Error);
    let screen = Rc::new(RefCell::new(String::new()));
    let result = if let Some(answers) = answers {
        let mut script = Script { screen: Rc::clone(&screen), answers: vec![("Project name", "demo".into()), ("Project prefix", "DEMO".into())] };
        script.answers.extend(answers.iter().map(|(start, answer)| (*start, (*answer).to_string())));
        let mut terminal = Terminal { input: &mut BufReader::new(script.clone()), output: &mut script };
        ConfigHandler::init(&resolver, &renderer, &args, Some(&mut terminal))
    } else {
        ConfigHandler::init(&resolver, &renderer, &args, None)
    };
    let mut found = BTreeMap::new();
    files(root, root, &mut found);
    let screen = screen.borrow().clone();
    Run { result: result.map_err(|e| e.to_string()), screen, files: found }
}

/// `lotar init <flags>` in an empty workspace, with these answers and Enter at every other question.
fn wizard(flags: &[&str], answers: &[(&'static str, &str)]) -> Run {
    let tmp = TempDir::new().expect("tempdir");
    init_in(&tmp.path().join(".tasks"), flags, Some(answers))
}

/// The files of `lotar init <flags>` without questions.
fn unasked(flags: &[&str]) -> BTreeMap<String, String> {
    let tmp = TempDir::new().expect("tempdir");
    let run = init_in(&tmp.path().join(".tasks"), &[&["--project=demo", "--prefix=DEMO"], flags].concat(), None);
    assert_eq!(run.result, Ok(()));
    run.files
}

#[test]
fn enter_saves_no_priority_and_shows_the_one_lotar_uses() {
    let run = wizard(&["--priorities=P1,P2"], &[]);
    assert_eq!(run.question("Default priority"), "Default priority (P1/P2) [P1]: ");
    assert!(!run.project().contains("Medium"), "{}", run.project());
    assert_eq!(run.files, unasked(&["--priorities=P1,P2"]));

    let run = wizard(&[], &[]);
    assert_eq!(run.question("Default priority"), "Default priority (Low/Medium/High) [Medium]: ");
    assert_eq!(run.files, unasked(&[]));
}

#[test]
fn the_priorities_are_those_of_the_chosen_workflow_and_scaffolds() {
    let run = wizard(&[], &[("Workflow", "agile"), ("Default priority", "critical")]);
    assert_eq!(run.question("Default priority"), "Default priority (Low/Medium/High/Critical) [Medium]: ");
    assert_eq!(run.files, unasked(&["--workflow=agile", "--default-priority=Critical"]));

    // The agent template has Critical, the default workflow doesn't.
    let run = wizard(&[], &[("Scaffolds", "agents:team")]);
    assert_eq!(run.question("Default priority"), "Default priority (Low/Medium/High/Critical) [Medium]: ");
    assert_eq!(run.files, unasked(&["--with=agents:team"]));
}

#[test]
fn the_priorities_can_come_from_the_global_config_or_the_copied_project() {
    let tmp = TempDir::new().expect("tempdir");
    let root = tmp.path().join(".tasks");
    let global = init_in(&root, &["--global", "--priorities=Now,Later", "--default-priority=Later"], None);
    assert_eq!(global.result, Ok(()));
    let run = init_in(&root, &["--dry-run"], Some(&[]));
    assert_eq!(run.question("Default priority"), "Default priority (Now/Later) [Later]: ");

    let source = init_in(&root, &["--project=source", "--prefix=SRC", "--priorities=P1,P2", "--default-priority=P2", "--default-assignee=ann"], None);
    assert_eq!(source.result, Ok(()));
    let run = init_in(&root, &["--copy-from=SRC"], Some(&[("Default priority", "P1"), ("Default assignee", "bob")]));
    assert_eq!(run.question("Default priority"), "Default priority (P1/P2) [P2]: ");
    assert!(run.project().contains("priority: P1") && run.project().contains("assignee: bob"), "{}", run.project());
}

#[test]
fn a_priority_the_project_lacks_is_refused() {
    wizard(&[], &[("Default priority", "Critical")]).refused(&["'Critical'", "Low, Medium, High"]);
    wizard(&["--priorities=P1,P2"], &[("Default priority", "Medium")]).refused(&["'Medium'", "P1, P2"]);
}

#[test]
fn the_workflow_question_takes_every_listed_name() {
    for (name, _) in PRESETS.iter().chain(&TEMPLATES) {
        let flag = format!("--workflow={name}");
        let expected = unasked(&[&flag]);

        let run = wizard(&[], &[("Workflow", name)]);
        assert!(run.question("Workflow").contains(name), "{}", run.screen);
        assert_eq!((run.result, run.files), (Ok(()), expected.clone()), "{name} answered");

        let run = wizard(&[&flag], &[]);
        assert!(run.question("Workflow").ends_with(&format!("[{name}]: ")), "{}", run.screen);
        assert_eq!((run.result, run.files), (Ok(()), expected), "{name} kept with Enter");
    }
}

#[test]
fn another_workflow_replaces_the_flags_template_but_not_with() {
    let run = wizard(&["--workflow=agent-team", "--with=sync:jira"], &[("Workflow", "kanban")]);
    assert_eq!(run.result, Ok(()));
    assert_eq!(run.files, unasked(&["--workflow=kanban", "--with=sync:jira"]));
}

#[test]
fn an_unknown_workflow_is_refused() {
    wizard(&[], &[("Workflow", "scrum")]).refused(&["'scrum'", "agent-team"]);
}

/// DEV-2416: the dry run shows this name.
#[test]
fn the_wizard_returns_the_name_of_the_chosen_template() {
    for (answer, expected) in [("Agent-Team", "agent-team"), ("jira", "jira"), ("", "github")] {
        let mut script = Script { screen: Rc::default(), answers: vec![("Workflow", answer.into())] };
        let mut terminal = Terminal { input: &mut BufReader::new(script.clone()), output: &mut script };
        let overrides = InitOverrides::default();
        let inputs = WizardInputs { project_name: None, prefix: None, template: "github", overrides: &overrides, scaffolds: ScaffoldPlan::default() };
        let renderer = OutputRenderer::new(OutputFormat::Text, LogLevel::Error);
        let preview = |_: &str, _, _: &ScaffoldPlan| Ok(crate::config::resolution::preview_base_resolved(&GlobalConfig::default()));
        let outcome = wizard_module::run(&mut terminal, inputs, preview, &renderer).expect("answers are valid");
        assert_eq!(outcome.template, expected, "{answer}");
    }
}
