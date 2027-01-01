# lotar comment

Add, list, edit, delete or restore comments for a task. Supports positional text, message flag, file input, or stdin. If no text is provided, the command lists existing comments.

## Usage

```bash
lotar comment <TASK_ID> [TEXT]
lotar comment <TASK_ID> -m|--message <TEXT>
lotar comment <TASK_ID> -F|--file <PATH>
lotar comment <TASK_ID> <TEXT> [--commit "<SHA>[: WHAT]"]... [--dropped "<SHA>[: WHY]"]... [--check "<CMD>=<RESULT>[: REASON]"]... [--next <STEP>]...

# Alias
lotar c <TASK_ID> [TEXT]

# Alternate form
lotar task comment <TASK_ID> [TEXT]

# Ask a question with options; answer it
lotar comment <TASK_ID> [TEXT] --question <QUESTION> --option "<key>: <label>"... [--set "<key>:<field>=<value>"...] [--recommend <key>] [--multiple] [--no-other]
lotar comment <TASK_ID> --answer [<keys>] [--to <DATE>] [NOTE]

# Report a review's verdict
lotar comment <TASK_ID> --review pass|block [--commit <SHA>] [--finding "<finding>"...] [--blocker "<finding>"...] [SUMMARY]

# Edit, delete (withdraw a question) or restore a comment, by its number or date
lotar comment <TASK_ID> --edit <N|DATE> <TEXT>
lotar comment <TASK_ID> --delete <N|DATE>
lotar comment <TASK_ID> --restore <N|DATE>
lotar comment <TASK_ID> --deleted
```

- `-F -` reads the comment from stdin, and so does a lone `-` as TEXT. A file that can't be read is an error (exit 1), never a silent listing.
- An empty text (nothing, or only spaces and line breaks) given as TEXT, `-m`, `-F <file>`, `-F -` or `-` is an error too (exit 1, also with `--dry-run`): `The comment on AUTH-1 was not saved: its text is empty.` So a script whose variable, file or heredoc came out empty notices. Leave the text out to list the comments, or with `--question` to ask the question alone.
- If neither TEXT, -m, nor -F are provided, the command reads from stdin when piped and data arrives within a moment; otherwise (a terminal, or a pipe that stays silent, as in many agent and CI harnesses) it lists existing comments for the task right away. An empty pipe without `-F -` or `-` lists them too.
- Give the text one way: TEXT, -m/--message or -F/--file. More than one of them (also `-m <text> -`) is an error (exit 1) with a hint, so no text is silently dropped.
- TEXT that starts with a dash and contains a space, such as a list item, is saved as given. Where it could be a short option with its value (`"-F is ignored"`, `"-m is ignored"`) it is refused; pass it with `-m "<text>"` or after `--`. `-m"two words"`, without a space after `-m`, is the message option.
- `--question`, `--option`, `--set`, `--recommend`, `--finding` and `--blocker` take a value that starts with a dash too (`--option "-1: unlimited"`). A value that is itself an option needs `=` (`--question=--option`).

## Examples

```bash
# Positional text
lotar comment 1 "Investigated and will fix tomorrow"

# Message flag (shell-safe)
lotar comment 1 -m "Re-tested with latest build; still failing"

# Text that starts with a dash
lotar comment 1 "- first point"
lotar comment 1 -m "-F is ignored"

# From file
lotar comment 1 -F notes/update.txt

# From stdin (multiline)
printf "Line 1\nLine 2\n" | lotar comment 1

# JSON output
lotar --format json comment 1 -m "First note"

# Hand-off report: the text is the summary
lotar comment DEV-12 "Report comments work in CLI, MCP and REST" \
  --commit "5b7385dc: DEV-12 Report comments" \
  --check "npm test=passed" \
  --check "npm run smoke=not_run: no browser in the sandbox" \
  --next "review agent checks the UI"

# List existing comments (no text provided)
lotar comment 1
lotar --format json comment 1
lotar task comment 1
```

