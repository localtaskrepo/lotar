//! DEV-2561: stats over many tickets read git's history once, with the same
//! answers as reading each ticket on its own.

use crate::common::git::{git, init_repo};
use lotar::services::git_history::HistoryReader;
use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::io::Write as _;
use std::path::Path;

type Files = BTreeMap<String, String>;

/// A repository written by one `git fast-import`.
#[derive(Default)]
struct History {
    stream: String,
    /// The files of each commit; commit 0 has the mark `:1`.
    commits: Vec<Files>,
}

impl History {
    /// Adds a commit with `files` at `minute`, on top of `parents`; returns its number.
    fn commit(&mut self, parents: &[usize], minute: i64, files: Files) -> usize {
        let number = self.commits.len();
        let date = 1_764_547_200 + minute * 60;
        let _ = write!(self.stream, "commit refs/heads/main\nmark :{}\ncommitter T <t@example.com> {date} +0000\ndata 1\nc\n", number + 1);
        for (index, parent) in parents.iter().enumerate() {
            let _ = writeln!(self.stream, "{} :{}", if index == 0 { "from" } else { "merge" }, parent + 1);
        }
        self.stream.push_str("deleteall\n");
        for (path, text) in &files {
            let _ = write!(self.stream, "M 100644 inline {path}\ndata {}\n{text}\n", text.len());
        }
        self.commits.push(files);
        number
    }

    /// Writes the repository with the last commit checked out.
    fn write(&self, root: &Path) {
        init_repo(root);
        let mut import = std::process::Command::new("git");
        import.env_remove("GIT_DIR").env_remove("GIT_WORK_TREE").current_dir(root).args(["fast-import", "--quiet", "--force"]);
        let mut child = import.stdin(std::process::Stdio::piped()).spawn().unwrap();
        child.stdin.take().unwrap().write_all(self.stream.as_bytes()).unwrap();
        assert!(child.wait().unwrap().success());
        git(root, &["symbolic-ref", "HEAD", "refs/heads/main"]);
        git(root, &["reset", "-q", "--hard"]);
    }
}

fn ticket(number: u64, edit: u64) -> String {
    let status = ["Todo", "InProgress", "Done"][edit as usize % 3];
    format!(
        "title: T{number}\nstatus: {status}\npriority: Low\ncreated: 2025-11-{number:02}T00:00:00Z\nmodified: 2025-12-01T00:00:00Z\ndescription: text {edit}\n"
    )
}

/// A fixed sequence of numbers that look random.
struct Numbers(u64);

impl Numbers {
    fn below(&mut self, limit: u64) -> u64 {
        self.0 = self.0.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
        (self.0 >> 33) % limit
    }
}

/// A history of edits, moves, archived and deleted tickets on branches that
/// are merged in every way, with commits of one date and out of order. The
/// numbers end in each other, as `12` is in `112`.
fn random_history(seed: u64) -> History {
    let mut numbers = Numbers(seed);
    let mut history = History::default();
    let mut heads = vec![history.commit(&[], 0, Files::new())];
    for step in 1..45 {
        let minute = step - i64::from(numbers.below(4) == 0) * 5;
        let head = numbers.below(heads.len() as u64) as usize;
        let other = numbers.below(heads.len() as u64) as usize;
        let mut files = history.commits[heads[head]].clone();
        if step == 20 {
            // The tasks folder gets its name on one branch.
            files = files.into_iter().map(|(path, text)| (path.replacen("old/", ".tasks/", 1), text)).collect();
        }
        if head != other && numbers.below(2) == 0 {
            let merged = history.commits[heads[other]].clone();
            match numbers.below(4) {
                0 => {}
                1 => files = merged,
                2 => files.extend(merged),
                _ => {
                    files.extend(merged);
                    if let Some(text) = files.values_mut().next() {
                        *text = text.replace("status: Todo", "status: Done");
                    }
                }
            }
            heads[head] = history.commit(&[heads[head], heads[other]], minute, files);
            heads.remove(other);
            continue;
        }
        let number = [1, 2, 12][numbers.below(3) as usize];
        let known = files.keys().find(|path| path.ends_with(&format!("/{number}.yml"))).cloned();
        let folder = if step < 20 { "old" } else { ".tasks" };
        let (from, text) = known.and_then(|path| files.remove_entry(&path)).unwrap_or_else(|| (format!("{folder}/Ä/{number}.yml"), ticket(number, 0)));
        let project = from.split('/').take(2).collect::<Vec<_>>().join("/");
        match numbers.below(8) {
            0 => drop(files.insert(format!("{project}/@archive/{number}.yml"), text)),
            1 => drop(files.insert(format!("{project}/sub/{number}.yml"), text)),
            2 => {}
            3 => {
                files.insert(from, text);
                files.insert(format!("{project}/112.yml"), ticket(13, step as u64));
            }
            _ => drop(files.insert(from, ticket(number, numbers.below(9)))),
        }
        let commit = history.commit(&[heads[head]], minute, files);
        if heads.len() < 4 && numbers.below(3) == 0 {
            heads.push(commit);
        } else {
            heads[head] = commit;
        }
    }
    while heads.len() > 1 {
        let (first, second) = (heads[0], heads.remove(1));
        let mut files = history.commits[second].clone();
        files.extend(history.commits[first].clone());
        heads[0] = history.commit(&[first, second], 50, files);
    }
    history
}

