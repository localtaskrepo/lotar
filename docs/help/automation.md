# Automation Rules

Automation rules live in a dedicated YAML file separate from the main config. Rules are evaluated when a task is created, updated, or commented on, can respond to agent job lifecycle events, and can be run on purpose, for example from cron (see [Running rules on a schedule](#running-rules-on-a-schedule)).

In the web UI, the **Automations** page lists every rule as plain sentences ("When an agent job finishes, if assignee is @agent: then set status to NeedsReview"), with an on/off switch, **Run now** for manual rules, and the rule editor: one screen with **When** (triggers), **If** (conditions) and **Then** (actions for each trigger). Values come from your project (statuses, priorities, types, tags, people and agent profiles); text fields have an **Insert value** menu and suggest placeholders as you type `${{`, with a preview on a real task; **Try it** shows what the rule would do to a task without changing it; and **Start from** offers ready-made examples.

## File locations & precedence

Rules are loaded from the first file found in this order:

1. Project: `.tasks/<PROJECT>/automation.yml`
2. Home: `~/.lotar.automation.yml` (or `~/.lotar/automation.yml` if the home config is a directory)
3. Global: `.tasks/automation.yml`

If a project automation file exists it fully replaces the global/home rules for that project.

### Saving rules

The web UI's rule editor and `POST /api/automation/set` change only what differs in the file:

- Comments and formatting stay. A removed rule takes the comment directly above it along; a comment set off by a blank line stays. A moved rule brings the comments above it.
- A changed rule that can't be edited in place (an old spelling such as `triggers:`) is rewritten and loses the comments inside it; so are rules that use a YAML anchor (`&name`) the change takes away. A rule list written on one line (`rules: [...]`), or one that loses its last rule, is rewritten as a whole. Comments in the YAML a client sends aren't stored.
- When the file holds something LoTaR can't read, such as a rule with a misspelled key, the save is refused, names the rule and leaves the file as it is: fix it in the file first. `lotar config validate` lists every problem.
- A save from the web UI is refused when the file changed since the page loaded, for example when an agent added a rule. The page says so, keeps your unsaved edits and offers to reload the rules. An API client gets the same check when it sends the `version` from `GET /api/automation/show` as `expected_version`: the answer is `409`. Without that field the save replaces the rules, whatever the file holds.
- The file is replaced atomically; a symbolic link stays a link, and the file it points to changes. A [trusted](trust.md) workspace stays trusted.

### Shared rules of a hub

In a folder a `lotar serve` [hub](serve.md#hub) serves, the rules above merge with the server folder's `.tasks/automation.yml`, the rules the instance shares with every folder it serves:

- The shared rules come first, in their order.
- A rule of the folder's own file with the same `name` takes the shared rule's place; with `enabled: false` it turns the shared rule off.
- The folder's other rules follow, in their order.
- `max_iterations` is the folder file's, else the shared file's.
- A folder without a file of its own runs the shared rules, with the source `instance`. The server folder's own rules are the shared rules; a project file of the server folder merges with them the same way.

`shared:` beside `rules:` decides which shared rules a file takes:

```yaml
automation:
  shared: false          # none; or a list of names: shared: [Triage, Notify]
  rules:
    - name: Inbox triage
      on: { created: { add: { tags: [inbox] } } }
```

- `false` takes none: the file runs only its own rules. `true`, or no `shared:`, takes them all.
- A list of names takes only the shared rules with those names; an own rule with the same name still takes its place.
- Only the file lotar picks for the scope counts (the project's, else home, else the repository's): a project file without `shared:` takes all shared rules even when the repository file says `shared: false`.
- In the server folder's repository file, which holds the shared rules, `shared:` changes nothing.
- A `shared:` that isn't `true`, `false` or a list of names is reported, and the shared rules apply; `lotar config validate` fails on it.
- `lotar automation simulate` and `lotar config show --explain` print a line when the scope takes none or only some of the shared rules, naming the file; for a list, it names the allowed rules and which of them an own rule of the same name replaces or turns off.

A `lotar` command in a served folder (`lotar automation run`, `lotar automation simulate`, a change written while the hub is down) runs the same merged rules: it finds the instance from the record the hub leaves for the folder, also after the hub stopped, or from `LOTAR_INSTANCE_DIR` (see [Hub](serve.md#hub)).

`run` actions of the shared rules, like the instance's agent profiles, need the instance's tasks folder trusted as well: a served folder's `run` actions run only when both it and the instance are trusted (`lotar trust --tasks-dir <server folder>/.tasks`).

`run` actions from the repository files (project and global) only run after you trust the repository with [`lotar trust`](trust.md), and again after those files change outside LoTaR. Until then each skipped `run` is reported on stderr, as an `automation_skipped` SSE event and as a comment on the ticket (`Automation rule '<name>' skipped on <ID>. ...`); the rule's other actions (`set`, `add`, `remove`, `comment`, `notify`, `tell_agent`) still apply. `lotar trust` then runs each skipped `run` as it would have run, unless its rule's `run` changed since (see [trust](trust.md#skipped-runs)). Rules from the home file always run. In a `lotar serve` [hub](serve.md#hub), a change to a served folder's ticket runs that folder's rules, and its `run` actions need that repository to be trusted.

## Agent job queueing

When you assign a ticket to an agent profile (e.g., `@claude-review`), LoTaR automatically starts an agent job. No explicit action is needed in your automation rules—assigning to an agent **is** the trigger.

The jobs an event starts wait until all its rules have run, whether the change itself or a rule assigned the agent, so they get the fields those rules set, in any rule order. A failed rule doesn't stop them; a rule with a long `run` delays them. When a later rule gives the ticket to someone else or to nobody, the earlier agent gets no job and the ticket's event log says so.

An Epic is the exception: it groups child tickets, it is planned, not worked, and LoTaR never starts an agent job for one, whatever the rules say (the type name `Epic`, in any case). Assigning an Epic to an agent profile queues no job and comments `No @<agent> job: <ID> is an Epic: it groups child tickets, and lotar starts no agent job for it.` on the ticket; `tell_agent` leaves it unassigned and says the same; `lotar automation simulate` shows "No agent job". A job queued before the ticket became an Epic leaves the queue without starting and says why on the ticket; a commit-only retry of a finished job still makes its commit. `lotar agent run` and the REST API refuse an Epic with that reason.

Automation rules define what happens during the job lifecycle:

```yaml
automation:
  rules:
    - name: Agent lifecycle
      when:
        assignee: "@agent"
      on:
        job_started:
          set:
            status: InProgress
        job_completed:
          set:
            status: NeedsReview
            assignee: "@assignee_or_reporter"
        job_failed:
          set:
            status: Todo
            assignee: "@reporter"
```

A ticket that waits for an open prerequisite (`depends_on`, or another ticket's `blocks`) gets no job yet: it goes to the first status of its project's [`issue.blocked_states`](config.md#waiting-states) (unset, its status stays), keeps its agent as assignee, and gets an automation comment that names what it waits for. The job waits next to the agent queue (`lotar agent queue` lists it). Once the last prerequisite is done, it starts as it was asked for (agent, prompt, session, model) and the ticket gets back the status it had. A ticket that was in one of its `issue.blocked_states` before the job was held back, such as one filed as `Blocked`, waits for a future due date too: the first [`lotar automation run`](#running-rules-on-a-schedule) on or after that day starts the job. On a ticket held back from any other status the due date is a deadline and delays nothing. A ticket given to someone else meanwhile drops the job, and so does one closed meanwhile (set to a done state of its project, by any command, the web UI or a rule); a queue that can't be read then keeps the job, and the reason goes to stderr and into an `automation_failed` event: `lotar agent queue remove` takes it out. A job that can't start then (the ticket can't be read or get its status back, or the queue refuses the job) keeps waiting, and the reason goes to stderr and into an `automation_failed` event. A dependency check that can't read the graph (a busy lock is tried again first) changes nothing on the ticket: the reason goes into a comment, to stderr and into an `automation_failed` event, and the job waits in the [queue](agent.md). The queue checks the prerequisites just before it starts any job: an open one blocks the ticket and holds the job back as above, and a check that still fails is tried 3 more times, then the job is dropped with a comment on the ticket. A job that can't be held back (the ticket or the queue can't be written) is tried again the same way and never started.

A profile with `wait_for_prerequisites: false` skips all of this: its jobs start with open prerequisites, from the assignment and from the queue, and the ticket keeps its status. Use it for a job that doesn't need them done, such as a triage that only looks at a question on the ticket. `extends` passes the key on, and `wait_for_prerequisites: true` sets it back:

```yaml
agents:
  triage:
    runner: claude
    wait_for_prerequisites: false
```

Statuses in rules must exist in your project. The default states are Todo, InProgress, NeedsReview and Done. Some examples below also use `Testing` and `HelpNeeded`; the agent templates add those states (`lotar init --workflow agent-pipeline`, `agent-reviewed` or `agent-team`). `lotar automation simulate` warns about a status that does not exist.

## Triggers (`when`)

Rules only evaluate on task changes. The short form `status: InProgress` means “status changed to InProgress.” Use `changes` for explicit transitions.

Every field condition needs its field to change in the update that fires the rule, also inside `all`. `all: [ {status: Done}, {tags: {any: [urgent]}} ]` fires only when one update sets the status to Done and changes the tags; setting the status of a ticket that is already tagged `urgent` does not fire it. The exceptions look at the task as it is now: `sprint`, `release` and [relationship](#relationship-conditions) conditions, the time conditions below, `before`/`within`/`older_than` on `due_date`, and `assignee: { exists: ... }`. `lotar automation simulate` tells you which fields a rule needs to change ([Simulating rules](#simulating-rules)).

To check a field's value without requiring it to change, put the condition under `current`. It looks at the task as it is now, takes the same conditions as `when`, and works next to change conditions and inside `all`, `any` and `not`. This rule fires when a Change ticket moves to InProgress, although its type did not change:

```yaml
when:
  all:
    - current: { type: Change }
    - status: InProgress
```

A rule whose only condition is under `current` fires on every update of a matching task. `changes` inside `current` never matches (nothing changes in the task as it is now), and saving such a rule through LoTaR warns about it. The web UI's rule editor shows rules with `current` but edits them only in YAML, as with `not`. A condition with an empty value (`reporter: ""`, `tags: []`) is YAML-only there too.

Supported combinators:

- `all`: all conditions must match (AND)
- `any`: at least one condition matches (OR)
- `not`: invert a condition
- `changes`: explicit from/to checks ([Fields for `changes`](#fields-for-changes))
- `current`: conditions on the task as it is now
- `comment`: conditions on the comment of a `commented` event
- `job`: conditions on the agent job of a job event
- `work`: whether the ticket's commits are on main (see [Work conditions](#work-conditions))

Conditions ignore letter case, of names, tags and text alike, and keep accents: `übung` matches `Übung`, `anne` doesn't match `Änne`. Only a regular expression (`matches`) counts letter case, unless it starts with `(?i)`.

A field condition can also test the value with a regular expression, e.g. `title: { matches: '^\[ops\]' }`. Patterns use the same syntax as [search text](list.md#search-text); an invalid pattern is rejected when the rules are saved through LoTaR.

The web UI's rule editor separates the entries of a list with commas. It shows a rule with a comma inside an entry (`title: { any: ["a, b", c] }`, a tag, a `run` argument), but edits it only in YAML.

### Version conditions

`version` tests a [version field](./config.md#version-fields) against a range, written as in [searches](./list.md#version-fields): `>=0.13 <0.14`, `0.13`, `^1.2`, `~0.13.2`. It matches when one of the field's versions is in the range. A declared custom field can stand at the top level or under `custom_fields`, in any letter case; both need the field to change in the update, unless the condition is under `current`:

```yaml
when:
  all:
    - current: { affects: { version: ">=0.13 <0.14" } }
    - status: InProgress
```

```yaml
when:
  custom_fields:
    fixed_in: { version: "^1.0" }
```

An unreadable range is rejected when the rules are saved through LoTaR.

### Effort conditions

`effort` compares what the value means, not how it is written: `2h`, `120m` and `2.00h` are equal, and so are `5pt`, `5.0pt` and `"5"` (a bare number needs quotes). Hours never equal points. Values are compared as LoTaR saves them, with two decimals, so `20m` equals `0.33h`. This holds for a plain value, a list, `equals`, `in`, `any`, `all` and `none`, in `when`, `current`, `not` and the `from` and `to` of `changes`.

```yaml
- name: Split big tickets
  when: { effort: [16h, 24h] }        # also refuses 960m and 2d
  on:
    updating: { refuse: "Split this ticket first" }
```

`contains`, `starts_with` and `matches` test the stored text: hours with two decimals (`16.00h`), points without trailing zeros (`5pt`). An effort that can't be read (`effort: big`) never matches, and LoTaR [warns about it](#validation).

### Release conditions

`release:` checks the ticket's [releases](./releases.md) as they are now, like `sprint:`. A value is `@next` (the first planned release in version order), `@planned` or `@released` (in a release in that state), or what the `release:` search term takes: an ID, a version, a label or a version range. A label that several releases share matches no ticket.

```yaml
when: { status: Done, release: { exists: false } }        # done, in no release
when: { release: '@next' }                               # in the next planned release
when: { release: { in: ['0.15', '#7'] } }                # in a 0.15.x release or in #7
when: { release: { version: '>=0.15 <0.16' } }           # in a release in that range
```

### Relationship conditions

`depends_on`, `blocks`, `related`, `children`, `fixes`, `parent` and `duplicate_of` check the ticket's [relationships](./task.md#relationships) as they are now, like `sprint:`. A value is a ticket ID (`DEV-12`), or `<repo>:<ID>` for a ticket in another repo, as the relationship stores it (`lotar:DEV-374`). For a ticket that [moved](./task.md#move), a rule may name its current ID or any earlier one, whichever the relationship stores; `starts_with`, `matches` and other text that isn't a whole ID compare its current ID. Events, `lotar automation run` and `simulate` match alike. Links set when the ticket is created (`lotar add --depends-on`) are in place for the `created` rules. A declared custom field of the same name is checked instead.

```yaml
when: { status: Blocked, depends_on: { exists: true } }   # waits for another ticket
when: { parent: DEV-12 }                                  # a child of DEV-12
when: { related: { none: [DEV-488] } }                    # not related to DEV-488
```

Every kind compares whole IDs, in any letter case: `parent: [DEV-1]` or `{ contains: DEV-1 }` doesn't match a child of DEV-12. To test part of an ID, use `starts_with` or `matches`.

### Time conditions

Three fields name a moment in the task's past and take `older_than`, `within` or `before` (and `exists`). They always look at the task as it is now, so they work in every rule:

- `created`: when the task was created.
- `modified`: when it last changed.
- `status_changed`: when it entered its current status (the latest status change in its history, else its creation).

`older_than: 30d` means more than 30 days ago; `within: 7d` means in the last 7 days. Spans take `h`, `d` and `w` (for example `12h`, `30d`, `2w`). `due_date` is compared by day, so its spans take only `d` and `w`, and `within` looks ahead instead (due in the next N days).

`lotar config validate` and saving through LoTaR reject an unreadable span, a span too large to compute with (such as `99999999999d`), and one of the three fields without a time operator. In a rule file that already holds such a span, the condition doesn't match.

```yaml
when:
  all:
    - status: Done
    - status_changed: { older_than: 30d }
```

Examples:

```yaml
when:
  all:
    - status: InProgress
    - any:
        - priority: High
        - tags: { any: [urgent, customer] }
```

The web UI's rule editor joins one list of conditions with either "all" or "any". It shows a rule with an `any` beside other conditions, or with several conditions in one entry of an `any`, but edits it only in YAML.

```yaml
when:
  changes:
    status: { from: Todo, to: InProgress }
```

### Fields for `changes`

`changes` takes `status`, `assignee`, `reporter`, `priority`, `type` (or `task_type`), `title`, `description`, `due_date`, `effort`, `tags` (or `labels`), and custom fields by name or as `field:<name>`, in any letter case. A field that was or becomes empty has no value on that side: `exists: false` matches it.

```yaml
when:
  changes:
    area: { from: { exists: false }, to: backend }    # custom field
```

The web UI's rule editor edits plain values and lists under `from` and `to`. A rule with an operator there, such as `exists`, it shows but edits only in YAML, as with `not`.

It can't match `sprint`, `release`, [relationships](#relationship-conditions), `created`, `modified` or `status_changed`: such a condition never matches, and saving or validating the rules [warns about it](#validation). Name them outside `changes`, where they are checked as they are now; the `sprint_changed` and `release_changed` events fire when a ticket's sprints or releases change.

### Comment conditions

`comment: { answer: ... }` checks the option keys an answer comment chose ([Questions and answers](./comment.md#questions-and-answers)), matched like `tags` (`answer: close`, `answer: { any: [fix, retry] }`); a comment that answers nothing matches only `exists: false`. In the action, `${{comment.choice}}` is the chosen keys joined with ", " and `${{comment.note}}` the answerer's own words.

```yaml
- name: Owner chose WontDo
  when:
    comment: { answer: wontdo }
  on:
    commented:
      comment: "Closed by ${{comment.author}}: ${{comment.note}}"
```

`questions: { open: ... }` counts the ticket's open questions as it is now: question comments no answer points to and not deleted, as `lotar list --has question` counts them, so a withdrawn (deleted) question counts for nothing. `open` takes a number (`open: 0`) or bounds (`open: { gt: 0 }`; also `gte`, `lt`, `lte`, `equals`). It works on every event; on `commented` the new comment is already counted, so `open: 0` next to an answer condition fires on the answer to the last open question and not on the earlier ones. `${{ticket.open_questions}}` is the count.

```yaml
- name: All questions answered
  when:
    all:
      - comment: { answer: { exists: true } }
      - current: { questions: { open: 0 } }
  on:
    commented:
      tell_agent:
        message: "${{comment.author}} answered every question on ${{ticket.id}}: read the answers and continue."
```

`comment: { review: ... }` checks the verdict of a review comment ([Reviews](./comment.md#reviews)): `review: block`, `review: pass`, or any field condition; a comment that reviews nothing matches only `exists: false`. In the action, `${{comment.review}}` is the verdict and `${{comment.commit}}` the commit reviewed.

```yaml
- name: "Review blocked: back to @fix"
  when:
    comment: { review: block }
  on:
    commented:
      set: { assignee: "@fix", status: InProgress }
      comment: "Review blocked at ${{comment.commit}}; back to @fix."
```

`comment: { author: ... }` checks who wrote the comment that fired a `commented` rule. The author takes the same conditions as `assignee`: a name, a list of names, operators such as `starts_with` or `exists`, and the placeholders `@user`, `@agent` and `@any`. Names match case-insensitively. It works inside `all`, `any`, `not` and `current`, and never matches on other events, so put it only on rules with a `commented` hook. Comments from versions before 0.14 have no author: they match only `exists: false` (or `not`).

`comment: { verified: true }` matches a comment whose author LoTaR knows, not only a name someone sent ([Who makes the change](#who-makes-the-change)): add it beside `author` where an answer decides something. `lotar automation simulate` can't know who wrote a comment and takes the author as verified.

```yaml
- name: Owner answered
  when:
    all:
      - comment: { author: mallox }
      - current: { assignee: mallox }
  on:
    commented:
      set: { assignee: "@reporter" }
      comment: "${{comment.author}} answered; back to the reporter."
```

`lotar automation simulate --event commented` checks comment conditions against the ticket's latest comment and says whose it is (`Checked against the latest comment, by mallox.`).

### Job conditions

`job: { error: ... }` checks why an agent job failed or paused: the job's last message, such as the runner's error (`t3 exited with exit status: 1: error: tests failed`) or a paused job's note (`Paused, not failed: codex hit its usage limit (...)`). It takes any field condition; `matches` is case-sensitive, so add `(?i)` to ignore case. A job that completed or was cancelled has no error and matches only `exists: false`. `job` conditions never match on other events, so put them only on rules with job hooks. A job that stops on a usage limit pauses and runs again after the reset (see [Usage limits](agent.md#usage-limits)), so `job_failed` rules don't see it. This rule retries a failed job on another agent unless it failed in setup:

```yaml
- name: Retry on another agent
  when:
    all:
      - assignee: "@fix"
      - not: { job: { error: { matches: '(?i)worktree setup' } } }
  on:
    job_failed:
      set: { assignee: "@fix-retry" }
```

`job: { pause: ... }` matches the [queue pause](agent.md#paused-queue) a `job_paused` job opened: `auth` (a provider's login fails), `network` (its API can't be reached), `runner` (the server of the job's runner, T3 Code's, doesn't run), `signing` or `disk`. A job that joined an open pause (another ticket's job opened it, or it is a retry that failed the same way) or paused on a usage limit opened none, so it matches only `exists: false`. That makes one notice per pause, not one per held ticket. This rule hands the ticket whose job found an expired login to you, with the provider's name:

```yaml
- name: Login expired
  when:
    job: { pause: auth }
  on:
    job_paused:
      set: { status: HelpNeeded, assignee: mallox }
      comment: "The ${{agent.provider}} login fails: its jobs wait. Sign in again (claude auth login, codex login); the next try resumes them."
```

`job: { status: ... }` matches the status someone, the job's agent included, set on the ticket while the job ran: it is [recorded and applied after the end rules](agent.md#status-and-assignee-during-a-job), so a plain `status` condition still sees the old one. It works on `job_completed`, `job_failed` and `job_cancelled`, also for a job end that waited for its ticket or config to read again, and takes any field condition. A job without a recorded status matches only `exists: false`, as do `job_started` and `job_paused` (a paused job's retry carries the status to its own end). A recorded status replaces only the rule's `set.status`: without this condition, the rule's assignee still applies and starts its agent. This rule sends finished work to review, unless the ticket was set Blocked meanwhile:

```yaml
- name: Review finished work
  when:
    all:
      - assignee: "@fix"
      - not: { job: { status: Blocked } }
  on:
    job_completed:
      set: { status: Reviewing, assignee: "@review" }
```

The ticket then ends Blocked, still assigned to `@fix`, and no agent starts. A LoTaR version that doesn't know `job: { status: ... }` skips the rule and warns, so update every LoTaR that reads the rules first.

`lotar automation simulate` has no job to check, so a `job` condition doesn't match there.

### Work conditions

`work: { landed: false }` matches a ticket whose work isn't on main yet; `landed: true` matches one whose work is. The ticket's work is its agent branch (`agent/<ID>`, while it exists) and the commits of its newest hand-off comment (`--commit`). A commit a comment names as dropped on purpose (`lotar comment --dropped "<sha>: <why>"`, such as one a review blocked) doesn't count, in the newest hand-off and on the agent branch, also in the other repositories the ticket names; their other commits still do, and count together as landed once main has their combined change, also squashed with other work or with a kept change on the line next to a dropped one, and a kept change that rewrote a dropped one's lines wins; a kept change around a dropped line, which git can't tell from one that moved it, holds Done back until main has the branch's lines as they are. With a dropped commit, a hand-off commit the agent branch (or another hand-off commit) holds counts together with it; without one, each hand-off commit counts on its own. A commit counts as landed when main has it or the same change, so a rebased or cherry-picked merge counts too, and so does a branch whose remaining changes main already removed. An old copy of a commit main has amended with ticket files since, which a branch made from main's tip starts with, is no work of the ticket: same author, author date and subject, and the same changes outside the tasks directory. One that differs elsewhere still counts as work. Hashes the repository doesn't have, such as a commit in another repo, are skipped; the other repositories count as the merge sees them: when one the ticket names by a path in its description or comments has `agent/<ID>` with commits beyond its main checkout's branch, the work hasn't landed, unless that branch holds their changes already, such as amended with other files. A ticket without work matches `landed: true`; outside a git repository, or when git fails in this one, `work` matches neither (git failing in another repository leaves this one's answer), so a [refusal](#refusing-a-change) built on it lets the change through. It looks at the ticket as it is now and runs git, so LoTaR asks git only when the answer can change whether the rule matches: a [refusal](#refusing-a-change) of `status: Done` with `work: { landed: false }` runs git for a change to Done, not for a tag or title edit.

### Actor conditions

`actor: <name>` matches who makes the change, and `actor_verified: true` whether LoTaR knows it. They work only on `updating` rules; see [Who makes the change](#who-makes-the-change).

### Special assignee placeholders

- `@agent`: any configured agent profile
- `@user`: any non-agent assignee
- `@any`: any non-empty assignee

## Actions (`on`)

Actions define what happens at different points in the automation lifecycle:

- `created`: when the task is created
- `updated`: when the task changes
- `updating`: before a change or a new ticket is saved; its only action is `refuse` (see [Refusing a change](#refusing-a-change))
- `assigned`: when the task's assignee changes
- `commented`: when a comment is added to the task
- `sprint_changed`: when the task's sprint memberships change
- `release_changed`: when the task's releases change
- `archived`: before the task moves into the read-only `@archive` folder, so the rule's actions can still change it; `unarchived`: after it leaves the folder
- `deleted`: before the task is deleted, soft or hard (`--hard`), so the rule's actions can still change it; a task that is already deleted fires nothing again; `restored`: after a deleted task is restored
- `moved`: after the task moved to another project, on its new ID; `${{previous.id}}` is the old ID
- `sprint_started` / `sprint_closed`: on each task of a sprint when the sprint starts or closes (`actual.started_at` / `actual.closed_at` set where empty: `lotar sprint start`, `lotar sprint close`, a sprint update), with the sprint in `${{sprint.*}}`
- `released`: on each task of a release when the release goes out (`released_at` set where empty), with the release in `${{release.*}}`
- `job_started`: when an agent job begins
- `job_completed`: when an agent job succeeds
- `job_failed`: when an agent job fails
- `job_cancelled`: when an agent job is cancelled
- `job_paused`: when an agent job pauses instead of failing: on its provider's [usage limit](agent.md#usage-limits) until the reset, with a [paused queue](agent.md#paused-queue), or when a [taken-over job](agent.md#jobs-whose-process-died) runs again in a new session: one that can't resume its session, or one (`t3` too) whose process exited before it started its agent's session. No `job_failed` rule runs then; the job's retry runs the end rules. A `t3` job that can't resume its session fails instead (a new session would start a second thread beside the one that may still run in T3 Code), and so does a job with nothing to run again (an older build's record, or a job that already ran again 3 times): their `job_failed` rules run. `job: { error: ... }` matches the pause note: for a usage limit it names the provider and when the job runs again, for a paused queue the cause and when the queue tries again, for a taken-over job why its session couldn't be resumed, or "before it started an agent session, at: <its last logged step>"
- `manual`: only when started on purpose: **Run now** in the web UI, `lotar automation run`, `POST /api/automation/run`, or cron calling one of them (see below)
- `unblocked`: on a ticket whose last open prerequisite (`depends_on`) reaches a done state (see [When prerequisites are done](#when-prerequisites-are-done))
- `plan_drift`: on the next ticket the [budget planner](agent.md#budget-planner) would start (else its first ticket in flight) when its forecast leaves a provider's budget: `ahead` uses the window up before the reset, `behind` leaves more than 10% of it unspent with tickets waiting; once per window and direction, with `${{plan.*}}`
- `queue_stall`: when the agent queues [stall](agent.md#queue-stalls): work that could start has waited, with fewer jobs running than `agent.stall.running`, at every look for `agent.stall.minutes`. Once per stall, on the first waiting ticket that could start, with `${{stall.*}}`
- `queue_moving`: at the first look without a stall after a stall fired `queue_stall`, on the same ticket, with `${{stall.*}}` from that look
- `agent_anomaly`: on the ticket of a job whose start makes its agent profile loop or the ticket run away ([runaway agent work](agent.md#runaway-agent-work)); once per profile or ticket per window, with `${{anomaly.*}}`
- `start`: legacy catch-all that fires on every matching task change, after the specific hook

Older files may use `job_start`, `complete`/`success`, `error`/`failure` and `cancel` for the job hooks; they still work.

The sprint and release events skip tasks that are deleted or archived, and deleting a sprint or a release fires no `updated`, `sprint_changed` or `release_changed` on them. These events check `when` on the task as it is, like `commented` and `unblocked`; a failing rule is reported and doesn't stop the archive, delete, move or sprint change. A no-op (archiving an archived task, deleting a deleted one, restoring an active one, a `--dry-run` move, adding a task to a sprint it is in, removing it from one it isn't in, creating a sprint or release that is already started or released, a new `released_at` on a released release) fires nothing.

Adding, moving or removing a task in a sprint, or setting its `sprints`, fires `updated` and `sprint_changed` once per task whose sprints changed, after the sprint files are saved. A move from one sprint to another is one change, with the old sprints in `${{previous.sprints[*]}}` and the new ones in `${{ticket.sprints[*]}}`; a failing rule is reported and the sprint change stays. Reordering a sprint fires nothing, and a task created in a sprint fires `created`, not `sprint_changed`. A sprint change of an archived task fires both events when it is forced (the global `--force-archived` flag, REST `?force_archived=true`, MCP `force_archived: true`, which `sprint_remove` doesn't take). Without force, taking an archived task out of a sprint fires nothing. Taking a deleted task out never fires anything, forced or not.

A status or assignee someone sets while the job runs (an agent handing the ticket back, for example) is the job's outcome: it replaces the `set.status`/`set.assignee` of the `job_completed`, `job_failed` and `job_cancelled` rules, whose other actions still run. A hand-back to an agent-named reporter (`claude`, `codex`) is dropped when one of these rules sets an assignee. Applied when the job ends, the outcome fires the `updated` and `assigned` rules like any other change. A ticket that was reassigned while the job ran (by a rule started with `lotar automation run`, for example) runs none of these end rules. See [Status and assignee during a job](agent.md#status-and-assignee-during-a-job).

A review job that comments its verdict (`Review: passed`, `Review: blocking`) but forgets the tag gets `review-passed` or `review-blocked` from that comment before its `job_completed` rules run; only comments the job's own agent posted count, or those of the paused job whose session it continues. See [Status and assignee during a job](agent.md#status-and-assignee-during-a-job).

Actions support `set`, `add`, `remove`, `comment`, `note`, `notify`, `run`, `agent`, `tell_agent`, `queue`, and `archive`; `updating` supports only `refuse`.

```yaml
on:
  start:
    set:
      status: InProgress
      assignee: "@assignee_or_reporter"
    add:
      tags: [automation]
  job_completed:
    set:
      status: NeedsReview
  job_failed:
    set:
      status: HelpNeeded
    add:
      label: "Help Needed!"
```

### Action fields

- `set`: any task field (status, assignee, reporter, priority, type, title, description, due_date, effort, tags, custom_fields).
  An empty value clears the field: `assignee: ""`, `null`, `~` or nothing after the colon, for tags also `[]`. This works for `assignee`, `reporter`, `due_date`, `effort`, `description`, `tags` (or `labels`) and each field in `custom_fields`. Every ticket has a `status`, `priority`, `type` and `title`, so an empty value for one of them is skipped like an [invalid one](#validation). A field the rule leaves out stays as it is.
- `add/remove`: tags/labels, sprint membership (`sprint: <sprint reference or @active>`; adding skips a deleted or archived ticket), release membership (`release: <release ID, version or label, or @next>`; adding keeps the ticket's other releases, an unknown release, or a label that several releases share, is skipped), and relationships (`depends_on`, `blocks`, `related`)
- `run`: execute a command when the action fires
- `comment`: add a comment to the task, or ask a question with options (see [Asking a question](#asking-a-question))
  A plain comment that repeats one `automation` wrote on the ticket in the last 24 hours (same text, not deleted) is left out: a rule or loop that fires every few minutes adds each text once a day. Put what differs in the text (`${{agent.job_id}}`, `${{ticket.status}}`) when every event needs its own comment. Questions are always written, and so are comments `lotar comment` writes with `automation` as reporter.
- `note`: add a line to the ticket's event log, outside git, instead of a comment in the ticket file (see [Comments and the event log](#comments-and-the-event-log)). Takes the same `${{...}}` variables as `comment`; a rule with both writes both.
- `notify`: send a notification to your devices: a text, or a `title` and a `body` (see [Phone notifications](#phone-notifications))
- `agent`: `model`, `effort` and `prompt` for the agent job this action starts by assigning the ticket to an agent profile (see below)
- `tell_agent`: a message for the ticket's agent, queued to its running job or starting the agent (see [Telling the ticket's agent](#telling-the-tickets-agent))
- `queue`: `first` or `machine`: put the ticket's waiting agent job at the front of the queue (see [Moving the job to the front](#moving-the-job-to-the-front))
- `refuse`: only on `updating`: turn the change down with this text (see [Refusing a change](#refusing-a-change))
- `archive`: `true` moves the task into its project's `@archive` folder, `false` brings it back (see `lotar task archive`). It runs after every other part of the action, because archived tasks are read-only. To archive tasks some time after they finish, use a manual rule run from cron (below), or `lotar task archive --select 'status:done -recent:30d'`.

```yaml
automation:
  rules:
    - name: Archive finished work
      when:
        status: Done
      on:
        updated:
          comment: "Done; archiving."
          archive: true
```

### Comments and the event log

A comment is part of the ticket's record: it is in the ticket file and in git. Status notes that only say what LoTaR or a rule is doing go to the ticket's event log instead: one JSON-lines file per ticket, `ticket-<ID>.jsonl`, in the project's job log folder (`agent_logs_dir`, default `.tasks/@agent-logs`, which git ignores). Each line has the time, the actor (`automation`) and the text. `lotar task timeline`, the MCP tool `task_timeline` and the web Timeline tab show these notes next to the comments as kind `event`; the web filter can hide them.

LoTaR writes these notes to the event log:

- a job waits for its open prerequisites, or its prerequisites couldn't be checked and it waits in the queue
- a rule skipped its `run` in an untrusted workspace, and what ran (or didn't) after `lotar trust`
- a rule told no agent yet (the message waits for the next job)
- an assignment, by hand or by a rule, couldn't queue its agent job (`Could not start an agent job: <error>` or `Could not queue the agent job: <error>`); assign the agent again once the cause is fixed

These stay comments, because a person or the merge acts on them: questions, hand-backs, failures (a run that failed or timed out, "told no agent: <error>", a queued job that didn't start), lotar's merge result ("Merged without an agent", "Nothing to merge") and its hand-off to the merge agent, whose failed checks keep the merge from landing until a later report names them passed.

With job logs off (`agent_logs_dir: off`), or when the log can't be written, a note becomes an `automation` comment instead and LoTaR warns on stderr, so nothing is lost.

```yaml
automation:
  rules:
    - name: Note the job start
      on:
        job_started:
          note: "Job ${{agent.job_id}} started"
```

Relationship actions use the shared relationship mutation rules: adding or
removing `depends_on`, `blocks`, or `related` also updates its reciprocal
assertion. Dependency evaluation includes incoming `blocks` declarations from
legacy one-sided data, not only a task's stored `depends_on` array. Missing,
deleted, or unreadable prerequisites remain unresolved. Each prerequisite is
evaluated against its own project's done-state policy. Relationship repair is
maintenance and does not itself request a status change or agent launch.

### Asking a question

`comment` takes the comment's text, or a map with `text` and a `question`. The question has the fields `lotar comment --question` writes ([Questions and answers](./comment.md#questions-and-answers)): `options` (each a `key`, a `label` and an optional `set`), `recommended` (an option's key), `multiple` (several options may be chosen; default `false`) and `other` (a free-text answer is allowed; default `true`). The comment's author is `automation`, as for other rule comments, and it fires no `commented` rules. `lotar list --has question` finds the ticket, and an answer (`lotar comment <ID> --answer <key>`, the web UI) applies the chosen option's `set`: `status`, `assignee`, `reporter`, `priority`, `type`, `due_date`, `effort` or `tags`. A map without `question` writes a plain comment. A question with the text and option keys of one still open on the ticket writes nothing, and the run reports the open question's date ([Questions and answers](./comment.md#questions-and-answers)).

`text` and each option's `label` take `${{...}}` templates; keys, `recommended` and the `set` values are taken as written. A `text` that comes out empty writes no comment.

```yaml
automation:
  rules:
    - name: Ask about stale work
      when:
        status: InProgress
        modified: { older_than: 30d }
      on:
        manual:
          comment:
            text: "${{ticket.id}} hasn't moved for a month. What should happen?"
            question:
              options:
                - { key: close, label: "Close it", set: { status: WontDo } }
                - { key: keep, label: "Keep it, I'm on it" }
                - { key: hand, label: "Hand it to ${{ticket.reporter}}", set: { assignee: "@reporter" } }
              recommended: keep
```

An option's `set` clears a field with an empty value or `null` (`set: { assignee: null }`), as `--set` does in [`lotar comment`](./comment.md#questions-and-answers); an empty `status`, `priority` or `type` is refused.

Saving the rules (web UI, REST) and `lotar config validate` refuse a question without options, a key that isn't letters, digits, `-` or `_`, a key used twice (case doesn't matter), an option without a label, a `recommended` that is no option, a `set` field an answer can't set, an unknown status, priority or type in `set`, an empty `text`, and unknown fields in `question`; the message names the rule and the event (`Rule 'Ask about stale work' (manual): comment question: option key 'a' is used twice`). A rule file edited by hand with such a question fails that action when it runs: no comment is written and the error is reported like that of other failed actions. The web rule builder shows a rule with a question, or any `comment` written as a map, as YAML-only, so it is edited in the YAML view. `lotar automation simulate` lists the question with its options (`Ask: ...`).

### Agent run settings

When an action hands the ticket to an agent profile, `agent` sets how that job runs: `model`, `effort`, `provider` and `thread_name` (for the [`t3` runner](agent.md#t3-code-threads)), `session` and `prompt`. `session: continue` runs the job as the next turn of the ticket's session of the same profile, else of its newest session (see [Sessions](agent.md#sessions)); `session: fresh` starts a new session, for a reviewer that shouldn't check its own work. Each value overrides the profile's own; leave one out to keep the profile's. `prompt` replaces the default request ("work on the ticket") and accepts the same templates as comments. A queued job also remembers its ticket: when that ticket is deleted, the job leaves the queue unstarted, also when a new ticket took its ID, and a job queued for the new ticket replaces it. `thread_name` names the job's T3 Code thread, also a continued one. Settings on an action that doesn't assign an agent have no effect. Assigning an agent profile by hand (CLI, web UI, REST) starts its job with the `agent` settings of the first rule whose action assigns that profile, so a reviewer assigned by hand gets the review prompt; with no such rule it gets the default request.

```yaml
- name: Hand over to testing
  when:
    assignee: "@implement"
  on:
    job_completed:
      set:
        status: Testing
        assignee: "@test"
      agent:
        model: haiku
        effort: low
        prompt: "Run the test suite for ${{ticket.id}} and report failures as a comment."
```

When the templates in each setting are filled in:

| Setting | `${{ticket.…}}` | `previous`, `comment`, `job`, `unblocked` |
| --- | --- | --- |
| `model`, `effort`, `provider` | once all rules of the event have run, before the job is queued | when the rule fires |
| `prompt` | when the job starts, so a job that waited in the queue gets the ticket's current title | when the rule fires |
| `thread_name` | when the job starts | stay empty |

So a ticket can pick its own model, and a rule can pick it for a job that another rule of the same event starts. A value that expands to nothing counts as not set, so a ticket without the field gets the profile's values:

```yaml
- name: Fix new findings
  on:
    created:
      set:
        assignee: "@fix"
      agent:
        provider: "${{ticket.field:provider}}"
        model: "${{ticket.field:model}}"    # the profile's model when the ticket has no `model` field
```

A merge that runs in the fix agent's thread, with its context, instead of a thread of its own:

```yaml
- name: Merge the fix
  when:
    assignee: "@fix"
  on:
    job_completed:
      set:
        assignee: "@merge"
      agent:
        session: continue
```

`lotar automation simulate` lists these settings next to the job it would queue, with the ticket's fields as all rules of the event leave them. `lotar automation run --dry-run` shows them with the ticket's fields as they are now.

### Moving the job to the front

`queue` puts the ticket's waiting agent job at the front of the queue, as `lotar agent queue move` does: `first` like `--first`, `machine` like `--first --machine`, which also goes before the jobs of this machine's other tasks folders ([queue order](agent.md#queue-order)).

```yaml
- name: The job the owner's comment starts goes first
  when:
    comment: { author: mallox }
  on:
    commented:
      queue: machine
```

LoTaR moves the job after all rules of the event ran and their jobs are queued, so the rule may stand before or after the one that starts the job, and the job keeps the [settings](#agent-run-settings) it got. A `run` with `lotar agent queue move` comes too early for that: the event's job isn't queued yet.

- It also moves a job that was already waiting, for example one an answer queued. Several waiting jobs of the ticket all move, in their order.
- Without a waiting job nothing happens and the rule doesn't fail: the job runs already, waits for prerequisites, or another rule took the ticket from the agent. A job queued by a later event isn't moved.
- When several rules of an event have a `queue`, the last one counts.
- A job that `lotar agent run --wait` holds in its own process isn't in the queue file and doesn't move. Every other waiting job is, also one that `lotar serve` queues.

`lotar automation simulate` lists the move. The web UI shows it; its rule editor edits these rules only in YAML.

### Telling the ticket's agent

`tell_agent` hands a message to the ticket's agent, so a comment (or any other event) reaches the agent that works on the ticket:

- A job runs on the ticket: the message is queued as its session's next turn, still in the same job, so the `job_completed` rules run after the agent has dealt with it. A job that runs [in another process](agent.md#jobs-in-other-processes) gets it too, through its session. For a `command` job, a job with the message is queued and starts when the running one ends.
- No job runs: the ticket goes to its agent, which starts with the message as its prompt, as the next turn of the ticket's session of that profile where there is one (as `session: continue` does). The ticket's agent is its assignee when that is an agent profile, else the profile in `agent`, else the last agent profile it was assigned to. Without any of them the action fails and says so. Name `agent` when the last profile may be the wrong one: a ticket a merge agent handed back was last assigned to `@merge`.
- The agent doesn't get the message now: the action leaves a comment on the ticket that says why (`Automation rule '<name>' told no agent on <ID> yet. ...`). Its job waits for a free slot under `agent.worktree.max_parallel_jobs` or for another merge of its repository, another job on the ticket is still waiting to start, the ticket waits for its prerequisites, it reached `max_iterations`, or the job couldn't start. A waiting job starts on its own when a slot frees up. It has no job log until then; `lotar agent queue` lists it with what it waits for.

`message` takes the same templates as comments; `agent` (optional) is a profile name, with or without `@`. The `model`, `effort` and `provider` of the action's `agent` settings apply to a job it starts, which waits for the event's other rules like any other ([when each setting is filled in](#agent-run-settings)). A message to a running job goes out when the rule fires.

Who may talk to the agent is up to the rule's conditions. Pair it with a [comment condition](#comment-conditions), or an agent's own comments come back to it as messages: only runners that get LoTaR's environment (not T3 Code threads) are kept from telling themselves. A job runs at most 10 queued turns; later messages stay on the ticket.

```yaml
- name: The owner's comments reach the agent
  when:
    comment: { author: mallox }
  on:
    commented:
      tell_agent:
        message: |
          ${{comment.author}} commented on ${{ticket.id}}: ${{comment.text}}
          Read it and act on it: answer with a ticket comment, or change the work as it asks.
        agent: fix   # for a ticket not assigned to an agent
```

The web UI describes these rules ("tell the ticket's agent …"); its rule editor edits them only in YAML.

### Assignee tokens for actions

- `@assignee`, `@reporter`: the ticket's assignee or reporter.
- `@assignee_or_reporter`: the ticket's assignee, or its reporter when it has no assignee or an agent profile is assigned.
- `@me`: the person running LoTaR.
- `@round_robin`: the project's `members` in turn, in the order of the list. Each project in a tasks folder has one turn, shared by all its rules and by the CLI, the web UI, REST and MCP, and it goes on after a server restart. When the list changes, the turn goes on after the last member picked, or with whoever took their place in the list.
- `@random`: a random one of the project's `members`.
- `@least_busy`: the one of the project's `members` with the fewest open tickets across all projects; with equal counts, the first in the list.

`@round_robin`, `@random` and `@least_busy` never pick an agent profile, and leave the assignee as it is when the project has no `members`.

The `@round_robin` turns of all projects are kept per machine in one file, `automation-round-robin.json`, in the `lotar` folder of your user cache directory or, when set, in the folder `LOTAR_AUTOMATION_STATE_DIR` names. When something is wrong with that file, the ticket still gets a member:

- **Its content is not valid JSON** (or the file is empty): LoTaR reads it as having no saved turns, without a warning. The next pick replaces the file, so every project in it starts again at its first member. The new turns are saved: with members `alice, bob`, the next ticket gets `alice` and the one after it `bob`, also from another process.
- **It can't be locked, read or written** (another process holds it for more than 2 seconds, permissions, a folder in its place): LoTaR warns on stderr and counts this turn in the memory of the process. A new process starts at the first member again, so with `alice, bob` each separate `lotar add` gives `alice`. Each pick tries the file first, so the saved turns go on once it works again.

### Running commands

Use `run` to execute a command when a rule action fires. Commands run on the server host, and only once the repository is trusted ([`lotar trust`](trust.md)) when the rule comes from a repository file.

```yaml
on:
  job_completed:
    set:
      status: Done
    run:
      command: lotar
      args: [agent, worktree, cleanup, --delete-branches]
      # env: { FOO: bar }
      # cwd: "."
      # ignore_failure: true
      # wait: false  (default: true)
```

Short form (shell command):

```yaml
on:
  job_completed:
    run: "sh -c 'echo $LOTAR_TICKET_ID'"
```

In the short form, template values never become part of the script text. Each `${{...}}` placeholder is replaced with a reference to an environment variable (`LOTAR_TEMPLATE_1`, `LOTAR_TEMPLATE_2`, ...) that holds the value, so a title such as `$(rm -rf ~)` is printed, not run:

- unquoted, `echo ${{ticket.title}}` becomes `echo "${LOTAR_TEMPLATE_1}"` (one argument)
- inside double quotes, `echo "New: ${{ticket.title}}"` becomes `echo "New: ${LOTAR_TEMPLATE_1}"`
- inside single quotes, `sh -c 'echo ${{ticket.title}}'` becomes `sh -c 'echo ${LOTAR_TEMPLATE_1}'`, which the nested shell expands. Without a nested shell, single quotes keep the reference literal, so put placeholders outside single quotes.

A command runs in the workspace root, or in `cwd`. To run one in the ticket's agent worktree, run it through `lotar agent worktree run`, which skips it while a job runs for the ticket: `args: [agent, worktree, run, "${{ticket.id}}", --, cargo, clean, --workspace]` drops a waiting ticket's workspace build output (see [Build output while a ticket waits](agent.md#build-output-while-a-ticket-waits)).

The structured form passes `args` to the program directly, without a shell. If you start a shell there yourself (`command: sh`, `args: [-c, ...]`), read values from the `LOTAR_TICKET_*` variables (`"$LOTAR_TICKET_TITLE"`) rather than placing `${{...}}` in the script. On Windows the short form runs through `cmd`, which cannot keep values out of the command line, so a short-form command with placeholders is refused there; use the structured form or the environment variables.

#### Synchronous vs asynchronous execution

By default, `run` commands execute synchronously (`wait: true`): LoTaR waits for them, gives them an empty stdin, and prints their output to its own stderr, so a command can't break `--format json` output or an MCP connection. The `lotar` writes a command makes wait up to 30 seconds for a busy storage lock, as any `lotar` command does (a set `LOTAR_STORAGE_LOCK_WAIT_MS` is kept). A synchronous command that still fails on a write a busy storage lock refused (its output says `Storage lock … is still busy after 30 seconds; … mutation was not run`, as a `lotar comment` in it prints) runs again, up to four more times, after 2, 4, 8 and 16 seconds (the lock's wait in the process that runs the rule, `LOTAR_STORAGE_LOCK_WAIT_MS`, then doubling); such a command must be safe to run again: one whose first write went through and a later one didn't repeats the first. When every run met the busy lock, the ticket gets a comment once the lock frees: ``Automation rule '<name>' ran its command on <ID> 5 times; each time a storage lock was busy and a write it made did not run. …``. A synchronous command that runs longer than its `timeout` (structured form, e.g. `timeout: 30s`; default 5 minutes) is stopped together with the processes it started, and the action fails. When `wait: false`, the command runs in the background. Async command failures are logged to stderr but do not block the automation. A `run` that a job's start or end fires (its `job_started`, `job_completed`, `job_failed`, `job_cancelled` or `job_paused` rules, and the `updated` or `assigned` rules its outcome fires, such as an agent's hand-back) also leaves a line in `lotar agent logs <job>`: ``Automation rule '<name>' ran `<command>` on <ID>: exit 0 in 2 min.`` with the last 10 lines of its output, the exit code `ignore_failure` let pass (``failed (exit 1) in 12 s, ignored (ignore_failure)``), or the error and how long it ran; one with `wait: false` says it started, and one skipped in an untrusted repository says so. A run elsewhere (a person's `lotar status`, end rules a later worker resumes) prints to stderr only.

#### Command environment

LoTaR injects the following environment variables for automation commands:

- `LOTAR_AUTOMATION_EVENT`
- `LOTAR_TASKS_DIR`
- `LOTAR_WORKSPACE_ROOT`
- `LOTAR_TICKET_ID`
- `LOTAR_TICKET_PROJECT`
- `LOTAR_TICKET_STATUS`
- `LOTAR_TICKET_PRIORITY`
- `LOTAR_TICKET_TYPE`
- `LOTAR_TICKET_TITLE`
- `LOTAR_TICKET_ASSIGNEE` (when present)
- `LOTAR_TICKET_REPORTER` (when present)
- `LOTAR_AGENT_JOB_ID` (when fired from a job event, or by a change a job's command made, also one it sent to a running `lotar serve`)
- `LOTAR_AGENT_PROFILE` (when available)
- `LOTAR_AGENT_RUNNER` (when fired from a job event)
- `LOTAR_AGENT_WORKTREE_PATH` (when fired from a job event and worktrees are enabled)
- `LOTAR_AGENT_WORKTREE_BRANCH` (when fired from a job event and worktrees are enabled)

A queue worker that a command's `lotar` call starts runs without these, except the folder's (`LOTAR_TASKS_DIR`, `LOTAR_WORKSPACE_ROOT`): its later jobs don't belong to that command's ticket or event. So do the hooks of a [merge job](agent.md#lotars-own-merge)'s `git push`.

### Template variables

Template variables use `${{key}}` syntax in these action fields:

- `set`: every field, with each tag and each text in `custom_fields`, also inside a list. Numbers and booleans there keep their type.
- `add` and `remove`: `tags` (or `labels`), `sprint`, `release`, `depends_on`, `blocks` and `related`
- `run`, `comment` (with the option labels of its [question](#asking-a-question)), `note`, `notify` (its `title` and `body`), `refuse`, `tell_agent.message`, and `agent`'s `model`, `effort`, `provider`, `thread_name` and `prompt`

A filled-in value is one tag or one reference, also when it holds a comma. A value that comes out empty clears its field under `set`, as [an empty value](#action-fields) does. An empty tag or list item is left out (when none is left, the tags or the custom field are cleared), and `add` and `remove` skip an empty tag, sprint, release or relationship; the rest of the action still runs.

Available variables:

| Prefix | Variables |
|--------|-----------|
| `ticket.*` | `id`, `title`, `status`, `priority`, `type`, `assignee`, `reporter`, `description`, `due_date`, `effort`, `tags`, `open_questions` (the count of open questions), `field:<name>` (a custom field, in any letter case) |
| `previous.*` | Same as `ticket.*` but for the pre-change state (available on the update-derived hooks `updated`, `assigned`, `sprint_changed`, `release_changed`, `moved`, and the legacy `start`, which also covers task creation where no prior state exists; not available on `commented` or job hooks) |
| `comment.*` | `text`, `author` (empty for a comment without one), `choice` and `note` (the options picked and the note of an [answer](#asking-a-question)), `review` (`pass` or `block`) and `commit` (the commit reviewed) of a review comment, on `commented` events |
| `agent.*` | `job_id`, `runner`, `profile` (empty for a job started without `--agent`), `provider` (the provider the job runs on, also after a [usage fallback](agent.md#provider-usage-holds): `claude` for `claudeAgent`, `codex`, …; else its runner), `worktree_path`, `worktree_branch` (available on job events); after a job ends also `usage`, `cost_usd`, `input_tokens`, `output_tokens`, `turns` when the agent reported them |
| `unblocked.*` | `by` (the prerequisites with their titles: `DEV-1 (Docs), DEV-2 (Release v1.4.0)`) and `ids` (`DEV-1,DEV-2`), on `unblocked` events |
| `sprint.*` | `id`, `label`, `started_at`, `closed_at`, on `sprint_started` and `sprint_closed` events |
| `release.*` | `id`, `version`, `label`, `released_at`, on `released` events |
| `plan.*` | `provider`, `drift` (`ahead` or `behind`), `projected` (percent at the reset at the current pace), `used`, `end` (where the budget ends), `reset`, `waiting` (tickets waiting), on `plan_drift` events |
| `stall.*` | `since` (when the stall began), `minutes` (how long it lasted), `running`, `queued` (entries that could start), `waits` (what they wait for, with counts: `2 for the claude usage hold, 1 starting`), on `queue_stall` and `queue_moving` events |
| `anomaly.*` | `kind` (`profile_loop` or `ticket_jobs`), `subject` (the profile or ticket), `count` (runs in the last hour, or jobs in 24 hours), `usual` (the profile's usual hourly runs; empty for a ticket), `text`, on `agent_anomaly` events |

Lists take a selector in square brackets. `[*]` joins every item with ", ", a number picks one item (`[0]` is the first, `[-1]` the last), and `.field` reads a field of each item:

| List | Fields |
|------|--------|
| `ticket.tags`, `ticket.acceptance_criteria`, `ticket.sprints`, `ticket.releases` (release IDs) | — |
| `ticket.relationships.depends_on`, `.blocks`, `.related`, `.children`, `.fixes` | — (`ticket.relationships.parent` and `.duplicate_of` are plain values) |
| `ticket.comments` | `text`, `date`, `author` (the item itself is the text) |
| `ticket.references` | `code`, `link`, `file`, `attachment`, `jira`, `github` (the item itself is whichever is set) |
| `unblocked.by` | `id`, `title`, `status` (the item itself is `ID (title)`) |

For example `${{ticket.references[*].link}}` lists every link, and `${{ticket.comments[-1].text}}` is the latest comment. The same selectors work for `previous.*`. An index out of range expands to nothing, and so does a name no event provides, which [validation](#validation) warns about.

Example:

```yaml
on:
  start:
    comment: "Status changed from ${{previous.status}} to ${{ticket.status}}"
  commented:
    run: "echo ${{comment.author}} wrote ${{comment.text}}"
```

### Phone notifications

To hear when a ticket starts waiting for you, turn on [notifications](./preferences.md#notifications) in the web UI; that needs no rule. For other events, a rule's `notify` action sends your own words to the devices that have them on:

```yaml
automation:
  rules:
    - name: Tell me about urgent bugs
      when:
        type: Bug
        priority: Critical
      on:
        created:
          notify: "New critical bug from ${{ticket.reporter}}"
        job_failed:
          notify:
            title: "${{ticket.id}}: the fix failed"
            body: "${{ticket.title}}"
```

- A text alone is the body. Without a `title` the notification is titled with the ticket's ID and title; without a `body` it shows the ticket's title. When both come out empty, nothing is sent. Tapping it opens the ticket.
- It works in every event that runs actions, `manual` included.
- Each device chooses Sound, Silent or Off for **An automation rule notifies you** in [Preferences](./preferences.md#notifications); a new device gets them with sound.
- The same text from the same rule on the same ticket comes once in five minutes.
- The `lotar serve` that serves the rule's tasks folder sends it, within about five seconds when the rule ran in another process on the same machine, such as the CLI or an agent job. If that server is down, it sends it when it starts. Without a device that has this kind on, nothing is kept.
- It needs no [`lotar trust`](trust.md), as `comment` doesn't: it runs no command, and a cloned repository's rule reaches only the devices of a server you run for that repository.

A machine without `lotar serve`, or another service, needs a `run` action. It can send a push to your phone through any service that takes an HTTP request, such as [ntfy](https://ntfy.sh) or [Pushover](https://pushover.net). This rule pushes when a ticket is handed to `mallox`:

```yaml
automation:
  rules:
    - name: Push when a ticket needs me
      when:
        assignee: mallox
      on:
        assigned:
          run: 'curl -fsS -H "Title: ${{ticket.id}} needs you" -d "${{ticket.title}}" "https://ntfy.sh/$(cat ~/.config/ntfy-topic)"'
```

- Keep the topic or token out of the repository: read it from a file in your home directory, as above, or from an environment variable of the process that runs LoTaR. With ntfy the topic name is the password, so pick a long random one.
- A rule in the repository's automation file runs commands only after [`lotar trust`](trust.md). A rule in your home file needs no trust, but a project with its own `automation.yml` ignores the home file.
- To limit pushes to one project, such as an inbox project where everything that needs you lands, put the rule in that project's `automation.yml`, or use `created` instead of `assigned` there.
- The push is sent by whichever process makes the change (the CLI, `lotar serve`, an agent job), on that machine.
- For one digest instead of a push per ticket, leave out the rule and send the list from cron ([Running rules on a schedule](#running-rules-on-a-schedule)): `0 9 * * * cd /path/to/repo && lotar list assignee:mallox -status:done | curl -fsS -H "Title: Waiting for you" --data-binary @- "https://ntfy.sh/$(cat ~/.config/ntfy-topic)"`.

## Refusing a change

An `updating` rule runs before a change is saved. When it matches, `refuse` turns the change down: nothing is saved, and the caller gets the rule's text with its name, such as `DEV-12's work isn't on main yet (automation rule 'Work on main first')`. Every change goes through it: the CLI, the web UI, REST, MCP, a rule's own `set`, and the status an agent job ends with. Starting an agent job goes through it too ([Starting an agent job](#starting-an-agent-job)). Its conditions see the change like an `updated` rule does: `status: Done` matches a change to Done, and `${{previous.*}}` is the ticket before it. A new ticket goes through it too (`lotar add`, the web UI, REST, MCP, a finding report): every field it is created with counts as changed, so `lotar add --status Done` matches `status: Done`, `${{previous.*}}` is empty, and `${{ticket.id}}` is the ID the ticket would get; a refused ticket isn't created and its ID stays free. A new ticket has no work yet, so `work: { landed: true }` matches it. `--dry-run` checks the rules too: `lotar status`, `priority`, `assignee`, `due-date`, `effort`, `task edit` and `add` then fail with the same message and exit code as the change itself, and nothing is written. A move to another project (`lotar task move`, REST, MCP) goes through the target project's rules: a status, type, priority, person or custom field the move sets or fits to that project counts as changed, the project itself doesn't, and `${{ticket.id}}` is still the old ID; a refused ticket isn't moved. A refusal rule takes no other action, and `refuse` works on no other hook; saving the rules or `lotar config validate` says so.

A person's change (CLI, web UI, REST, MCP) that is refused gets the error back and leaves nothing on the ticket. A change automation made (a rule's `set`, a job's end rules, the status and assignee an agent job ends with) has no one to tell, so the ticket keeps its status and gets an `automation` comment that names the change, the rule and its text: `Automation couldn't set status to Done: DEV-12's work isn't on main yet (automation rule 'Work on main first')`. At a job's end the comment names the job (`Automation couldn't set status to Done at the end of job job-…: …`), so every job whose end is refused says so on the ticket. The refusal also goes to stderr and into an `automation_failed` event, as other failed actions do. A refusal is final: the job's end rules aren't tried again, and the same comment repeats at most once a day (a rule's `set`, or the same job end processed again). A comment that can't be written goes to stderr and the event only.

These two rules keep a ticket open until its work is on main and its live step ran (a deploy script tags the ticket `live-pending` at the merge and removes the tag when the step passed; it has to remove the tag before it sets Done):

```yaml
automation:
  rules:
    - name: Work on main first
      when:
        all:
          - status: Done
          - work: { landed: false }
      on:
        updating:
          refuse: "${{ticket.id}}'s work isn't on main yet: merge it first."
    - name: Live step first
      when:
        all:
          - status: Done
          - current: { tags: { any: [live-pending] } }
      on:
        updating:
          refuse: "${{ticket.id}} waits for its live step."
```

### Starting an agent job

A job someone starts (`lotar agent run`, the MCP tool `agent_run`, `POST /api/jobs`) goes through the refusal rules as if the ticket were being assigned to the job's profile, also when it already is. A rule on `assignee: "@agent"` or `assignee: "@fix"` therefore stops the start too: no job is queued, the ticket stays as it is, and the caller gets the rule's text. A start with only `--runner claude` counts as an assignment to `@claude`, which `@agent` matches. If the automation file can't be read, the start is refused.

A job that a rule starts isn't checked again: the assignee change before it was. Neither are queued jobs when the worker picks them up, nor retries.

### Who makes the change

`actor` matches who makes the change, with the same operators and placeholders as `assignee`. This rule lets only `mallox` hand a ticket tagged `external` to an agent, by assigning it or by starting a job:

```yaml
automation:
  rules:
    - name: Owner approves outside tickets
      when:
        all:
          - assignee: "@agent"
          - current: { tags: { any: [external] } }
          - not: { actor: mallox }
      on:
        updating:
          refuse: "${{ticket.id}} comes from outside: mallox has to approve it first."
```

The actor is the name the ticket's history would record ([Identity & Users](identity.md)): in an agent job the job's agent, by its [identity](agent.md#job-identity-and-limits), whatever name it sends; else for the CLI and MCP the current user, and for REST and the web UI the `X-Lotar-Actor` header or the user `lotar serve` runs as.

**How far to trust the name:** outside an agent job it is free text: anyone who can run a command can set `LOTAR_DEFAULT_REPORTER` or `X-Lotar-Actor`. `actor_verified: true` matches only when LoTaR knows who writes:

- a running agent job, by its identity
- a person who types the command at a terminal, not in an agent's shell
- a person in the web UI, recognised by the `Origin` header a browser sends with every change
- a [trusted service](#trusted-services), for the names it may speak for

Anything else is unverified: a script or a scheduled command that isn't a trusted service's, an MCP client that isn't a job's, a REST request with only a name, and a change [held until a job ends](agent.md#status-and-assignee-during-a-job). A program can pose as a person, though: it can send the `Origin` header too, and then counts as the user `lotar serve` runs as, or run `lotar` in a pseudo-terminal without the variables that mark an agent's shell. So `actor_verified` tells a person from a script or an agent that uses LoTaR the normal way, not from one that poses as the web UI or a terminal.

This rule takes an approval only from `mallox` in person, within that limit:

```yaml
automation:
  rules:
    - name: Owner approves outside tickets
      when:
        all:
          - assignee: "@agent"
          - current: { tags: { any: [external] } }
          - not: { actor: mallox, actor_verified: true }
      on:
        updating:
          refuse: "mallox approves ${{ticket.id}} in the web UI or a terminal."
```

`comment: { verified: true }` says the same of a comment's author on `commented` rules. An agent can still get around both, also from a sandbox that reaches `lotar serve`; [what the identity protects from](agent.md#job-identity-and-limits) lists how, and what a sandbox closes.

#### Trusted services

A program through which you answer, such as your own dashboard or phone app, runs `lotar` under your name but not at a terminal. `server.trusted_services` lets it prove itself with a key file:

```yaml
# The instance's .tasks/config.yml, or ~/.lotar
server:
  trusted_services:
    dashboard:
      key_file: ~/.secrets/dashboard.key # absolute, or starting with ~/
      users: [mallox] # the names it may speak for
```

1. Make the key where agents can't read it, such as a folder your agent sandbox denies: `(umask 077; openssl rand -hex 32 > ~/.secrets/dashboard.key)`.
2. Add the setting and run [`lotar trust`](trust.md) in that repository: a repository's file trusts no service until you do. The home config needs no trust.
3. Start the service with `LOTAR_SERVICE_KEY_FILE=<the same path>` in its environment, so its `lotar` commands have it. A service that calls the REST API itself sends the file's key as `X-Lotar-Service-Key` beside `X-Lotar-Actor`.

Its changes and comments under one of the `users` then count as verified, such as `LOTAR_DEFAULT_REPORTER=mallox lotar comment <ID> --answer ...`; what it writes under any other name doesn't. The same command without the key stays unverified, and so does one with it in an agent's shell or in a rule's `run` command. In an agent job the job's identity counts, never the key.

The setting comes from one place: in a folder a hub serves, the hub's `config.yml`, whatever the folder's own says; elsewhere the folder's own, else that of the `instance` it names; the home config when none of these sets it. The maps don't merge.

A key that proves nothing (a file that is missing, that other users can open, or with fewer than 32 characters; a key of no service; a config that isn't trusted) doesn't stop the command: the change is saved unverified and stderr says why. `lotar config validate` finds the same problems in the config. To replace a key, write a new one to the file; it counts from the next command.

Whoever can read the key file is the service. An agent that runs as you without a sandbox can read it, like everything else of yours.

Some changes have no known actor:

- a rule's own changes, and the budget planner's
- the status and assignee an agent job ends with, including [those someone set while it ran](agent.md#status-and-assignee-during-a-job), which are applied at its end
- an epic that closes with its last child
- a ticket created or changed by a sync pull

An unknown actor is nobody: `actor: mallox` and `actor: { exists: true }` don't match it, `not: { actor: mallox }`, `actor: { none: [mallox] }` and `actor: { exists: false }` do. So the rule above also refuses an assignment by another rule.

On any other event an `actor` or `actor_verified` condition never matches, and `lotar config validate` warns about it. A custom field named `actor` is written `field:actor`.

### Fields a status requires

A refusal rule also makes fields required before a status. These rules keep a Change ticket from Done while its `rollback` or `validation` [custom field](add.md#custom-fields) is empty, one rule per field, so the error names the one that's missing. `current` sees the ticket as the change would leave it, so one update that fills the fields and sets Done (REST, MCP, the web UI or a rule's `set`; the CLI sets them with separate commands) goes through; the type isn't changed, so it stands under `current` too. An empty value counts as missing. There is no override: fill the field, or turn the rule off.

```yaml
automation:
  rules:
    - name: Change needs rollback
      when:
        all:
          - status: Done
          - current: { type: Change, custom_fields: { rollback: { exists: false } } }
      on:
        updating:
          refuse: "Fill rollback before closing ${{ticket.id}}"
    - name: Change needs validation
      when:
        all:
          - status: Done
          - current: { type: Change, custom_fields: { validation: { exists: false } } }
      on:
        updating:
          refuse: "Fill validation before closing ${{ticket.id}}"
```

A new ticket is checked too: `lotar add "Move DNS" --type Change --status Done` is refused until it also gets `--field rollback=… --field validation=…`.

`lotar automation simulate` and **Run now** don't run refusal rules; `lotar automation run` doesn't either, but the changes it makes are checked like any other.

## Execution and composition semantics

- Rules run in file order. A matching rule fires its event hook(s) (`created`, `updated`, `assigned`, `sprint_changed`, `release_changed`, `commented`, `unblocked`, the archive, delete, move, sprint and release hooks, or the job hooks) and then the legacy `start` catch-all. Each action is committed before the next one applies.
- Reference changes (link/code/file/attachment/platform attach and detach, including uploads, removals, and sync-linked platform references) dispatch the `updated` event with the previous/current task pair. Reference values are not part of the condition vocabulary, so the change set is empty: bare `on.updated` rules and the legacy `start` catch-all fire once per changed operation. Conditions keep their normal semantics — change-dependent predicates (the `changes` group, short-form field conditions, and custom-field conditions, which all require the named field to have changed) cannot match an empty change set and stay silent, while current-state predicates such as `sprint` conditions and date-window checks (`before`/`within`/`older_than` on `due_date`) still evaluate the task as it is and can fire. No-op reference operations (the value was already present or absent) dispatch nothing. Comments written by the automation `comment` action never re-dispatch `on.commented`.
- A rule's own actions (`set`, `add`, `remove`, `comment`, `archive`) fire no `created`, `updated`, `assigned`, `sprint_changed`, `release_changed`, `commented`, `archived` or `unarchived` rules, so rules can't loop; only `unblocked` fires when a rule's `set` closes a prerequisite. Changes from people and agents fire them: the CLI, the web UI, REST, MCP, and the status and assignee an agent set during its job, when the job ends ([Status and assignee during a job](agent.md#status-and-assignee-during-a-job)).
- Every action composes against the task's latest persisted state: tag and relationship `add`/`remove` operations from earlier rules and hooks accumulate instead of overwriting each other, and `set.custom_fields` writes only the listed keys (existing keys keep their values; writing the same key twice keeps the last write).
- Explicit replacement still wins: `set.tags`/`set.labels` replaces the whole tag list, and scalar `set` fields overwrite. When several rules set the same field, the last rule in file order wins. An assignee named with the status (`lotar status <ID> <STATUS> --assignee <HANDLE>`, REST `keep_assignee`) wins over `set.assignee` of the rules that change fires. Within a single action, `set` applies before `add`, which applies before `remove`. Tags are added and removed whatever their letter case, but an added tag stays when `remove` names only another spelling of it: `add: { tags: [Bug] }` with `remove: { tags: [bug] }` turns `bug` into `Bug`. With the same spelling in both, `remove` wins.
- Conditions, template variables (`ticket.*`, `previous.*`, `comment.*`), and assignee alias tokens resolve against the task as it was when the event fired, not against values written by earlier actions in the same dispatch.
- Actions in one dispatch run sequentially but are not atomic: another writer editing the task between two actions can still interleave with the sequence.
- When a rule's action fails (a `run` command exits non-zero without `ignore_failure`, a timeout, a missing program or `cwd`), the rules after it still run. A command that can't start fails also with `ignore_failure`, and the message names the program, the folder it was to run in and which of them is missing. The failure is printed to stderr (`Automation rule '<name>' failed on <ID>: ...`) and sent as an `automation_failed` SSE event; the change that triggered the rules is kept.

### What a command's rules changed

After a command, the CLI prints each change a rule made meanwhile: the rule, the ticket, the field, and its old and new value.

```text
ℹ️  Automation rule 'Review' changed DEV-1: assignee ana → @review
ℹ️  Automation rule 'Review' changed DEV-1: tags again → (cleared)
```

It prints nothing more when no rule changed anything. `--format json` has the same as `rule_changes` (`id`, `rule`, `field`, `old`, `new`), and so does the REST answer to any request but a GET. `field` is named as in the ticket's history, plus `comment` for a comment the rule wrote and `sprints`. Tickets the command unblocked are included. Whatever changes on the ticket while a rule's `run` works is listed under that rule; a run with `wait: false` is not waited for, so its changes aren't listed.

## Rule and job-end gotchas

Behaviour above that surprises people writing or testing rules:

- **A rule's own change fires no other rule.** A rule that sets `status: NeedsReview` doesn't start the rule `when: { status: NeedsReview }`; only `unblocked` fires ([Execution and composition semantics](#execution-and-composition-semantics)). Put both actions in one rule, or let a person, an agent or `lotar automation run` make the change.
- **A rule starts an agent only when the assignee changes.** A ticket already on `@fix` gets no new job from an event rule that assigns `@fix`: clear the assignee first (`lotar assignee <ID> --clear`), or give the rule a `manual` action, which starts the job anyway ([Running rules on a schedule](#running-rules-on-a-schedule)).
- **Running a rule by hand still checks its conditions.** `lotar automation run "<rule>" --select id:<ID>` skips a ticket its `when` doesn't match, such as one without the tag the rule is gated on: add the tag first. `--dry-run` shows whether it matches.
- **YAML anchors stay in their file.** An alias (`*work`) needs its anchor (`&work`) in the same file: a test or a repo's file that copies one rule out of the file fails to parse there. Copy the values the alias names instead.
- **A job's status and assignee changes apply when it ends.** `lotar status` and `lotar assignee` on the job's own ticket during the job are recorded and applied, and fire their rules, when the job ends ([Status and assignee during a job](agent.md#status-and-assignee-during-a-job)).

## When prerequisites are done

A ticket that waits for others (`depends_on`, or another ticket's `blocks`) gets the `unblocked` event when the last of them reaches a done state. Each prerequisite counts as done by its own project's [done states](config.md#done-states), the same way [agent assignment](#agent-job-queueing) checks dependencies. Every way of closing one fires it: the CLI, the web UI, REST, MCP, a rule's `set` (from `lotar automation run` too) and the status an agent job ends with. It fires once per close: closing a prerequisite that is already done, or one while others are still open, does nothing; a ticket that is done itself is skipped.

A ticket with a job that [agent assignment](#agent-job-queueing) held back gets that job instead of the rules: it starts as it was asked for, and the ticket gets back the status it had (a ticket that was blocked before waits for its [due date](#agent-job-queueing) too, and the rules leave it alone meanwhile). The rules are for tickets that wait without a job, such as one filed as `Blocked`, one an agent handed to a person, or one blocked under its agent before lotar kept held-back jobs. Usually they tell an agent what the ticket waited for. [`tell_agent`](#telling-the-tickets-agent) starts the ticket's agent (the profile in `agent` for a ticket without one) as the next turn of its session, so the agent picks up where it stopped:

```yaml
automation:
  rules:
    - name: Prerequisites done
      when:
        status: Blocked
      on:
        unblocked:
          set:
            status: InProgress
          tell_agent:
            agent: fix
            message: |
              ${{ticket.id}} waited for ${{unblocked.by}}, which are done now.
              Read the ticket and continue the work.
```

The rule's conditions are checked against the waiting ticket as it is (`status: Blocked` above), and moving it out of that status keeps the rule from running on it again.

A prerequisite in another repo that the same [hub](serve.md#hub) serves tells this repo when it closes through that hub (the web UI or REST): the dependents here get the event with this repo's rules. A close elsewhere, and any other prerequisite in another repo (`lotar:DEV-374`, see [Tasks in another repo](task.md#tasks-in-another-repo)) cannot tell this repo it closed, and a close in this repo whose event got lost leaves its dependent waiting too. [`lotar automation run`](#running-rules-on-a-schedule) fires the event instead: on each open ticket that has prerequisites, in this repo or another, and none of them open, it runs the `unblocked` rules whose conditions match, with `${{unblocked.by}}` set. It does so on every run while that holds, so such a rule needs the conditions above: a `when` the ticket stops matching once handled, such as `status: Blocked` with a `set` that moves it out. Run it from cron to pick up closes in other repos, or `lotar automation run "<rule>" --select id:<ID>` to replay one ticket's event. The same run closes each open Epic whose children, in this repo or another, are all finished (`epic-close`, see [Epics and child progress](task.md#epics-and-child-progress)).

## Running rules on a schedule

LoTaR has no clock of its own: rules react to events. For anything time-based, give a rule a `manual` action and run it from cron, CI or any scheduler:

```yaml
automation:
  rules:
    - name: Archive finished work
      when:
        all:
          - status: Done
          - status_changed: { older_than: 30d }
      on:
        manual:
          comment: "Done for a month; archiving."
          archive: true
```

```bash
# crontab: every night at 02:00, from the repository
0 2 * * * cd /path/to/repo && lotar automation run "Archive finished work"
```

- `lotar automation run [RULE...] [--select '<query>'] [--dry-run|-n]` runs the `manual` action of the named rules (all rules that have one when no name is given) on every task their conditions match right now, and fires `unblocked` rules on open tickets whose prerequisites are all done ([When prerequisites are done](#when-prerequisites-are-done)). `--select` narrows the tasks with the [search syntax of `lotar list`](list.md#filters-in-the-query); a query that excludes a [misspelled filter](list.md#filters-in-the-query) such as `-asignee:bob` is refused before any rule runs, and one that finds nothing says that no ticket matches the selection. `--dry-run` lists what would change. Each task's own project rules apply, and `--format json` gives a report for scripts. It exits with an error when an action fails.
- `POST /api/automation/run` (`{ rules?, query?, dry_run? }`) does the same over REST; the web UI's **Run now** previews first, then runs on confirmation.
- A manual action that assigns an agent profile starts that agent's job also when the ticket is already assigned to it (event rules, and `unblocked` rules the run replays, start one only when the assignee changes; the run and `lotar automation simulate` then show "No agent job" instead of "Queue agent job"). When the job can't start (the ticket already has one, waits for prerequisites, reached `max_iterations`, or is an Epic), the run prints why as a note. A job that has ended and only runs its end rules doesn't count: an agent that a `run` command of those rules assigns gets its job once that end is done.
- Manual rules never run on events, and switched-off rules never run at all. Cooldowns apply as usual, so a rule with `cooldown: 1d` skips tasks it already handled within a day.
- Write conditions so a task stops matching once it is handled (for example, archived tasks drop out of the default task set, and a tag can mark tasks already processed). Then running a rule twice, or from two machines, changes nothing the second time.

## Turning rules off

`enabled: false` keeps a rule in the file but stops it from running, for events and manual runs alike; remove the key (or use the switch in the web UI) to turn it back on.

```yaml
- name: Paused for the release
  enabled: false
  when: { status: InProgress }
  on:
    updated:
      comment: "..."
```

## Cooldown

A rule's own change fires no other rule, except `unblocked` ([Execution and composition semantics](#execution-and-composition-semantics)). Agent jobs, people and commands can still set off the same rules over and over, so rules support a cooldown window and a maximum iteration count.

### Iteration limit

Once `max_iterations` agent jobs (default 10) ended on a ticket in the last 24 hours, further automatic agent starts on it are refused. The ticket is tagged `automation-limit-reached` and gets a comment with the count, the limit it reached and when the next start is possible.

- Completed, failed and cancelled jobs count, in any process of the tasks directory: their job logs count, so the queue worker and a restarted `lotar serve` see them too. A job whose log names no runner counts as an agent job.
- Jobs of profiles with `runner: command` (a script, such as a screenshot check) don't count toward that limit. Command jobs in a row, with no other agent's job ended between them, have a limit of their own, the same number. It refuses only the next command job: another agent's job still starts and ends the row.
- Jobs that ended before the last answer to a question on the ticket count toward neither limit, so a start the owner's answer asks for gets through while the limit is above 0.
- At `max_iterations: 0` the guard refuses all its starts, also after an answer, until the effective limit is raised, and the comment says so.
- The `merge` profile's start is never refused, at 0 too, since a failed merge goes back through fix and review.

### Cooldown window

Set `cooldown` to a nonnegative integer followed by `s`, `m`, `h`, or `d`, such as `30s` or `5m`; `0s` permits immediate firing. Invalid or overflowing durations are rejected when saving through LoTaR. If malformed cooldowns are introduced by hand-editing YAML, those rules are skipped rather than disabling loop protection. If a rule has already fired for the same task within the cooldown period, subsequent matches are skipped. The last firing is remembered across processes (in `automation-cooldowns.json` in your user cache directory, or in `LOTAR_AUTOMATION_STATE_DIR`), so cron runs of `lotar automation run` and CLI edits honour cooldowns too. Rules are identified by name (or position when unnamed).

## Simulating rules

Use `lotar automation simulate` to test what actions a rule change would produce without applying them:

```bash
lotar automation simulate --ticket PROJ-1
lotar automation simulate --ticket PROJ-1 --event manual
```

The simulation lists every rule the event fires, in file order, with each rule's actions, the way a real event applies them all. The previewed ticket shows the result of all of them: each rule acts on the ticket as the rules before it left it, so when several rules set the same field, the last one wins.

The web UI's rule editor runs the same simulation on the rule you are editing (**Try it**), before it is saved.

For the change events (`created`, `updated`, `assigned`, `sprint_changed`, `release_changed`) the simulation matches like a real update: `created` treats every field the ticket has as new, and the others look for an update of one field that fires the rule (`assigned` always changes the assignee). A match that needs a field to change says so (`Matches only when status changes in the same update.`). A rule that only fires when several fields change in the same update does not match; when nothing matches, the simulation names it (`Done and tagged: matches only when status and tags change in the same update; ...`). A rule with `current` conditions also names the fields it checked on the ticket as it is now (`Checked on the ticket as it is now: type.`).

The preview applies the matched actions the same way a real run would, without writing anything: every `set` field (including due date, effort, custom fields and the `labels` alias), templates built from the ticket's current values, `@me`/`@reporter`/`@assignee`/`@assignee_or_reporter`/`@least_busy` assignees, and case-insensitive tag adds and removes. A field the rule clears is listed as such (`Clear due date`). A few things can only be known when the rule actually runs; the preview lists them as warnings instead of guessing:

- Template values from the triggering event (`${{previous.*}}`, `${{comment.*}}`, `${{agent.*}}`, `${{sprint.*}}`, `${{release.*}}`, `${{plan.*}}`, `${{stall.*}}`, `${{anomaly.*}}`) stay unexpanded. The archive, delete, move, sprint and release events match `when` on the ticket as it is. For `unblocked`, `${{unblocked.*}}` shows the ticket's current prerequisites.
- `@round_robin` and `@random` assignees are shown as the token (previewing round robin would advance the real rotation).
- Unknown status, priority or type values, invalid efforts, names a ticket can't take and an empty status, priority, type or title are reported as skipped.
- Sprint additions and removals, comments and run commands are listed as actions but not applied to the previewed task.

## Validation

LoTaR validates status/type/priority values against the project config (the repository's rules: against the global config and every project's, see [`config validate`](./config.md#validate)), and that an `effort` is one (`2h`, `5pt`). Invalid values are skipped at runtime, with a comment on the ticket naming the rule and the value (`Automation rule 'typer' didn't set type 'Task' on GLIT-1: the project doesn't configure it.`), and reported as warnings when saving the automation file. An empty `status`, `priority`, `type` or `title` is skipped and reported the same way, with the rule and the key (`Rule 'typer' (updated): set.priority is empty. Every ticket has a priority, so the rule skips it.`). A `due_date` takes what [`lotar due-date`](./due-date.md#supported-date-formats) takes, after templates are filled in: a relative date such as `+3d` is saved as the date it means when the rule runs, an empty value clears the field, and an unreadable one is skipped, commented on and warned about the same way (a value with a template only when the rule runs). Saving the file also refuses a [question](#asking-a-question) that can't be asked. `lotar config validate` checks the automation file of the scope it validates (`.tasks/automation.yml` for the global scope, `.tasks/<PREFIX>/automation.yml` with `--project`) the same way. A key lotar doesn't know, on a rule, beside `rules:`, in a condition (`status: { equls: Done }`), under `on:` (`creatd:`) or at any level of an action (`add_tag:`, `add: { tag: a }`, `run: { command: make, arg: [a] }`), fails it with the key, where it is and the line (``automation.rules[0]: unknown field `current`, ... at line 6 column 7``). When rules run, a rule with such a key is skipped and the file's other rules still run; a key beside `rules:` is ignored, and an unknown key inside a comment's `question` fails only that comment ([Asking a question](#asking-a-question)). Each skipped rule and ignored key prints a `[lotar][warn]` line on stderr with the file and the rule's number and name. The web UI's rule editor and `GET /api/automation/show` refuse such a file with the parse error instead, so a save can't drop the skipped rule: fix the file first. Saving rules (`POST /api/automation/set`) refuses such a key too. An `assignee` or `reporter` that isn't an [accepted name](./assignee.md#accepted-assignee-formats) is skipped with such a comment too, once templates are filled in.

A name in `when:` that is neither a condition field nor a custom field the scope declares never matches; under `not:` its rule then acts on the tickets it should skip. `lotar config validate`, [`lotar verify`](./verify.md) and saving rules warn about it with the rule, the name and the closest valid one (`Rule 'skip held': 'tag' is neither a condition field nor a declared custom field, so the condition never matches; did you mean 'tags'?`), at the top level and inside `all`, `any`, `not`, `current`, `changes` and `custom_fields`. They also warn about a field that [`changes` can't match](#fields-for-changes), such as `sprint`, and an [`effort` value](#effort-conditions) that can't be read (`Rule 'big': effort 'big' can't be read (…), so it never matches; …`). It stays a warning: the rule keeps running as before. Letter case doesn't matter, and a global rule may name a field that only some projects declare, projects in the other folders an instance serves included. Where a project allows any custom field (`*`, the default), or an instance's other folders aren't known, only a likely typo of a condition field (`asignee`, `due`) that no ticket, archived or not, has as a custom field is reported.

A [template variable](#template-variables) no event provides becomes empty text, which in `set: { description: ... }` deletes the ticket's description. The same three checks warn about it with the rule, the event, the name and the closest valid one (`Rule 'notify' (updated): '${{ticket.titel}}' is no variable any event provides, so it becomes empty text; did you mean '${{ticket.title}}'?`), in every action value that takes variables: `set`, `add`, `remove`, `comment` with its question's options, `note`, `run`, `refuse`, `tell_agent` and `agent`. The rule keeps running as before. `ticket.field:<name>` is reported only when no project the rule runs for declares the custom field and none allows any. A variable another event provides (`${{comment.text}}` under `created`) isn't reported.
