# Fewer model-specific agent profiles

DEV-1361, part 3 of DEV-1358. Written 2026-12-12. Web facts were checked on 2026-12-12; repo facts name the file,
line or command they come from, run on 2026-12-12.

## What was asked

The owner, 2026-12-12: "we have a lot of model specific agents configured. How is this going to work when we end up
having more and more models? Can we reduce the number of config if we allow them to be parameterized somehow or by
using variables or values from the environment to set different types of models? A review how to streamline this
would also be good."

The ticket asks for three options to be compared (named models, one review profile, `extends:`), how they fit
DEV-1208 (provider registry and workflow roles), a before and after of standards' config, the migration for the
config copies, and one question.

## Today

- `~/Development/standards/.tasks/config.yml` defines **24** agent profiles, not about 35 as the ticket said (the
  top-level keys under `agents:`, counted with a script). **14** of them are named for the provider that wrote the
  fix: `review-claude`, `review-gemini`, `review-after-{claude,codex,antigravity}`,
  `review-retry-after-{claude,codex,antigravity}`, `review-light-after-{claude,codex,antigravity}`,
  `review-docs-after-{claude,codex,antigravity}`. They are YAML aliases of **5 distinct setups** (`&review`,
  `&light-review`, `&docs-check`, `&claude-review-of-gemini`, and `review-light-after-antigravity`).
- The rules assign `@review-after-${{agent.provider}}` and its siblings (standards `configs/lotar/automation.yml:489`,
  `:559`, `:581`, `:593`, `:748`) and match the names with regexes such as
  `'^@review(-retry|-light)?-after-(claude|codex|antigravity)$'` (`:637`, `:752`, `:938`, `:989`, `:1919`).
  Count: `grep -cE '@review(-retry|-light|-docs)?-after-|after-\((claude|codex)'` finds **33** lines in the source,
  32 outside comments (`grep -v '^\s*#'`). The names also carry workflow facts, not only the provider: `-retry-`
  marks a review that followed `@fix-retry`, so a blocked one goes back to `@fix-retry`
  (`automation.yml:549-561`; plain review names go back to `@fix`, `:934-999`), and `@review-docs-after-*` is a
  command with its own lifecycle and merge rules (`:635-664`, `:750-772`).
- The suffixes do two jobs, both written in standards' `.tasks/config.yml`:
  - Lines 238-240: the docs-only check's "suffix keeps the fix's provider for the full review that follows a failed
    check". The suffix carries the author's provider through the docs check and the retry.
  - Lines 251-252: "Gemini's work ... is reviewed on Claude, falling back to Codex only, so Gemini never reviews its
    own work: the one exception to Gemini-first reviews (STD-666)". Claude- and Codex-authored fixes get the normal
    order (Gemini, Codex, Claude), so today Codex can review a Codex fix and Claude a Claude fix when the providers
    before them are held. The owner's decision `docs/decisions/2026-12-06-review-providers.md` in standards gives that
    normal order; the Gemini exception is recorded in the config comment, not in a decision file.
- Copies of `automation.yml`: `grep -l review-after` over the repos' `.tasks/**/automation.yml` finds 11 files.
  `standards/.tasks/automation.yml` is a symlink to the source (`ls -l`), so there are **10 copies**: lotar `DEV`,
  harnessmux `HARN`, autospec `ASP`, opgate `OPGA`, onall `ONA`, QIS, mailgpg `MGP`, DDI, curator `CUR`,
  domain-checker `DCK`. `diff` against the source: onall's copy is identical, lotar's differs by 223 diff lines; I did
  not diff the other eight. The same `grep -cE` count gives 33 lines in nine copies and **22 in DDI**, whose regexes
  list only Claude and Codex. Every new provider adds a branch to each regex in each copy that
  has it.
- Model names: no repo's `.tasks/config.yml` has an `agents:` block except standards' (`grep -c '^agents:'` over all
  of them). Standards' `server.serve` lists six repos (local, qis, gairola, foundera, staff, glitchling); how the
  other repos, lotar included, resolve standards' profiles I did not verify. The STD-939 switch to gpt-6.3-astra
  changed one model value and added a comment line (`git show 8357031a -- .tasks/config.yml` in standards). So the
  ticket's "edits several places, in every repo copy" holds for the review profile names and regexes, not for the
  model ID.
