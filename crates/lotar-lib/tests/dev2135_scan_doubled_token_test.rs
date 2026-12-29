//! DEV-2135: a comment token written more than once (`;;`, `%%`, `##`) starts
//! a comment like the single one, for discovery and for inserting the key.

use lotar::scanner::Scanner;

/// The titles found in a one-line file, and the line with a key inserted.
fn scan(name: &str, line: &str) -> (Vec<String>, Option<String>) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(name);
    std::fs::write(&path, format!("{line}\n")).unwrap();
    let mut scanner = Scanner::new(dir.path().to_path_buf());
    let found = scanner.scan();
    let edited = found.first().and_then(|finding| scanner.suggest_source_insertion(finding, line, "ABC-1", false));
    (found.into_iter().map(|finding| finding.title).collect(), edited)
}

#[test]
fn repeated_tokens_start_a_finding() {
    for (name, before) in [
        ("x.clj", ";; "),
        ("x.clj", ";;; "),
        ("x.clj", "(f) ;;"),
        ("x.scm", ";;;; "),
        ("x.rkt", ";; "),
        ("x.lisp", ";;; "),
        ("x.ini", ";; "),
        ("x.erl", "%% "),
        ("x.erl", "%%% "),
        ("x.erl", "a() -> ok. %% "),
        ("x.tex", "%% "),
        ("x.py", "## "),
        ("x.py", "a = 1  ### "),
        ("x.sh", "## "),
        ("x.yml", "a: 1 ## - "),
        ("x.rs", "//// "),
        ("x.sql", "--- "),
    ] {
        let expected = (vec!["x".to_string()], Some(format!("{before}TODO (ABC-1): x")));
        assert_eq!(scan(name, &format!("{before}TODO: x")), expected, "{name}: {before}");
    }
}

/// Only the comment's own token repeats: other text before the word is content.
#[test]
fn other_symbols_before_the_word_are_no_finding() {
    for (name, line) in [
        ("x.js", "// #TODO: x"),
        ("x.scss", "/* #todo: x */"),
        ("x.py", "# %TODO: x"),
        ("x.clj", ";; #TODO: x"),
        ("x.py", "## see TODO: x"),
        ("x.py", "a = '## TODO: x'"),
    ] {
        assert_eq!(scan(name, line), (Vec::new(), None), "{name}: {line}");
    }
}
