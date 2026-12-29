//! Simple source scanner for TODO-like references in comments across many languages.

// Supported languages mapped to their single-line comment tokens. Most are
// named by their extension; `scan_language` maps the extensions of the others.
const FILE_TYPES: &[(&str, &str)] = &[
    // Single-line comment languages with //
    ("rs", "//"),
    ("rust", "//"),
    ("go", "//"),
    ("java", "//"),
    ("js", "//"),
    ("ts", "//"),
    ("jsx", "//"),
    ("tsx", "//"),
    ("cpp", "//"),
    ("cc", "//"),
    ("cxx", "//"),
    ("c", "//"),
    ("h", "//"),
    ("hpp", "//"),
    ("cs", "//"),
    ("scala", "//"),
    ("groovy", "//"),
    ("swift", "//"),
    ("php", "//"),
    ("kotlin", "//"),
    ("dart", "//"),
    ("fsharp", "//"),
    ("pascal", "//"),
    ("scss", "//"),
    ("less", "//"),
    ("lua", "--"),
    // Hash-based comment languages
    ("py", "#"),
    ("rb", "#"),
    ("sh", "#"),
    ("bash", "#"),
    ("perl", "#"),
    ("r", "#"),
    ("elixir", "#"),
    ("powershell", "#"),
    ("ps1", "#"),
    ("nim", "#"),
    ("yaml", "#"),
    ("yml", "#"),
    ("toml", "#"),
    ("hcl", "#"),
    ("tf", "#"),
    // Double-dash comment languages
    ("hs", "--"),
    ("haskell", "--"),
    ("elm", "--"),
    ("sql", "--"),
    // Semicolon comment languages
    ("clojure", ";"),
    ("scheme", ";"),
    ("commonlisp", ";"),
    ("racket", ";"),
    ("ini", ";"),
    // Percent comment languages
    ("erlang", "%"),
    ("matlab", "%"),
    ("tex", "%"),
];

use ignore::WalkBuilder;

/// The language a file is scanned as: its lowercase extension, with module
/// variants mapped to their base language (`.mjs` is JavaScript), extensions
/// such as `.kt` to the language's name (DEV-2129), and
/// well-known extensionless files (Makefile, Dockerfile) included
/// (DEV-285). `None` when the file has no scannable type.
pub(crate) fn scan_language(path: &Path) -> Option<String> {
    if let Some(ext) = path.extension().and_then(|e| e.to_str()) {
        let ext = ext.to_ascii_lowercase();
        let mapped = match ext.as_str() {
            "mjs" | "cjs" => "js",
            "mts" | "cts" => "ts",
            "zsh" | "fish" | "mk" | "dockerfile" | "containerfile" => "sh",
            "kt" | "kts" => "kotlin",
            "pl" | "pm" => "perl",
            "ex" | "exs" => "elixir",
            "erl" => "erlang",
            "clj" | "cljs" => "clojure",
            "fs" => "fsharp",
            "scm" => "scheme",
            "rkt" => "racket",
            "lisp" => "commonlisp",
            "pas" => "pascal",
            other => other,
        };
        return Some(mapped.to_string());
    }
    let name = path.file_name()?.to_str()?;
    matches!(name, "Makefile" | "makefile" | "GNUmakefile" | "Dockerfile" | "Containerfile" | "Justfile" | "justfile").then(|| "sh".to_string())
}
#[cfg(feature = "parallel")]
use rayon::prelude::*;
use regex::Regex;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

/// Byte length of the first character; callers only pass the non-empty rest of a line.
fn first_char_len(rest: &str) -> usize {
    rest.chars().next().expect("the rest of the line is not empty").len_utf8()
}

/// Length of a Python f-string field after its opener, with its closing `}`.
/// `None` when it isn't plain: it goes on after the line, or it holds a quote
/// or an escape.
fn plain_field_len(field: &str) -> Option<usize> {
    let mut depth = 1;
    for (index, ch) in field.char_indices() {
        match ch {
            '{' => depth += 1,
            '}' if depth == 1 => return Some(index + 1),
            '}' => depth -= 1,
            '\'' | '"' | '`' | '\\' => return None,
            _ => {}
        }
    }
    None
}

/// Length of a JS/TS `${}` field after its opener, with its closing `}`, past
/// the strings, templates and regexes in it. `None` when it goes on after the
/// line, or holds a comment or something that can't be told from a literal.
fn script_field_len(field: &str) -> Option<usize> {
    let mut slashes = SlashTracker::default();
    let mut depth = 1;
    let mut index = 0;
    while let Some(ch) = field[index..].chars().next() {
        let tail = &field[index..];
        let literal = match ch {
            '\'' | '"' | '`' => Some(script_string_len(tail, ch)?),
            '/' if tail.starts_with("//") || tail.starts_with("/*") => return None,
            '/' => match slashes.meaning {
                Slash::Divides => None,
                Slash::StartsRegex => Some(regex_len(tail)?),
                Slash::Unclear => return None,
            },
            '}' if depth == 1 => return Some(index + 1),
            _ => None,
        };
        if let Some(length) = literal {
            slashes.after_literal();
            index += length;
            continue;
        }
        match ch {
            '{' => depth += 1,
            '}' => depth -= 1,
            _ => {}
        }
        slashes.read(ch, index);
        index += ch.len_utf8();
    }
    None
}

/// Length of the JS/TS string or template literal at the start of `tail`,
/// when it closes on the line.
fn script_string_len(tail: &str, quote: char) -> Option<usize> {
    let mut index = quote.len_utf8();
    while let Some(ch) = tail[index..].chars().next() {
        index += ch.len_utf8();
        if ch == quote {
            return Some(index);
        }
        if ch == '\\' {
            index += tail[index..].chars().next()?.len_utf8();
        } else if quote == '`' && ch == '$' && tail[index..].starts_with('{') {
            index += 1;
            index += script_field_len(&tail[index..])?;
        }
    }
    None
}

/// Length of the JS/TS regex literal at the start of `tail`, with its flags,
/// when it closes on the line. A `/` in a `[...]` class doesn't close it.
fn regex_len(tail: &str) -> Option<usize> {
    let mut class = false;
    let mut chars = tail.char_indices().skip(1);
    while let Some((index, ch)) = chars.next() {
        match ch {
            '\\' => {
                chars.next()?;
            }
            '[' => class = true,
            ']' => class = false,
            '/' if !class => {
                let flags = tail[index + 1..].bytes().take_while(u8::is_ascii_alphanumeric).count();
                return Some(index + 1 + flags);
            }
            _ => {}
        }
    }
    None
}

/// What a `/` means at a place in JS/TS code.
#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum Slash {
    /// An expression starts here.
    #[default]
    StartsRegex,
    /// An operand ended.
    Divides,
    /// It depends on more than the tokens before it (`x++`, `}`, a JSX tag).
    Unclear,
}

/// Follows JS/TS code outside literals and comments, to tell a division from a
/// regex.
#[derive(Default)]
struct SlashTracker {
    meaning: Slash,
    /// The last character that isn't whitespace; `…` for a `...`.
    last: char,
    /// Where the word being read goes on.
    word_end: Option<usize>,
    /// The word being read, or the last one when only a `(` may follow. Empty
    /// for a property (`a.default`), which is never a keyword.
    word: String,
    property: bool,
    /// Per open `(`, what a `/` after its `)` means: the head of a statement
    /// such as `if (...)` may be followed by a regex.
    parens: Vec<Slash>,
}

impl SlashTracker {
    /// A string, a template or a regex was read.
    fn after_literal(&mut self) {
        self.meaning = Slash::Unclear;
        self.last = '"';
        self.word.clear();
        self.word_end = None;
    }

    /// Read `ch`, which stands at `index` of the line.
    fn read(&mut self, ch: char, index: usize) {
        if ch.is_whitespace() {
            return;
        }
        let last = std::mem::replace(&mut self.last, ch);
        if ch.is_alphanumeric() || matches!(ch, '_' | '$') {
            if self.word_end != Some(index) {
                self.word.clear();
                self.property = matches!(last, '.' | '#');
            }
            self.word_end = Some(index + ch.len_utf8());
            if !self.property {
                self.word.push(ch);
            }
            self.meaning = match self.word.as_str() {
                // After these words an expression starts.
                "await" | "case" | "default" | "delete" | "do" | "else" | "extends" | "in" | "instanceof" | "new" | "return" | "throw" | "typeof" | "void"
                | "yield" => Slash::StartsRegex,
                // Also a common name.
                "of" => Slash::Unclear,
                _ => Slash::Divides,
            };
            return;
        }
        self.meaning = match ch {
            '(' => {
                self.parens.push(match self.word.as_str() {
                    "if" | "while" | "for" | "with" => Slash::StartsRegex,
                    // `for await (...)`, or a value.
                    "await" => Slash::Unclear,
                    _ => Slash::Divides,
                });
                Slash::StartsRegex
            }
            ')' => self.parens.pop().unwrap_or(Slash::Divides),
            ']' => Slash::Divides,
            '+' | '-' if last == ch => Slash::Unclear,
            // `!x`, or the `x!` of TypeScript.
            '!' if self.meaning != Slash::StartsRegex => Slash::Unclear,
            '>' if last == '=' => Slash::StartsRegex,
            '.' if matches!(last, '.' | '…') => {
                self.last = '…';
                Slash::StartsRegex
            }
            '[' | '{' | ',' | ';' | ':' | '=' | '?' | '&' | '|' | '^' | '~' | '%' | '*' | '+' | '-' | '!' | '/' => Slash::StartsRegex,
            _ => Slash::Unclear,
        };
        self.word.clear();
    }
}

/// An open string literal.
struct Quote {
    terminator: String,
    escapes: bool,
    multiline: bool,
    /// What starts an interpolated field in it.
    fields: &'static [&'static str],
    /// The line it opened on.
    line: usize,
}

#[derive(Default)]
struct CommentLexer {
    block: Option<(&'static str, &'static str, usize)>,
    quote: Option<Quote>,
    /// The line where reading stopped: what follows can't be told from a literal.
    stopped: Option<usize>,
    /// JS/TS: what a `/` means where the lexer is.
    slashes: SlashTracker,
}

impl CommentLexer {
    /// Whether reading stopped, or is in a literal that may never close.
    fn lost(&self) -> bool {
        self.unread_from().is_some()
    }

    /// The line from which the source is unread: reading stopped there, or a
    /// literal that opened there is still open.
    fn unread_from(&self) -> Option<usize> {
        self.stopped.or(self.quote.as_ref().map(|quote| quote.line))
    }