- Model spellings differ by runner: headless Claude fallbacks use `opus` and `sonnet`; T3 profiles use
  `claude-opus-5-5`. Standards' `.tasks/config.yml:282`: "The ACP adapter names the Claude model sonnet (its list has
  no claude-sonnet-5-5)", so the short name is required there.
- Prices: lotar's `.tasks/config.yml` `agent.model_prices` keys both `opus` and `claude-opus-5-5` and prices
  `gpt-6.1-sol` and `gpt-6.2-sol`, not `gpt-6.3-astra` or Gemini. `price_usage`
  (`crates/lotar-agent/src/services/agent_job_service/saved.rs:45-57`) prices a job only when the job's model has an
  entry and the token counts are complete, so those jobs go unpriced.
- Anchors: lotar parses YAML with `serde_yaml_ng` (`Cargo.toml:33`) and never calls its `apply_merge`
  (`grep -rn apply_merge crates` finds nothing). `apply_merge` "Performs merging of `<<` keys into the surrounding
  mapping" ([docs.rs, serde_yaml_ng 0.10.0 `Value`](https://docs.rs/serde_yaml_ng/0.10.0/serde_yaml_ng/value/enum.Value.html)),
  so without it `<<:` doesn't merge and a profile can only be a whole alias of another.
  `review-light-after-antigravity` repeats 8 fields for that reason. The config's header warns that `lotar config set`
  expands the anchors, so the file is edited by hand.
- Availability flaps: gpt-6.3-astra was offered at 14:34Z on 2026-12-12, gone by 18:20Z, and Codex jobs went back to
  gpt-6.2-sol (STD-939 comment 4, STD-941, STD-944). Each switch was a config commit.

## The options

### A. Named models

```yaml
agent:
  models:            # one name per model, overridable as LOTAR_MODEL_<NAME>
    codex: gpt-6.3-astra
    gemini: gemini-4-neon
    opus: { default: claude-opus-5-5, claude: opus }      # per-runner spelling where a runner needs its own
    sonnet: { default: claude-sonnet-5-5, claude: sonnet }
agents:
  fix:
    model: opus
    usage_fallback: [{ provider: codex, model: codex }, { provider: antigravity, model: gemini }]
```

- Removes: the `&codex-model` and `&gemini-model` anchors and the mixed spellings in profiles. The runner boundary
  keeps its aliases: the headless Claude runner gets `sonnet` because the ACP adapter lists no full ID (config.yml:282
  above), which is why the sketch has a per-runner entry.
- Prices: lotar could key `model_prices` by the model name and look a job up by it, which removes the duplicate
  `opus`/`claude-opus-5-5` keys. It does not supply missing rates: gpt-6.3-astra and Gemini still need prices
  entered, and `price_usage` still needs complete token counts.
