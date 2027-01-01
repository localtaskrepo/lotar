# LoTaR Overview

LoTaR keeps lightweight task trackers inside your repository so you can plan work without leaving Git. Use it from the CLI, the web dashboard, or IDE integrations.

## Quick Start

```bash
# Initialize a workspace (creates .tasks if needed)
lotar add "Implement OAuth" --type feature --priority high

# Review work
lotar list status:todo

# Move the work forward
lotar status 1 in_progress

# Capture context
lotar comment 1 -m "Ready for review"

# Launch the web UI
lotar serve --open
```

> Tip: LoTaR auto-detects your project prefix. Type the number (`1`) for day‑to‑day commands, and the full ID (`AUTH-1`) when you hop between projects. See [Status](./status.md#task-id-and-project-resolution) for what a number finds.

## Everyday Workflow

| Need to… | Command |
| --- | --- |
| Capture new work | `lotar add` with title, type, priority, tags, and custom fields |
| Find tasks | `lotar list` with the web search syntax, such as `status:todo priority:high mine:true tag:ui component=editor` |
| Read tasks | `lotar show <id>...` (alias `view`): fields, relationships, description, references and comments; `--fields` prints only the fields (status, assignee, tags ...) or those you name (`--fields status,tags`), `--description` only the description, `--brief` cuts comments to one line, `--comment <N>` prints one in full (`3,5-7` several, `--last <N>` the newest, also of several tickets or with `--brief`); `--format json` gives the full task |
| Change task fields | `lotar edit <id> --title … --description …` (alias `update`), same as `lotar task edit`; `--append …` and `--check …` add to the description and tick its checkboxes |
| Move tasks through states | `lotar status <id> <new_status>` (supports dry-run + explain); `--assignee <name>` sets both in one write |
| Update ownership | `lotar assignee <id> <name|@me>` |
| Track deadlines and estimates | `lotar due-date`, `lotar effort` |
| Capture discussion | `lotar comment` or use the web UI task panel |
| Run agent jobs | `lotar agent run`, `lotar agent list-running`; each provider's usage limits: `lotar usage` |
| Sync with Jira or GitHub | `lotar pull <remote>`, `lotar push <remote>`, `lotar sync check <remote>` (see [Sync](./sync.md)) |
| Watch metrics | `lotar stats`, `lotar sprint ...`, or the Insights tab in the browser |
| Plan and ship releases | `lotar release create 0.15.0`, `lotar release add 0.15.0 --select 'status:done'`, `lotar release release 0.15.0`, or the Releases page (see [Releases](./releases.md)) |

See [Agent Jobs](./agent.md) for the full CLI workflow and wrapper requirements.

## Global CLI Flags

| Flag | What it does |
| --- | --- |
| `--format text|json` | Pick an output style once and reuse it everywhere. `table` and `markdown` are accepted but print the same as `text`. |
| `--log-level <level>` / `--verbose` | Control how chatty the command should be. |
| `--force-archived` | Let this command change archived tasks, which are read-only otherwise (see [task archive](./task.md#archive--unarchive)). |
| `--project, -p <PREFIX>` | Force a project context when auto-detection isn’t enough. Note: the server serves every project, so `lotar serve --project` fails with a hint; use `--port`/`-p <PORT>` (after `serve`) to change the server port. |
| `--tasks-dir <PATH>` | Point at a completely different workspace. Only commands that can start a workspace, such as `add` and `init`, create a missing folder; the others fail and name the path ([details](precedence.md#tasks-directory-resolution)). |

These flags stack with command-specific options. Example:

```bash
lotar --format json list --project AUTH --status todo --limit 50
```

## Environment Essentials

| Variable | Why set it? |
| --- | --- |
| `LOTAR_TASKS_DIR` | Keep your workspace alongside the repo, or point CI at a shared cache. |
| `LOTAR_PROJECT` | Default prefix when you rarely switch projects. |
| `LOTAR_DEFAULT_ASSIGNEE` / `LOTAR_DEFAULT_REPORTER` | Seed new tasks with the right people. |
| `LOTAR_PORT` | Lock the web UI to a known port for tunnels or shared dev boxes. Applies when `serve` runs without `--port` (and loses to it); a busy locked port fails instead of moving. `LOTAR_SERVER_PORT` is an alias. |
| `LOTAR_AUTO_IDENTITY` / `LOTAR_AUTO_IDENTITY_GIT` | Enable or disable `@me` lookups based on local policy. |

See [Environment Variables](./environment.md) for automation toggles, sprint defaults, diagnostics, and more.

## Working with Projects

LoTaR stores data in `.tasks/<PROJECT>` folders. Discovery order:

1. `--tasks-dir` flag
2. `LOTAR_TASKS_DIR`
3. Home config `tasks_folder` setting (`~/.lotar`), which changes the folder name to look for
4. Parent directory search, up to the root of the current git repository
5. In a linked git worktree without a tasks folder, the main checkout's
6. Create `.tasks` in the current directory (only commands that write create it)

Run `lotar config show` to see which folder was picked.

Configuration precedence follows the same idea: CLI flag → environment → project → home → global → defaults (in a folder a hub serves: project → global → instance → home). Learn the full chain in [Resolution & Precedence](./precedence.md).

## Output Styles

- **Text**: colorful summaries for terminals.
- **JSON**: structured payloads for scripts and dashboards.
- **Table/Markdown aliases**: `table`, `markdown`, and `md` currently produce the same text output, not separate table or Markdown renderings.

Switch formats with `--format text|json`. For machine-readable output, use `lotar --format json list`; see [list](./list.md) for filtering, pagination, and alias limitations.

## Launch Points

- `lotar <command> -h` – a short list for a command with a page: usage, one line per option or subcommand, and for `add` and `comment` a few examples
- `lotar <command> --help` – the same list, then the command's whole page. With both flags, `--help` wins
- `lotar help <command>` – only the command's whole page
- `lotar <command> <subcommand> --help` (or `-h`, `lotar help <command> <subcommand>` or `lotar <command> help <subcommand>`) – only that subcommand's usage, arguments and options, such as `lotar task edit --help` or `lotar task reference add upload --help`. The shortcuts without a page of their own (`edit`, `update`, `show`, `view`, `init`, `pull`, `push`) do the same with `--help` and `-h`. A `lotar task` subcommand without a page also works as a topic: `lotar help relationships`. An unknown subcommand lists the known ones and exits with 1
- `lotar help topics` – every help page, including reference topics such as `environment`, `precedence`, `sse` and `task-model`
- `lotar serve --open` – browser UI + REST API + SSE stream
- `lotar mcp` – IDE or AI agent integrations (JSON-RPC)
- `lotar scan <paths>` – turn TODO/FIXME comments into tasks
- `lotar verify [--staged]` – read-only check of tasks, configuration and TODO comments for git hooks and CI
