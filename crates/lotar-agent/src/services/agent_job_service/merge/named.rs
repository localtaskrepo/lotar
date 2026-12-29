//! Which tickets of a failed group its output names (DEV-2302): those that
//! alone in the group change a file the failed check printed. It is a hint,
//! so such a ticket only leaves the group and runs its checks by itself.

use super::{OUTPUT_TAIL_LINES, last_lines};
use crate::services::text::without_colour_codes;
use std::collections::BTreeMap;
use std::io::Read;
use std::path::{Path, PathBuf};

/// Bytes read of a failed check's output, besides its tail.
const OUTPUT_READ_BYTES: u64 = 8 * 1024 * 1024;
/// Files of a ticket that a comment names.
const FILES_SHOWN: usize = 3;

/// A ticket of the group with the files it changes.
pub(super) type Changes = (String, Vec<String>);

/// Finds the tickets a group's failed check names.
pub(super) struct NamedTickets {
    /// The group's worktree, as it is configured and without symlinks.
    roots: Vec<String>,
    changes: Vec<Changes>,
    /// The tickets at fault by the output, each with its files there; empty
    /// when it names none, or all of the group.
    pub(super) named: Vec<Changes>,
}

impl NamedTickets {
    pub(super) fn new(worktree: &Path, changes: Vec<Changes>) -> Self {
        let roots: [Option<PathBuf>; 2] = [Some(worktree.to_path_buf()), std::fs::canonicalize(worktree).ok()];
        let roots = roots.into_iter().flatten().map(|root| format!("{}/", slashes(&root.to_string_lossy()).trim_end_matches('/'))).collect();
        Self { roots, changes, named: Vec::new() }
    }

    /// Look through a failed check's output: its last lines first, where most
    /// tools sum up what failed, then all of it, which can also list files
    /// that passed. `tail` is its end, `file` has all of it. Whether it names
    /// some of the tickets, but not all.
    pub(super) fn look(&mut self, tail: &str, file: Option<&Path>) -> bool {
        self.named = self.in_text(&last_lines(tail, OUTPUT_TAIL_LINES));
        if self.named.is_empty() {
            self.named = self.in_text(&format!("{}\n{tail}", file.and_then(read_start).unwrap_or_default()));
        }
        if self.named.len() == self.changes.len() {
            self.named.clear();
        }
        !self.named.is_empty()
    }

    fn in_text(&self, text: &str) -> Vec<Changes> {
        let text = slashes(text);
        let mut owners: BTreeMap<&str, Vec<usize>> = BTreeMap::new();
        for (index, (_, files)) in self.changes.iter().enumerate() {
            for file in files {
                owners.entry(file).or_default().push(index);
            }
        }
        let mut named: Vec<Changes> = self.changes.iter().map(|(ticket, _)| (ticket.clone(), Vec::new())).collect();
        for (path, tickets) in &owners {
            if let [ticket] = tickets.as_slice()
                && self.names(&text, path, &owners)
            {
                named[*ticket].1.push((*path).to_string());
            }
        }
        named.retain(|(_, files)| !files.is_empty());
        named
    }

    /// Whether `text` has `path`: whole, from the repository's root or the
    /// file system's; or its end, such as the file name, when no other changed
    /// file ends so. A name without a dot, such as `run`, needs a folder.
    fn names(&self, text: &str, path: &str, changed: &BTreeMap<&str, Vec<usize>>) -> bool {
        let name = path.rsplit('/').next().unwrap_or(path);
        text.match_indices(name).any(|(at, _)| {
            if !ends_there(&text[at + name.len()..]) {
                return false;
            }
            // The longest end of the path that is written here.
            let starts = std::iter::once(0).chain(path.match_indices('/').map(|(slash, _)| slash + 1));
            let Some((start, before)) = starts.filter_map(|start| Some((start, text[..at].strip_suffix(&path[start..path.len() - name.len()])?))).next() else {
                return false;
            };
            let written = &path[start..];
            if start == 0 && self.roots.iter().any(|root| before.ends_with(root.as_str())) {
                return true;
            }
            let relative = before.strip_suffix("./");
            if relative.unwrap_or(before).chars().next_back().is_some_and(in_path) {
                return false;
            }
            if relative.is_none() && !written.contains('/') && !written.contains('.') {
                return false;
            }
            start == 0 || changed.keys().filter(|other| other.strip_suffix(written).is_some_and(|rest| rest.is_empty() || rest.ends_with('/'))).count() == 1
        })
    }
}

/// The named tickets for a comment, each with the files that named it.
pub(super) fn describe(named: &[Changes]) -> String {
    let ticket = |(ticket, files): &Changes| {
        let shown: Vec<String> = files.iter().take(FILES_SHOWN).map(|file| format!("`{file}`")).collect();
        let more = files.len().saturating_sub(FILES_SHOWN);
        let more = if more == 0 { String::new() } else { format!(" and {more} more") };
        format!("{ticket} ({}{more})", shown.join(", "))
    };
    named.iter().map(ticket).collect::<Vec<_>>().join(", ")
}