Example JSON response:
```json
{
  "status": "success",
  "action": "task.comment",
  "task_id": "AUTH-1",
  "comments": 3,
  "added_comment": {
    "date": "2025-08-19T10:30:42Z",
    "author": "alice",
    "text": "First note"
  }
}
```

Example JSON list response (when no text is provided):
```json
{
  "status": "ok",
  "action": "task.comment.list",
  "task_id": "AUTH-1",
  "comments": 0,
  "items": []
}
```

## Questions and answers

A question comment carries options the reader answers by choosing one, in the web UI by clicking (the Comments tab, board cards and the Tasks list show open questions) or with `--answer`. Use it instead of asking "A, B or C?" in prose. With two or more questions on a ticket, the Comments tab says how many are answered ("2 of 3 questions answered"; a withdrawn question counts in neither number).

```bash
# Ask; choosing "fix" assigns the ticket to the @fix agent and reopens it
lotar comment AUTH-1 --question "Rework or close?" \
  --option "fix: Rework with @fix" --set "fix:assignee=@fix" --set "fix:status=Todo" \
  --option "close: Close as WontDo" --set "close:status=WontDo" \
  --recommend fix

# Give the background with the question: saved as a comment before it
lotar comment AUTH-2 -m "The migration takes 5 minutes; logins fail while it runs." \
  --question "Go?" --option "a: Yes" --option "b: No"

# Answer a question once, in one of these three ways.
# The last open question by its key, with a note:
lotar comment AUTH-1 --answer fix "Keep the old endpoint"

# Or in your own words instead of an option:
lotar comment AUTH-1 --answer -- "Ask me again next week"

# Or relay an answer given elsewhere, e.g. by the agent that read it in an inbox ticket, as the answerer:
LOTAR_DEFAULT_REPORTER=mallox lotar comment AUTH-1 --answer fix --via INBOX-12 --relayed-by staff

# Tasks with an open question
lotar list --has question
```