    // Conservative lexical subset, not a language parser. Unsupported literal
    // forms or unterminated ordinary quotes stop further discovery in the source.
    /// Read `line` from byte `index` on, adding its comments to `ranges`.
    /// Returns where reading ended: the line's end, or in a file that embeds
    /// other languages the start of a script or style tag.
    fn read(&mut self, line: &str, line_number: usize, mut index: usize, extension: &str, ranges: &mut Vec<std::ops::Range<usize>>) -> usize {
        let single = Scanner::get_comment_token(extension);
        let (open, close) = Scanner::block_tokens_for(extension);
        let script = matches!(extension, "js" | "ts" | "jsx" | "tsx");
        let rust = matches!(extension, "rs" | "rust");
        let lisp = is_lisp(extension);
        self.slashes.word_end = None;
        while index < line.len() && self.stopped.is_none() {
            if let Some((open, close, mut depth)) = self.block {
                let start = index;
                while index < line.len() {
                    if line[index..].starts_with(close) {
                        depth -= 1;
                        if depth == 0 {
                            break;
                        }
                        index += close.len();
                    } else if line[index..].starts_with(open) {
                        if !matches!(extension, "rs" | "rust" | "swift" | "scala" | "kotlin") {
                            self.stopped = Some(line_number);
                            return line.len();
                        }
                        depth += 1;
                        index += open.len();
                    } else {
                        index += first_char_len(&line[index..]);
                    }
                }
                ranges.push(start..index);
                self.block = if depth == 0 { None } else { Some((open, close, depth)) };
                if depth == 0 {
                    index += close.len();
                }
                continue;
            }
            let tail = &line[index..];
            if let Some(Quote { terminator, escapes, fields, .. }) = self.quote.as_ref() {
                if let Some(opener) = fields.iter().find(|opener| tail.starts_with(**opener)) {
                    if *opener == "{" && tail.starts_with("{{") {
                        index += 2;
                        continue;
                    }
                    let field = &tail[opener.len()..];
                    let length = match extension {
                        _ if script => script_field_len(field),
                        "py" => plain_field_len(field),
                        _ => None,
                    };
                    let Some(length) = length else {
                        self.stopped = Some(line_number);
                        break;
                    };
                    index += opener.len() + length;
                } else if *escapes && tail.starts_with(if matches!(extension, "ps1" | "powershell") { '`' } else { '\\' }) {
                    index += 1;
                    if index < line.len() {
                        index += first_char_len(&line[index..]);
                    }
                } else if tail.starts_with(terminator) {
                    index += terminator.len();
                    self.quote = None;
                } else {
                    index += first_char_len(tail);
                }
                continue;
            }
            let block = if extension.is_empty() {
                [("/*", "*/"), ("<!--", "-->")].into_iter().find(|(open, _)| tail.starts_with(open))
            } else {
                open.zip(close).filter(|(open, _)| tail.starts_with(open))
            };
            if let Some((open, close)) = block {
                index += open.len();
                self.block = Some((open, close, 1));
                continue;
            }
            if embeds_blocks(extension) && embedded_element(tail).is_some() {
                return index;
            }
            if matches!(extension, "css" | "scss" | "less") && tail.starts_with("url(") && !tail[4..].trim_start().starts_with(['"', '\'']) {
                // An unquoted address may hold `//` or `/*`.
                index += tail.find(')').unwrap_or(tail.len());
                continue;
            }
            if let Some(length) = character_len(extension, &line[..index], tail) {
                index += length;
                continue;
            }
            let token = single.filter(|token| tail.starts_with(token) && starts_comment(&line[..index], extension)).or_else(|| {
                if extension.is_empty() {
                    ["//", "#", "--", ";", "%"].into_iter().find(|token| tail.starts_with(token) && (*token != ";" || line[..index].trim().is_empty()))
                } else {
                    None
                }
            });
            if let Some(token) = token {
                // `;;`, `%%%` and `##` start a comment like the single token (DEV-2135).
                ranges.push(line.len() - tail.trim_start_matches(token).len()..line.len());
                break;
            }
            if rust && tail.starts_with('r') {
                let hashes = tail[1..].bytes().take_while(|b| *b == b'#').count();
                if tail[1 + hashes..].starts_with('"') {
                    let terminator = format!("\"{}", "#".repeat(hashes));
                    self.quote = Some(Quote { terminator, escapes: false, multiline: true, fields: &[], line: line_number });
                    index += hashes + 2;
                    continue;
                }
            }
            if script
                && tail.starts_with('/')
                && self.slashes.meaning == Slash::StartsRegex
                && let Some(length) = regex_len(tail)
            {
                index += length;
                self.slashes.after_literal();
                continue;
            }
            if extension == "perl"
                && let Some(length) = perl_quote_len(&line[..index], tail)
            {
                index += length;
                continue;
            }
            if (!rust && ["R\"", "@\"", "@'", "$\""].iter().any(|prefix| tail.starts_with(prefix)))
                || (!rust && !script && tail.starts_with("<<"))
                || (extension != "py" && ["f\"", "f'", "F\"", "F'"].iter().any(|prefix| tail.starts_with(prefix)))
                || (script && tail.starts_with('/') && self.slashes.meaning != Slash::Divides)
                || (extension == "lua" && (tail.starts_with("[[") || tail.starts_with("[=")))
                || (extension == "sql" && (tail.starts_with('$') || tail.starts_with("E'") || tail.starts_with("e'")))
                || (matches!(extension, "yaml" | "yml") && tail.starts_with(['|', '>']))
                || (matches!(extension, "rb" | "perl") && tail.starts_with('/'))
                // Ruby's `%w(...)`; in Perl `%` is a hash or modulo.
                || (extension == "rb" && tail.starts_with('%'))
                || (extension == "r" && tail.starts_with("r\""))
                || (extension == "perl" && (perl_quote(&line[..index], tail).is_some() || (index == 0 && perl_text_starts(tail))))
                || (extension == "elixir" && tail.starts_with('~') && tail[1..].starts_with(|c: char| c.is_ascii_alphabetic()))
                || (extension == "erlang" && tail.starts_with('~'))
            {
                self.stopped = Some(line_number);
                break;
            }
            let Some(ch) = tail.chars().next() else {
                break;
            };
            // Rust: `'` opens a char literal only when one closes right
            // after it ('x', '\n', '\u{1F600}'); otherwise it is a lifetime
            // (`<'a>`, `&'static`) and must not open a quote (DEV-261). F# is
            // the same with its type parameters (`'a`).
            if ch == '\'' && (rust || extension == "fsharp") {
                index += rust_char_literal_len(tail).unwrap_or(1);
                continue;
            }
            // Lisp: `'` and `` ` `` quote the form after them, not a text.
            if ch == '"' || (matches!(ch, '\'' | '`') && !lisp) {
                let triple = ch != '`' && !lisp && extension != "pascal" && tail.starts_with(&ch.to_string().repeat(3));
                let terminator = ch.to_string().repeat(match () {
                    () if triple => 3,
                    // An F# name with any text in it: ``it's done``.
                    () if extension == "fsharp" && tail.starts_with("``") => 2,
                    () => 1,
                });
                let start = index;
                index += terminator.len();
                let escapes = !matches!(extension, "html" | "htm" | "xml" | "vue" | "svelte" | "md" | "markdown" | "sql" | "pascal")
                    && !(triple && matches!(extension, "kotlin" | "fsharp" | "erlang"))
                    && !(ch == '\'' && matches!(extension, "sh" | "bash" | "toml" | "yaml" | "yml" | "ps1" | "powershell"));
                let fields: &[&str] = match extension {
                    "kotlin" => &["${"],
                    _ if !escapes || rust || lisp => &[],
                    "elixir" => &["#{"],
                    "perl" | "erlang" | "fsharp" => &[],
                    "js" | "ts" | "jsx" | "tsx" => {
                        if ch == '`' {
                            &["${"]
                        } else {
                            &[]
                        }
                    }
                    "py" => {
                        if formats_fields(&line[..start]) {
                            &["{"]
                        } else {
                            &[]
                        }
                    }
                    _ => &["${", "#{", "$(", "\\("],
                };
                self.quote = Some(Quote { terminator, escapes, multiline: triple || ch == '`' || rust, fields, line: line_number });
                self.slashes.after_literal();
            } else {
                if script {
                    self.slashes.read(ch, index);
                }
                index += ch.len_utf8();
            }
        }
        if self.quote.as_ref().is_some_and(|quote| !quote.multiline) {
            self.stopped.get_or_insert(line_number);
        }
        line.len()
    }
}

/// Whether the language's single-line token starts a comment after `before`,
/// the code left of it. In doubt it doesn't: a missed comment is better than
/// changed code (DEV-2128).
fn starts_comment(before: &str, extension: &str) -> bool {
    let Some(last) = before.chars().next_back() else {
        return true;
    };
    match extension {
        "sh" | "bash" => starts_word(before, last, '\\'),
        "ps1" | "powershell" => match last {
            // The block comment `<# ... #>`.
            '<' => true,
            '{' => !before.ends_with("${"),
            '}' => ends_command(before, '{', '}'),
            _ => starts_word(before, last, '`'),
        },
        "yaml" | "yml" | "ini" => matches!(last, ' ' | '\t'),
        // `$#list` is an index.
        "perl" => last != '$',
        // `\%` is a percent sign.
        "tex" => !is_escaped(before, '\\'),
        _ => true,
    }
}

/// Shell: whether a new word starts after `before`, which ends in `last`.
fn starts_word(before: &str, last: char, escape: char) -> bool {
    // `${a%% #*}`: inside an expansion that is still open.
    if before.rsplit_once("${").is_some_and(|(_, expansion)| !expansion.contains('}')) {
        return false;
    }
    match last {
        ' ' | '\t' | ';' | '&' | '|' | '(' => !is_escaped(&before[..before.len() - 1], escape),
        ')' => ends_command(before, '(', ')'),
        _ => false,
    }
}

/// Whether an odd number of `escape` characters ends `before`.
fn is_escaped(before: &str, escape: char) -> bool {
    before.chars().rev().take_while(|ch| *ch == escape).count() % 2 == 1
}

/// Shell: whether the bracket that ends `before` closes a group of commands,
/// as in `(cd a)`. After one that is part of a word, as in `$(cd a)`, the word
/// goes on. One that opened on an earlier line, or never, counts as a group.
fn ends_command(before: &str, open: char, close: char) -> bool {
    let mut depth = 0;
    for (index, ch) in before.char_indices().rev() {
        if ch == close {
            depth += 1;
        } else if ch == open {
            depth -= 1;
            if depth == 0 {
                return before[..index].chars().next_back().is_none_or(|ch| matches!(ch, ' ' | '\t' | ';' | '&' | '|' | '(' | '{'));
            }
        }
    }
    true
}

fn is_lisp(extension: &str) -> bool {
    matches!(extension, "clojure" | "scheme" | "commonlisp" | "racket")
}

/// Length of what stands for one character at the start of `tail`, in a
/// language that writes it without a closing quote, so a quote in it opens no
/// string and a comment token no comment: `?"` in Elixir, `$"` and `$%` in
/// Erlang, `\"` and `\;` in Lisp, and Perl's variable `$"`.
fn character_len(extension: &str, before: &str, tail: &str) -> Option<usize> {
    let (prefix, escapes) = match extension {
        // `valid?("x")` is a call.
        "elixir" if !before.ends_with(|c: char| c.is_alphanumeric() || c == '_') => ('?', true),
        "erlang" => ('$', true),
        "perl" if ["$\"", "$'", "$`"].iter().any(|variable| tail.starts_with(variable)) => ('$', false),
        _ if is_lisp(extension) => ('\\', false),
        _ => return None,
    };
    let rest = tail.strip_prefix(prefix)?;
    let escape = usize::from(escapes && rest.starts_with('\\'));
    Some(prefix.len_utf8() + escape + rest[escape..].chars().next().map_or(0, char::len_utf8))
}

