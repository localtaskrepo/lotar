# lotar scan

Turns TODO/FIXME/BUG style comments into real tasks (or keeps their anchors fresh) without leaving your editor. Point it at a repo, filter the languages you care about, and decide whether the findings should update source files or stay in dry-run mode.

## Quick Start

```bash
# Crawl the current repo
lotar scan

# Limit the run to a directory and specific extensions
lotar scan app --include ts --include tsx

# Only touch files changed in git
lotar scan --modified-only

# Preview edits before writing any anchors
lotar scan --dry-run --detailed --context 2
```

## Scan UI

Use the Scan page in the web UI (`/scan`) to preview results, inspect code references, and apply
targeted actions from a dry run. The UI mirrors the CLI flags (paths, include/exclude extensions,
modified-only, strip attributes, and re-anchor), but lets you pick individual findings to apply. On a [hub](serve.md#hub), pick a project first: the scan runs in
that project's repository.

`lotar scan [PATH ...]` accepts zero or more paths. With none, it scans the current folder and the folders below it, so run it from the repository root to cover the whole repository.

## When to reach for scan

| Need to… | Command | Notes |
| --- | --- | --- |
| Turn TODO comments into LoTaR tasks | `lotar scan src` | Writes tasks, inserts IDs beside the comments, and adds code references to the task file. |
| Clean up anchors after refactors | `lotar scan --reanchor` | Also removes dead anchors whose file is gone or no longer mentions the ID; preview with `--dry-run`. |
| Limit noise to active work | `lotar scan --modified-only` | Scans only files `git status` reports as changed or new (new folders included), still applying `--include`/`--exclude` and ignore files; falls back to a full scan outside a repo or when git fails. |
| Feed results into tooling | `lotar --format json scan --include rs` | See [JSON output](#json-output) for the fields. |
| Work in another workspace | `lotar scan --tasks-dir /path/to/.tasks ...` | Shares precedence with other commands plus `LOTAR_TASKS_DIR`. |

## Scope & filters

- Multiple paths are processed sequentially and merged in `file:line` order.
- `--include <ext>` and `--exclude <ext>` accept extensions with or without the leading dot (`rs` or `.rs`, repeatable). Excludes win when both are provided.
- Hidden files and directories obey `.lotarignore`. If none exist, LoTaR falls back to `.gitignore`, `.ignore`, and git exclude files.
- Use shell globs or per-language `--include` pairs to keep scans tight inside large monorepos.

## Output & detail levels

- `--format text|table|markdown|json` behaves exactly like other commands (table/markdown fall back to text today).
- `--detailed` switches from compact summaries to a file/line header plus the matched comment; pair with `--context <N>` for surrounding lines.
- `--dry-run` stops before writing task files or editing source, letting you inspect the findings. It reports invalid attributes like a real run does.
- JSON changes rendering only: `lotar --format json scan` applies changes just like text output. Add `--dry-run` for a JSON preview.
- Verbose logging (`--log-level debug` or `--verbose`) shows which files were skipped, ignores applied, and whether anchors were rewritten.

Sample text output (`--dry-run`):

```
ℹ️  Scanning . for TODO comments...
ℹ️  Found 2 TODO comment(s):
  📄 app/main.rs:42
    - // TODO: Implement error handling for network requests
    + // TODO (AUTH-NEW): Implement error handling for network requests
  📄 app/utils.rs:128
    - // FIXME: This function is too complex, needs refactoring
    + // FIXME (AUTH-NEW): This function is too complex, needs refactoring
```

When a comment moved, scan names the ticket's reference with its old and new place. Nothing is printed for references that are up to date:

```
ℹ️  Moved reference of AUTH-12: app/main.rs#42 → app/main.rs#57
```

With `--dry-run` the line starts with `Would move reference of`.

### Failed lines and exit code

A TODO comment scan can't process (an attribute the project doesn't allow, a read-only file) stays unchanged and gets no task. Scan reports its file, line and reason, then goes on with the other comments, moved references and mentions:

```
❌ src/a.rs:2: Priority 'zzz' is not enabled for this project. Valid priorities: Low, Medium, High
```

At the end `lotar scan` exits with code 1 if any line or reference update failed, with `--dry-run` too, and 0 otherwise. Fix the reported comments and run it again: finished comments already carry their key. The REST scan judges each line by the same rules and answers with `status: "partial"`.

### Files read only in part

Where scan can't tell code from a string or a regex, it stops reading that file (in Vue, Svelte and HTML that block), so a TODO further down may be missing. One line at the end says how many files that concerns:

```
ℹ️  3 file(s) read only in part, a TODO in the rest may be missing (--detailed lists them).
```

`--detailed` lists each of them with the line where reading stopped (`src/parse.ts:12`), and with several lines when several parts were not read (`src/App.vue:3, 40`). For a string that never closes it is the line where the string opens. The exit code and `status` don't change. The Scan page shows the same count and list, and `lotar verify` reports each file as a [warning that never blocks](./verify.md#what-it-checks).

### Files scan can't read

Scan reads UTF-8. It finds no TODO in a source file in another encoding (Latin-1, UTF-16) or without read permission, and changes neither that file nor the code references tickets have to it, also with `--reanchor`. One line at the end says how many files that concerns:

```
ℹ️  2 file(s) could not be read, their TODOs are missing (--detailed lists them).
```

`--detailed` lists each of them with the reason (`src/old.c: not valid UTF-8`). The exit code and `status` don't change, and the other files are processed as usual. Files scan ignores (`.lotarignore`, `--exclude`, unsupported types) are not counted. The Scan page shows the same count and list, and `lotar verify` reports each file as a [warning that never blocks](./verify.md#what-it-checks). To have such a file scanned, save it as UTF-8 or make it readable.

### JSON output

`lotar --format json scan` prints one object, also when lines failed:

| Field | Content |
| --- | --- |
| `status` | `ok`, or `partial` when a line or reference update failed |
| `dry_run` | `true` for a preview that wrote nothing |
| `count` | Number of findings |
| `summary` | How many findings have each `status`: `created`, `updated`, `skipped` and `failed` |
| `findings` | One entry per TODO comment: `file` (the same path as in the ticket's [code reference](#inline-metadata-and-anchor-hygiene), also in the lists below), `line`, `title`, `key` (the ticket key already on the line, or `null`), `annotation`, `status` ([below](#finding-status)), `task_id` (the created task or the existing one, or `null`) and `message` (why it failed or was skipped, or `null`) |
| `warnings` | Reference updates that failed after the findings were processed |
| `partial_files` | One entry per [file read only in part](#files-read-only-in-part): `file` and `lines`, the line numbers where reading stopped. The REST scan leaves the field out when there are none |
| `unread_files` | One entry per [file scan can't read](#files-scan-cant-read): `file` and `reason`. The REST scan leaves the field out when there are none |

#### Finding status

| `status` | Meaning |
| --- | --- |
| `created` | The comment got a new ticket |
| `updated` | The comment names a ticket and that ticket's code reference changed: it was added or moved to the comment's line |
| `skipped` | Nothing changed. The ticket's reference is up to date (`task_id` names the ticket, `message` is `Reference is up to date`), the key has no local ticket, or `scan.enable_mentions` is off |
| `failed` | The comment could not be processed; `message` says why |

With `--dry-run` each comment gets the status the real run would give it, and nothing is written. The REST scan uses the same statuses, also for plain mentions of a ticket key, which it lists as entries of their own. Each entry has a `comment`, the number of its comment on the line, counting from 1. A request's `targets` pick findings by `file`, `line` and `comment`; without `comment`, a target covers every comment on its line.

## Inline metadata and anchor hygiene

- Inline `[key=value]` attributes on the comment are parsed when no ticket ID exists. Recognized keys: `assignee`, `priority`, `type`, `effort`, `due`/`due_date`, `tag`/`tags` (several tags with commas: `[tags=infra,login]`). Unknown keys become custom fields. Every value must be valid for the project, as with `lotar add`: `due` takes the [due date formats](./due-date.md#supported-date-formats) and is stored as a date (`due=tomorrow` too). A comment whose `due` can't be read, or with a priority the project doesn't have, gets no ticket and is reported as a [failed line](#failed-lines-and-exit-code).
- The ticket's type is the signal word when that is one of the project's issue types, in any letter case: `// BUG: x` creates a Bug, `// chore: x` a Chore. `[type=...]` in the comment wins over the word. Any other word (`TODO`, `FIXME`, or `BUG` in a project without that type) gives the project's default type. Comments that already carry a ticket ID don't change that ticket's type.
- The ticket's title is the comment's text after the signal word and its separator (`:`, `,`, `-`), without its `[key=value]` blocks, whether or not `scan.strip_attributes` keeps them in the source. Other brackets (`[not metadata]`, `arr[0]`) stay. The separator may also follow the blocks: `TODO [tag=ui]: fix y` gets the title `fix y`. A comment with no other text gets the title `TODO in <file>:<line>`. The findings a scan lists (JSON output, REST, Scan page) show the comment's text as written, and titles of existing tickets don't change.
- Mixed time/point effort values are rejected. Supported units include minutes/hours/days/weeks (`1h 30m`, `90m`) or points (`3pt`).
- `--strip-attributes <true|false>` overrides `scan.strip_attributes` to decide whether parsed `[key=value]` blocks stay in the matched comment after LoTaR injects the new ID. Brackets in surrounding source syntax are not metadata and are preserved. A removed block takes the spaces next to it along: one space stays before following text or a closing `*/` or `-->`, none at the line's end or before a `:` or `,` right behind the block (`TODO [tag=ui]: x` becomes `TODO (ABC-1): x`).
- Each task receives a bidirectional reference entry: `code` anchors look like `path/to/file.rs#118`, with the path relative to the repository root, whatever folder scan runs in ([which repository counts](#which-repository-counts)). Existing anchors are refreshed whenever scan spots a known ID, even if no new TODOs are added.
- With `scan.enable_mentions` on (the default), bare known-ID mentions in comments — lines carrying an existing ticket key without any signal word — are tracked through the same anchor refresh. Mentions never create tasks: unknown or external ticket keys are skipped, mention tracking never rewrites source text, and keys inside quoted strings or executable code do not count because discovery shares the same quote-aware comment recognizer.
- Anchor refresh replaces stale locations only within the intended file, retaining repeated live hits, other-file references, links, and metadata on mixed reference entries. Every CLI scan repairs drifted anchors (moved lines, simple git renames), and `--dry-run` lists them without writing; when scan paths are given, only anchors under those paths are touched.
- `--reanchor` additionally removes dead anchors: the anchored file no longer exists (and was not renamed) or no longer mentions the task ID in any comment. Anchors at live mentions in any file are kept, and links, repository files, attachments and Jira/GitHub references are never removed; on a mixed reference entry only the `code` value is cleared. With `--dry-run`, scan also lists what it would remove. The REST scan (`POST /api/scan/run`) applies the same pass only when `reanchor: true`.
- In a file scan reads only in part (it stops at a [literal it can't parse](#signal-words--supported-files)), an anchor stays as it is while the unread rest contains the task ID, in a comment or not. It moves only when a comment scan did read mentions the ID nearer to the anchor and has no anchor yet. When the unread rest doesn't contain the ID either, the rules above apply. This holds for every scan, `--reanchor` or not, and for the REST scan.
- Only scan-managed anchors (single-line `path#N` entries that scan wrote) are moved or removed. Code references attached on purpose (with `lotar task reference add code`, the REST/MCP reference tools, or the task panel) are never relocated or pruned: ranges (`path#A-B`), path-only references, and any reference with a `reference_added` history record stay exactly as written.
- Source edits are validated before creating a task and written by atomic replacement, preserving file permissions. Read-only files and symlinks are rejected. If a source write or reverse-reference update fails, scan reports that line as failed and attempts to remove the newly created task; rollback failures are included in the error. Completed earlier entries are not rolled back, and task-creation side effects such as configuration or automation are not transactional.
- Replacements are fully prepared before a final source-content check and rename. Cooperating scans serialize that check and rename: Unix uses source/replacement inode locks and reopens stale inodes after a concurrent rename; other platforms use persistent per-path locks in the user cache. Source locks are separate from task-storage locks, and scan removes only its own staging file. A non-locking editor can still write in the small interval between the final comparison and rename; this is not an atomic compare-and-swap against arbitrary editors.
- Bare relative file paths such as `lotar scan main.rs` work like `lotar scan ./main.rs`.

### Which repository counts

A code reference counts from the root of one repository, also for files in a repository inside it (a submodule or a nested clone). `--reanchor` looks references up from the same root.

| Scan | Paths count from |
| --- | --- |
| Run inside a repository | The root of that repository: from the outer root, `vendor/sub/a.ts`; run inside `vendor/sub`, `a.ts`. A git worktree is a repository of its own here, also one inside the main checkout |
| `--tasks-dir` names tasks in a repository inside the current one | The root of the tasks' repository; its other files count from the current repository |
| `--tasks-dir` from outside any repository | The root of the tasks' repository |
| Run outside any repository, and the tasks are in none either | For files in the repositories below it, the folder that holds the tasks folder: with `w/.tasks` and the repository `w/api`, `api/a.ts` |
| REST scan and Scan page | The root of the repository of the project's tasks, else the folder that holds the tasks folder as above, whatever folder the server runs in |

A file in any other repository gets the path that leads to it from the root of the tasks' repository, else from the folder that holds the tasks folder: with `w/.tasks` in no repository, a scan of `w/api` run inside `w/web` saves `api/a.ts`, and one of a repository beside `w` saves `../other/a.ts`. If that path would name another file from the current repository, it counts from there when it then leads to the file from both places; else it is absolute. A file in no repository keeps the path as given.

When a file outside the tasks' repository would get the same path as another file, it counts from the root of the tasks' repository, for example `../../a.ts`. When a reference fits more than one of these places (or the current folder), `--reanchor` looks in each and removes it only when none has the ID. A scan of given paths keeps it unless the paths cover all these places, as the comment may have moved outside them; `--reanchor` without paths removes it.

## Signal words & supported files

Default (case-insensitive) triggers: **TODO**, **FIXME**, **HACK**, **BUG**, **NOTE**, plus the project's issue types (Feature, Bug, Chore, Epic by default) while `scan.enable_ticket_words` is on (the default).

- Issue-type words (including **BUG**) match when followed by `:`, `(`, `[`, or a space-preceded dash (`Feature: x`, `Bug (ABC-1): x`, `Bug [priority=high] x`, `Bug - x`), or in ALL CAPS (`// BUG crashes on empty input`). Ordinary sentences such as `// Feature flags are read once` are left alone.
- **TODO**, **FIXME**, **HACK**, and custom `scan.signal_words` that are not issue types match in any case with or without punctuation (`// todo fix this`).
- **NOTE** needs a colon or a parenthesis (`NOTE: ...`, `NOTE(ABC-1): ...`), so prose such as `// Note that ...` is left alone.
- No signal word matches when `-` or `!(` follows it directly (`Bug-free`, `TODO-list`, `todo!()`).

Shapes that match:

- `WORD: message`
- `WORD (ABC-123): message` – captures an existing ID so only the anchor is updated.
- `WORD: message [assignee=@me] [priority=high] [tags=infra,login]`

LoTaR understands any language that uses common comment tokens (`//`, `#`, `--`, `;`, `%`, `/* */`, `<!-- -->`). Out of the box it reads files with these extensions, in any letter case:

| Comments | Extensions |
| --- | --- |
| `//` and `/* */` | `.rs`, `.go`, `.java`, `.js`, `.mjs`, `.cjs`, `.jsx`, `.ts`, `.mts`, `.cts`, `.tsx`, `.c`, `.h`, `.cpp`, `.cc`, `.cxx`, `.hpp`, `.cs`, `.scala`, `.groovy`, `.swift`, `.dart`, `.kt`, `.kts` (Kotlin), `.scss`, `.less` |
| `/* */` | `.css` |
| `//` | `.php`, `.fs` (F#), `.pas` (Pascal) |
| `#` | `.py`, `.rb`, `.sh`, `.bash`, `.zsh`, `.fish`, `.mk`, `.dockerfile`, `.containerfile`, `.pl`, `.pm` (Perl), `.r`, `.ex`, `.exs` (Elixir), `.ps1`, `.nim`, `.yaml`, `.yml`, `.toml`, `.hcl`, `.tf`, and the files Makefile, Dockerfile, Containerfile and Justfile |
| `--` | `.lua`, `.hs`, `.elm`, `.sql` |
| `;` | `.clj`, `.cljs` (Clojure), `.scm` (Scheme), `.rkt` (Racket), `.lisp` (Common Lisp), `.ini` |
| `%` | `.erl` (Erlang), `.tex` |
| `<!-- -->` | `.html`, `.htm`, `.xml`, `.vue`, `.svelte`, `.md`, `.markdown` |

`.m` is not supported: it is both MATLAB and Objective-C, whose comments differ. Scan doesn't mention files it doesn't support.

`--include` and `--exclude` take an extension from the table, or for these languages also the name, which stands for all their extensions: `kotlin`, `perl`, `elixir`, `erlang`, `clojure`, `fsharp`, `scheme`, `racket`, `commonlisp`, `pascal`.

In most languages a comment token outside a string starts a comment anywhere, also right after code (`x = 1#TODO: y` in Python, Ruby and TOML). In these it depends on what stands before the token:

- **Shell** (also zsh, fish, Makefile, Dockerfile and Justfile) and **PowerShell:** `#` starts a comment only at the start of a line, after a space or tab, or after `;`, `&`, `|`, `(` or `)`. So `$#`, `${a#b}`, `${a%% #*}` and `http://x/#y` hold no comment, and neither does an escaped space (`a\ #b`) or a word that goes on after `$(...)` (`$(base)#y`). PowerShell also takes one after `{`, `}` and in `<# ... #>`. In a Makefile `a#b` is not read as a comment, although make does.
- **YAML:** `#` only at the start of a line or after a space or tab.
- **INI:** `;` only at the start of a line or after a space or tab (`p=a;b` holds none).
- **TeX:** not `\%`. **Lisp languages:** not `\;`. **Perl:** not `$#`. **Erlang:** not `$%`.

Vue, Svelte and HTML files are read block by block:

- `<script>`: the comments of JS/TS (`//`, `/* */`).
- `<style>`: those of CSS (`/* */`), with `lang="scss"` or `lang="less"` also `//`.
- Everywhere else, and in a block of another language (`type="text/template"`, `lang="sass"`): `<!-- -->` only. A `// TODO` in template text is not a finding.

A block ends at its end tag, so one that scan can't read to its end (see below) doesn't hide the blocks after it. After markup it can't read, such as an apostrophe in text, scan goes on at the next `<script>` or `<style>` tag that starts a line.

A comment is a finding when its text starts with a signal word, after a repeated comment token (`;;`, `%%`, `##`), doc-comment markers (`///`, `//!`, `/**`), `*` and list dashes: `;; TODO: x`, `/// TODO: x` and `// - FIXME: y` are findings, while prose such as `// This is not a bug` is not. If one finding cannot be edited safely, `lotar scan` reports it as failed and goes on with the others. A line may hold several comments (`f(a /* TODO: x */, b /* TODO: y */)`): each is a finding of its own, with its own ticket, key, attributes and [status](#finding-status). Inserting a key changes only that comment; every line keeps its own ending (`\r\n` or `\n`).

Discovery and edits share a conservative, quote-aware lexical recognizer, not a full language parser. Comment delimiters inside single/double-quoted strings, escaped quotes, triple-quoted strings, simple backtick literals, JS/TS regexes, and Rust raw strings are not scan comments. Metadata and existing ticket IDs come only from the established comment segment.

- **Rust:** a string may run over several lines, and `${`, `$(`, `#{` and `\(` in it are plain text. A `'` only opens a char literal (`'x'`, `'\n'`); lifetimes such as `<'a>` and `&'static` do not.
- **JS/TS `/`:** after a name, a number, `)` or `]` it is a division. Where an expression starts (after `=`, `(`, `,`, `=>`, a keyword such as `return`, or the head of an `if (...)`) it opens a regex, which scan reads past when it closes on its line. Anywhere else, such as after `}`, `x++`, `x!` or in a JSX tag, it is ambiguous.
- **JS/TS template literals** are read as strings when each `${...}` field ends on its line. A field may hold strings, regexes and other template literals, but no comment.
- **Kotlin:** a `"""` string has no escapes. A string with a `${...}` field is ambiguous; one with `$name` is not.
- **Perl:** `q`, `qq`, `qw`, `qr` and `m` with their own delimiters are read past when they close on their line. `/` in code, `s`, `tr` and `y`, `=pod` and `__END__` are ambiguous.
- **Elixir and Erlang:** `?"` and `$"` are characters and open no string. Sigils (`~s(...)`) and `#{...}` fields in Elixir strings are ambiguous.
- **Clojure, Scheme, Racket, Common Lisp:** only `"` opens a string, and `\"` is a character.
- **F#:** `'` opens only a character (`'x'`), not a type parameter such as `'a`.
- **Python f-strings** are read as strings when each `{...}` field ends on its line and holds no quote or backslash.

Other or ambiguous literal forms (including other interpolation, heredocs, regexes that don't close on their line, and unterminated ordinary quotes) stop further discovery in that source (in Vue, Svelte and HTML: in that block) rather than risk changing executable literals. This can miss later real comments; scan [reports those files](#files-read-only-in-part).

Tweak the vocabulary via:

- `LOTAR_SCAN_SIGNAL_WORDS="TODO,FIXME,DEBT"`
- `scan.signal_words` in `.tasks/config.yml`, `.tasks/<PROJECT>/config.yml`, or `~/.lotar`
- `scan.ticket_patterns` to add regex capture groups for custom ticket IDs. [Keys recognized without a pattern](#recognized-ticket-keys) don't need one; add patterns for the keys of another tracker that look different (`#123`, `abc-12`).
- `scan.enable_ticket_words` / `scan.enable_mentions` to control triggers and bare-key mentions: ticket keys never create tasks, and with mentions enabled (default) bare known-ID comments only anchor existing tasks

### Recognized ticket keys

A comment that carries a ticket key gets no new ticket. Without `scan.ticket_patterns`, `lotar scan` and `lotar verify` recognize:

- **The keys of every project in the workspace**, whatever its prefix looks like: `A-1`, `2FA-1`, `ÉTÉ-1`, `MY_APP-1`. The letter case must match the project's prefix. A match inside longer text is not a key: with a project `2026`, the date `2026-12-27` isn't one.
- **Any key with two or more uppercase letters and digits before the number**, starting with a letter, whether or not the project exists here: `PL-1`, `ABC-OPS-12` (the full hyphenated prefix, never just `OPS-12`). Keys of another tracker are left alone this way.

Other text, such as `3-4` or `X-1` without a project `X`, is not a key. `[ticket=KEY]` takes the same keys, in any letter case. If a comment holds several keys, `[ticket=KEY]` wins, then the first key from the list above, then `scan.ticket_patterns`.

## Configuration cheat sheet

| Setting | Where | Notes |
| --- | --- | --- |
| `scan.strip_attributes` | `.tasks/config.yml`, project config, or CLI flag | CLI > env > project > home > global > defaults (drop the project layer when the command is global). |
| `LOTAR_SCAN_SIGNAL_WORDS` | Environment | Comma-separated list; overrides home, global and project config. |
| `scan.signal_words` | Home/global/project | Extend/replace the trigger words per scope. |
| `scan.enable_mentions` | Config | When true (default) bare IDs in comments add anchors to existing tasks without creating tasks; unknown or external IDs are skipped. |
| `scan.enable_ticket_words` | Config | When true (default) the project's issue types (and `BUG`) act as triggers when followed by `:`, `(`, `[`, a space-preceded dash, or in ALL CAPS (never before `-` or `!(`). |

Example snippets:

```yaml
# ~/.lotar
scan:
  signal_words: [TODO, FIXME, DEBT, IDEA]
  strip_attributes: true
  enable_ticket_words: true
  enable_mentions: true
  ticket_patterns:
    - "[A-Z]{2,}-\\d+"
```

```yaml
# .tasks/MYPROJ/config.yml
scan:
  signal_words: [TODO, BUG, PERF]
```

## Troubleshooting

| Symptom | Fix |
| --- | --- |
| Comments are ignored | See whether the file was [read only in part](#files-read-only-in-part) or [not at all](#files-scan-cant-read) with `--detailed`. Confirm the file type is [supported](#signal-words--supported-files): `--include` only narrows the scan to supported types, it can't add new ones. |
| Anchors stay stale after refactors | Run `lotar scan --reanchor` from the repo root so LoTaR can locate renamed files and drop anchors that no longer point at a mention. |
| Inline attributes remain in code | Set `--strip-attributes=true` or enable `scan.strip_attributes` in config. |
| Scan feels slow on huge monorepos | Provide explicit paths (e.g., `lotar scan packages/auth`) and keep the default limit of languages by pairing `--include` filters with `.lotarignore`. |

See also: [Configuration Reference](./config-reference.md), [Resolution & Precedence](./precedence.md), and [list](./list.md) for ways to review the tasks you just created.