/// Whether a file name that `rest` follows is whole: `a.ts:3` and `a.ts.`
/// name `a.ts`, while `a.tsx`, `a.ts.map` and `a.ts/b` don't.
fn ends_there(rest: &str) -> bool {
    let mut next = rest.chars();
    match next.next() {
        Some('.') => !next.next().is_some_and(char::is_alphanumeric),
        Some(char) => !in_path(char),
        None => true,
    }
}

/// Whether a path goes on with `char`. Brackets don't count: tools put paths in them.
fn in_path(char: char) -> bool {
    char.is_alphanumeric() || "_-./+@~$".contains(char)
}

/// `text` with `/` between folders, as git writes paths.
fn slashes(text: &str) -> String {
    if cfg!(windows) { text.replace('\\', "/") } else { text.to_string() }
}

fn read_start(path: &Path) -> Option<String> {
    let mut bytes = Vec::new();
    std::fs::File::open(path).ok()?.take(OUTPUT_READ_BYTES).read_to_end(&mut bytes).ok()?;
    Some(without_colour_codes(&String::from_utf8_lossy(&bytes), false))
}

#[cfg(test)]
mod tests {
    use super::{Changes, NamedTickets, describe};
    use std::path::Path;

    /// What `output` names in a group where A, B, ... change `files`.
    fn named(files: &[&str], output: &str) -> String {
        let changes: Vec<Changes> =
            ["A", "B", "C", "D"].iter().zip(files).map(|(ticket, files)| ((*ticket).to_string(), files.split(' ').map(str::to_string).collect())).collect();
        let mut tickets = NamedTickets::new(Path::new("/work/tree"), changes);
        tickets.look(output, None);
        describe(&tickets.named)
    }

    #[test]
    fn a_path_names_the_ticket_that_alone_changes_it() {
        let files = ["src/a.ts", "src/b.ts", "src/c.ts"];
        assert_eq!(named(&files, "src/b.ts:3:1 error"), "B (`src/b.ts`)");
        assert_eq!(named(&files, "at file:///work/tree/src/b.ts:3 and (./src/c.ts)."), "B (`src/b.ts`), C (`src/c.ts`)");
        assert_eq!(named(&files, "nothing of theirs: src/d.ts"), "");
        assert_eq!(named(&files, "src/a.ts src/b.ts src/c.ts"), "", "all of them");
        assert_eq!(named(&["s.ts a.ts", "s.ts b.ts", "c.ts"], "s.ts failed"), "", "two tickets change it");
    }

    #[test]
    fn the_end_of_a_path_counts_when_one_changed_file_ends_so() {
        assert_eq!(named(&["scripts/a.test.ts", "scripts/b.test.ts"], "+   'b.test.ts'"), "B (`scripts/b.test.ts`)");
        assert_eq!(named(&["site/src/a.ts", "b.ts"], "FAIL src/a.ts"), "A (`site/src/a.ts`)");
        assert_eq!(named(&["one/index.ts", "two/index.ts", "c.ts"], "index.ts failed"), "");
        assert_eq!(named(&["one/index.ts", "two/index.ts", "c.ts"], "two/index.ts failed"), "B (`two/index.ts`)");
        assert_eq!(named(&["index.ts", "two/index.ts", "c.ts"], "index.ts failed"), "A (`index.ts`)", "a whole path wins");
    }

    #[test]
    fn another_file_with_a_similar_name_is_not_it() {
        for output in ["src/a.tsx", "src/a.ts.map", "src/aa.ts", "lib/src/a.ts", "../src/a.ts", "/elsewhere/src/a.ts", "node_modules/x/a.ts", "a.ts/b"] {
            assert_eq!(named(&["src/a.ts", "b.ts"], output), "", "{output}");
        }
        assert_eq!(named(&["site/src/a.ts", "b.ts"], "/work/tree/src/a.ts"), "", "a whole path that isn't the changed one");
        assert_eq!(named(&["bin/run", "b.ts"], "a run of the tests"), "", "a plain word");
        assert_eq!(named(&["bin/run", "b.ts"], "bin/run: line 3"), "A (`bin/run`)");
    }

    #[test]
    fn the_last_lines_count_before_the_rest() {
        let end = "\nline".repeat(40);
        assert_eq!(named(&["a.ts", "b.ts", "c.ts"], &format!("ok a.ts{end}\nfailed: b.ts")), "B (`b.ts`)");
        assert_eq!(named(&["a.ts", "b.ts", "c.ts"], &format!("failed: a.ts{end}")), "A (`a.ts`)");
    }

    #[test]
    fn a_comment_names_a_few_files_of_a_ticket() {
        let files: Vec<String> = ["a", "b", "c", "d", "e"].map(str::to_string).to_vec();
        assert_eq!(describe(&[("A".to_string(), files)]), "A (`a`, `b`, `c` and 2 more)");
    }
}
