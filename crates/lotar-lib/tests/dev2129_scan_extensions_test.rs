//! DEV-2129: languages the scanner listed by name are found under their real
//! file extensions, with the string rules of each language.

use lotar::scanner::Scanner;

/// The titles found in a file of this name, and the lines where reading stopped.
fn scan(name: &str, source: &str) -> (Vec<String>, Vec<usize>) {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join(name), source).unwrap();
    let mut scanner = Scanner::new(dir.path().to_path_buf());
    let titles = scanner.scan().into_iter().map(|found| found.title).collect();
    let stops = scanner.partial_files().iter().flat_map(|file| file.lines.clone()).collect();
    (titles, stops)
}

fn found(titles: &[&str]) -> (Vec<String>, Vec<usize>) {
    (titles.iter().map(ToString::to_string).collect(), Vec::new())
}

#[test]
fn todos_are_found_under_the_real_extensions() {
    for (token, extensions) in [
        ("//", &["kt", "kts", "fs", "pas", "KT", "kotlin", "fsharp", "pascal"][..]),
        ("#", &["pl", "pm", "ex", "exs", "perl", "elixir"]),
        ("%", &["erl", "erlang", "matlab"]),
        (";", &["clj", "cljs", "scm", "rkt", "lisp", "clojure", "scheme", "racket", "commonlisp"]),
    ] {
        for extension in extensions {
            assert_eq!(scan(&format!("x.{extension}"), &format!("{token} TODO: real\n")), found(&["real"]), "{extension}");
        }
    }
    assert_eq!(scan("x.m", "% TODO: matlab\n// TODO: objective-c\n"), found(&[]), "`.m` is ambiguous");
}

#[test]
fn kotlin_block_comments_are_found_and_nest() {
    assert_eq!(scan("x.kt", "/* TODO: x */\n/* a /* b */\n * TODO: nested\n */\nval a = 1 // TODO: after\n"), found(&["x", "nested", "after"]));
}

#[test]
fn filters_take_the_extension_and_the_language_name() {
    let dir = tempfile::tempdir().unwrap();
    for name in ["a.kt", "b.kotlin", "c.ex"] {
        let token = if name == "c.ex" { "#" } else { "//" };
        std::fs::write(dir.path().join(name), format!("{token} TODO: {name}\n")).unwrap();
    }
    let titles = |include: &[&str], exclude: &[&str]| -> Vec<String> {
        let list = |names: &[&str]| names.iter().map(ToString::to_string).collect::<Vec<_>>();
        let mut scanner = Scanner::new(dir.path().to_path_buf()).with_include_ext(&list(include)).with_exclude_ext(&list(exclude));
        scanner.scan().into_iter().map(|found| found.title).collect()
    };
    assert_eq!(titles(&["kt"], &[]), ["a.kt"]);
    assert_eq!(titles(&[], &["kt"]), ["b.kotlin", "c.ex"]);
    assert_eq!(titles(&["kotlin"], &[]), ["a.kt", "b.kotlin"]);
    assert_eq!(titles(&[], &[".kotlin"]), ["c.ex"]);
}

