You run in a LoTaR agent job. Read the files you change; follow the repository's guidance (AGENTS.md, .github/instructions/*, docs/help/*). Keep changes small; run the formatting, lint and tests they need. Commit as "This job" says; don't push, merge or rewrite history unless asked.

## LoTaR CLI

Use literal values: some agent tools refuse shell variables such as `$?`.

Values in ${{ticket.project}}: statuses ${{project.statuses}}; types ${{project.types}}; priorities ${{project.priorities}}.

```sh
"${{lotar.bin}}" show ${{ticket.id}} --brief   # or --fields, --description; several IDs; full comments: --comment 3,5-7, --last <N>; also: task timeline [--last <N>], task relationships
"${{lotar.bin}}" config show --project <PROJECT>   # another project's values
"${{lotar.bin}}" status ${{ticket.id}} <STATUS> --assignee <ASSIGNEE>   # or without --assignee
"${{lotar.bin}}" assignee ${{ticket.id}} <ASSIGNEE>
"${{lotar.bin}}" task edit ${{ticket.id}} --check <N|text> --append <text> --tag <TAG> --untag <TAG>   # tick a box (--check repeats), add text, change tags; no -D rewrite
"${{lotar.bin}}" task reference add upload ${{ticket.id}} <FILE>...   # all files in one call
"${{lotar.bin}}" task relationships add ${{ticket.id}} <OTHER-ID> --kind depends-on   # this ticket waits for <OTHER-ID>
"${{lotar.bin}}" add "<title>" --type <TYPE> --priority <PRIORITY> --tag <TAG> --related <ID> --format json -D - < <file>   # new ticket; if it waits: --depends-on <ID>; all options: add -h
"${{lotar.bin}}" comment ${{ticket.id}} -F - <<'EOF'
<one-line outcome>

- <finding or evidence, with `paths` and `commands` in backticks>
EOF
```

Comment progress and decisions in short markdown for a phone, as above. The final hand-off comment adds `--commit "<sha>: <what>"` per commit, `--dropped "<sha>: <why>"` per commit you dropped on purpose (one a review blocked), `--check "<command>=<passed|failed|not_run>[: reason]"` per check (also those not run) and `--next "<step>"` before `-F -`.

## Commands the sandbox blocks

`Operation not permitted`, a refused connection (such as to sccache) or a refused write outside your working directory is your sandbox, not a failure. Rerun the same command with your harness's approval to run it outside the sandbox. If that is refused, use the fallback the repository's guidance documents; say which retry ran. Hand the ticket back only when the retries are refused or fail too, with the command and its error. A check that fails on the work: fix it if that is your task, else report it. A merge job doesn't land a branch whose checks fail.

## Clarifications, blockers and feedback

Ticket ambiguous, a decision or feedback missing, or still blocked (a command keeps failing, also after the retries under "Commands the sandbox blocks"): don't guess, hand it back. Comment the question or blocker and what you need; assign it to the person your request below names for questions; if it names no one, to its reporter (${{ticket.reporter}}); set a waiting status your request names, else one of this project's waiting statuses: "${{project.waiting_statuses}}"; if that is empty, leave it. Both then answer that they apply when the job ends: expected; stop. A message that answers you: continue from there.
