# lotar pull / push / sync check

Copy tasks between LoTaR and Jira or GitHub issues. Sync is in beta and only runs when you start it.

## Usage

```bash
lotar sync check jira-home              # test the credentials and settings; changes nothing
lotar pull jira-home --dry-run          # preview what a pull would change
lotar pull jira-home                    # bring remote issues into local tasks
lotar push jira-home --dry-run          # preview what a push would change
lotar push jira-home --task DEMO-1      # send one task to the remote
lotar push jira-home                    # send every task in the project (or those with a push_tags tag)
```

`jira-home` is the name of a remote you set up in the config (see below). The same runs are on the **Sync** page of the web UI (`lotar serve`), and as the `sync_pull` and `sync_push` [MCP tools](./mcp-tools.md).

## How it works

- **Pull** reads the issues that match the remote's filter. An issue that is not linked to a task yet becomes a new task. A linked task gets the remote values.
- **Push** sends tasks to the remote. A task that is not linked yet becomes a new issue. A linked issue gets the local values. With `push_tags` set on the remote, push sends only tasks that carry one of those tags.
- Only the fields listed under `mapping` change. Everything else stays as it is, on both sides.
- A task and an issue are linked by a reference on the task, such as `jira: ENG-12` or `github: your-org/your-repo#12`. Sync adds it when it creates a task or an issue. Titles are never used to match.
- Nothing runs in the background. There is no polling and no webhook.

Push can create many issues at once, and pull can create many tasks. Start with `lotar sync check`, then `--dry-run`, then a single task with `--task`. Use credentials that can only reach the projects or repositories you sync.

To link a task to an issue that already exists, add the reference to the task file before you push or pull:

```yaml
references:
- jira: ENG-12          # or: github: your-org/your-repo#12
```

In the web UI, a reference opens its issue on the server the remote syncs with:

- **GitHub**: `https://github.com`, unless the remote's auth profile sets another `api_url`. `https://git.example.com/api/v3` (Enterprise Server) opens `https://git.example.com`, and `https://api.your-company.ghe.com` (Enterprise Cloud with data residency) opens `https://your-company.ghe.com`. Any other form of `api_url` gives no link. A repository without a remote opens on the server of your GitHub remotes, and has no link when they use different servers.
- **Jira**: the profile's `base_url`, else its `api_url` without `/rest/api`. Without either there is no link.

If you remove the reference after a sync, the next push creates a new issue. A pull skips issues linked to a task that was deleted, archived or moved to another project, so they are not imported again. A push without `--task` skips a task that is deleted, archived or moved to another project while the push runs: it creates no issue for it, sends the others, and the report gives the reason. With `--task`, a deleted or archived task without an issue is an error, and a moved one is pushed under its new ID. If another task that is neither deleted nor archived is linked to the same issue, the pull updates that task.

For a moved task, a pull of the old project skips the issues linked before the move and those linked to the task since.

## Options