- Environment override: `LOTAR_MODEL_CODEX=gpt-6.2-sol` turns a flap like STD-944 into an environment change
  without a commit. lotar already maps env vars onto config fields (`crates/lotar-core/src/config/env_overrides.rs`).
  The same idea elsewhere: Claude Code pins what its `opus` alias means with `ANTHROPIC_DEFAULT_OPUS_MODEL`
  ([Claude Code model config](https://code.claude.com/docs/en/model-config): "To pin to a specific version, use the
  full model name ... or set the corresponding environment variable like `ANTHROPIC_DEFAULT_OPUS_MODEL`"), and Docker
  Compose substitutes `${VAR:-default}` in its files
  ([Compose interpolation](https://docs.docker.com/compose/how-tos/environment-variables/variable-interpolation/)).
- Caveat: an env override is not in git history. The standards config header quotes the owner (STD-837, 2026-12-03):
  "less config in the user home directory where we have no git history". So the override suits a short-term revert,
  and the committed value stays the source of truth; `config show` and the Agents page should show where the
  effective model came from.
- Saves today: little, since a model switch is already one value. It pays off as models multiply. Size S (estimate).

### B. One review profile; lotar picks a reviewer other than the author

```yaml
agents:
  review:
    runner: antigravity
    model: gemini
    usage_fallback: [{ runner: codex, model: codex }, { runner: claude, model: opus }]
    avoid_author: [antigravity]   # providers whose own fixes this profile must not review
```

- Where the author's provider comes from: not `agent.provider` of the rule's event. That is the provider of the job
  that just ended (`crates/lotar-agent/src/automation/template.rs:194-208`), which after a docs check is the command
  runner and after a failed review is the reviewer. Two ways to keep it:
  1. lotar records the provider of the ticket's last fix job (a fix-kind profile, DEV-1208's `profile_kind()`) on
     the ticket and reads it when it starts a review, a retry or a review after a docs check.
  2. A rule stores the provider in a ticket field (for example `author_provider`) when the fix job completes. This
     is not config-only today: a rule's `set` expands templates in assignee, title and similar fields but copies
     `custom_fields` values literally (`crates/lotar-agent/src/services/automation_service.rs:3589-3597`,
     `:3648-3651`), so lotar would need to expand `${{...}}` in custom fields first. Way 1 needs no such rule.
- With `avoid_author: [antigravity]`, a Gemini-authored fix skips Gemini and goes Codex, then Opus; Claude and Codex
  fixes keep today's order, including self-review as a late fallback. An `avoid_author: all` setting would also stop
  Claude and Codex from reviewing their own fixes: a policy change for the owner, not part of this recommendation.
- One remaining difference: today a Gemini-authored fix reviews on Opus first, then Codex
  (`review-after-antigravity`); with B it gets the profile's order minus Gemini, so Codex first. To keep Opus first,
  `avoid_author` would also need a per-author order, or the owner accepts the change.
- Keeps the workflow names: the provider suffix goes, the step stays. `review-retry` stays a name of its own, so a
  blocked review of a retried fix still matches the "back to `@fix-retry`" rule, and `review-docs` stays the command
  with its own match, separate from the reviewer jobs. Rules then match `^@review(-light)?$`, `^@review-retry$` and
  `^@review-docs$` instead of provider lists.
- Removes: the 14 suffixed names; `review-retry` and `review-docs` are added, so **24 profiles become 12** (net 12
  fewer). A new provider then needs a `usage_fallback` entry, no new profile or rule.
- Size M in lotar (estimate: the fallback choice, the recorded author, tests per provider); S in standards.

### C. Profile inheritance (`extends:`)

```yaml
agents:
  headless: { abstract: true, stall_timeout_seconds: 3900, effort: medium, permissions: full, tools: ..., env: ... }
  review-light: { extends: review, model: gemini, usage_fallback: [...] }
```

- Removes: the remaining anchors (`*t3-stall`, `*thread-tools`, `*headless-tools`, `*headless-env`, `*fix-name`) and
  the "edit by hand" warning, if `lotar config set` keeps `extends` as written.
- Prior art: Docker Compose `extends` lets a service "define a common set of service options in one place and refer
  to it from anywhere" and re-define options locally
  ([Compose extends](https://docs.docker.com/compose/how-tos/multiple-compose-files/extends/)).
- After B, 12 profiles remain and most anchors are shared blocks (tools, env), so C saves less. Size S-M
  (estimate: cycle detection, `config show` showing written and resolved forms, hiding abstract profiles in the
  assignee picker).

### Fit with DEV-1208

[DEV-1208](https://lotar.pyxzl.net/task/DEV-1208) (its description and comment 2, owner 2026-12-08: "Approve, start by
2027-01-15 after the earlier steps") adds config `agent.roles`, one shared `profile_kind()`, and a `ProviderRegistry`
(aliases, model-name patterns, account env var, usage reader per provider) replacing 7 substring checks such as
`canonical_provider` and `model_maker`.

- B needs a provider name comparable across runners (`claudeAgent` in T3, `claude` headless, `antigravity`) and a way
  to tell a fix job from a review: the registry's canonical provider and `profile_kind()`. B can use today's
  `canonical_provider` and move with DEV-1208, or wait for it.
- A's named models fit the registry's model-name entries.
- C does not depend on DEV-1208.

## Before and after (standards, with A and B)

| | Before | After |
| --- | --- | --- |
| Agent profiles | 24 | 12 (`fix`, `fix-light`, `fix-fable`, `research`, `fix-retry`, `review`, `review-retry`, `review-light`, `review-docs`, `triage`, `triage-codex`, `merge`) |
| Profiles named for a provider | 14 | 0 |
| `automation.yml` lines naming a suffixed profile (`grep -cE` above) | 33 in the source and nine copies, 22 in DDI | 0 |
| Model IDs written in profiles | via `&codex-model`, `&gemini-model`, plus `opus`/`sonnet`/full IDs | `agent.models` only |
| Adding a provider | new profiles, new regex branches in every copy | one `usage_fallback` entry |

## Migration of the config copies

1. lotar release with B (and A if chosen), then every lotar binary that reads standards' config upgraded before
   step 2. Old binaries are not safe with the new config: `AgentProfileDetail` has no `deny_unknown_fields`
   (`crates/lotar-core/src/config/types.rs`), so an old lotar silently ignores `avoid_author` and could start a
   Gemini review of a Gemini fix, the one case STD-666 excludes; and it reads `model: gemini` or `model: codex`
   (`types.rs:304-316`) as a literal model ID and hands it to the runner as is (I did not
   test what each CLI does with an unknown model). A config without the new keys behaves as
   today on either binary.
2. Standards `.tasks/config.yml`: add `review-retry` and `review-docs`, set `avoid_author` on `review`,
   `review-retry` and `review-light`, keep the 14 old names as aliases. Replace model IDs with named models only
   after step 1's upgrade.
3. `configs/lotar/automation.yml`: new tickets go to `@review`, `@review-retry`, `@review-light`, `@review-docs`;
   the old regexes stay alongside the new ones while tickets still hold old names.
4. When `lotar list --assignee` finds no open ticket on an old name, delete the 14 names and narrow the regexes to
   `^@review(-light)?$`, `^@review-retry$` and `^@review-docs$`.
5. The copies: `scripts/repos.ts --fix` merges clean source changes into each copy with `git merge-file`, (a copy
   without local edits is overwritten); the rest go to one ticket per source (STD-258, STD-648;
   `scripts/repos.ts:1752-1756` in standards). lotar's `DEV` copy, which differs,
   may need a hand merge.
6. Record the owner's decision in standards' `docs/decisions`, next to STD-666.

## Recommendation

**B with `avoid_author: [antigravity]` and A's named models, in one lotar change, with the author recorded by lotar
(way 1); leave C until DEV-1208.** B is the only option that removes work that grows with each provider: 14
profile names and the provider lists in the counted rule lines (33 in the source and nine copies, 22 in DDI). A is
small and ends the mixed spellings.

Cost (estimates, not measured):
- Agent time: one lotar ticket of size M (fix, review, merge) and one standards ticket of size S. The copies update
  through `repos.ts --fix`; how many need a hand merge I don't know.
- Money: unknown. I did not check the subscriptions' terms or limits, and `agent.model_prices` doesn't price every
  model these jobs run on.
- Upkeep: one new profile key, the recorded author, and their tests in lotar; in standards, 12 fewer profiles and no
  provider list in the regexes. The rollout needs every lotar binary upgraded before the config changes (migration
  step 1).
- Risk: every review's routing changes; a Gemini-authored fix reviews on Codex first instead of Opus unless the
  order is kept per author.

## Question to the owner

Which change should lotar make first?

- **a (recommended):** One review profile that skips the author's provider where configured (today Gemini), plus
  named models.
- **b:** Named models only; keep the review copies.
- **c:** All three, `extends:` included.
- **d:** Nothing now; fold it into DEV-1208 (from 2027-01-15).

## Decision

The owner, 2026-12-12 (DEV-1361, INBOX-3698): "c (All three, extends: included)". The work:

- DEV-1368: named models and one review profile with `avoid_author` (A and B).
- DEV-1369: profile inheritance with `extends:` (C).
- STD-955 in standards: the config and its copies, after a lotar release with both (migration above).
