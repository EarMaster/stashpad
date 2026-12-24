# Keep the release draft when a build leg fails

## Why

On 2026-12-08 the v1.12.3 release run failed three times without a single broken build. Two
`macos-latest` jobs never got a runner and were cancelled after 15 minutes. `cleanup` then
deleted the draft, and the next "Re-run failed jobs" uploaded into that deleted draft, because
`draft` had succeeded and did not run again, so its old `release_id` was reused: 404 on upload,
404 on delete.

A failure outside our control on one leg must not cost the whole run. Re-running only what
failed should finish the release.

## Goals

- "Re-run failed jobs" after a failed leg rebuilds only that leg, then publishes.
- Stale drafts are still removed, but at the point a new draft is about to be created, not when
  a run fails.
- A build leg whose draft is gone stops at once with a message that says what to do.

## Non-goals

- Retrying runner acquisition, or changing which runners we use.
- Changing how `latest.json` is produced or repaired.
- Changing the test workflow (decided 2026-12-08: it stays as it is).

## Approaches

- **A, chosen (Nico's proposal): the draft survives a failure, and the check moves in front of
  creating one.** Small change, re-runs become useful, the updater manifest path is untouched.
- B: create the draft only after all six legs succeeded, with builds handed over as workflow
  artifacts. No draft to clean up at all, and no `latest.json` race, but the largest rewrite:
  we would compose `latest.json` ourselves, with every user's auto-update depending on it.
- A check alone (fail fast, keep deleting): fails sooner, but re-running stays useless.

## Design

1. **`draft` looks before it creates.** It lists releases and takes the drafts whose
   `tag_name` is this run's tag.
   - A draft whose `target_commitish` is this run's SHA is reused: its id becomes the output,
     and nothing is created. Several such drafts: keep the newest, delete the rest.
   - A draft for the same tag at another SHA is stale and deleted before the new one is created.
   - Otherwise a new draft is created exactly as today.
2. **`cleanup` no longer deletes.** It becomes a report: the draft is kept with the platforms
   that built, the step summary lists which of the six legs are missing, and says to use
   "Re-run failed jobs" (or "Re-run this job" on `Create draft release`).
3. **The kept draft says it is incomplete.** `cleanup` renames it to
   `Stashpad vX.Y.Z (incomplete, do not publish)`; `publish` sets the normal name again before
   it publishes. This replaces the old argument for deleting ("a draft holding two of six
   platforms, looking publishable"). *Claude's call.*
4. **Every build leg checks the draft first.** Before building, a step reads the draft by id. A
   404 fails the leg immediately: the draft was deleted, re-run from `Create draft release`.
   Skipped on a dry run, which has no draft.
5. **Docs follow.** `docs/RELEASING.md` (the `cleanup` paragraph and the failure section) and the
   comments in `release.yml` that explain the deletion are rewritten to match.

Still true afterwards: no tag exists until `publish`, so a failed run leaves no tag, and nothing
needs a remote tag deletion.

## Left to the builder

- How the step summary names the missing legs (from the draft's assets or from job results).
- Whether reusing a draft also refreshes its body from `release-notes.md` (same SHA, so the notes
  should already match).
- Validating the workflow locally (e.g. `actionlint`) and with a dry run where possible.