| Option | Commands | What it does |
| --- | --- | --- |
| `<remote>` | all | Name of the remote under `remotes:` in the config. |
| `--project, -p <PREFIX>` | all | The local project to sync. Without it, LoTaR uses the project of the `--task` ticket, else the default project. |
| `--task <ID>` | pull, push | Sync only this task. Takes the number alone too, as [other commands do](task-model.md). With `--project`, the task must be in that project. For pull, the task must already be linked to an issue. |
| `--auth-profile <name>` | all | Use this auth profile instead of the one set on the remote. |
| `--dry-run, -n` | pull, push | Show what would change. Nothing is written, locally or on the remote. See [Dry runs](#dry-runs). |
| `--format json` | all | Print the result as JSON. |

A pull with no project and no default project uses the Jira project key as the local prefix and warns about it. A GitHub pull needs a project.

`lotar sync check` connects to the remote. It checks the credentials, the Jira project or GitHub repository, and the filter, and warns about [mistakes in the mapping](#set-up-a-remote). It does not read or change any task.

### Dry runs

A dry run reads the remote with your credentials and compares it with the tasks, so it counts and lists what the real run would change. It can't tell whether the remote will accept each change.

A push dry run also works without credentials: with no auth profile, or when the variable for its token or email isn't set. It then looks only at the local tasks and warns that it did not read the remote, so every linked task counts as updated, also when its issue is unchanged. When a single issue can't be read, the dry run warns and counts its task as updated. A pull dry run always needs credentials.

## Set up a remote

Put remotes in `.tasks/<PROJECT>/config.yml` for one project, or in `.tasks/config.yml` for every project. A project remote with the same name replaces the shared one. Remotes hold no secrets, so they are safe to commit.

```yaml
# .tasks/DEMO/config.yml
remotes:
  jira-home:
    provider: jira
    project: ENG                  # Jira project key; new issues are created here
    auth_profile: jira.default    # name of a profile in ~/.lotar
    mapping:
      title: summary
      description: description
      status:
        field: status
        values:
          Todo: To Do
          InProgress: In Progress
          Done: Done

  github:
    provider: github
    repo: your-org/your-repo
    auth_profile: github.default
    mapping:
      title: title
      description: body
      status:
        field: state
        values:
          Todo: open
          InProgress: open
          NeedsReview: open
          Done: closed
```

Run `lotar config validate --project DEMO` to check the file without connecting. It warns about these mistakes in a remote's `mapping`, also for a remote from the shared config:

- a local field that is neither built in nor a custom field of the project. Where the project allows any custom field (`*`), only a name close to a known one, such as `titel`, gets the warning. Names count with their letter case, as in a sync.
- a status, type or priority on the left side of `values` that the project doesn't have, in upper or lower case. A list may leave some out.
- a GitHub `state` other than `open` or `closed`, in `values`, `set` or `default`.

[`lotar verify`](./verify.md) shows the same warnings for every project. `lotar sync check <remote>` shows them for the project it checks, and tests that the remote works.

The `filter` setting chooses which issues a pull reads:

- **Jira**: `filter` is the whole JQL query and replaces the default `project = "<key>"`. Include the project yourself, for example `filter: "project = ENG AND status != Done"`.
- **GitHub**: `filter` adds search terms to the repository, for example `filter: "label:bug"`. Without a state term such as `state:open` or `is:closed`, a pull reads open and closed issues. `state:all` means the same: LoTaR leaves it out, because GitHub search does not know it. GitHub search returns at most 1000 issues and can leave out some fields.

`push_tags` chooses which tasks a push sends. A task goes only when it has one of the listed tags (any case); a task named with `--task` that has none is skipped. Without `push_tags`, push sends every task in the project. This lets a public GitHub repository take in new issues by pull while only the tasks you tag become public issues:

```yaml
remotes:
  github:
    provider: github
    repo: your-org/your-repo
    filter: "state:open"   # pull: bring in open issues
    push_tags: [public]    # push: only tasks tagged public
```

This example maps no `tags`, so a task that a pull created has no `public` tag until you add one, and a push leaves its issue alone. If the remote maps `tags` to `labels`, a pull copies an issue's `public` label into the task's tags, and the next push sends that task. To decide in LoTaR alone which tasks go public, leave `tags` out of that remote's `mapping`.

The **Sync** page does not edit `push_tags`; saving a remote there keeps the list as it is in the config file.

## Set up credentials

Credentials live in your home config, `~/.lotar`, never in the repository. LoTaR does not create or edit them, so add them yourself. Keep the file private (`chmod 600 ~/.lotar`); LoTaR warns when others can read it.

```yaml
# ~/.lotar
auth_profiles:
  jira.default:
    method: basic
    base_url: https://your-domain.atlassian.net
    email_env: LOTAR_JIRA_EMAIL
    token_env: LOTAR_JIRA_TOKEN
  github.default:
    method: token
    token_env: LOTAR_GITHUB_TOKEN
```

```bash
export LOTAR_JIRA_EMAIL=you@example.com
export LOTAR_JIRA_TOKEN=...       # your Jira API token
export LOTAR_GITHUB_TOKEN=...     # your GitHub token
```

| Setting | Meaning |
| --- | --- |
| `method` | `basic` (email and token, the Jira default) or `token` (a bearer token, the GitHub default; `bearer` and `pat` mean the same). |
| `token_env` | Name of the environment variable that holds the token. |
| `email_env` | Name of the environment variable that holds your email. Needed for `basic`. |
| `base_url` | Your Jira site, such as `https://your-domain.atlassian.net`. Needed for Jira. |
| `api_url` | Use another API address, such as GitHub Enterprise. GitHub defaults to `https://api.github.com`. |
| `provider` | Optional. `jira` or `github`; LoTaR warns if it does not match the remote. |

A value written like a variable name (capital letters, digits and `_`, such as `LOTAR_GITHUB_TOKEN`) must name a set environment variable; if it is not set, sync stops with an error instead of sending the name as the token. Any other value is used as the token or email itself. Environment variables are the safer choice.

A token or email is one line of plain ASCII. Sync stops before sending anything when the value holds a space, a line break, curly quotes or an invisible character such as a zero-width space, and says which character and where, never the value. A long token wrapped onto a second line inside quotes is the usual cause: YAML turns the line break into a space. Put the token on one line.

Where to get a token:

- **Jira**: Atlassian account settings → Security → API tokens. Use it with your Atlassian email and `method: basic`. Sign-in with OAuth is not supported.
- **GitHub**: Settings → Developer settings → Personal access tokens. A fine-grained token needs access to the repository and read/write access to issues. A classic token needs `public_repo` for public repositories or `repo` for private ones. A GitHub App installation token also works.

## Field mapping

Each key under `mapping` is a local field: `title`, `description`, `status`, `priority`, `type`, `assignee`, `reporter`, `tags`, or the name of a custom field. The value is the remote field name, or a block with these settings:

| Setting | Meaning |
| --- | --- |
| `field` | The remote field, such as `summary`, `labels`, `fixVersions`, `components` or `customfield_10010` in Jira (see [Kinds of Jira field](#kinds-of-jira-field)), or `title`, `body`, `state`, `labels`, `assignees` or `milestone` in GitHub. |
| `values` | Translate values: local value on the left, remote value on the right. Pull uses the same list the other way round. |
| `set` | Always push this value. |
| `default` | Push this value when the local field is empty. |
| `add` | Extra items to push into a list field, such as labels. For an empty local field, see below. |
| `when_empty` | `clear` empties the other side when this side is empty. `skip` (the default) leaves it alone. |

```yaml
mapping:
  priority:
    field: priority
    values:
      Low: Low
      Medium: Medium
      High: High
  tags:
    field: labels
    add: [lotar]
  assignee:
    field: assignee
    when_empty: clear
```

When the local field is empty and has no `default`, `when_empty` decides what a push sends:

| Push | `skip` or no `when_empty` | `clear` |
| --- | --- | --- |
| Creates an issue | the `add` items | the `add` items |
| Updates an issue | nothing: the field stays as it is, and the `add` items are not added | the `add` items; everything else in the field is removed |

A push replaces the whole label list of an issue. When it sends no tags, because `tags` isn't mapped to `labels` or the task has none and skips them, but another field, such as `priority`, maps to `labels`, the push keeps the labels already on the issue and replaces only that field's own labels: those listed in its `values` and, for `status`, `type` and `priority`, the project's configured names that `values` leaves out (all of them without `values`), in upper or lower case. A mapping with `set` replaces only the labels in its `values`. A custom field mapped to `labels` while `tags` is not replaces the whole list, as tags do. If the issue can't be read first, the push leaves the labels out and warns.

A ticket has one assignee, a GitHub issue can have several. When `assignee` maps to `assignees`:

- A push sends nothing while the ticket's assignee is one of the issue's, in upper or lower case. Otherwise that person replaces the issue's first assignee, and the others stay. This also holds when you reassign a ticket whose old assignee was not the first: the first one is replaced, and the old one stays on the issue.
- `add` items are added when they are missing and remove nobody.
- An empty assignee with `when_empty: clear` removes all assignees except the `add` items; without it, the push leaves them alone.
- A pull keeps the ticket's assignee while that person is one of the issue's. Otherwise it takes the first, translated through `values` if listed there.
- If the issue can't be read first, the push leaves the assignees out and warns. A `clear` is still sent.

`reporter` follows the same rules when it maps to `assignees`. A custom field mapped to `assignees` holds the whole list, and a push replaces the issue's list with it.

When `status`, `type` or `priority` maps to `labels`, a pull takes the first label that is one of that field's own labels, as described above, in upper or lower case. When the issue has none, the task keeps its value, and a new task gets the project's default. If `tags` also maps to `labels`, the field's own labels don't become tags.

A [version field](./config.md#version-fields) maps to Jira's `fixVersions` or `versions`, or to a GitHub milestone:

```yaml
mapping:
  fixed_in: fixVersions   # Jira; on GitHub: fixed_in: milestone
  affects: versions       # Jira only
```

A pull stores the Jira version's name or the milestone's title without a leading `v` (version `v0.15.0` becomes `0.15.0`). A title that is not a version fails that issue with the field's error.

A pulled status, priority or type must exist in the project. If it does not, that issue fails and the report lists the allowed values. Extend `values` or the project config to fix it; the next pull tries the issue again. `--dry-run` doesn't check the values, so it counts such an issue as created. When several local values map to the same remote value, a pull keeps the task's current value. A new task, or one whose value is not among them, gets the project's default status when it is one of them, else the status listed first in `issue.states`; a priority or type gets the first one in alphabetical order. In a list, such as tags mapped to `labels`, a pull keeps all of the task's values that map to the remote value, or adds the first one in alphabetical order when the task has none of them. A list that differs only in order stays as it is.

A push sends the numbers and true/false values of a custom field, also those in a list, as text: `[7, true, core]` becomes the labels `7`, `true` and `core`. A pull keeps them as the task writes them while the issue has them. A nested list or map in a list can't be sent: the push leaves it out with a warning and sends the other items, and a pull keeps it in the task.

A push compares each mapped field with the issue and sends only what differs. In titles, descriptions and custom text fields, a change from lower to upper case counts. Labels, statuses, people and other names, and values translated through `values`, compare without case. A pull follows the same rule: a name that differs only in case stays as the task spells it. Line endings and blank lines at the start or end of a text don't count.

### Kinds of Jira field

Besides the fields named above, these kinds of Jira field sync, custom fields included:

| Jira field | In the task | Notes |
| --- | --- | --- |
| Text (single line), URL | text | |
| Paragraph text (several lines), Environment | Markdown-style text | Converted like a description: see [Jira and GitHub notes](#jira-and-github-notes) for what is kept. |
| Number | number | `5` and `5.0` are the same number. |
| Date | text | Write it the way Jira does, such as `2026-12-26`. |
| Date and time | text | Write it the way Jira does, such as `2026-12-26T10:00:00.000+0000`. The same moment with another UTC offset, or without the milliseconds, counts as equal: a push doesn't send it, and a pull keeps the task's spelling. |
| Select, radio buttons | the option's name | |
| Multi-select, checkboxes | list of option names | `add` works here too. |
| Components | list of component names | `add` works here too. |
| Labels field | list | `add` works here too. |
| Epic link | the epic's key | |

`values` translates the names of options and components in both directions. An option or component must exist in Jira, or Jira rejects the update.

A push asks Jira which kind each mapped field is and sends the value in that field's format. It leaves a field out with a warning, and still sends the others, when Jira doesn't list the field, when it is another kind (such as a user picker or a cascading select), or when the value doesn't fit, such as `abc` for a number or two values for a select.

A pull leaves the task's value alone, with a warning, when the Jira field holds something it can't read, such as a user, a cascading select with two levels or a paragraph text field with only an image or attachment. `when_empty: clear` clears only when the Jira field is really empty.

## Jira and GitHub notes

**Jira**

- Pulls never turn task IDs mentioned in remote text into `related` links: `ENG-2` in a Jira description is a Jira key, not your local task `ENG-2`.
- Descriptions and paragraph text fields become Markdown-style text on pull: blank lines between paragraphs, `- ` and `1. ` lists, `#` headings, fenced code, `> ` quotes and `[text](url)` links. Mentions, emoji, dates and status labels become plain text. A push turns the text back into Jira's format. Lists, headings, quotes and code blocks (fenced with three backticks or `~~~`, or indented by 4 spaces) need no blank line before them, except where Markdown needs one too. A list item can hold more paragraphs, lists and code blocks, indented below its marker.
- When you edit such a text locally and push it, these are lost in Jira:
  - Formatting the text doesn't carry: bold, colors, mention links, images, tables and panels made in Jira.
  - Markdown that Jira gets as you typed it: `**bold**`, `` `code` ``, tables, images, `[ ]` checkboxes, headings underlined with `---` or `===`, bullets with `+` and numbers like `1)`.
  - Headings, quotes and rules inside a list item or a quote. Jira doesn't allow them there, so they stay text.
  - The split between two lists of the same kind right after each other: they become one list, and a second numbered list continues the first one's numbers. Text between them keeps them apart.
- A push changes the Jira status through a workflow transition. Use the Jira status name as the mapped value, such as `In Progress`, so the same mapping works for push and pull. The push takes the transition that leads to that status from the issue's current one, in upper or lower case; when several do, the one with the same name as the status, else the first Jira lists. When none does, it takes a transition with that name, such as `Start Progress`; a pull doesn't recognize such a value. When nothing matches and the issue isn't in that status already, the status stays as it is, the task counts as failed and the message lists the statuses available from there.
- New issues get the `Task` issue type unless you map `type`. If the mapped type does not exist in the Jira project, LoTaR uses `Task` and warns.
- A push sends `fixVersions` and `versions` by name, spelled as in the Jira project and ignoring a leading `v`: `0.15.0` is sent as `v0.15.0` when the project has that version. An issue whose versions differ only by that `v` is not changed. Jira rejects a version that does not exist in the project, and the report shows its error.
- Jira needs account IDs for the assignee and reporter. A pull stores the user's email or display name as supplied, even if `lotar assignee` would refuse it. A push looks up the name or email. If a single account matches the name or email exactly, LoTaR uses its ID. Otherwise it warns, skips that field and pushes the other changes.
- To skip the lookup, use `accountId:<id>` in the task or in the mapping's `values`. LoTaR sends the ID without the prefix. LoTaR also skips the lookup for bare IDs in either of these forms.
  - Exactly 24 ASCII letters or digits, including at least one digit, as in `5b10a2844c20165700ede21g`.
  - One or more digits followed by a colon and a nonempty suffix, as in `712020:abc-def`.

**GitHub**

- An issue is either `open` or `closed`, so map every local status to one of the two, in upper or lower case.
- Assignees and labels are lists. Map `assignee` to `assignees` (a push keeps the issue's other assignees, see [Field mapping](#field-mapping)) and `tags` to `labels`. A pull saves labels as they are, also ones the project's `issue.tags` doesn't list.
- An issue has one milestone. A push finds the repository milestone whose title matches the local value, ignoring a leading `v`, and sets it. When there is none, it skips the milestone with a warning: create the milestone on GitHub first. With a list of versions, the first one is pushed.
- A renamed repository still syncs under its old name, and `lotar sync check` warns with the new one. If you change `repo` to the new name, change the old name in the tasks' `github` references too: a push skips tasks whose reference names another repository, and a pull imports their issues again.

## Results and reports

Each run prints how many tasks or issues it created, updated, skipped and failed, followed by any warnings. A failed task or issue does not stop the run, for example a task whose file is read-only (a rate limit or a moved server does, see below), but the command then exits with status 1 and the result's `status` is `partial` instead of `ok` (also over REST and MCP, and in the report), so scripts and cron jobs notice. The warnings say what failed. A warning that names no task or issue, such as a type the Jira project lacks, comes once per run. A push that saved an issue but could not set its Jira status, or close a new GitHub issue, counts as failed too: the message says what was done, such as `ENG-9 created, status not set`, and the report lists only the fields that were sent. A new issue stays linked to its task, so the next push updates it and tries the status again. `--format json` prints the same summary.

When GitHub or Jira limits the rate, a push stops at that task: it counts as failed, the message says when to retry, and nothing more is sent. What was pushed before stays, with its links and in the report. The tasks after it are not in the report; push again later to send them. A pull that hits a rate limit stops with an error; tasks it saved before that stay as pulled.

LoTaR follows a redirect (HTTP 301, 302, 307 or 308) only on the same server: same `http` or `https`, host and port, at most five in a row. It then sends the same request, with your sign-in, to the new address. A redirect to any other address is not followed, so your sign-in never goes there. The run stops as for a rate limit, and the message names the new address and the setting to change in the auth profile, `base_url` or `api_url`. This happens, for example, when a Jira `base_url` starts with `http://` and the site sends you on to `https://`. `lotar sync check` fails with the same message.

Every run except a dry run writes a report to `.tasks/@reports/`. The Sync page in the web UI lists the reports and every task in them. Change the folder with `sync.reports_dir`, or turn reports off with `sync.write_reports: false`.

## When a create was interrupted

Before sync creates an issue or a task, it notes the job in `.tasks/.sync-pending.json`. If it cannot tell whether the create worked (for example, the network dropped or the server answered with an error of its own, such as HTTP 500), it reports **Indeterminate sync creation** and will not create that item again on its own. Later pushes and pulls of the project stop with the same message until you fix it. This protects you from duplicates.

To fix it:

1. Look on the remote and in your tasks to see whether the item was created.
2. If it was, put the issue key in the entry's `reference` (or the new task ID in `task_id`) and run the same command again. Sync then links them.
3. If it was not, remove that entry from the file and run the command again.

An entry that has both a `task_id` and a `reference` stands for an issue that was created but not linked yet, for example because its task was archived at that moment. The next push links it and removes the entry. If the task is still archived, deleted or read-only then, a push without `--task` counts it as failed, says what to do (such as unarchiving it) and sends the other tasks; it never creates a second issue. A pull, or a push of that task with `--task`, stops with an error until the task can be changed again.

An entry follows its task when the task moves to another project: it then counts for the old and the new project. A push or pull of either one links the known issue to the task under its new ID and removes the entry, or stops as above when the entry has no `reference`. If the new project syncs with another repository or Jira project, its pushes and pulls stop until you push the old project to the original remote.

Do not delete the file to get rid of the error. Leave `.tasks/.sync-pending.lock` alone too. Both are runtime files, kept out of git by the `.tasks/.gitignore` LoTaR writes; an older `.gitignore` needs a `.sync-pending.json` line added by hand (see [serve](serve.md)).

An issue that GitHub or Jira refuses on a push (HTTP 400, 401, 403, 404, 410, 422 or 429), such as one with a value it does not accept, or answers with a redirect LoTaR does not follow (301, 302, 307 or 308), leaves no entry: the task counts as failed with the server's message, and the next push tries it again.

An issue the project refuses on a pull, such as one with a blank title or an unknown status, leaves no entry: it counts as failed, and the next pull tries it again.

## See also

- [Configuration Reference](./config-reference.md) for every `remotes` and `auth_profiles` setting
- [API Quick Reference](./api-quick-reference.md) for the `/api/sync/*` endpoints
- [SSE Events](./sse.md) for live sync progress
- [Sync contract](../developers/sync.md) for the full rules, for developers
