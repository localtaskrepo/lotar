---
name: release
description: Ship the weekly stable lotar release from its "Release vX.Y.Z" ticket by promoting a next build, from picking the build to closing the ticket and opening the next one; also a patch release for a regression in stable.
---

Work from the open `Release vX.Y.Z` ticket (`lotar list 'title:"Release v" -status:done'`).
[docs/release-guide.md](../../../docs/release-guide.md) is the reference for every step;
this is the order and the gates. Comment each step's result on the release ticket.

A stable release promotes a next build, weekly (owner 2026-12-15, "Yes, weekly stable", DEV-1412):
main's `Cargo.toml` already carries X.Y.Z, and `next.yml` has tagged green main commits
`vX.Y.Z-next.N`, at most one an hour ([Release channels](../../../docs/release-guide.md#release-channels)).
That decision is the OK for the minor bump each stable makes; nothing is built for the
promotion that did not already run as a next build.

0. **harnessmux from crates.io**: between stables, main may take harnessmux from git, a
   `[patch.crates-io]` harnessmux entry with a `rev` in the root `Cargo.toml` (owner 2026-12-15,
   "Rule + harnessmux ticket", HARN-98); a stable ships only crates.io versions. With that entry,
   release harnessmux first, without asking (owner 2026-11-22, STD-311): at the `rev`, as its
   AGENTS.md Release line says. Once its Release run is green and crates.io lists the version,
   set `harnessmux = "X.Y.Z"` under `[workspace.dependencies]`, drop the patch and its
   `deny.toml` `allow-git` entry, `cargo build` (updates `Cargo.lock`), and commit on the
   release ticket's branch; its merge lands it on main. The stable then promotes a next build
   holding that commit, so step 1's 24 hours start with it. A harnessmux
   release that fails: the lotar stable waits; comment the failing job.
1. **Pick the build**: the `vX.Y.Z-next.N` serving on this Mac now, if it has served for 24 hours
   without a break and without a new finding. Only the running process proves an unbroken
   stretch: a log line shows when a build started, not when it stopped, so a build no longer
   running never qualifies. One launchd service, `net.pyxzl.lotar.standards`, serves every
   board, lotar.pyxzl.net included. Each start logs its build once the socket is bound (a start
   that fails logs nothing): the newest line of
   `grep 'serving since' ~/Library/Logs/lotar-services/standards.log`
   (`Build: lotar X.Y.Z-next.N, serving since <UTC>`) names the build, and
   `ps -o etime=,command= -p "$(launchctl print gui/$(id -u)/net.pyxzl.lotar.standards | awk '$1 == "pid" {print $3}')"`
   shows how long that process has run. It must show 24 hours or more (`1-00:00:00`); any
   restart, also of the same build, starts the count again. No PID (the service isn't running)
   or a failing `ps`: no build qualifies. Quote the line and the `ps` output in the comment.
   `lotar list --tag health` shows the findings filed since it started; one against the build
   rules it out, and so does a `[patch.crates-io]` entry in its `Cargo.toml`
   (`git show <commit>:Cargo.toml`, step 0). None qualifies (a new next build replaces it
   about hourly on busy days):
   `brew pin lotar-next` keeps the running build, comment why and wait a day;
   `brew unpin lotar-next` once the tag is pushed (step 3) or the build is ruled out.
2. **What it ships**: `lotar release show X.Y.Z` lists the record; add the tickets merged since
   the last stable tag that are in no release
   ([Release records](../../../docs/release-guide.md#release-records)). Each one's commit is
   in the build: `git merge-base --is-ancestor <commit> vX.Y.Z-next.N`. One that isn't moves on:
   `lotar release move X.(Y+1).0 DEV-N`.
3. **Signed tag on the build's commit, pushed.** No version bump and no local build: the next
   build's QA run is the gate. `git tag -s vX.Y.Z -m vX.Y.Z <commit of vX.Y.Z-next.N>`,
   `git push origin vX.Y.Z`, then `lotar release release X.Y.Z`.
4. **Release workflow green**: every job of the Release run for the tag succeeded
   ([Cutting a Release](../../../docs/release-guide.md#cutting-a-release)). Re-run a failed
   job; report one that fails again. Check that the Homebrew formula went out:
   start **Verify Homebrew Install** with `formula: lotar` and `lotar_version: X.Y.Z` (it
   checks that `lotar --version` prints exactly `lotar X.Y.Z`).
5. **Live check**: this Mac runs `lotar-next`, which already held these commits
   (`lotar --version` prints `X.Y.Z-next.M` with M ≥ N, or a later version). Run the live
   check for every ticket the release ships (`lotar release show X.Y.Z`): what its
   "Done when" describes works in the installed lotar (owner 2026-12-07, DEV-1142). Comment one
   line per ticket on the release ticket. One that fails live: file a finding,
   `lotar add "<ID> fails live in vX.Y.Z: <what>" --finding live:<ID> --tag health -D "<found, check, done>"`,
   relate it to the ticket, and name it in that comment; the release still closes.
6. **Bump main to the next version**, X.(Y+1).0, as the guide's
   [Pre-Release Checklist](../../../docs/release-guide.md#pre-release-checklist) says: commit it
   on the release ticket's branch; its merge lands it on main, and `next.yml` tags
   `vX.(Y+1).0-next.1` once its QA is green. Until then `next.yml` makes no build and logs a notice (X.Y.Z is released).
7. **Close the release ticket**: `lotar status <release> Done`. Tickets waiting for it go on as
   [Tickets waiting for a release](../../../docs/release-guide.md#tickets-waiting-for-a-release)
   says: check that the merged `live-pending` ones went Done and that the Blocked ones without
   `live-pending` went to @fix. A `live-pending` ticket that did not go Done within the live
   check's next run has After-the-install checks beyond install, deploy, release or upgrade. Run
   them against the installed lotar and comment each result on it; mallox answers `live-verify`
   (tag `live-confirmed`) and the next run closes it. A failing one gets a finding as in step 5.
8. **Open the next release ticket**, `Release vX.(Y+1).0`, as the guide says (Blocked, tag
   `waits`, due a week after this release; never Todo on mallox), so the next
   waiting ticket has one to depend on, and its record: `lotar release create X.(Y+1).0`,
   `lotar release add X.(Y+1).0 <ticket>`.

Done when the stable release is out on every channel, what it ships is checked live, its ticket
is Done, main carries the next version, the merged waiting tickets are Done, the Blocked ones with
@fix, and the next release ticket and record exist.

**Patch release** (only for a regression in stable, `vX.Y.(Z+1)`): branch `release/X.Y` from
`vX.Y.Z` (or its last patch tag), cherry-pick the fix from main, bump `Cargo.toml` to X.Y.(Z+1),
push the branch, start Quality Assurance on it (`gh workflow run ci.yml --ref release/X.Y`), and
tag its head once that run succeeded. A patch goes out
without asking ("Patch level updates can always be done", owner 2026-11-22). Steps 4, 5 and 7
apply; main keeps its version.
