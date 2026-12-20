# Architecture review: general lotar vs. the owner's agent setup (DEV-1174)

Research for [DEV-1174](https://lotar.pyxzl.net/task/DEV-1174), checked 2026-12-08 at `f4e799fb7`. No code was
changed. Every finding is its own DEV ticket, linked below.

## What was asked

Ravi 2026-12-02: "let's separate what's lotar functionality and what's sepcific to the swarm and and make sure
that one can support the other. In the end we want to allow users to switch out components as needed."

## The crates today

```
lotar (binary, src/: 1.4k)            lotar-web-assets (embedded UI, 15)
   └── lotar-lib (CLI, MCP, REST, web server, services: 49k + 72k tests)
         └── lotar-agent (jobs, queue, automation, runners, gates: 45k, ~31k production)
               └── lotar-tasks (task services: 15k)
                     └── lotar-core (types, config, storage, scanner, REST DTOs: 28k)
view/ (Vue UI: ~80k, plus ~42k tests)   smoke/ (Playwright: 29k)
```

The direction is right: core never imports agents. The leaks go the other way: agent and owner-setup types,
names and checks live in the lower crates and in core UI components, so they cannot be swapped or left out.

## Sorting the parts

| Part | Where it lives today | Where it belongs |
| --- | --- | --- |
| Ticket tracking: types, storage, config, scanner, sprints, releases, relationships, sync, references | lotar-core, lotar-tasks, half the sprint code in lotar-lib (`services/sprint_*`) | core and tasks (sprints moved down) |
| Agent jobs: queue, worktrees, automation rules, job logs, runners through harnessmux | lotar-agent, but its config schema (`config/types.rs:136-912`), REST types (`api_types.rs:690-1906`) and trust (`config/trust.rs`) sit in lotar-core; agent-named hooks in lotar-tasks | lotar-agent, with core keeping an opaque `agent:` section |
| Owner's setup ("swarm"): the T3 Code runner, Claude/Codex/Antigravity usage and holds, memory and disk gates, the check lock, agent hosts, the pipeline names (merge, review, HelpNeeded, review-blocked) | threaded through `agent_job_service.rs` (112 T3 references), `agent_queue_service.rs`, lotar-lib `serve_handler.rs`, `status_feed.rs`, `finding_service.rs` and core UI components | behind traits and cargo features, pipeline names in config |
| UI | `view/`; agent widgets mounted in core components (TaskTable, BoardCard, TaskPanel, timeline) | `view/features/agents/`, switched on by server capabilities |

No owner names, paths or ticket prefixes (`mallox`, `@fix`, `STD-`, standards paths, opgate) are hard-coded in
lotar-core, lotar-tasks, lotar-lib or `view/`; the owner's conventions live in config templates and his
`.tasks/` files, which is the right boundary. What is hard-coded is his *pipeline*: status, profile and tag names,
provider names by substring, and machine assumptions ("this Mac", `/tmp`, opgate in host notes).

## Target layout

```
lotar-core      types, storage, config (with opaque extension sections), events, utils; no harness names, no clap
lotar-tasks     task services incl. all sprint services; generic hooks (work lease, ticket moved)
lotar-agent     job engine: queue, worktrees, automation, logs; RunnerBackend, LaunchGate and CheckGate
                traits; ProviderRegistry; agent config, DTOs, trust; supervisor for `serve`
  feature machine   memory, disk and provider gates, usage readers, check lock, agent hosts (later lotar-swarm)
lotar-agent-t3  T3 Code runner, thread API, resumed/kept threads; registered by lotar-lib feature t3 (DEV-1516)
lotar-lib       thin CLI, MCP and REST over one service per operation; agent routes, tools and commands
                registered by feature `agents`; GET /api/capabilities
view/           core pages with slots; view/features/agents/ registers itself when capabilities say so
```

The owner's build turns every feature on, so his setup does not change. A user who wants another runner or
another pipeline swaps a trait implementation or a config section instead of patching job code.

## Refactor plan, in order

Findings that need no plan decision start now (fix agents):

| Ticket | What | Size | Risk |
| --- | --- | --- | --- |
| [DEV-1179](https://lotar.pyxzl.net/task/DEV-1179) | Release binaries build `--all-features` and ship the `schema` custom-field variant local tests never run; remove the unused feature | M | medium |
| [DEV-1180](https://lotar.pyxzl.net/task/DEV-1180) | Debug code writes to `/tmp` from `lotar add` and `stats` | S | low |
| [DEV-1181](https://lotar.pyxzl.net/task/DEV-1181) | Dead Rust code and retired options | S-M | low |
| [DEV-1182](https://lotar.pyxzl.net/task/DEV-1182) | Dead UI code, small duplicates, overdue check | M | low |
| [DEV-1183](https://lotar.pyxzl.net/task/DEV-1183) | REST response types no route uses | M | low-medium |
| [DEV-1184](https://lotar.pyxzl.net/task/DEV-1184) | MCP agent tools see only their own process's jobs | M | medium |
| [DEV-1185](https://lotar.pyxzl.net/task/DEV-1185) | REST and MCP parse task JSON differently; sprint delete 3x | M | medium |

The owner approved all plan steps on 2026-12-08/09 ("later: start after the earlier steps"). They run one after
another under epic [DEV-1489](https://lotar.pyxzl.net/task/DEV-1489), linked by depends-on; step 1 (DEV-1191) is
Done. For each step's current status run `lotar list parent:DEV-1489`; this doc does not track it. Step 1 split
`agent_job_service.rs` into modules and later steps moved more code, so the file names, sizes and line numbers this
doc cites are from `f4e799fb7`, before the refactor.

| Step | Ticket | What | Size | Risk |
| --- | --- | --- | --- | --- |
| 1 | [DEV-1191](https://lotar.pyxzl.net/task/DEV-1191) | Split `agent_job_service.rs` (13k lines), pure moves | L | low-medium |
| 2 | [DEV-1193](https://lotar.pyxzl.net/task/DEV-1193) | One helper each in lotar-agent (git, kill, run, locks, env, state dir) | M | low-medium |
| 3 | [DEV-1205](https://lotar.pyxzl.net/task/DEV-1205) | Core helpers (`is_agent`, runner list, test mode), sprint services into lotar-tasks | M | low |
| 4 | [DEV-1206](https://lotar.pyxzl.net/task/DEV-1206) | `lotar add` on `TaskService::create_with` (unblocks DEV-1171) | L | medium-high |
| 5 | [DEV-1208](https://lotar.pyxzl.net/task/DEV-1208) | Workflow roles and a provider registry in config | M | medium |
| 6 | [DEV-1209](https://lotar.pyxzl.net/task/DEV-1209) | Generic hooks in lotar-tasks | M | medium |
| 7 | [DEV-1210](https://lotar.pyxzl.net/task/DEV-1210) | Agent config, DTOs and trust out of lotar-core | L | high |
| 8 | [DEV-1211](https://lotar.pyxzl.net/task/DEV-1211) | Config fields driven by one table | L | high |
| 9 | [DEV-1212](https://lotar.pyxzl.net/task/DEV-1212) | Launch gates and check lock behind traits, feature `machine` | M-L | medium |
| 10 | [DEV-1213](https://lotar.pyxzl.net/task/DEV-1213) | `RunnerBackend` trait, T3 behind feature `t3` | L | high |
| 11 | [DEV-1214](https://lotar.pyxzl.net/task/DEV-1214) | Agent features register in server, CLI, MCP; `/api/capabilities` | L | medium-high |
| 12 | [DEV-1215](https://lotar.pyxzl.net/task/DEV-1215) | UI agent feature module | L | medium |
| 13 | [DEV-1216](https://lotar.pyxzl.net/task/DEV-1216) | Split oversized Rust modules outside the agent crate | M each | low-medium |
| 14 | [DEV-1217](https://lotar.pyxzl.net/task/DEV-1217) | Split oversized UI components, one way to load data | L | medium |
| 15 | [DEV-1218](https://lotar.pyxzl.net/task/DEV-1218) | One error type per layer, typed REST error codes | M | medium |
| 16 | [DEV-1219](https://lotar.pyxzl.net/task/DEV-1219) | Test helpers into `tests/common` | S-M | low |

Why this order: steps 1-3 are mechanical and make the rest reviewable. Step 4 removes the worst duplicate and is
what DEV-1171 needs. Step 5 is the cheapest real "swap a component" win: the owner's pipeline becomes config with
today's values as defaults. Steps 6-8 clean the lower crates; 9-12 draw the plug-in boundaries top to bottom.
13-16 can run any time once their prerequisites (named in each ticket) are in.

## Coordination

- **Single instance (DEV-1030, DEV-1145, DEV-1171):** DEV-1185 and step 4 give REST, MCP and the CLI one parser
  and one create path, which writes through the instance need. Step 11's `supervisor::start` is the instance's
  start-up, now inline in `serve_handler.rs:325-383`.
- **Build time (DEV-1173):** DEV-1179 removes the second feature set lint compiles. Steps 3 and 7 move code
  down so agent-config edits stop rebuilding core; steps 9 and 10 are the natural crate cut (`lotar-agent-t3`,
  `lotar-swarm`) if DEV-1173 measures that a smaller lotar-agent pays off. Step 16 overlaps its test work.

## Not checked

- No build, lint, test or browser run; findings were verified by grep and by reading. Behaviour claims marked
  "not verified" in their tickets (MCP job lifetime, the two custom-field variants, the overdue check, whether
  `check_lock::run_in` leaves grandchildren) need the failing test their ticket asks for.
- `smoke/`, `scripts/`, `site/`, packaging and the GitHub workflows were read only where a finding pointed there.
- Performance and security were out of scope; DEV-1173 and DEV-1175 cover build time and the job runner's bugs.
- Process-global state (~40 statics in lotar-agent, ~27 in core and tasks) is listed in steps 10 and 15 only;
  bundling it into an injectable context is a later step once the traits exist.
