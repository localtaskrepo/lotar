//! DEV-2478: `lotar show --brief`, `--last` and `--comment` name many attachments briefly.
use crate::common;
use common::cli::{Run, silent_in};
use lotar::services::attachment_service::shorten_attachment_links;
use serde_json::Value;
use std::path::Path;

fn show(dir: &Path, args: &[&str]) -> String {
    silent_in(dir).stdout_ok(&[&["show"], args].concat())
}

fn show_json(dir: &Path, args: &[&str]) -> Value {
    silent_in(dir).json_ok(&[&["--format", "json", "show"], args].concat())
}

/// Links to `count` attachments, every other one a picture.
fn links(count: usize) -> String {
    let link = |n: usize| format!("{}[shot {n}](attachment:shot-{n}.0123456789abcdef0123456789abcdef.png)", if n.is_multiple_of(2) { "!" } else { "" });
    (1..=count).map(link).collect::<Vec<_>>().join(", ")
}

const IN_CODE: &str = "`[a](attachment:span.png)`\n\n```\n[b](attachment:block.png)\n```";

/// A text with `count` attachment links, and more in code.
fn text(count: usize) -> String {
    format!("Outcome\n\n- Shots: {}; [docs](https://example.com/a)\n\n{IN_CODE}\n\nEnd", links(count))
}

/// SH-1 has 6 attachments, SH-2 has 5; the description and both comments of
/// each link as many.
fn workspace() -> tempfile::TempDir {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    for (id, count) in [("SH-1", 6), ("SH-2", 5)] {
        silent_in(dir).succeeds(&["add", "Shots", "-p", "SH", "-D", &text(count)]);
        silent_in(dir).succeeds(&["task", "reference", "add", "link", id, "https://example.com/1"]);
        let files: Vec<String> = (1..=count).map(|n| format!("{id}-{n}.txt")).collect();
        for file in &files {
            std::fs::write(dir.join(file), file).unwrap();
        }
        let files: Vec<&str> = files.iter().map(String::as_str).collect();
        silent_in(dir).succeeds(&[&["task", "reference", "add", "upload", id], files.as_slice()].concat());
        silent_in(dir).succeeds(&["task", "reference", "add", "link", id, "https://example.com/2"]);
        for _ in 0..2 {
            silent_in(dir).succeeds(&["comment", id, "-m", &text(count), "--next", "Look"]);
        }
    }
    tmp
}

fn note(id: &str, exact: &str) -> String {
    format!(
        "(Not the exact text: 6 attachment links shortened to their captions. Names and paths: lotar task reference list {id} --kind attachment. Exact text, for an edit: lotar show {id}{exact} --format json)"
    )
}

/// `text`, which is shown with `indent`, as the short forms print it.
fn short(text: &str, indent: &str) -> String {
    let captions = (1..=6).map(|n| format!("[shot {n}]")).collect::<Vec<_>>().join(", ");
    text.replace(&links(6), &captions).lines().map(|line| format!("{indent}{line}\n")).collect()
}

#[test]
fn brief_counts_more_than_five_attachments() {
    let tmp = workspace();
    let dir = tmp.path();
    let six = show(dir, &["SH-1", "--brief"]);
    let references =
        "References\n  link: https://example.com/1\n  link: https://example.com/2\n  6 attachments: lotar task reference list SH-1 --kind attachment\n\n";
    assert!(six.contains(references), "{six}");
    assert!(six.contains(&format!("Description\n{}  {}\n", short(&text(6), "  "), note("SH-1", ""))), "{six}");
    // The comments are one line each, so the description has the only note.
    assert_eq!(six.matches("Not the exact text").count(), 1, "{six}");

    let section = |shown: &str| shown.split_once("\nComments").unwrap().0.to_string();
    assert_eq!(section(&show(dir, &["SH-2", "--brief"])), section(&show(dir, &["SH-2"])));

    // The command the line names lists them.
    let listed = silent_in(dir).stdout_ok(&["task", "reference", "list", "SH-1", "--kind", "attachment"]);
    assert_eq!(listed.lines().count(), 6, "{listed}");
}

#[test]
fn comments_with_more_than_five_links_show_captions() {
    let tmp = workspace();
    let dir = tmp.path();
    let comment = |number: usize| {
        let body = short(&text(6), "    ").replacen("    Outcome\n", "", 1);
        format!("Outcome\n{body}    next: Look\n    {}", note("SH-1", &format!(" --comment {number}")))
    };
    for (args, numbers) in [
        (&["SH-1", "--comment", "2"][..], &[2][..]),
        (&["SH-1", "--comment", "1,2"], &[1, 2]),
        (&["SH-1", "--last", "1"], &[2]),
        (&["SH-1", "SH-2", "--last", "2"], &[1, 2]),
        (&["SH-1", "SH-2", "--brief", "--last", "1"], &[2]),
    ] {
        let shown = show(dir, args);
        for number in [1, 2] {
            assert_eq!(shown.contains(&comment(number)), numbers.contains(&number), "{args:?} #{number}: {shown}");
        }
        // SH-2 has five links in each text: they stay.
        assert_eq!(shown.contains(&links(5)), args.contains(&"SH-2"), "{args:?}: {shown}");
        assert!(!shown.contains("list SH-2"), "{args:?}: {shown}");
    }
}

#[test]
fn plain_show_and_json_print_everything() {
    let tmp = workspace();
    let dir = tmp.path();
    let plain = show(dir, &["SH-1"]);
    assert_eq!(plain.matches(&links(6)).count(), 3, "{plain}");
    assert_eq!(plain.matches("\n  attachment: ").count(), 6, "{plain}");
    assert!(!plain.contains("Not the exact text"), "{plain}");

    let brief = show_json(dir, &["SH-1", "--brief", "--last", "1"]);
    assert_eq!(brief["description"], text(6));
    assert_eq!(brief["references"], show_json(dir, &["SH-1"])["references"]);
    assert_eq!(brief["comments"][1]["text"], text(6));
    assert_eq!(show_json(dir, &["SH-1", "--comment", "1"])["text"], text(6));
    assert_eq!(show_json(dir, &["SH-1", "--last", "1"])["comments"][0]["text"], text(6));
}

#[test]
fn only_the_target_of_an_attachment_link_is_cut() {
    let short = |text: &str| shorten_attachment_links(text, 0).map(|(short, _)| short);
    for (text, expected) in [
        ("[a \\] **b** `]`](attachment:x.png \"title (1)\") ü", "[a \\] **b** `]`] ü"),
        ("| ![a](attachment:x.png) | [b](<attachment:y z.png>) |", "| [a] | [b] |"),
        ("[![in](attachment:x.png)](attachment:y.png)!", "[[in]]!"),
        ("[![in](attachment:x.png)](https://example.com)", "[[in]](https://example.com)"),
        ("![out [in](attachment:x.png)](attachment:y.png)", "[out [in]]"),
        ("![](attachment:x.png)\r\nnext", "[]\r\nnext"),
    ] {
        assert_eq!(short(text).as_deref(), Some(expected), "{text}");
    }
    for text in [IN_CODE, "    [a](attachment:x.png)", "attachment:x.png", "[a][x]\n\n[x]: attachment:x.png", "\\[a](attachment:x.png)"] {
        assert_eq!(short(text), None, "{text}");
    }
}
