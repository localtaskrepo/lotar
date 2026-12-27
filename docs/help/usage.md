# lotar usage

Show each provider's newest usage-limit reading from agent jobs: how much of a window is used and when it resets. `--history` lists every change of a reading instead.

## Usage

```bash
lotar usage                 # a table: provider, account, window, used, status, resets at, read at
lotar usage --refresh       # also poll CLIs with live quota (Antigravity's `agy usage --json`) first
lotar --format json usage   # {"file": "...", "readings": [...]} for scripts
lotar usage --history --provider antigravity --since 2026-12-18 --format json   # the stored changes, oldest first
```

It reads one file for the whole machine, so it works in any directory, with no tasks directory.

```text
PROVIDER  ACCOUNT  WINDOW     USED  STATUS           RESETS AT                 READ AT
claude    -        five_hour  -     allowed          2026-11-26T03:00:00.000Z  2026-11-25T23:40:12Z
claude    -        seven_day  26%   allowed_warning  2026-12-01T16:00:00.000Z  2026-11-25T23:40:12Z
codex     -        five_hour  -     not read         2026-11-24T18:00:00Z      2026-11-24T15:10:03Z
```

`not read` in the table means the window has reset since its last reading (`RESETS AT` has passed), so that reading says nothing about the new window: its used % shows `-`, whatever its status was. `--format json` and `--history` keep the status and used % as they were read.

## What is recorded

lotar saves a reading when:

- its agent reports a usage window. The Claude runner (claude-agent-acp) reports Claude's windows (`five_hour`, `seven_day` and others) during each turn: their status, and the used share once Claude warns about it. After an Antigravity job (or a `t3` job on an `antigravity` provider), LoTaR also queries `agy usage --json` and records Gemini's `five_hour` and `seven_day` windows under provider `antigravity` and active Claude/GPT (`3p-*`) windows under provider `antigravity-3p` (`five_hour`, `seven_day`) with their used share and reset time. Because the two quota groups use separate provider names, standards' credit hold (`scripts/credit.ts`, which reads `lotar --format json usage` and holds each provider independently by its `provider` field) holds `antigravity` for Gemini jobs and `antigravity-3p` for Claude/GPT-via-Antigravity jobs—exhausting `antigravity-3p` never holds Gemini jobs. `lotar usage --refresh` queries `agy usage --json` on demand (printing a warning to stderr and still showing saved readings if `agy` fails).
- it pauses on a usage limit (see [agent](agent.md)). This saves a `rejected` reading with the reset time the job waits for. The Codex and T3 Code runners report no windows while they work: lotar reads them from Codex's session files and T3 Code's provider logs (below). The window is `five_hour` or `seven_day` when the limit's text names a 5-hour or weekly limit, else empty. A reset more than 7 days away is left out, as the retry ignores it.
- Codex wrote a session file. Codex logs its `five_hour` and `seven_day` windows (used percent and reset) in each turn's `token_count` event in `$CODEX_HOME/sessions/YYYY/MM/DD/rollout-*.jsonl` (`CODEX_HOME` defaults to `~/.codex`). `lotar usage` and the agent queue read each window's newest reading in the `token_count` events of the 8 newest session files of the two newest days, at most once a minute, whichever program ran Codex: a direct run, T3 Code or a job. The reading's `read_at` is the event's time and its status is `rejected` at 100%, else `allowed`. With `LOTAR_AGENT_QUEUE_DIR` set (tests, isolated setups), lotar reads only an explicitly set `CODEX_HOME`.
- T3 Code ran Claude. T3 Code logs each Claude turn's `rate_limit_event`, with its windows' used share (`unifiedWindows`, such as `"seven_day":{"utilization":0.59,"resetsAt":…}`), in `$T3CODE_HOME/userdata/logs/provider/events.*.log` (`T3CODE_HOME` defaults to `~/.t3`), for its own threads and lotar's `t3` jobs alike. `lotar usage` and the agent queue read each provider's and window's newest such event in the last 1 MiB of the 8 newest logs, at most once a minute; the provider is the one the log's T3 Code instance id names (`claudeAgent` is `claude`). The reading's `read_at` is the event's `written_at`. With `LOTAR_AGENT_QUEUE_DIR` set, lotar reads only an explicitly set `T3CODE_HOME`.