- `--option "<key>: <label>"` adds an option; keys are letters, digits, `-` and `_`. `--recommend <key>` marks one, `--multiple` lets the reader choose several (`--answer a,b`), `--no-other` allows only the options.
- A comment text given with `--question` (TEXT, `-m`, `-F` or piped stdin) is the background: it is saved as its own comment, right before the question. `--commit`, `--dropped`, `--check` and `--next` go on that comment; without a text they are refused. Both comments are saved in one write or neither is, and `on.commented` rules see each once, in order. The text output names both (`Comment #3 and question #4 added to AUTH-1 (4 total)`); in JSON `added_comment` is the question, as when it is asked alone, and `background_comment` the text. `--dry-run` with a text shows both and saves neither; it does not apply to a question alone. REST takes the background as `background: { text, report? }` next to `question`; MCP clients add it as a comment of its own first.
- `--set "<key>:<field>=<value>"` sets a field when that option is chosen, as an automation `set:` does: `status`, `assignee`, `reporter`, `priority`, `type`, `due_date`, `effort` or `tags` (comma-separated; replaces the tags). An empty value clears the field: `--set "free:assignee="`, in a rule, REST or MCP also `null` (`set: { assignee: null }`). This works for `assignee`, `reporter`, `due_date`, `effort` and `tags`; every ticket has a `status`, `priority` and `type`, so an empty value for one of them is refused when you ask. A field the option leaves out stays as it is. When several chosen options (`--multiple`) set the same field, the ticket gets the `tags` of all of them, each once, and an option with empty `tags` adds none; of any other field, the last chosen option's value wins, also an empty one. The order is that of the question's options, not of the answer. A relative `due_date` such as `+3d` counts from the day of the answer. Options only set fields; they never run commands or start anything else. Unknown fields and values the project does not allow, such as a tag outside `issue.tags`, are refused when you ask and again when you answer, as is an `assignee` or `reporter` that isn't an [accepted name](./assignee.md#accepted-assignee-formats).
- A question whose text and option keys equal those of a question still open on the ticket is not posted: a retried or parallel job asking again leaves one question. The command succeeds (exit 0), says `Not posted: AUTH-1 has this question open since <DATE>`, and its JSON result has `"status": "skipped"` and the open question's date in `open_question`. A background given with it is not saved either, and the text output says so. Labels, `--set` and `--recommend` don't count; a different question, or one asked again after it was answered or withdrawn (`--delete`), is posted, so several different questions can be open side by side. A rule's question, MCP `task_comment_add` and `POST /api/tasks/comment` do the same (MCP: `"status": "skipped"`, REST: `"skipped": true`, both with `open_question`).
- `--answer <keys>` answers the newest open question, or the one asked at `--to <DATE>` (its comment date, or a unique start of it). Without keys, the comment text is a free-text answer. A question is answered once.
- A relayed answer, one the answerer gave elsewhere and someone else posts, names where it came from with `--via <SOURCE>` (an inbox ticket, a thread) and who passed it on with `--relayed-by <NAME>`. Neither flag changes the author: as for any comment, it is whoever runs the command ([Identity & Users](./identity.md)), so a relayer under its own name becomes the author. To make the answerer the author, run the command as them: `LOTAR_DEFAULT_REPORTER=mallox` in front of it, or `--config default.reporter=mallox`; either wins over the name an agent job sets. The text ends with `(Relayed by staff from INBOX-12)`, and the web UI's answer line reads `mallox · answered <date> · relayed by staff from INBOX-12`, so it doesn't read like the answerer's own click. An answer with neither was given here.
- The answer applies the chosen options' fields as an update by the comment's author, recorded in history under their name; `on.updated`/`on.assigned` rules fire as for any change, then `on.commented` rules see the answer (`comment: { answer: fix }`, `${{comment.choice}}`; see [Automation](./automation.md#comment-conditions)).
- Ask several questions as separate question comments rather than one question that packs several decisions. A rule with `current: { questions: { open: 0 } }` fires only on the answer that closes the last open one ([Automation](./automation.md#comment-conditions)).
- The answer and its option fields are saved together. A rejected field update leaves the question open so you can retry.
- The comment's `text` keeps the question with its options, or the answer with its labels, in prose, so `lotar show`, older lotar versions and agents reading the YAML see everything. `lotar comment <ID>` and `lotar show` mark a question no answer points to as `[open question]`.
- The stored comment adds `question: { options: [{key, label, set?}], recommended?, multiple?, other? }` or `answer: { to, choice?, note?, via?, relayed_by? }`; REST (`POST /api/tasks/comment`) and MCP (`task_comment_add`) take the same `question` and `answer` fields.

## Charts

Comments and descriptions render Markdown. A fenced code block with the language `chart` holds a small JSON spec that the web UI draws as a bar, line or pie chart, so numbers (costs, quota, trends, measurements behind a question) read at a glance. Text views (`lotar comment <ID>`, `lotar show`, MCP, REST) keep the block as code, so agents and older lotar versions still read the numbers.

````bash
lotar comment AUTH-1 -F - <<'EOF'
Agent cost this week, per provider:

```chart
{
  "type": "bar",
  "title": "Agent cost",
  "unit": "USD",
  "x": ["Mon", "Tue", "Wed", "Thu", "Fri"],
  "series": [
    { "name": "claude", "values": [4.2, 6.1, 3.8, 5.5, 2.9] },
    { "name": "codex", "values": [1.1, 0.8, 2.4, 1.9, 1.2] }
  ]
}
```
EOF
````

| Field | Required | Meaning |
| --- | --- | --- |
| `type` | yes | `bar`, `line` or `pie` |
| `x` | yes | the labels: the x axis of a bar or line chart, the slices of a pie (1 to 100; a pie up to 8) |
| `series` | yes | 1 to 4 entries, each `{ "name": "...", "values": [...] }` with one number per label; a pie takes exactly one |
| `title` | no | shown above the chart |
| `unit` | no | the values' unit, such as `USD`, `%` or `jobs`, shown next to the title |
| `stacked` | no | `true` stacks a bar chart's series into one column per label; bar charts only |

- Values are 0 or numbers from 0.000001 to 1 trillion (scale larger ones, such as to thousands); charts start at zero. A pie needs one value above zero.
- A spec the web UI can't draw (not JSON, an unknown field, a missing value, text where a number belongs) shows as code with the reason under it, such as `Chart not drawn: series 1 has 4 values for 5 labels in "x".`, never a broken page.
- The block must stand on its own, not inside a list item or a quote; there it stays code.
- A chart in a question comment shows above its options.
- The spec is data only: labels and names show as text, and no HTML or script from it runs.

## Attachments

Show a screenshot or file in a comment by linking it by its stored name: `![caption](attachment:<name>)` shows a picture, `[caption](attachment:<name>)` a link. Upload the file first; `lotar task reference add upload <ID> <file>` prints the link to paste, and takes several files in one call. A file name in backticks or prose is no link.

```bash
lotar task reference add upload DEV-12 after-dark-390.png
# Stored as after-dark-390.1ec66dc98d4906101d309711d6bbfb29.png
# Link it in a comment or description: ![after-dark-390](attachment:after-dark-390.1ec66dc98d4906101d309711d6bbfb29.png)

lotar comment DEV-12 -F - <<'TEXT'
The waits line stays on one line at 390 px:

![after-dark-390](attachment:after-dark-390.1ec66dc98d4906101d309711d6bbfb29.png)
TEXT
```

- The web UI resolves the link against the ticket's own attachments, in comments, questions, answers and reviews as in the description. Name an attachment of the same ticket.
- A linked file stays stored when its attachment is removed; see [task](./task.md).
- Text views (`lotar show`, `lotar comment`, MCP, REST) keep the Markdown as written.

## Edit, delete and restore

Each comment in `lotar comment <ID>` and `lotar show` starts with its number, `#N`, counted from 1 in the order stored. In JSON output each comment carries it as `number`; with deleted comments left out, counting the items would name the wrong one. `--edit`, `--delete` and `--restore` take that number or the comment's date (exact, or a unique start of it).

```bash
# Fix a typo in comment #3
lotar comment AUTH-1 --edit 3 "Fixed in 5b7385dc"

# Withdraw a question asked by mistake, then bring it back
lotar comment AUTH-1 --delete 2026-11-22T21:14
lotar comment AUTH-1 --restore 4

# List deleted comments too, marked [deleted]
lotar comment AUTH-1 --deleted
```

- Delete is soft: the comment stays in the task file, in place, with `deleted_at`, and the history records `comment#N.deleted_at`. Restore clears it and records that too. Numbers never shift, so `#N` keeps naming the same comment.
- `lotar comment <ID>`, `lotar show` (text and JSON), search, counts, stats, the timeline, automation templates (`${{ticket.comments[-1].text}}`) and agent prompts leave deleted comments out. REST and MCP keep them in the task's `comments` with `deleted_at`, so indexes stay stable and the web UI can restore them.
- A deleted question is withdrawn: it is no open question (`[open question]`, `lotar list --has question`, the web UI), and answering it is refused. Whatever mirrors the question from `lotar show` sees it as gone.
- A deleted answer no longer answers its question, which is open again. The fields its option set stay as they are.
- A question is answered once, so restoring a deleted answer is refused while another answer to its question exists, also when the question itself is deleted. The message names that answer (`#N`); delete it first.
- Deleting a deleted comment, or restoring one that isn't deleted, changes nothing. A deleted comment can't be edited; restore it first. Comments of a task in the trash can't be changed.
- `--edit` takes the new text as a new comment does (TEXT, `-m`, `-F`). Editing doesn't fire `on.commented` rules.
- An edit changes the words, not the data stored with them: a question keeps its options, an answer its chosen options and source (the new text becomes its `note`), a review its verdict and findings, and the text still lists them. Give only the new words, or the whole text; what it repeats isn't listed twice. A question's stored options win over a changed list in the text; to change them, withdraw the question and ask again.
- The web UI's Comments tab has Delete (Withdraw on an open question) on each comment and answer; "Show N deleted" lists the deleted ones with Restore. When a comment changed elsewhere while you were editing it, Save writes nothing yet: the panel shows the newer text and asks whether to **Reload theirs** or **Keep mine**.
- REST: `POST /api/tasks/comment/update`, `/comment/delete` and `/comment/restore` take `{ id, index }` (plus `text` for update), `index` counted from 0 including deleted comments. Update also takes `expected_text`, the text you loaded: when the comment has another one by then, the answer is 409 and nothing is written. MCP: `task_comment_update`, `task_comment_delete`, `task_comment_restore`.

## Hand-off reports

A report belongs to a plain comment only, which includes the text given with a `--question` ([Questions and answers](#questions-and-answers)). Combining it with a question alone, an answer or a review verdict is refused. With `--review`, `--commit <sha>` identifies the reviewed commit; without `--review`, repeat `--commit "<sha>: <what>"` to list report commits.

An agent ending its work adds the parts of its hand-off as a `report` on the comment, so they show as a checklist and a missing "not run" stands out:

- `--commit "<sha>: <what>"`: a commit and what it is (repeatable). The hash is 4 to 64 hex digits.
- `--dropped "<sha>: <why>"`: a commit dropped on purpose, such as one a review blocked (repeatable). Whether the ticket's work is on main ([`work: { landed }`](automation.md#work-conditions)) skips it, so a refusal of Done such as "Work on main first" doesn't wait for it. The other commits of the newest hand-off with `--commit` still count, and so do the agent branch's other commits.
- `--check "<command>=<result>[: reason]"`: a check and its result, `passed`, `failed` or `not_run`, with why it failed or did not run (repeatable). The command may contain `=` itself (`FOO=1 npm test=passed`): the last `=` followed by a result counts.
  - `pass`, `fail`, `not run` and `not-run` work too, in any case, and are saved as `passed`, `failed` and `not_run`.
  - The colon may be left out: text after the result becomes the reason, so `npm test=failed as expected: both fail` saves `failed` with the reason `as expected: both fail`, and `npm test=passed; old one fails` saves `passed` with `old one fails`.
  - Without a `=<result>`, a colon before the result is read too: `npm test: passed`, `npm test: failed: <reason>`. Only the exact words `passed`, `failed` and `not_run` count there, up to the end or the next colon. Two such words, as in `npm run test:failed: passed`, are refused: write `npm run test:failed=passed`.
  - Any other result, such as `passing` or `maybe`, refuses the whole comment.
- `--next "<step>"`: the next step (repeatable). Several steps are saved in the order given as one text, joined with `; `.

Every part is optional; the text stays required and is the prose summary, so tools that don't know reports lose nothing. The comment stores the report under its text:

```yaml
- date: 2026-11-13T21:20:32Z
  author: claude
  text: Report comments work in CLI, MCP and REST
  report:
    commits:
    - hash: 5b7385dc
      what: DEV-12 Report comments
    checks:
    - command: npm test
      result: passed
    - command: npm run smoke
      result: not_run
      reason: no browser in the sandbox
    next: review agent checks the UI
```

`lotar comment <ID>` and `lotar show` print the report under the text (`check npm run smoke: not run (no browser in the sandbox)`); JSON output includes it as `report`. The web UI shows the commits, linked to their page when the git remote is on GitHub, GitLab, Bitbucket or Codeberg, and the checks with pass, fail and not-run marks. It says "No check marked not run" when a report lists none. The Comments tab's Type filter has a "Hand-off" chip to show or hide report comments. MCP `task_comment_add` and `POST /api/tasks/comment` take the same `report` object.

## Reviews

A review comment records a reviewer's verdict, the commit reviewed and the findings. The web UI shows the verdict as a badge on the comment and the newest verdict next to the task's status; rules match it with `comment: { review: block }`. Use it instead of writing "Review: passed" in prose.

```bash
# The review passed
lotar comment AUTH-1 --review pass --commit 5b7385dc "Checked the migration and its tests."

# The review blocks the work, with one blocking and one other finding
lotar comment AUTH-1 --review block --commit 5b7385dc \
  --blocker "src/auth.rs:42: the token is logged" \
  --finding "docs/help/auth.md: the example is out of date" \
  "The change leaks the token."
```

- `--review pass` lets the work go on, `--review block` sends it back. The comment text is the reviewer's summary; it may be left out.
- `--commit <SHA>` names the commit the review looked at.
- `--finding` adds a finding, `--blocker` a finding that must be fixed before the work goes on. Both take `"[<file>[:<line>]: ]<summary>"`: the part before the first `": "` is the location when it has no spaces and contains a `/` or `.`. A `pass` review cannot have a blocker.
  - `<line>` is a line (`src/auth.rs:42: …`), a line and column (`src/auth.rs:42:5: …`), a range (`src/auth.rs:7-9: …`) or a list (`src/auth.rs:12,15: …`). `line` stores the first line named. A column is dropped; a range or list is kept at the end of the summary, as in `the token is logged (lines 7-9)`.
  - Lines start at 1; a line of 0 is refused. A part after `:` that is no line number (`src/auth.rs:main: …`) stays in the file.
- The comment's `text` starts with "Review passed." or "Review blocked." (with " at <commit>"), then the summary, then the findings in prose, blocking ones first, so `lotar show`, older lotar versions and agents reading the YAML see everything. `lotar comment <ID>` and `lotar show` mark the comment `[review: pass]` or `[review: block]`.
- The stored comment adds `review: { verdict, commit?, findings?: [{summary, file?, line?, blocking?}] }`; REST (`POST /api/tasks/comment`) and MCP (`task_comment_add`) take the same `review` field, with `text` as the summary.

## Diagrams

Comment and description text is Markdown. In the web UI, a fenced ```` ```mermaid ```` block is drawn as a [Mermaid](https://mermaid.js.org) diagram: flowcharts, sequence and state diagrams, and Mermaid's other diagram types. Text views (`lotar show`, `lotar comment`, MCP, REST) keep the block as code, so agents and older versions still read it.

````bash
lotar comment DEV-12 -F - <<'EOF'
How a fix job ends:

```mermaid
flowchart LR
  fix[Fix agent] --> review{Review}
  review -- pass --> merge[Merge agent]
  review -- block --> fix
```
EOF
````

- Diagrams follow the light or dark mode and shrink to the page width. A gantt keeps its text size instead and is drawn again when the page or panel changes width: on a narrow screen it scrolls sideways in its box.
- Labels are plain text: Mermaid runs with `securityLevel: 'strict'`, so a diagram can't run scripts. A `click` link to a web page works.
- A block Mermaid can't read stays code, with Mermaid's error below it ("Diagram not drawn: …").
- The page loads Mermaid only when it shows a diagram.

## Notes

- Each comment stores a UTC timestamp (RFC3339), its author and the text. The author is the identity the history records as actor (`default_reporter` such as `LOTAR_DEFAULT_REPORTER`, then git or system user; see [Identity & Users](./identity.md)). Comments written before lotar stored authors have no `author` and show without one.
- A comment an agent job's agent posts on its own ticket also stores the job's id as `job` (DEV-1356), so a review job's verdict counts only from its own comments, or those of the paused job whose session it continues (see [Agent jobs](./agent.md#status-and-assignee-during-a-job)). The agent's `lotar` commands name the job: `LOTAR_AGENT_JOB_ID` with `LOTAR_TICKET_ID`, or in a T3 Code thread `T3CODE_THREAD_ID` when the ticket's running job runs in that thread. Comments by other processes, automation commands and people carry none, and an edit by any of them removes the job's id from the comment.
- `lotar comment <ID>` and `lotar show` print the number and the author before the text (`#1  2025-08-19T10:30:42Z  alice: First note`).
- A number on its own (`123`) means the current or default project's ticket. If that project has none, it means the only ticket with that number; if several projects have one, the command lists their IDs, changes nothing and exits 1. With `--project`, only that project is searched.