/// The changes and the timeline of the ticket at `path`.
fn told(reader: &mut HistoryReader, path: &str) -> String {
    let history = reader.value_history(Path::new(path), |text| Some(text.to_string())).unwrap();
    let changes: Vec<String> = history.changes().map(|change| format!("{} {} {:?} -> {:?}", change.commit, change.date, change.old, change.new)).collect();
    format!("{}\n{:#?}", changes.join("\n"), history.timeline())
}

mod git_required {
    use super::*;

    #[test]
    fn a_shared_log_tells_what_git_tells_about_each_ticket() {
        crate::common::require_git();
        let mut tickets = 0;
        for seed in 0..12 {
            let temp = crate::common::temp_dir();
            let root = temp.path();
            let history = random_history(seed);
            history.write(root);
            let mut shared = HistoryReader::for_tickets(root, &root.join(".tasks"));
            for path in history.commits.last().unwrap().keys().filter(|path| path.starts_with(".tasks/")) {
                let alone = told(&mut HistoryReader::for_ticket(root, &root.join(".tasks")), path);
                assert_eq!(told(&mut shared, path), alone, "seed {seed}, {path}");
                tickets += 1;
            }
        }
        assert!(tickets > 24, "only {tickets} tickets compared");
    }

    /// A repository where each ticket was added, changed and archived in
    /// commits of its own, half of them on a merged branch.
    fn workspace(tickets: u64) -> tempfile::TempDir {
        crate::common::require_git();
        let temp = crate::common::temp_dir();
        let mut history = History::default();
        let mut files: Files = [
            (".tasks/config.yml".to_string(), "default_project: TEST\n".to_string()),
            (".tasks/TEST/config.yml".to_string(), "project_name: TEST\n".to_string()),
        ]
        .into();
        let mut head = history.commit(&[], 0, files.clone());
        for number in 1..=tickets {
            let (path, minute) = (format!(".tasks/TEST/{number}.yml"), number as i64 * 10);
            files.insert(path.clone(), ticket(number % 28 + 1, 0));
            let added = history.commit(&[head], minute, files.clone());
            files.insert(path.clone(), ticket(number % 28 + 1, 1));
            let side = history.commit(&[added], minute + 1, files.clone());
            let done = ticket(number % 28 + 1, 2);
            files.insert(path.clone(), done.clone());
            head = if number % 2 == 0 { history.commit(&[added, side], minute + 2, files.clone()) } else { history.commit(&[side], minute + 2, files.clone()) };
            if number % 3 == 0 {
                files.remove(&path);
                files.insert(format!(".tasks/TEST/@archive/{number}.yml"), done);
                head = history.commit(&[head], minute + 3, files.clone());
            }
        }
        history.write(temp.path());
        temp
    }

    /// Runs lotar with `script` as its `git`; `REAL` in it is the real one.
    #[cfg(unix)]
    fn lotar_with_git(root: &Path, script: &str, args: &[&str]) -> std::process::Output {
        use std::os::unix::fs::PermissionsExt;
        let path = std::env::var_os("PATH").unwrap();
        let real = std::env::split_paths(&path).map(|dir| dir.join("git")).find(|git| git.is_file()).unwrap();
        let bin = crate::common::temp_dir();
        let fake = bin.path().join("git");
        std::fs::write(&fake, format!("#!/bin/sh\n{}\n", script.replace("REAL", &format!("'{}'", real.display())))).unwrap();
        std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755)).unwrap();
        let paths = std::env::join_paths(std::iter::once(bin.path().to_path_buf()).chain(std::env::split_paths(&path))).unwrap();
        crate::common::lotar_cmd().unwrap().current_dir(root).env("PATH", paths).args(["--format", "json"]).args(args).output().unwrap()
    }

    const WINDOW: [&str; 4] = ["--since", "2025-11-01", "--until", "2026-01-31"];

    #[cfg(unix)]
    #[test]
    fn the_number_of_git_processes_does_not_grow_with_the_tickets() {
        let runs = |tickets: u64, args: &[&str]| {
            let temp = workspace(tickets);
            let log = temp.path().join("git-runs");
            let out = lotar_with_git(temp.path(), &format!("echo \"$*\" >> '{}'\nexec REAL \"$@\"", log.display()), &[args, &WINDOW].concat());
            assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
            let found: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
            let counted = found["items"][0]["tasks"].as_u64().unwrap_or(found["count"].as_u64().unwrap());
            (counted, std::fs::read_to_string(log).unwrap())
        };
        for args in [&["stats", "time-in-status", "--limit", "100"][..], &["stats", "effort", "--transitions", "Done", "--by", "status"]] {
            let ((few, few_runs), (many, many_runs)) = (runs(5, args), runs(50, args));
            assert!(few < many, "{args:?}: {few} and {many} tickets");
            assert_eq!(few_runs.lines().count(), many_runs.lines().count(), "{args:?}:\n{few_runs}\n{many_runs}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_failing_git_log_is_reported() {
        let temp = workspace(2);
        let script = "case \" $* \" in *' log '*) echo broken log >&2; exit 3;; esac\nexec REAL \"$@\"";
        let out = lotar_with_git(temp.path(), script, &[&["stats", "time-in-status"][..], &WINDOW].concat());
        let told = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
        assert!(!out.status.success(), "{told}");
        assert!(told.contains("git log failed") && told.contains("broken log"), "{told}");
    }
}
