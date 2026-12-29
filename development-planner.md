<!-- planner-format: v2 -->
# Formatting practices (keep consistent)
- The planner holds only what is needed to start work: current state, pending priorities and recent completions. Older sessions live in `docs/planner-archive/YYYY-MM.md` (read only when history matters).
- `# Current state` is overwritten in place (3-10 bullets: what is live, where release evidence lives, open risks). Never append history there.
- Pending items: `### P<n>-<NN> — Title`, imperative one-line bullets, file paths in backticks, a final `- Verify: ...` bullet; `- None` under empty buckets; rejected/deferred items go in `## Parked` as one line each.
- Completed sessions: `## Session YYYY-MM-DD (scope)`, newest first, at most 5 past-tense bullets with outcome and how it was verified. Keep revision IDs, digests, test counts and logs in deployment docs or the release log, not here.
- Run `planner.py archive` (or `migrate` for legacy planners) when sessions are older than 14 days or more than 6 are listed.

# Current state
- Live for users: Kipimo 0.5.0 (GitHub Releases, notarized zip and disk image; installed copies update from the zip). It holds everything planned as 0.2.6, 0.3, 0.4 and 0.5.
- 0.5.0's program still contains paths of the Rust toolchain on the build machine; `scripts/bundle.sh` leaves them out from the next release on.
- Releases are built, signed and notarized on the maintainer's Mac with `scripts/bundle.sh --notarize`; there is no CI.
- Scope rules changed on 2026-12-29: Kipimo may empty the Trash after a confirmation and install updates whose signature it has checked. Still no root helper: one macOS password prompt per batch.
- `crates/app/src/update/` and the `make-dmg` scripts are shared with other apps and stay identical there.
- Risk: login and background items come from a private macOS database whose layout changes between releases (v16 on macOS 26, v18 on macOS 27).

# Current priorities

## P3 (0.5: after the release)

### P3-07 — Check by hand what no test could
- Run each Maintenance task once from the app, the password prompt included.
- Turn a system-wide startup item off and on again with the password.
- Eject an external drive from the panel.
- Verify: each shows Done, or the drive leaves the panel.

## Parked
- Freeing memory, stripping languages or Intel code from apps: no benefit, or breaks signatures.
- A malware scanner of Kipimo's own, and Gmail or cloud clean-up: outside a local tool's reach.
- A privileged root helper: password prompts are enough for now.
- piedol/kipimo#2, repackaging with Mole: Mole's Mac app is proprietary.

# Completed Action Items

## Session 2026-12-29 (0.5: the missing tools)
- Smart Scan runs the checks for junk, duplicates, updates and startup items together and fixes what is ticked; its totals matched Clean up and Updates, and its fix was run on a made-up Mac on a disk image.
- Clutter finds duplicates, look-alike photos, and large and old files; tests cover hard links, clones, changed files, stopping, and that one copy always stays. iCloud placeholders are skipped but have no test.
- Privacy clears caches, cookies and history per browser and profile; tested on synthetic profiles, and a running browser is refused.
- Maintenance has five tasks and quits busy programs. Its commands were tried partly by hand; no task has been run from the app yet (P3-07).
- README, screenshots and all seven translations cover the new tools. 0.5.0 was published once for everything: the downloads match the notarized files, and a copy of 0.2.5 updated itself to it.

## Session 2026-12-29 (0.4: tools that act)
- Clean up empties the Trash of every drive after a confirmation, and finds old installers, idle projects' build folders and leftovers of removed apps; checked on a synthetic home and a mounted test disk.
- Startup items turn off and on, one or many at a time, with one password prompt per batch; a test agent was switched off and on. The password prompt itself has not been exercised.
- Updates installs from zip and disk-image feeds after the signature checks; Transmission 4.1.5 was installed over a throwaway copy of 4.1.4, and unit tests refuse a copy from another developer.
- Uninstall takes several apps at once and can reset an app; Space takes several items and has a size map. Both were driven through their real buttons with throwaway apps and files.
- Development builds can press a page's buttons and answer its alerts (`KIPIMO_SHOT=<tab>/click=<title>`, `KIPIMO_ANSWER`).

## Session 2026-12-29 (0.3: panel and recommendations)
- The disk card has a tab per real drive, with its own space, Clean up or Scan, and Eject; checked with two drives. Ejecting is untested: the only external drive holds this repository.
- Today's recommendation weighs junk and Trash against the free space, leaves apps that update themselves alone, survives restarts and can be hidden for a day, a week or for good (a unit test per rule).
- New suggestions: a new startup item, an app busy for 45 minutes in the background, a nearly full drive, a Time Machine backup older than 10 days.
- The tools window has a sidebar instead of tabs, and Settings a segmented control: the tab strip drew blank on macOS 27 (likely piedol/kipimo#1).
- Shared code moved to `crates/core`; the panel and Startup items are split into smaller files, and unused extension points are gone.

## Session 2026-12-29 (0.2.6: repairs)
- Startup items read macOS 27's per-user login-item files: 30 items listed on the maintainer's Mac instead of 22, with no password; fixture tests cover v16 and v18.
- The disk card reads only local drives, apart from the Trash, and opens with the last reading.
- "Later" keeps every snoozed suggestion for the day (unit test).
- Cleaning reports what was moved to the Trash; the Trash is measured again when any drive's Trash changes.
- Measured memory on macOS 27: 11 MB at launch, level at 30 MB after 20 window openings, so no leak; the README has the new figures.
