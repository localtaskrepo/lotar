//! DEV-2189: the status, priority and type filters ignore the letter case of
//! non-English letters too, so `lotar list` finds what `lotar stats` counts.

use crate::common::cli::{Run, silent_in};
use std::path::Path;

fn write(root: &Path, file: &str, content: &str) {
    let path = root.join(".tasks").join(file);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, content).unwrap();
}

/// The IDs `lotar list` finds, sorted.
fn listed(root: &Path, args: &[&str]) -> Vec<String> {
    let out = silent_in(root).json_ok(&[&["--format", "json", "list"], args].concat());
    let mut ids: Vec<String> = out["tasks"].as_array().unwrap().iter().map(|task| task["id"].as_str().unwrap().to_string()).collect();
    ids.sort();
    ids
}

#[test]
fn list_finds_every_letter_case_of_a_non_english_value() {
    let temp = crate::common::temp_dir();
    let root = temp.path();
    write(root, "config.yml", "default:\n  project: TEST\nissue:\n  states: [Örs, Done]\n  priorities: [Low, Äußerst]\n  types: [Task, Énigme]\n");
    let tickets = [("Örs", "Äußerst", "Énigme"), ("örs", "äußerst", "énigme"), ("Done", "Low", "Task")];
    for (index, (status, priority, task_type)) in tickets.iter().enumerate() {
        let dates = "created: 2026-01-01T00:00:00Z\nmodified: 2026-01-01T00:00:00Z\n";
        write(root, &format!("TEST/{}.yml", index + 1), &format!("title: T\nstatus: {status}\npriority: {priority}\ntype: {task_type}\n{dates}"));
    }

    for (field, spellings) in [("status", ["Örs", "örs", "ÖRS"]), ("priority", ["Äußerst", "äußerst", "ÄUßERST"]), ("type", ["Énigme", "énigme", "ÉNIGME"])]
    {
        for value in spellings {
            assert_eq!(listed(root, &[&format!("{field}:{value}")]), ["TEST-1", "TEST-2"], "{field}:{value}");
            assert_eq!(listed(root, &[&format!("--{field}"), value]), ["TEST-1", "TEST-2"], "--{field} {value}");
            assert_eq!(listed(root, &[&format!("-{field}:{value}")]), ["TEST-3"], "-{field}:{value}");
        }
    }
}