/// The Perl quote operator that starts `tail` (`qw(...)`, `s{...}{...}`), and
/// where its opening delimiter stands. `None` for a name such as `$s`, `->s`,
/// `{s}` or `s => 1`, and for the file test `-s`.
fn perl_quote<'t>(before: &str, tail: &'t str) -> Option<(&'t str, usize)> {
    let word = &tail[..tail.bytes().take_while(|b| b.is_ascii_alphanumeric() || *b == b'_').count()];
    if !matches!(word, "q" | "qq" | "qw" | "qr" | "m" | "s" | "tr" | "y")
        || before.ends_with(|c: char| c.is_alphanumeric() || matches!(c, '_' | '$' | '@' | '%' | '#'))
        || before.ends_with("->")
        || (word == "s" && before.ends_with('-'))
    {
        return None;
    }
    let rest = &tail[word.len()..];
    let open = rest.trim_start();
    let spaced = open.len() < rest.len();
    // After a space `#` starts a comment.
    let delimits = |c: char| !c.is_alphanumeric() && !matches!(c, '_' | '=' | ',' | ';' | ')' | ']' | '}') && !(spaced && c == '#');
    open.starts_with(delimits).then(|| (word, tail.len() - open.len()))
}

/// Length of the Perl quote operator that starts `tail`, when it has one part
/// and closes on the line.
fn perl_quote_len(before: &str, tail: &str) -> Option<usize> {
    let (word, start) = perl_quote(before, tail)?;
    if matches!(word, "s" | "tr" | "y") {
        return None;
    }
    let mut chars = tail[start..].char_indices();
    let (_, open) = chars.next()?;
    let close = match open {
        '(' => ')',
        '[' => ']',
        '{' => '}',
        '<' => '>',
        other => other,
    };
    let mut depth = 1;
    while let Some((index, ch)) = chars.next() {
        if ch == '\\' {
            chars.next()?;
        } else if ch == close {
            depth -= 1;
            if depth == 0 {
                return Some(start + index + ch.len_utf8());
            }
        } else if ch == open {
            depth += 1;
        }
    }
    None
}

/// Whether this Perl line starts documentation (`=pod`) or the data after the
/// program.
fn perl_text_starts(line: &str) -> bool {
    line.strip_prefix('=').is_some_and(|name| name.starts_with(|c: char| c.is_ascii_alphabetic())) || matches!(line.trim_end(), "__END__" | "__DATA__")
}

/// Python: whether the prefix of the string that starts after `before` makes it
/// an f-string (`f`, `rf`, `fr`, in any case).
fn formats_fields(before: &str) -> bool {
    let start = before.trim_end_matches(|ch: char| ch.is_alphanumeric() || ch == '_').len();
    matches!(before[start..].to_ascii_lowercase().as_str(), "f" | "rf" | "fr")
}

/// File types whose `<script>` and `<style>` blocks hold another language.
fn embeds_blocks(extension: &str) -> bool {
    matches!(extension, "vue" | "svelte" | "html" | "htm")
}

/// The element whose tag starts `tail` with `prefix` (`<` or `</`), when it
/// is one whose content is another language.
fn tagged_element(tail: &str, prefix: &str) -> Option<&'static str> {
    let name = tail.strip_prefix(prefix)?;
    ["script", "style"].into_iter().find(|element| {
        name.get(..element.len()).is_some_and(|start| start.eq_ignore_ascii_case(element))
            && name[element.len()..].chars().next().is_none_or(|c| c.is_whitespace() || matches!(c, '>' | '/'))
    })
}

fn embedded_element(tail: &str) -> Option<&'static str> {
    tagged_element(tail, "<")
}

/// The language a block is read as, from the attributes of its tag. One that
/// is neither JS/TS nor CSS, such as `type="text/template"`, is read as
/// markup (`xml`): only `<!-- -->` comments count.
fn embedded_language(element: &str, attributes: &str) -> &'static str {
    static ATTRIBUTE: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r#"(?i)(?:^|\s)(lang|type)\s*=\s*["']?([^\s"'>;]*)"#).expect("the attribute pattern is valid"));
    let value = |name: &str| ATTRIBUTE.captures_iter(attributes).find(|found| found[1].eq_ignore_ascii_case(name)).map(|found| found[2].to_ascii_lowercase());
    let language = value("lang").or_else(|| value("type")).unwrap_or_default();
    let language = language.rsplit('/').next().unwrap_or_default().trim_start_matches("x-");
    match (element, language) {
        ("script", "" | "module" | "js" | "jsx" | "javascript" | "ecmascript" | "babel" | "ts" | "tsx" | "typescript") => "ts",
        ("style", "" | "css" | "postcss" | "pcss") => "css",
        ("style", "scss") => "scss",
        ("style", "less") => "less",
        _ => "xml",
    }
}

/// Where a file with embedded blocks is being read.
#[derive(Default)]
enum Section {
    #[default]
    Markup,
    /// Inside the start tag of a block, up to its closing `>`.
    Tag { element: &'static str, attributes: String, quote: Option<char>, line: usize },
    /// Inside a block, up to its end tag.
    Block { element: &'static str, language: &'static str, lexer: CommentLexer },
}

/// Reads a source line by line, each embedded block with a lexer of its own:
/// what one can't read ends with its block.
#[derive(Default)]
struct SourceLexer {
    lexer: CommentLexer,
    section: Section,
    /// The line being read, one-based.
    line: usize,
    /// Where each unread part starts that ended before the current section.
    unread: Vec<usize>,
}

impl SourceLexer {
    /// Whether the lexer of the part being read stopped, or is in a literal
    /// that may never close.
    fn lost(&self) -> bool {
        match &self.section {
            Section::Block { lexer, .. } => lexer.lost(),
            _ => self.lexer.lost(),
        }
    }

    /// The lines from which a part of the source was not read, once every
    /// line went through `ranges`.
    fn into_unread(mut self) -> Vec<usize> {
        self.unread.extend(match &self.section {
            Section::Markup => self.lexer.unread_from(),
            Section::Tag { line, .. } => Some(*line),
            Section::Block { lexer, .. } => lexer.unread_from(),
        });
        self.unread.dedup();
        self.unread
    }

    fn ranges(&mut self, line: &str, extension: &str) -> Vec<std::ops::Range<usize>> {
        self.line += 1;
        let mut ranges = Vec::new();
        if !embeds_blocks(extension) {
            self.lexer.read(line, self.line, 0, extension, &mut ranges);
            return ranges;
        }
        let mut index = 0;
        // Markup the lexer lost track of (an apostrophe in text, an attribute
        // over several lines) ends at a block whose tag starts a line.
        if matches!(self.section, Section::Markup)
            && let Some(unread) = self.lexer.unread_from()
        {
            let indent = line.len() - line.trim_start().len();
            if embedded_element(&line[indent..]).is_some() {
                self.unread.push(unread);
                self.lexer = CommentLexer::default();
                index = indent;
            }
        }
        loop {
            match &mut self.section {
                Section::Markup => {
                    index = self.lexer.read(line, self.line, index, extension, &mut ranges);
                    let Some(element) = embedded_element(&line[index..]) else {
                        return ranges;
                    };
                    index += 1 + element.len();
                    self.section = Section::Tag { element, attributes: String::new(), quote: None, line: self.line };
                }
                Section::Tag { element, attributes, quote, .. } => {
                    let start = index;
                    let end = line[start..].char_indices().find(|(_, ch)| {
                        match *quote {
                            Some(open) if open == *ch => *quote = None,
                            None if matches!(ch, '"' | '\'') => *quote = Some(*ch),
                            _ => {}
                        }
                        quote.is_none() && *ch == '>'
                    });
                    let Some((length, _)) = end else {
                        attributes.push_str(&line[start..]);
                        attributes.push('\n');
                        return ranges;
                    };
                    attributes.push_str(&line[start..start + length]);
                    index = start + length + 1;
                    // `<script src="..." />` is complete in a component; HTML ignores the slash.
                    self.section = if matches!(extension, "vue" | "svelte") && attributes.ends_with('/') {
                        Section::Markup
                    } else {
                        Section::Block { element, language: embedded_language(element, attributes), lexer: CommentLexer::default() }
                    };
                }
                Section::Block { element, language, lexer } => {
                    // As in HTML, the first end tag ends the block, also inside a string or comment.
                    let end = line[index..].match_indices("</").map(|(at, _)| index + at).find(|at| tagged_element(&line[*at..], "</") == Some(*element));
                    lexer.read(&line[..end.unwrap_or(line.len())], self.line, index, language, &mut ranges);
                    let Some(end) = end else {
                        return ranges;
                    };
                    index = end + 2 + element.len();
                    self.unread.extend(lexer.unread_from());
                    self.section = Section::Markup;
                }
            }
        }
    }
}

/// Length of a Rust char literal at the start of `tail` (which starts with
/// `'`), or `None` when the quote is a lifetime.
fn rust_char_literal_len(tail: &str) -> Option<usize> {
    let mut chars = tail.char_indices().skip(1);
    let (_, first) = chars.next()?;
    if first == '\\' {
        // Escapes are short: '\n', '\'', '\x7f', '\u{10FFFF}'.
        // Offset 2 is the escaped character itself (it may be a quote).
        return chars.take(12).find(|(offset, ch)| *ch == '\'' && *offset >= 3).map(|(offset, _)| offset + 1);
    }
    if first == '\'' {
        return None;
    }
    let (offset, close) = chars.next()?;
    (close == '\'').then_some(offset + 1)
}

/// The text of a comment segment after its adornments: doc-comment markers
/// (`///`, `//!`), block-comment stars, list dashes and whitespace. A finding
/// must start with its signal word here, for discovery and editing alike
/// (DEV-261), so prose that merely mentions "bug" or "todo" is not a finding.
pub(crate) fn comment_body(segment: &str) -> &str {
    segment.trim_start_matches(|c: char| c.is_whitespace() || matches!(c, '/' | '!' | '*' | '-')).trim_end()
}

/// The one-based lines of a source that mention a ticket key.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct KeyMentions {
    /// Lines with the key in a comment.
    pub read: Vec<usize>,
    /// Lines that hold the key in the part the scanner could not read, where
    /// it can't tell a comment from other text (DEV-1898).
    pub unread: Vec<usize>,
}

impl KeyMentions {
    /// Add the mentions of another key of the same ticket in the same source.
    pub fn merge(&mut self, other: Self) {
        for (lines, more) in [(&mut self.read, other.read), (&mut self.unread, other.unread)] {
            lines.extend(more);
            lines.sort_unstable();
            lines.dedup();
        }
    }

