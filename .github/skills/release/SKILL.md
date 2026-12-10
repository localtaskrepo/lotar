---
name: release
description: Ship the next lotar release from its "Release vX.Y.Z" ticket, from the version bump to closing the ticket, which starts the checks of the tickets waiting for it.
---

Work from the open `Release vX.Y.Z` ticket (`lotar list 'title:"Release v" -status:done'`).
[docs/release-guide.md](../../../docs/release-guide.md) is the reference for every step;
this is the order and the gates. Comment each step's result on the release ticket.

1. **The fixes are on main.** `lotar task relationships <release> --kind blocks` lists the
   tickets waiting for it; `lotar release show X.Y.Z` the merged ones it ships. For each,
   find its commit (its comments name it, or `git log main --grep <ID>`) and check
   `git branch --contains <commit>` lists `main`. A fix not on main: comment it on the
   release ticket and ask the owner whether to wait.
   `lotar list 'release:X.Y.Z -status:Done'` lists what is still open in its
   [release record](../../../docs/release-guide.md#release-records); add the tickets merged
   since the last tag that are in no release.
2. **Version bump**: a patch unless the owner asks for a minor or major one, as the guide's
   [Pre-Release Checklist](../../../docs/release-guide.md#pre-release-checklist) says,
   committed on main. Locally only `cargo build` (updates `Cargo.lock`); no `npm run lint`,
   `npm test` or `npm run smoke`: CI's Quality Assurance run, smoke included, is the gate
   (owner 2026-12-07, DEV-1152).
3. **QA green** for that commit: the Quality Assurance run has succeeded, not just started:
   `gh run list --workflow "Quality Assurance" --commit <sha>`.
4. **Signed tag, pushed.** Pushing a tag publishes the release. A patch release (only Z
   changes) goes out without asking ("Only minor changes need my okay. Patch level updates
   can always be done", owner 2026-11-22). A minor or major release needs his OK: his request
   for it is that OK (v0.14.0: "create a release now with a minor bump"). Ask him only when you
   picked the minor or major bump yourself (a HelpNeeded question on the release ticket when
   you can't ask directly). Then
   `git tag -s vX.Y.Z -m vX.Y.Z` and `git push origin vX.Y.Z`, then
   `lotar release release X.Y.Z`.
5. **Release workflow green**: every job of the Release run for the tag succeeded
   ([Cutting a Release](../../../docs/release-guide.md#cutting-a-release)). Re-run a failed
   job; report one that fails again.
6. **Installed here and checked live**: `brew upgrade lotar`, then `lotar --version` prints
   the new version. The upgrade restarts `lotar serve`; a release run as an agent job goes on,
   as the restarted server takes the job over (DEV-1318). Then run the live check for every ticket the release ships
   (`lotar release show X.Y.Z`): a merged ticket goes Done once its checks pass on main and
   joins this record, so this check is its live check (owner 2026-12-07, DEV-1142). For each,
   its commit is in the tag (`git merge-base --is-ancestor <commit> vX.Y.Z`) and what its
   "Done when" describes works in the installed lotar. Comment one line per ticket on the
   release ticket. One that fails live: file a finding,
   `lotar add "<ID> fails live in vX.Y.Z: <what>" --finding live:<ID> --tag health -D "<found, check, done>"`,
   relate it to the ticket, and name it in that comment; the release still closes.
7. **Close the release ticket**: `lotar status <release> Done`. Merged tickets waiting for it
   (Merging, tagged `live-pending`) are closed by the live check once the install covers their
   commit: check that they went Done. Only a Blocked ticket without `live-pending` goes to @fix
   to run its check; check that it was assigned
   ([Tickets waiting for a release](../../../docs/release-guide.md#tickets-waiting-for-a-release)).
   A `live-pending` ticket that did not go Done within the live check's next run has
   After-the-install checks beyond install, deploy, release or upgrade. Run them against the
   installed lotar and comment each result on it; mallox answers `live-verify` (tag
   `live-confirmed`) and the next run closes it. A failing one gets a finding as in step 6.
8. **Open the next release ticket**, `Release vX.Y.(Z+1)`, as the guide says, so the next
   waiting ticket has one to depend on, and its record: `lotar release create X.Y.(Z+1)`,
   `lotar release add X.Y.(Z+1) <ticket>`.

Done when the release is installed, what it ships is checked live, its ticket is Done, the
merged waiting tickets are Done, the Blocked ones with @fix, and the next release ticket and record exist.