/// Each source holds a comment token in a string, and a real comment after it
/// that is read.
#[test]
fn strings_are_read_past() {
    for (name, source) in [
        ("x.kt", "val a = \"// TODO: no\" // TODO: real\n"),
        ("x.kt", "val a = \"\"\"C:\\\"\"\" + \"// TODO: no\" // TODO: real\n"),
        ("x.kt", "val a = \"\"\"\n// TODO: no\n\"\"\" // TODO: real\n"),
        ("x.kt", "fun `it's // TODO no`() = '\"' // TODO: real\n"),
        ("x.ex", "a = \"# TODO: no\" # TODO: real\n"),
        ("x.ex", "@doc \"\"\"\n# TODO: no\n\"\"\"\n# TODO: real\n"),
        ("x.ex", "a = [?\", ?\\\", ?#, ?'] ++ '# TODO: no' # TODO: real\n"),
        ("x.ex", "ok?\"# TODO: no\" # TODO: real\n"),
        ("x.pl", "$a = '# TODO: no' . \"# TODO: no\"; # TODO: real\n"),
        ("x.pl", "$a = q{it's {# TODO: no} # TODO: no}; # TODO: real\n"),
        ("x.pm", "use POSIX qw(floor ceil); # TODO: real\n"),
        ("x.pl", "$\" = ', '; # TODO: real\n"),
        ("x.pl", "$s = $o->s($m{q}, y => -s $f); # TODO: real\n"),
        ("x.erl", "a() -> [$\", $\\\", $%, \"% TODO: no\"]. % TODO: real\n"),
        ("x.clj", "(f 'a \"x' ; TODO: no\" \\\" \\; `b) ; TODO: real\n"),
        ("x.scm", "(f '(a) #\\\" \"; TODO: no\") ; TODO: real\n"),
        ("x.rkt", "(f '(a) #\\; \"; TODO: no\") ; TODO: real\n"),
        ("x.lisp", "(f '(a) `(b ,c) \"; TODO: no\") ; TODO: real\n"),
        ("x.fs", "let f (x: 'a) = \"don't // TODO: no\", '\"' // TODO: real\n"),
        ("x.fs", "let ``it's \"// TODO no`` = \"\"\"\\\"\"\" // TODO: real\n"),
        ("x.pas", "a := 'C:\\' + 'it''s // TODO: no'; // TODO: real\n"),
    ] {
        assert_eq!(scan(name, source), found(&["real"]), "{name}: {source}");
    }
}

/// DEV-2136: `%` in Perl is a hash or modulo, never a string.
#[test]
fn perl_hashes_and_modulo_are_read_past() {
    let source = "my %h = (a => 1); # TODO: hash\n\
        my @k = keys %$r; # TODO: reference\n\
        my %s = (%{$r}, %y); # TODO: named like a quote\n\
        $a % 2; # TODO: modulo\n\
        $a %= 2; # TODO: assignment\n\
        $a %$#b; # TODO: last index\n\
        # TODO: after\n";
    let titles = ["hash", "reference", "named like a quote", "modulo", "assignment", "last index", "after"];
    for name in ["x.pl", "x.pm", "x.perl"] {
        assert_eq!(scan(name, source), found(&titles), "{name}");
    }
}

/// What can't be told from a string gives no finding and is reported.
#[test]
fn unreadable_literals_stop_reading() {
    for (name, source) in [
        ("x.kt", "val a = \"${b(\"// TODO: no\")}\" // TODO: missed\n"),
        ("x.kt", "val a = \"\"\"${b(\"\"\"// TODO: no\"\"\")}\"\"\"\n"),
        ("x.ex", "a = \"#{b(\"# TODO: no\")}\"\n"),
        ("x.ex", "a = ~s(# TODO: no)\n"),
        ("x.exs", "a = ~S\"\"\"\n# TODO: no\n\"\"\"\n"),
        ("x.erl", "a() -> ~s(% TODO: no).\n"),
        ("x.pl", "$a =~ /# TODO: no/;\n"),
        ("x.rb", "a = %w(# TODO: no)\n"),
        ("x.pl", "$a =~ s{a}{# TODO: no};\n"),
        ("x.pl", "$a = qw(\n# TODO: no\n);\n"),
        ("x.pl", "$a = <<E;\n# TODO: no\nE\n"),
        ("x.pm", "=pod\n\n# TODO: no\n\n=cut\n"),
        ("x.pl", "__END__\n# TODO: no\n"),
        ("x.clj", "(def a \"\n; TODO: no\")\n"),
        ("x.pas", "a := '''\n// TODO: no\n''';\n"),
    ] {
        let (titles, stops) = scan(name, source);
        assert_eq!(titles, [""; 0], "{name}: {source}");
        assert_eq!(stops, [1], "{name}: {source}");
    }
}