    /// The read mention a stale anchor at `line` moves to: the nearest one no
    /// other anchor has (`taken`). `None` when there is none, or when an
    /// unread mention is as near: the anchor may belong to that one.
    pub fn free_target(&self, line: usize, taken: impl Fn(usize) -> bool) -> Option<usize> {
        let target = self.read.iter().copied().filter(|read| !taken(*read)).min_by_key(|read| read.abs_diff(line))?;
        self.unread.iter().all(|unread| unread.abs_diff(line) > target.abs_diff(line)).then_some(target)
    }
}

#[derive(Debug, Clone)]
pub struct Reference {
    pub file_path: PathBuf,
    pub line_number: usize,
    /// Which comment on the line this is, counting from 1: a line may hold
    /// several, and a key written into one keeps the number of the others.
    pub comment: usize,
    pub title: String,
    pub uuid: String,
    pub annotation: String,
    pub code_block: String,
    pub comment_block: String,
}

/// A file the scanner read only in part.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PartialFile {
    pub file_path: PathBuf,
    /// One-based line numbers, one per unread part, where its reading stopped.
    pub lines: Vec<usize>,
}

impl PartialFile {
    /// Its line numbers as text: `3, 14`.
    pub fn stops(&self) -> String {
        self.lines.iter().map(usize::to_string).collect::<Vec<_>>().join(", ")
    }
}

/// A supported file the scanner could not read, so its comments are unknown.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnreadFile {
    pub file_path: PathBuf,
    pub reason: String,
}

/// The text of a source file, or why scan can't read it.
pub fn read_source(path: &Path) -> Result<String, String> {
    let bytes = fs::read(path).map_err(|err| err.to_string())?;
    // ASCII text in UTF-16 without a byte order mark is valid UTF-8 full of NULs.
    if bytes.starts_with(&[0xFF, 0xFE]) || bytes.starts_with(&[0xFE, 0xFF]) || bytes.iter().take(2).any(|byte| *byte == 0) {
        return Err("UTF-16 or binary, not UTF-8".to_string());
    }
    String::from_utf8(bytes).map_err(|_| "not valid UTF-8".to_string())
}

/// What one file holds.
#[derive(Default)]
struct FileScan {
    references: Vec<Reference>,
    mentions: Vec<Reference>,
    unread: Vec<usize>,
    /// Why nothing was read.
    failed: Option<String>,
}

/// The project prefixes recognised in any workspace: two or more uppercase
/// letters and digits, starting with a letter; may hold hyphens (`ABC-OPS`),
/// consistent with the canonical ID grammar.
const GENERIC_PREFIX: &str = "[A-Z][A-Z0-9]+(?:-[A-Z0-9]+)*";

/// Whether the project key at `range` isn't part of longer text, such as
/// `2026-12` in `2026-12-27` or `A-1` in `x-A-1`.
fn is_whole_key(line: &str, range: std::ops::Range<usize>) -> bool {
    let word = |c: char| c.is_alphanumeric() || c == '_';
    let mut before = line[..range.start].chars().rev();
    let mut after = line[range.end..].chars();
    let joined_before = match before.next() {
        Some('-') => before.next().is_some_and(word),
        other => other.is_some_and(word),
    };
    let joined_after = match after.next() {
        Some('-') => after.next().is_some_and(|c| c.is_ascii_digit()),
        other => other.is_some_and(word),
    };
    !joined_before && !joined_after
}

pub struct Scanner {
    path: PathBuf,
    partial_files: Vec<PartialFile>,
    unread_files: Vec<UnreadFile>,
    last_scan: Vec<Reference>,
    signal_regex: Regex,
    ticket_attr_regex: Regex,                      // [ticket=KEY]
    ticket_key_regex: Regex,                       // DEMO-123 style
    project_key_regex: Option<Regex>,              // keys of the workspace's projects, whatever their prefix
    include_ext: Option<Vec<String>>,              // lowercase extensions without dot
    exclude_ext: Option<Vec<String>>,              // lowercase extensions without dot
    signal_words: Vec<String>,                     // lowercase tokens like todo, fixme
    issue_type_words: Vec<String>,                 // lowercase issue types needing punctuation or ALL CAPS
    custom_ticket_key_regexes: Option<Vec<Regex>>, // configured ticket key patterns
    enable_ticket_words: bool,                     // treat issue types (Feature, Bug, ...) as triggers
    track_mentions: bool,                          // collect bare known-ticket mentions without signal words
    modified_only: bool,                           // limit scan to git-modified files
}

impl Scanner {
    pub fn new(path: PathBuf) -> Self {
        // Default signal words (case-insensitive)
        let default_words = vec!["todo".to_string(), "fixme".to_string(), "hack".to_string(), "bug".to_string(), "note".to_string()];
        let signal_regex = Self::build_signal_regex(&default_words);
        let (ticket_attr_regex, ticket_key_regex) = (Self::build_ticket_attr_regex(GENERIC_PREFIX), Self::build_ticket_key_regex());

        Self {
            path,
            partial_files: Vec::new(),
            unread_files: Vec::new(),
            last_scan: Vec::new(),
            signal_regex,
            include_ext: None,
            exclude_ext: None,
            signal_words: default_words,
            issue_type_words: Vec::new(),
            ticket_attr_regex,
            ticket_key_regex,
            project_key_regex: None,
            custom_ticket_key_regexes: None,
            enable_ticket_words: false,
            track_mentions: false,
            modified_only: false,
        }
    }

    fn build_signal_regex(words: &[String]) -> Regex {
        // Join words as alternation, escaping handled by assuming simple alphanumerics
        let joined = words.iter().map(|w| regex::escape(w)).collect::<Vec<_>>().join("|");
        // Signal present anywhere in line (word boundary), case-insensitive
        match Regex::new(&format!(r"(?i)\b(?:{})\b", joined)) {
            Ok(r) => r,
            Err(_) => match Regex::new(r"(?i)\b(?:todo|fixme|hack|bug|note)\b") {
                Ok(r) => r,
                Err(_) => Regex::new(r"todo").expect("regex compile fallback"),
            },
        }
    }
}

impl Scanner {
    /// Extension filters are compared in lower case without a dot, so `.RS` means `rs`.
    fn normalize_exts(exts: &[String]) -> Vec<String> {
        exts.iter().map(|e| e.strip_prefix('.').unwrap_or(e).to_ascii_lowercase()).collect()
    }

    pub fn with_include_ext(mut self, exts: &[String]) -> Self {
        if !exts.is_empty() {
            self.include_ext = Some(Self::normalize_exts(exts));
        }
        self
    }

    pub fn with_exclude_ext(mut self, exts: &[String]) -> Self {
        if !exts.is_empty() {
            self.exclude_ext = Some(Self::normalize_exts(exts));
        }
        self
    }

    pub fn with_modified_only(mut self, on: bool) -> Self {
        self.modified_only = on;
        self
    }

    pub fn with_signal_words(mut self, words: &[String]) -> Self {
        if !words.is_empty() {
            self.signal_words = words.iter().map(|w| w.to_ascii_lowercase()).collect();
            self.signal_regex = Self::build_signal_regex(&self.signal_words);
        }
        self
    }

    /// Mark which signal words are issue types (e.g. `Feature`, `Bug`, `Chore`, `Epic`).
    /// Issue-type words (and `BUG`) only trigger when followed by `:`, `(`, `[`, or a
    /// space-preceded dash, or when written in ALL CAPS (DEV-1828).
    pub fn with_issue_type_words(mut self, words: &[String]) -> Self {
        self.issue_type_words = words.iter().map(|w| w.to_ascii_lowercase()).collect();
        self
    }

    /// Configure ticket detection patterns and whether ticket keys should act as signal words
    pub fn with_ticket_detection(mut self, patterns: Option<&[String]>, enable_words: bool) -> Self {
        self.enable_ticket_words = enable_words;
        if let Some(list) = patterns
            && !list.is_empty()
        {
            let mut compiled: Vec<Regex> = Vec::new();
            for p in list {
                if let Ok(re) = Regex::new(p) {
                    compiled.push(re);
                }
            }
            if !compiled.is_empty() {
                self.custom_ticket_key_regexes = Some(compiled);
            }
        }
        self
    }

    /// Recognise the keys of these projects too. The generic key pattern leaves
    /// out valid prefixes such as `A`, `2FA`, `ÉTÉ` or `MY_APP`, because text
    /// such as `3-4` looks like one until a project has that name (DEV-2072).
    pub fn with_projects(mut self, prefixes: &[String]) -> Self {
        if prefixes.is_empty() {
            return self;
        }
        // Longest first: the first alternative that matches wins.
        let mut prefixes: Vec<&str> = prefixes.iter().map(String::as_str).collect();
        prefixes.sort_unstable_by(|a, b| b.len().cmp(&a.len()).then(a.cmp(b)));
        let known = prefixes.into_iter().map(regex::escape).collect::<Vec<_>>().join("|");
        if let Ok(regex) = Regex::new(&format!("(?:{known})-[0-9]+")) {
            self.project_key_regex = Some(regex);
            self.ticket_attr_regex = Self::build_ticket_attr_regex(&format!("{GENERIC_PREFIX}|{known}"));
        }
        self
    }

    /// Enable collection of bare known-ticket mentions: comment lines that carry a
    /// ticket key but no signal word. Mentions never create tasks or edit source;
    /// consumers must only use them to anchor already-existing tasks.
    pub fn with_mention_tracking(mut self, on: bool) -> Self {
        self.track_mentions = on;
        self
    }

    /// `[ticket=DEMO-123]` or `[ticket = DEMO-123]`, with a key whose prefix
    /// matches `prefix`.
    fn build_ticket_attr_regex(prefix: &str) -> Regex {
        Regex::new(&format!(r"(?i)\[\s*ticket\s*=\s*((?:{prefix})-\d+)\s*\]"))
            .unwrap_or_else(|_| Regex::new(r"\[ticket=([A-Z]+-\d+)\]").expect("regex compile fallback"))
    }

    /// Generic key like DEMO-123; captures the FULL hyphenated key
    /// (ABC-OPS-12, ABC-OPS-12-3) instead of the trailing slice (OPS-12).
    fn build_ticket_key_regex() -> Regex {
        Regex::new(&format!(r"\b({GENERIC_PREFIX}-\d+)\b")).unwrap_or_else(|_| Regex::new(r"([A-Z]+-\d+)").expect("regex compile fallback"))
    }

    /// The keys of the workspace's projects in `line`, by [`Self::with_projects`].
    fn project_keys<'t>(&'t self, line: &'t str) -> impl Iterator<Item = regex::Match<'t>> {
        self.project_key_regex.iter().flat_map(move |regex| regex.find_iter(line)).filter(move |found| is_whole_key(line, found.range()))
    }

    pub fn scan(&mut self) -> Vec<Reference> {
        self.scan_with_mentions().0
    }