Each reading has:

| Field | Meaning |
| --- | --- |
| `provider` | `claude`, `codex`, `antigravity` (Gemini models on Antigravity) or `antigravity-3p` (Claude/GPT models on Antigravity); for a `t3` profile its `provider` (`claudeAgent` is `claude`), `t3` when it names none; else the runner's name |
| `account` | The profile's `CLAUDE_CONFIG_DIR` (Claude) or `CODEX_HOME` (Codex) from its `env`; `null` for the default login |
| `window` | The window as the agent names it, or `null` |
| `status` | `allowed`, `allowed_warning` or `rejected` |
| `used_percent` | 0 to 100, or `null` when the agent gave only the status |
| `resets_at` | When the window resets (RFC 3339, UTC), or `null` |
| `read_at` | When lotar got the reading (RFC 3339, UTC) |
| `job_id` | The job whose agent reported it; `null` for a reading from a Codex session file |

The file keeps one reading per provider, account and window: the one read last wins. An unchanged reading is written again at most once a minute. A reading that can't be saved shows a warning and doesn't affect the job.

## History

Each saved reading that differs from its window's previous one is also appended to `usage-readings.jsonl`: a new whole percent (40.6% after 40% is not stored, 41% is), a new status, or a new window (a reset more than 10 minutes from the previous one). The first reading of a window is stored too. Each line is one reading with the fields above, so a planner can tell how fast a provider uses its window.

`lotar usage --history` lists them oldest first, in the table or as `{"file": "...", "readings": [...]}` with `--format json`:

| Option | Effect |
| --- | --- |
| `--provider <name>` | Only that provider's readings (`claude`, `codex`, `antigravity`, `antigravity-3p`, …; any case) |
| `--since <time>` | Only readings read at or after an RFC 3339 time or a UTC day (`2026-12-18`); anything else is an error, exit 1 |

Both need `--history`. The history grows only when a job, `--refresh` or a Codex session brings a new reading: Antigravity's are read after its jobs and on `lotar usage --refresh`, so a planner that wants them hourly runs that hourly. A line that isn't a reading (a write cut short) is skipped. No file yet lists no readings.

## On the Agents page

**Performance** on the Agents page has a line per provider login with the window that has the least left; its **Usage details** opens the **Usage** section, which shows the same readings as `lotar usage` (`GET /api/usage`, DEV-1475): a row per provider and window with a meter of what is **left** (100 − used %), the status (`ok` for `allowed`, `warning` for `allowed_warning`, `out` for `rejected`) and when the window resets, in the browser's time zone (only the time when that is today). A window with no used % that isn't out, or whose reset has passed, shows **not read** with a hatched bar, never a full one, and "last reading before <day> reset". A reading older than 6 hours, which the [provider gate](agent.md#provider-gate) no longer counts, shows **stale** in place of its status, a grey meter and its age ("read 9 h ago"); a **not read** row that old shows **stale** too, with "last read 19 days ago, before the <day> reset". A provider with a `rejected` reading whose reset is still ahead (also a paused job's reading without a window) gets one line on top, "<Provider> out until <reset>", the latest reset winning. Readings without a window feed only that line. A login other than the default shows its folder's name after the provider. Without readings the section says so. The server watches `usage.json` about once a second and sends `usage_changed` on `/api/events` when it changes, so the page updates as jobs report.

## Where

`usage.json` in lotar's state directory, next to the agent queue: `$LOTAR_AGENT_QUEUE_DIR`, else `$XDG_RUNTIME_DIR/lotar`, else the user cache directory (`~/Library/Caches/lotar` on macOS, `~/.cache/lotar` on Linux). Every repository's `lotar serve` and every CLI job write the same file. `lotar usage --format json` names it under `file`. The history, `usage-readings.jsonl`, is in the same directory.

## Limits

- A reading is only as new as the last job or Codex session that ran on that provider: with nothing running, nothing updates it. Once its window has reset, the table shows it as `not read`; a script that reads the JSON compares `resets_at` with the time now.
- No file yet, or no readings: `lotar usage` says so and exits 0 (JSON: an empty `readings`). A file that can't be read or parsed is an error naming the file, exit 1.