    /// Scan and partition findings: the first vector holds signal-word references
    /// (task-creation candidates and signal-line mentions), the second holds bare
    /// known-ticket mentions collected when mention tracking is enabled.
    pub fn scan_with_mentions(&mut self) -> (Vec<Reference>, Vec<Reference>) {
        // Collect candidate files first, then process in parallel
        let files = self.collect_candidate_files(self.path.as_path());

        #[cfg(feature = "parallel")]
        let per_file: Vec<FileScan> = files.par_iter().map(|path| self.scan_file(path.as_path())).collect();

        #[cfg(not(feature = "parallel"))]
        let per_file: Vec<FileScan> = files.iter().map(|path| self.scan_file(path.as_path())).collect();

        let (mut references, mut mentions) = (Vec::new(), Vec::new());
        self.partial_files.clear();
        self.unread_files.clear();
        for (file_path, file) in files.into_iter().zip(per_file) {
            references.extend(file.references);
            mentions.extend(file.mentions);
            if let Some(reason) = file.failed {
                self.unread_files.push(UnreadFile { file_path, reason });
            } else if !file.unread.is_empty() {
                self.partial_files.push(PartialFile { file_path, lines: file.unread });
            }
        }

        // Deterministic ordering by file then line
        references.sort_by(|a, b| a.file_path.cmp(&b.file_path).then(a.line_number.cmp(&b.line_number)));
        mentions.sort_by(|a, b| a.file_path.cmp(&b.file_path).then(a.line_number.cmp(&b.line_number)));

        self.partial_files.sort_by(|a, b| a.file_path.cmp(&b.file_path));
        self.unread_files.sort_by(|a, b| a.file_path.cmp(&b.file_path));

        self.last_scan = references.clone();
        (references, mentions)
    }

    /// The files the last scan read only in part, by path.
    pub fn partial_files(&self) -> &[PartialFile] {
        &self.partial_files
    }

    /// The supported files the last scan could not read, by path.
    pub fn unread_files(&self) -> &[UnreadFile] {
        &self.unread_files
    }

    fn is_supported_ext(ext: &str) -> bool {
        if Self::get_comment_token(ext).is_some() {
            return true;
        }
        let (open, close) = Self::block_tokens_for(ext);
        open.is_some() && close.is_some()
    }

    fn collect_candidate_files(&self, dir_path: &Path) -> Vec<PathBuf> {
        let mut files = Vec::new();

        // --modified-only keeps the walker's filters (supported types,
        // --include/--exclude, .lotarignore/.gitignore) and only narrows the
        // result to files git reports as changed or new; when git can't
        // answer, it scans everything (DEV-285).
        let modified: Option<std::collections::HashSet<PathBuf>> = if self.modified_only {
            crate::utils::git::find_repo_root(dir_path).and_then(|repo_root| {
                Self::git_modified_files(&repo_root).map(|paths| {
                    paths
                        .into_iter()
                        .map(|p| {
                            let abs = repo_root.join(p);
                            abs.canonicalize().unwrap_or(abs)
                        })
                        .collect()
                })
            })
        } else {
            None
        };

        // Build walker that honors .lotarignore (root and nested) with fallback to .gitignore
        // when no root .lotarignore exists. If a root .lotarignore is present, gitignore fallback
        // is disabled to match project semantics.
        let mut builder = WalkBuilder::new(dir_path);
        builder.hidden(true); // skip hidden by default

        // Always discover nested .lotarignore files
        builder.add_custom_ignore_filename(".lotarignore");

        let root_lotar = dir_path.join(".lotarignore");
        if root_lotar.exists() {
            // Use .lotarignore rules only (no gitignore fallback)
            builder.ignore(false);
            builder.git_ignore(false);
            builder.git_global(false);
            builder.git_exclude(false);
            // Ensure root .lotarignore is loaded even if discovery misses it for any reason
            builder.add_ignore(root_lotar);
        } else {
            // Fallback to git ignore files
            builder.ignore(true); // .ignore
            builder.git_ignore(true); // .gitignore
            builder.git_exclude(true);
            // Global excludes come from git with a timeout (DEV-812); a git
            // that does not answer leaves them out of this scan.
            let _ = crate::utils::git::apply_global_excludes(&mut builder, dir_path);
            // Explicitly add root .gitignore so it works even without a .git repo
            let root_gitignore = dir_path.join(".gitignore");
            if root_gitignore.exists() {
                builder.add_ignore(root_gitignore);
            }
        }

        let walker = builder.build();
        for entry in walker.flatten() {
            if entry.file_type().is_some_and(|t| t.is_file()) {
                let path = entry.path().to_path_buf();
                let Some(language) = scan_language(&path) else {
                    continue;
                };
                if !Self::is_supported_ext(&language) {
                    continue;
                }
                // Filters match the file's own extension or its language.
                let own = path.extension().and_then(|e| e.to_str()).map(str::to_ascii_lowercase).unwrap_or_else(|| language.clone());
                let named = |list: &Vec<String>| list.iter().any(|e| *e == own || *e == language);
                if self.exclude_ext.as_ref().is_some_and(named) {
                    continue;
                }
                if self.include_ext.as_ref().is_some_and(|list| !named(list)) {
                    continue;
                }
                if let Some(modified) = modified.as_ref() {
                    let canonical = path.canonicalize().unwrap_or_else(|_| path.clone());
                    if !modified.contains(&canonical) {
                        continue;
                    }
                }
                files.push(path);
            }
        }

        files
    }

    /// Paths git reports as changed, added, renamed or untracked (each new
    /// file, not just its folder), relative to the repository root; `None`
    /// when git fails. NUL-separated output keeps unusual names intact.
    fn git_modified_files(repo_root: &Path) -> Option<Vec<PathBuf>> {
        let output = crate::utils::git::git_command(repo_root)
            .args(["status", "--porcelain", "-z", "--untracked-files=all"])
            .output()
            .ok()
            .filter(|o| o.status.success())?;
        Some(crate::utils::git::parse_status(&output.stdout).into_iter().map(|entry| entry.path).collect())
    }

    fn get_comment_token(extension: &str) -> Option<&'static str> {
        FILE_TYPES.iter().find(|(file_type, _)| file_type == &extension).map(|(_, token)| *token)
    }

    fn scan_file(&self, file_path: &Path) -> FileScan {
        let mut scan = FileScan::default();
        let file_contents = match read_source(file_path) {
            Ok(contents) => contents,
            Err(reason) => return FileScan { failed: Some(reason), ..scan },
        };
        if let Some(ext_str) = scan_language(file_path) {
            let mut lexer = SourceLexer::default();
            for (line_number, raw_line) in file_contents.lines().enumerate() {
                for (index, range) in lexer.ranges(raw_line, &ext_str).into_iter().enumerate() {
                    self.process_comment(file_path, &mut scan, (line_number + 1, index + 1), &raw_line[range]);
                }
            }
            scan.unread = lexer.into_unread();
        }
        scan
    }

    fn is_issue_type_word(&self, word: &str) -> bool {
        word.eq_ignore_ascii_case("bug") || self.issue_type_words.iter().any(|w| w.eq_ignore_ascii_case(word))
    }

    /// Match a leading signal word in a comment's already-trimmed body.
    /// Shared by discovery (`process_comment`) and editing
    /// (`finding_range`, `suggest_source_insertion`) so both
    /// always agree (DEV-261, DEV-1828).
    fn match_signal_in_body<'a>(&self, body: &'a str) -> Option<regex::Match<'a>> {
        let matched = self.signal_regex.find(body)?;
        if matched.start() != 0 {
            return None;
        }
        let word = matched.as_str();
        let after = &body[matched.end()..];
        // Never match compound words or macros like `Bug-free`, `TODO-list`, `todo!()`.
        if after.starts_with('-') || after.starts_with("!(") {
            return None;
        }
        // "Note that ..." is prose; NOTE needs `NOTE:` or `NOTE(KEY)` (DEV-285).
        if word.eq_ignore_ascii_case("note") {
            return after.trim_start().starts_with([':', '(']).then_some(matched);
        }
        // Issue-type words (and BUG) need `:`, `(`, `[`, a space-preceded dash,
        // or ALL CAPS so ordinary sentences like `// Feature flags are read once`
        // are not treated as TODOs (DEV-1828).
        if self.is_issue_type_word(word) {
            let trimmed = after.trim_start();
            let has_punct = trimmed.starts_with([':', '(', '[']);
            let has_spaced_dash = after.starts_with(char::is_whitespace) && trimmed.starts_with(['-', '–', '—']);
            let all_caps = word.chars().any(char::is_alphabetic) && word.chars().all(|c| !c.is_lowercase());
            if !has_punct && !has_spaced_dash && !all_caps {
                return None;
            }
        }
        Some(matched)
    }

    /// The signal word that makes `comment` a finding, as written there.
    pub fn signal_word<'a>(&self, comment: &'a str) -> Option<&'a str> {
        self.match_signal_in_body(comment_body(comment)).map(|matched| matched.as_str())
    }

    /// `rest`, the text after a signal word or its `[key=value]` blocks,
    /// without the separator it starts with.
    pub fn strip_title_separator(rest: &str) -> &str {
        let trimmed = rest.trim_start();
        let after_sep = if let Some(s) = trimmed.strip_prefix(':') {
            s
        } else if let Some(s) = trimmed.strip_prefix("!:") {
            s
        } else if let Some(s) = trimmed.strip_prefix("?:") {
            s
        } else if let Some(s) = trimmed.strip_prefix(',') {
            s
        } else if let Some(s) = trimmed.strip_prefix('—').or_else(|| trimmed.strip_prefix('–')) {
            s
        } else if trimmed.starts_with('-') {
            let after_dashes = trimmed.trim_start_matches('-');
            if after_dashes.is_empty() || after_dashes.starts_with(char::is_whitespace) { after_dashes } else { trimmed }
        } else {
            trimmed
        };
        after_sep.trim()
    }

    /// Add what the comment `text` holds to `scan`. `line_number` and
    /// `comment` say where it stands, both counting from 1.
    fn process_comment(&self, file_path: &Path, scan: &mut FileScan, (line_number, comment): (usize, usize), text: &str) {
        // Signal-word findings require a signal word. Comment lines without one can
        // still carry a bare ticket key: when mention tracking is enabled they are
        // reported separately so the scan consumer can anchor the existing task.
        let body = comment_body(text);
        let Some(matched) = self.match_signal_in_body(body) else {
            if self.track_mentions
                && let Some(uuid) = self.extract_ticket_key_from_line(body)
            {
                scan.mentions.push(Reference {
                    file_path: file_path.to_path_buf(),
                    line_number,
                    comment,
                    title: String::new(),
                    uuid,
                    annotation: body.to_string(),
                    code_block: String::new(),
                    comment_block: String::new(),
                });
            }
            return;
        };

        // Adornments (`///`, `//!`, `*`, `-`) are already stripped.
        let trimmed = body;
        let after_word = &trimmed[matched.end()..];

        // Prefer explicit parenthesized tag after signal word (e.g. `TODO (ABC-1): x`
        // or `TODO(bob) - dash`), then `[ticket=...]`, then generic/configured key patterns.
        let (uuid, title) = if let Some(after_open) = after_word.trim_start_matches([' ', '\t']).strip_prefix('(')
            && let Some((paren_content, after_close)) = after_open.split_once(')')
        {
            let uuid = self.extract_ticket_key_from_line(paren_content).or_else(|| self.extract_ticket_key_from_line(trimmed)).unwrap_or_default();
            let title = Self::strip_title_separator(after_close).to_string();
            (uuid, title)
        } else {
            let uuid = self.extract_ticket_key_from_line(trimmed).unwrap_or_default();
            let title = Self::strip_title_separator(after_word).to_string();
            (uuid, title)
        };

        let reference = Reference {
            file_path: file_path.to_path_buf(),
            line_number,
            comment,
            title,
            uuid,
            annotation: trimmed.to_string(),
            code_block: String::new(),
            comment_block: String::new(),
        };
        scan.references.push(reference);
    }

    fn block_tokens_for(ext: &str) -> (Option<&'static str>, Option<&'static str>) {
        // Provide block comment tokens per language family
        match ext {
            // C-style block comments
            "rs" | "rust" | "c" | "h" | "hpp" | "cpp" | "cc" | "cxx" | "js" | "ts" | "jsx" | "tsx" | "java" | "cs" | "scala" | "kotlin" | "go" | "dart"
            | "swift" | "groovy" | "css" | "scss" | "less" => (Some("/*"), Some("*/")),
            // HTML/XML/Markdown style block comments
            "html" | "htm" | "xml" | "vue" | "svelte" | "md" | "markdown" => (Some("<!--"), Some("-->")),
            // Others: no block comments
            _ => (None, None),
        }
    }

    /// The first comment with a signal word on a line read on its own,
    /// excluding source before and after block comments.
    pub fn matched_comment_range(&self, line: &str) -> Option<std::ops::Range<usize>> {
        Self::comment_ranges(&self.path, line, 1).into_iter().find(|range| self.match_signal_in_body(comment_body(&line[range.clone()])).is_some())
    }

    /// Where `finding`'s comment stands on its line in `contents`. `None` when
    /// that comment is gone or has no signal word (any more).
    pub fn finding_range(&self, finding: &Reference, contents: &str) -> Option<std::ops::Range<usize>> {
        let line = contents.lines().nth(finding.line_number.checked_sub(1)?)?;
        let range = Self::comment_ranges(&finding.file_path, contents, finding.line_number).into_iter().nth(finding.comment.checked_sub(1)?)?;
        self.match_signal_in_body(comment_body(&line[range.clone()])).is_some().then_some(range)
    }

    /// The comments on one line of a source, in order.
    fn comment_ranges(path: &Path, contents: &str, line_number: usize) -> Vec<std::ops::Range<usize>> {
        let extension = scan_language(path).unwrap_or_default();
        let mut lexer = SourceLexer::default();
        contents.lines().take(line_number).map(|line| lexer.ranges(line, &extension)).last().unwrap_or_default()
    }

    /// `finding`'s line in `contents` with `key` in the finding's own comment.
    pub fn suggest_source_insertion(&self, finding: &Reference, contents: &str, key: &str, strip: bool) -> Option<String> {
        let line = contents.lines().nth(finding.line_number.checked_sub(1)?)?;
        let range = self.finding_range(finding, contents)?;
        let signal_len = self.match_signal_in_body(comment_body(&line[range.clone()]))?.len();
        if strip {
            let stripped = crate::utils::scan::strip_comment_attributes(line, range.clone());
            let next_range = range.start..range.start + stripped.len();
            let line = format!("{}{}{}", &line[..range.start], stripped, &line[range.end..]);
            Self::insert_key_after_signal(&line, key, next_range, signal_len)
        } else {
            Self::insert_key_after_signal(line, key, range, signal_len)
        }
    }

    pub fn strip_scan_attributes(&self, line: &str) -> String {
        let Some(range) = self.matched_comment_range(line) else {
            return line.to_string();
        };
        format!("{}{}{}", &line[..range.start], crate::utils::scan::strip_comment_attributes(line, range.clone()), &line[range.end..])
    }

    /// Suggest an idempotent insertion of ` (KEY)` right after the first signal word on the line.
    /// Returns Some(edited_line) when an insertion is proposed, or None if not applicable
    /// (no signal word found or the key already exists on the line).
    pub fn suggest_insertion_for_line(&self, line: &str, key: &str) -> Option<String> {
        let range = self.matched_comment_range(line)?;
        let signal_len = self.match_signal_in_body(comment_body(&line[range.clone()]))?.len();
        Self::insert_key_after_signal(line, key, range, signal_len)
    }

    fn insert_key_after_signal(line: &str, key: &str, range: std::ops::Range<usize>, signal_len: usize) -> Option<String> {
        if key.is_empty() {
            return None;
        }
        if line[range.clone()].contains(&format!("({})", key)) {
            return None; // idempotence: already present
        }
        let comment = &line[range.clone()];
        // Compute the absolute index of the first non-decorative char in the comment
        let trimmed = comment.trim_start_matches(|c: char| c.is_whitespace() || matches!(c, '/' | '!' | '*' | '-'));
        let offset = comment.len() - trimmed.len();
        if trimmed.len() < signal_len {
            return None;
        }
        let end = range.start + offset + signal_len;
        let before = &line[..end];
        let after = &line[end..];

        // Determine insertion point: before a following ':' or '-' (with optional spaces),
        // otherwise directly after the signal word.
        let after_trimmed = after;
        let mut insert_at_end = true;
        let mut split_idx = 0usize;
        // pattern: ^\s*([:-])
        for (i, ch) in after_trimmed.char_indices() {
            if ch.is_whitespace() {
                continue;
            }
            if ch == ':' || ch == '-' {
                insert_at_end = false;
                split_idx = i; // insert before this punctuation
            }
            break;
        }

        let insertion = format!(" ({})", key);
        let edited = if insert_at_end {
            format!("{}{}{}", before, insertion, after)
        } else {
            let (left, right) = after_trimmed.split_at(split_idx);
            format!("{}{}{}{}", before, insertion, left, right)
        };

        Some(edited)
    }

    /// Extract an existing ticket key from the given line, if present.
    /// Order: `[ticket=KEY]` takes precedence, then the first generic key like
    /// DEMO-123 or key of a workspace project, then the configured patterns.
    pub fn extract_ticket_key_from_line(&self, line: &str) -> Option<String> {
        if let Some(c) = self.ticket_attr_regex.captures(line) {
            return c.get(1).map(|m| m.as_str().to_string());
        }
        let generic = self.ticket_key_regex.captures(line).and_then(|c| c.get(1));
        // Where both start at one place, the longer is the whole key.
        if let Some(key) = generic.into_iter().chain(self.project_keys(line).next()).min_by_key(|m| (m.start(), std::cmp::Reverse(m.end()))) {
            return Some(key.as_str().to_string());
        }
        if let Some(list) = &self.custom_ticket_key_regexes {
            for re in list {
                if let Some(c) = re.captures(line)
                    && let Some(m) = c.get(1)
                {
                    return Some(m.as_str().to_string());
                }
            }
        }
        None
    }

    /// Whether `line` holds `key` anywhere, not only as its first ticket key.
    fn holds_ticket_key(&self, line: &str, key: &str) -> bool {
        let custom = self.custom_ticket_key_regexes.iter().flatten();
        [&self.ticket_attr_regex, &self.ticket_key_regex]
            .into_iter()
            .chain(custom)
            .any(|regex| regex.captures_iter(line).any(|found| found.get(1).is_some_and(|m| m.as_str() == key)))
            || self.project_keys(line).any(|found| found.as_str() == key)
    }

    /// Where `contents` mentions `key`, using the same quote-aware lexer as
    /// discovery. Covers both signal-word and bare mentions; keys in quoted
    /// strings or executable source are no mentions.
    pub fn key_mentions(&self, path: &Path, contents: &str, key: &str) -> KeyMentions {
        let extension = scan_language(path).unwrap_or_default();
        let mut lexer = SourceLexer::default();
        let mut mentions = KeyMentions::default();
        for (index, line) in contents.lines().enumerate() {
            let mentioned = lexer.ranges(line, &extension).iter().any(|range| self.extract_ticket_key_from_line(&line[range.clone()]).as_deref() == Some(key));
            if !lexer.lost() {
                // A literal over several lines closed: its text was read.
                mentions.unread.clear();
            }
            if mentioned {
                mentions.read.push(index + 1);
            } else if lexer.lost() && self.holds_ticket_key(line, key) {
                mentions.unread.push(index + 1);
            }
        }
        mentions
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scan_with_mentions_separates_bare_keys_from_signal_lines() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("sample.rs");
        std::fs::write(&file, "// TODO ABC-1: signal line\nlet s = \"ABC-2 in string\";\n// ABC-2 bare mention\n").unwrap();
        let mut scanner = Scanner::new(dir.path().to_path_buf()).with_mention_tracking(true);
        let (references, mentions) = scanner.scan_with_mentions();
        assert_eq!(references.len(), 1);
        assert_eq!(references[0].uuid, "ABC-1");
        assert_eq!(mentions.len(), 1);
        assert_eq!(mentions[0].uuid, "ABC-2");
        assert_eq!(mentions[0].line_number, 3);
    }

    #[test]
    fn mention_tracking_is_off_by_default() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("sample.rs");
        std::fs::write(&file, "// ABC-2 bare mention\n").unwrap();
        let mut scanner = Scanner::new(dir.path().to_path_buf());
        let (references, mentions) = scanner.scan_with_mentions();
        assert!(references.is_empty());
        assert!(mentions.is_empty());
    }

    #[test]
    fn key_mentions_cover_signal_and_bare_comments_only() {
        let scanner = Scanner::new(PathBuf::from("."));
        let contents = "// TODO ABC-1: signal mention\nlet s = \"ABC-1 quoted\";\n// ABC-1 bare mention\nfn plain() {}\n";
        let mentions = scanner.key_mentions(Path::new("sample.rs"), contents, "ABC-1");
        assert_eq!(mentions, KeyMentions { read: vec![1, 3], unread: vec![] });
        assert_eq!(scanner.key_mentions(Path::new("sample.rs"), contents, "ABC-2"), KeyMentions::default());
    }

    #[test]
    fn key_mentions_tell_unread_lines_from_read_ones() {
        let scanner = Scanner::new(PathBuf::from("."));
        let mentions = |contents: &str| {
            let found = scanner.key_mentions(Path::new("sample.js"), contents, "ABC-1");
            (found.read, found.unread)
        };
        // Reading stops at the regex that doesn't close; the key counts wherever it stands, but not as part of another.
        assert_eq!(mentions("// ABC-1\nconst re = /[/ // ABC-1\n// ABC-2, ABC-1\n// ABC-10, X1-ABC-1\n"), (vec![1], vec![2, 3]));
        // A literal over several lines is unread only when it never closes.
        assert_eq!(mentions("const t = `\nABC-1\n`\n// ABC-1\n"), (vec![4], vec![]));
        assert_eq!(mentions("const t = `\nABC-1\n"), (vec![], vec![2]));
    }

    #[test]
    fn stale_anchors_move_only_to_a_nearer_free_read_mention() {
        let mentions = KeyMentions { read: vec![2, 10], unread: vec![20] };
        assert_eq!(mentions.free_target(3, |_| false), Some(2));
        assert_eq!(mentions.free_target(3, |line| line == 2), Some(10));
        assert_eq!(mentions.free_target(15, |_| false), None);
        assert_eq!(mentions.free_target(3, |_| true), None);
    }

    fn scan_titles(name: &str, source: &str) -> Vec<(usize, String)> {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join(name), source).unwrap();
        let mut scanner = Scanner::new(dir.path().to_path_buf());
        scanner.scan().into_iter().map(|r| (r.line_number, r.title)).collect()
    }

    #[test]
    fn findings_start_with_the_signal_word_after_adornments() {
        // DEV-261: discovery used to accept the word anywhere while editing
        // required it first, so prose and doc comments aborted `lotar scan`.
        let found = scan_titles(
            "lib.rs",
            "/// TODO: doc todo\n//! TODO: inner doc\n// - TODO: bullet\n\
             // This is not a bug, it is intended.\n/// Returns the todo list.\n\
             /// Filter syntax example: status:todo\n",
        );
        assert_eq!(found, vec![(1, "doc todo".to_string()), (2, "inner doc".to_string()), (3, "bullet".to_string()),]);

        let dir = tempfile::tempdir().unwrap();
        let contents = "/// TODO: doc todo\n";
        std::fs::write(dir.path().join("lib.rs"), contents).unwrap();
        let mut scanner = Scanner::new(dir.path().to_path_buf());
        let found = scanner.scan();
        assert_eq!(scanner.suggest_source_insertion(&found[0], contents, "A-1", false).as_deref(), Some("/// TODO (A-1): doc todo"));
    }

    #[test]
    fn rust_lifetimes_do_not_stop_discovery() {
        let found = scan_titles(
            "lib.rs",
            "// TODO: first\npub struct Foo<'a> { s: &'static str, r: &'a u8 }\n\
             fn c() -> [char; 3] { ['x', '\\n', '\\''] }\nfn u() -> char { '\\u{1F600}' }\n\
             // TODO: second\nlet s = \"it's // TODO: not a comment\";\n// TODO: third\n",
        );
        let titles: Vec<_> = found.iter().map(|(_, t)| t.as_str()).collect();
        assert_eq!(titles, vec!["first", "second", "third"]);
    }

    #[test]
    fn rust_char_literals_are_told_apart_from_lifetimes() {
        assert_eq!(rust_char_literal_len("'x'"), Some(3));
        assert_eq!(rust_char_literal_len("'\\n' rest"), Some(4));
        assert_eq!(rust_char_literal_len("'\\''"), Some(4));
        assert_eq!(rust_char_literal_len("'\\u{1F600}'"), Some(11));
        assert_eq!(rust_char_literal_len("'é'"), Some(4));
        assert_eq!(rust_char_literal_len("'a>"), None);
        assert_eq!(rust_char_literal_len("'static str"), None);
    }

    #[test]
    fn signal_regexes_compile_with_unicode_features() {
        let words = vec!["todo".to_string(), "fixme".to_string()];
        let signal = Scanner::build_signal_regex(&words);
        assert!(signal.is_match("TODO something"));
    }

    #[test]
    fn ticket_key_extraction_captures_full_hyphenated_prefix() {
        let s = Scanner::new(PathBuf::from("."));
        // Hyphenated prefixes capture the FULL key, not the OPS-12 slice.
        assert_eq!(s.extract_ticket_key_from_line("// TODO fix [ticket=ABC-OPS-12]"), Some("ABC-OPS-12".to_string()));
        assert_eq!(s.extract_ticket_key_from_line("// TODO: tracked as ABC-OPS-12 later"), Some("ABC-OPS-12".to_string()));
        // Multi-segment prefixes keep earlier numeric segments.
        assert_eq!(s.extract_ticket_key_from_line("ABC-OPS-12-3"), Some("ABC-OPS-12-3".to_string()));
        // Classic single-segment keys unchanged.
        assert_eq!(s.extract_ticket_key_from_line("DEMO-123"), Some("DEMO-123".to_string()));
    }

    #[test]
    fn insertion_skips_example_comments_not_starting_with_signal() {
        let s = Scanner::new(PathBuf::from("."));
        let line = "signal_words: Vec<String>,                     // lowercase tokens like todo, fixme";
        let edited = s.suggest_insertion_for_line(line, "DEMO-1");
        // Should not insert into 'like todo' example
        assert!(edited.is_none());
    }

    #[test]
    fn finding_and_editing_agree_on_signal_word_rules() {
        let cases: &[(&str, bool)] = &[
            ("// Feature flags are read once at startup.", false),
            ("// Bug-free by design.", false),
            ("// TODO-list widget renders here.", false),
            ("// todo!() panics here", false),
            ("// Note that this is prose.", false),
            ("// Bug happens here.", false),
            ("// Chore list is empty.", false),
            ("// Feature: x", true),
            ("// Bug (ABC-1): x", true),
            ("// Bug [priority=high] x", true),
            ("// Bug - x", true),
            ("// BUG x", true),
            ("// FEATURE x", true),
            ("// TODO x", true),
            ("// todo x", true),
            ("// FIXME x", true),
            ("// HACK x", true),
            ("// DEBT custom word without colon", true),
            ("// debt lowercase custom word without colon", true),
            ("// NOTE: keep this", true),
            ("// NOTE (ABC-1): keep this", true),
        ];

        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("sample.rs");
        let source = cases.iter().map(|(line, _)| *line).collect::<Vec<_>>().join("\n") + "\n";
        std::fs::write(&file, &source).unwrap();

        let signal_words: Vec<String> = ["TODO", "FIXME", "HACK", "BUG", "NOTE", "DEBT", "Feature", "Chore", "Epic"].into_iter().map(String::from).collect();
        let issue_types: Vec<String> = ["Feature", "Bug", "Chore", "Epic"].into_iter().map(String::from).collect();
        let mut scanner = Scanner::new(dir.path().to_path_buf()).with_signal_words(&signal_words).with_issue_type_words(&issue_types);
        let found = scanner.scan();
        let found_lines: std::collections::HashSet<usize> = found.iter().map(|r| r.line_number).collect();

        for (index, (line, expected)) in cases.iter().enumerate() {
            let line_no = index + 1;
            assert_eq!(found_lines.contains(&line_no), *expected, "discovery mismatch for line {line_no}: {line}");
            let finding = Reference { line_number: line_no, ..found[0].clone() };
            let edit_range = scanner.finding_range(&finding, &source);
            assert_eq!(edit_range.is_some(), *expected, "edit range mismatch for line {line_no}: {line}");
            let insertion = scanner.suggest_source_insertion(&finding, &source, "NEW-1", false);
            assert_eq!(insertion.is_some(), *expected, "insertion mismatch for line {line_no}: {line}");
            let stripped_insertion = scanner.suggest_source_insertion(&finding, &source, "NEW-1", true);
            assert_eq!(stripped_insertion.is_some(), *expected, "stripped insertion mismatch for line {line_no}: {line}");
        }
    }

    #[test]
    fn title_strips_leading_separators_but_keeps_inner_dash() {
        let cases = [
            ("// TODO - dash", "dash"),
            ("// TODO -- dash", "dash"),
            ("// TODO — dash", "dash"),
            ("// TODO, dash", "dash"),
            ("// TODO!: dash", "dash"),
            ("// TODO?: dash", "dash"),
            ("// TODO(bob) - dash", "dash"),
            ("// TODO: colon - inner", "colon - inner"),
        ];
        let source = cases.iter().map(|(line, _)| *line).collect::<Vec<_>>().join("\n") + "\n";
        let found = scan_titles("titles.rs", &source);
        let expected: Vec<(usize, String)> = cases.iter().enumerate().map(|(i, (_, title))| (i + 1, (*title).to_string())).collect();
        assert_eq!(found, expected);
    }

    /// DEV-2128: where a comment token starts a comment, per language.
    #[test]
    fn comment_tokens_inside_code_start_no_comment() {
        let cases: &[(&[&str], &[&str], &[&str])] = &[
            (
                &["a.sh", "a.bash", "a.zsh", "a.mk", "Makefile", "Dockerfile"],
                &[
                    "n=$#TODO",
                    "n=${#todo}",
                    "n=${a#todo}",
                    "n=${a##todo}",
                    "n=${a%% #todo}",
                    "open http://x/#todo",
                    "echo a\\ #todo",
                    "echo \\;#todo",
                    "url=$(base)#todo",
                    "url=$(base \"$(x)\")#todo",
                ],
                &["", "\t", "a ", "a;", "a &", "a |", "(", "(a)", "x) ;; b)", "n=$# ", "n=${#a} ", "n=${a%% #*} ", "url=$(base)#a ", "echo \\\\ "],
            ),
            (&["a.yaml", "a.yml"], &["a: b#todo", "a: http://x/#todo", "a: b;#todo", "a: (b)#todo"], &["", "  ", "a: b ", "a: b\t", "a: b#c "]),
            (&["a.perl"], &["$n = $#todo;", "$n = $#{todo};"], &["", "$n = 1;", "$n = $#a; "]),
            (
                &["a.ps1", "a.powershell"],
                &["echo a#todo", "echo ${#todo}", "echo a$(b)#todo"],
                &["", "a ", "a;", "a|", "(", "<", "if ($a) {", "if ($a) {b}", "echo a#b "],
            ),
            (&["a.ini"], &["p=a;todo"], &["", "  ", "p=a ", "p=a;b "]),
            (&["a.tex"], &["100\\%todo", "a\\\\\\%todo"], &["", "a", "100\\% ", "a\\\\"]),
            (&["a.clojure", "a.scheme", "a.commonlisp", "a.racket"], &["(f \\;todo)"], &["", "(f)", "(f \\;) "]),
            (&["a.erlang"], &["$%todo"], &["", "f().", "$% ", "$$", "$\\$"]),
            (&["a.py", "a.rb", "a.toml"], &[], &["", "x = 1", "x = 1 "]),
        ];
        for (names, code, comments) in cases {
            for name in *names {
                let token = Scanner::get_comment_token(&scan_language(Path::new(name)).unwrap()).unwrap();
                for line in *code {
                    assert_eq!(titles(name, line), [""; 0], "{name}: {line}");
                }
                for before in *comments {
                    assert_eq!(titles(name, &format!("{before}{token}TODO: real")), ["real"], "{name}: {before}");
                }
            }
        }
    }

    const COMPONENT: &str = "<script setup lang=\"ts\">\n// TODO: in script\n/* TODO: block in script */\n</script>\n\
        <template><!-- TODO: tpl --></template>\n<style>\n/* TODO: css in style */\n</style>\n";

    fn titles(name: &str, source: &str) -> Vec<String> {
        scan_titles(name, source).into_iter().map(|(_, title)| title).collect()
    }

    #[test]
    fn component_blocks_are_read_in_their_own_language() {
        for name in ["a.vue", "a.svelte", "a.html", "a.htm"] {
            let found = scan_titles(name, COMPONENT);
            let expected = [(2, "in script"), (3, "block in script"), (5, "tpl"), (7, "css in style")];
            assert_eq!(found, expected.map(|(line, title)| (line, title.to_string())), "{name}");
        }
    }

    #[test]
    fn comment_tokens_count_only_in_their_block() {
        let source = "<template>\n// TODO: text\n/* TODO: text */\n</template>\n\
            <script>\nconst a = \"// TODO: string\"\n</script>\n\
            <style>\n// TODO: not css\n</style>\n<style lang=\"scss\">\n// TODO: scss\n</style>\n<style lang='less'>\n// TODO: less\n</style>\n";
        assert_eq!(titles("a.vue", source), ["scss", "less"]);
    }

    #[test]
    fn unreadable_blocks_do_not_hide_the_blocks_after_them() {
        // A division, an open comment and an open template literal in scripts;
        // an apostrophe and an attribute over several lines in the markup.
        for script in ["const half = total / 2", "/* open", "const t = `open"] {
            let source = format!("<script>\n{script}\n</script>\n<!-- TODO: markup -->\n<style>\n/* TODO: style */\n</style>\n");
            assert_eq!(titles("a.vue", &source), ["markup", "style"], "{script}");
        }
        for markup in ["<p>don't</p>", "<p :class=\"{\n  a: b }\">", "<p>a ` b</p>"] {
            let source = format!("<template>\n{markup}\n</template>\n\n<script>\n// TODO: script\n</script>\n");
            assert_eq!(titles("a.vue", &source), ["script"], "{markup}");
        }
    }

    #[test]
    fn block_tags_are_recognized_as_html_does() {
        // On one line, in upper case, with `>` in an attribute, over several lines.
        assert_eq!(titles("a.html", "<p></p><script>/* TODO: one */</script><!-- TODO: two --><STYLE>/* TODO: three */</STYLE>\n"), ["one", "two", "three"]);
        assert_eq!(titles("a.vue", "<script\n  lang=\"ts\"\n  generic=\"T extends Record<string, X>\"\n>\n// TODO: typed</script>\n"), ["typed"]);
        // Not blocks: another element, a tag in an attribute, and a commented-out
        // one, whose text is part of the HTML comment.
        let source = "<scripted>\n// TODO: x\n</scripted>\n<!--\n<script>\n// TODO: y\n</script>\n-->\n<a title=\"<script>\">\n// TODO: z\n</a>\n";
        assert_eq!(titles("a.html", source), ["y"]);
        // Self-closed in a component; HTML ignores the slash.
        assert_eq!(titles("a.vue", "<script src=\"./a.ts\" />\n<!-- TODO: after -->\n"), ["after"]);
    }

    #[test]
    fn blocks_in_other_languages_are_read_as_markup() {
        let source = "<script type=\"text/template\">\n// TODO: text\n<!-- TODO: markup -->\ndon't\n</script>\n\
            <script type=\"module\">\n// TODO: module\n</script>\n<style lang=\"sass\">\n// TODO: sass\n</style>\n";
        assert_eq!(titles("a.html", source), ["markup", "module"]);
    }

    #[test]
    fn stylesheet_urls_are_not_comments() {
        let source = "// TODO: don't\na { background: url(//todo.example/a.png); } /* TODO: after url */\n";
        assert_eq!(titles("a.scss", source), ["don't", "after url"]);
        assert_eq!(titles("a.less", source), ["don't", "after url"]);
        assert_eq!(titles("a.css", "a { background: url(//x.example/*.png); }\n/* TODO: css */\n"), ["css"]);
    }

    #[test]
    fn divisions_and_simple_interpolations_are_read_on() {
        let cases = [
            ("a.js", "const half = total / 2;"),
            ("a.js", "const x = 10 / f(a) / b[0] / this.c;"),
            ("a.js", "const x = total /* all */\n  / 2;"),
            ("a.ts", "const t = `${count} of ${rows[0].size / 2} in ${f({ a: 1 })}`;"),
            ("a.ts", "const t = `a\n${b}\nc`, price = '${x} $(y)';"),
            ("a.py", "t = f\"{count} of {rows[0]:>{width}} {{x}}\""),
            ("a.py", "t = f\"{a // 2} {b!r}\""),
            ("a.py", "t = rf'{a}\\d' + F\"\"\"{b}\nc\"\"\""),
        ];
        for (name, code) in cases {
            let comment = if name.ends_with("py") { "#" } else { "//" };
            assert_eq!(titles(name, &format!("{code}\n{comment} TODO: after\n")), ["after"], "{code}");
        }
    }

    #[test]
    fn rust_strings_and_shifts_are_read_on() {
        let cases = [
            r#"let s = "${a} $(b) #{c} \\(d)";"#,
            r#"let s = format!("^\\({}\\)$", 1 << 2);"#,
            "x <<= 1;",
            "let s = \"one \\\n  // TODO: string\n  two\";",
            r#"let s = b"${"; let c = b'"';"#,
        ];
        for code in cases {
            assert_eq!(titles("a.rs", &format!("{code}\n// TODO: after\n")), ["after"], "{code}");
        }
    }

    #[test]
    fn regexes_that_close_on_their_line_are_read_past() {
        let cases = [
            "const r = /x/, s = 1 << 2;",
            r#"const r = /['"`]\/[/'\]"]\\/gi, s = a / b;"#,
            "if (/'/.test(a)) f(b, /`/u);",
            "if (f(a)) /'/.test(b);",
            "return /'/.test(a) && !/\"/.test(a);",
            "const f = (a) => /'/.test(a);",
            "const f = [.../'/.exec(a), ...await /'/];",
            "const x = a.default / b + a.if(c) / d; // '",
        ];
        for code in cases {
            assert_eq!(titles("a.js", &format!("{code}\n// TODO: after\n")), ["after"], "{code}");
        }
        assert_eq!(titles("a.js", "const r = /[/]/; // TODO: same line\n"), ["same line"]);
    }

    #[test]
    fn quotes_in_template_fields_are_read_past() {
        let cases = [
            "const t = `${a ? 'b' : \"c\"}`;",
            r"const t = `${a ? '}' : '\'`'} it's`;",
            "const t = `${a ? `'${b['c']}` : ''}`;",
            "const t = `${a.replace(/['`}]/g, '') / 2} it's`;",
        ];
        for code in cases {
            assert_eq!(titles("a.ts", &format!("{code}\n// TODO: after\n")), ["after"], "{code}");
        }
    }

    #[test]
    fn slashes_that_may_divide_or_start_a_regex_stop_reading() {
        let cases = [
            "x++ / 2; f('/');",
            "x-- / 2; f('/');",
            "x! / 2; f('/');",
            "} / 2; f('/');",
            "a < b > / 2; f('/');",
            "</b> f('/');",
            "'a' / 2; f('/');",
            "await (a) / 2; f('/');",
            "const r = /open",
            "const r = /[/];",
            "const r = /x\\",
            "const t = `${a /* b */}`;",
            "const t = `${'open}`;",
            "const t = `${a} ${/open}`;",
        ];
        for code in cases {
            assert!(titles("a.ts", &format!("{code}\n// TODO: after\n")).is_empty(), "{code}");
        }
    }

    #[test]
    fn text_in_strings_and_regexes_is_never_a_finding() {
        let cases = [
            ("a.js", "const u = a / b, s = '// TODO: string';"),
            ("a.js", "const r = /['\"`]/;\nconst s = `\n// TODO: template\n`;"),
            ("a.js", "if (x) /`/.test(y);\nconst s = `\n// TODO: template\n`;"),
            ("a.js", "return /`/.test(y);\nconst s = `\n// TODO: template\n`;"),
            ("a.ts", "const t = `${a}\n// TODO: template\n${b}`;"),
            ("a.ts", "const t = `${a ? `x` : y}\n// TODO: template\n`;"),
            ("a.ts", "const t = `${/}`/.test(a)}`;\nconst u = `\n// TODO: template\n`;"),
            ("a.ts", "const t = `${a ? 'b' : \"c\"}\n// TODO: template\n`;"),
            ("a.ts", "const t = `${a ? '// TODO: string' : ''} // TODO: template`;"),
            ("a.ts", "const t = `${a ? `${b}\n// TODO: template\n` : ''}`;"),
            ("a.js", "const r = /[/]/* TODO: regex */;"),
            ("a.js", "const r = /\\// TODO: regex/;"),
            ("a.rs", "let s = \"${a} // TODO: string\"; let t = \"\\\\(b) /* TODO: string */\";"),
            ("a.py", "t = f\"{a} # TODO: string\""),
            ("a.py", "t = f\"{d[\"a\"]} # TODO: string\""),
            ("a.py", "t = f\"\"\"{a}\n# TODO: string\n\"\"\""),
        ];
        for (name, code) in cases {
            assert!(titles(name, &format!("{code}\n")).is_empty(), "{code}");
        }
    }

    #[test]
    fn unread_parts_are_reported_with_the_line_they_start_on() {
        let cases: [(&str, &str, &[usize]); 12] = [
            ("a.js", "const half = a / 2;\n// done\n", &[]),
            ("a.js", "let a;\nconst r = /[/;\nlet b;\n", &[2]),
            ("a.ts", "let a;\nconst t = `${a ?\n  'b' : 'c'}`;\n", &[2]),
            ("a.py", "a = 1\nt = f\"{d['a']}\"\n", &[2]),
            // A literal that never closes hides what follows its opening.
            ("a.ts", "let a;\nconst t = `open\nlet b;\n", &[2]),
            ("a.py", "\"\"\"open\nx = 1\n", &[1]),
            ("a.ts", "const t = `closed\n`;\n", &[]),
            ("a.vue", "<p>don't</p>\n<script>\nconst r = /[/\n</script>\n<style>\na { b: c }\n</style>\n", &[1, 3]),
            ("a.vue", "<script>\nconst r = /[/\n</script>\n<p>don't</p>\n", &[2, 4]),
            ("a.html", "<p></p>\n<script\n  type=\"module\n", &[2]),
            ("a.md", "It's text\n", &[1]),
            ("a.rs", "let a;\nlet s = \"open\n// TODO: x\n", &[2]),
        ];
        for (name, source, lines) in cases {
            let dir = tempfile::tempdir().unwrap();
            let file_path = dir.path().join(name);
            std::fs::write(&file_path, source).unwrap();
            let mut scanner = Scanner::new(dir.path().to_path_buf());
            scanner.scan();
            let expected: Vec<PartialFile> = if lines.is_empty() { Vec::new() } else { vec![PartialFile { file_path, lines: lines.to_vec() }] };
            assert_eq!(scanner.partial_files(), expected, "{source}");
        }
    }
}
