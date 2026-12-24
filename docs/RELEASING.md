# Releasing Stashpad

Reference material for cutting and repairing a release. The step-by-step preparation lives in
the `/release` slash command at the workspace root; the state checks live in
`/release-status`. This file is what you read when something has already gone wrong, or when
you need to change how releases work.

## Who does what

**An agent prepares the release commit and stops.** It stamps `CHANGELOG.md`, bumps
`package.json`, runs `npm run sync-version`, verifies the changelog gate, and commits. It does
not tag, push a tag, or publish — those are denied at the permission layer in
`.claude/settings.json`.

**Your merge of `develop` into `main` is the release decision.** It starts `release.yml`,
which:

1. `prepare` — asserts `package.json`, `src-tauri/tauri.conf.json` and `src-tauri/Cargo.toml`
   agree; refuses if the tag or a release for it already exists; gates on the changelog;
   composes the release notes once.
2. `test` — the full suite from `test.yml`, as a reusable workflow.
3. `build` — six platforms, unsigned. Each leg leaves its bundles as an artifact of the run. It
   holds no secret, because it runs the build scripts of every dependency.
4. `sign` — waits for your approval (see [The two environments](#the-two-environments)), signs
   the updater bundles, checks every signature against the public key installed apps carry, and
   writes `latest.json`.
5. `draft` — creates a **draft release** named *incomplete, do not publish* and attaches
   everything. No git tag exists at this point.
6. `publish` — verifies what is attached, then renames and publishes the release.
   **Publishing is what creates the tag.**

A run by hand (`workflow_dispatch`) releases from `main` only. On any other branch it has to be a
dry run, which stops after `build`, or carry a scratch tag, which has to start with `scratch-`. A
scratch run signs, so it needs the branch to be allowed in the environment `release` as well.

A build that fails leaves no tag, and the version stays re-releasable. This is the whole reason
the workflow is shaped this way: v1.6.9 was tagged before it was built, two of four platforms
then failed, and recovery needed a remote tag deleted by hand.

A run that fails before `draft` leaves nothing on the releases page. One that fails after it leaves
the draft with its *incomplete* name. See [When a job fails](#when-a-job-fails).

## The two environments

Secrets live in two GitHub environments, not in the repository. A repository secret goes to any
workflow on any branch, so whoever can push a branch can bring a workflow that prints it.

| Environment | Secrets | May run on | Approval |
| --- | --- | --- | --- |
| `release` | `TAURI_SIGNING_PRIVATE_KEY`, `TAURI_SIGNING_PRIVATE_KEY_PASSWORD` | branch `main` | you |
| `website` | `WEBSITE_SYNC_TOKEN` | tags `v*`, branch `main` | none |

Both are set up under **Settings → Environments**: *Deployment branches and tags → Selected
branches and tags* for the third column, *Required reviewers* for the fourth. The secrets of the
same name under **Settings → Secrets and variables → Actions** have to be deleted, or the
environments protect nothing: a workflow without `environment:` still gets those.

GitHub creates a missing environment by itself the first time a job names it, without any
protection. So a green run does not prove that this has been set up.

The public half of the updater key is compiled into every installed app, which is why this key
matters more than any other secret here: it cannot be replaced for apps that are already out.

## Verifying update signatures

A correct release carries `latest.json` plus a `.sig` beside every updater bundle. Without
both, installed apps **refuse** the update.

```bash
gh release view "$VERSION" --json assets --jq '.assets[].name' | grep -E 'latest\.json|\.sig$'
```

A release without them cannot come out of the workflow: `sign` stops when the key is missing, and
`scripts/updater-manifest.mjs` when a bundle is missing, is unsigned, or is signed with another key
than the one in `src-tauri/tauri.conf.json`. `publish` looks at what is really attached once more.

The updater endpoint is `plugins.updater.endpoints` in `src-tauri/tauri.conf.json`:

```
https://github.com/EarMaster/stashpad/releases/latest/download/latest.json
```

`releases/latest` is the entire delivery mechanism, which is why `publish` passes `make_latest`
explicitly and then fetches that URL to confirm it serves the new version.

**This depends on `EarMaster/stashpad` being a public repository**, and it is the only one of
the four that is. Installed apps fetch that URL unauthenticated, with no token to offer. Make
this repo private and every installed copy's updater starts getting a 404 - silently, since
the updater has no way to report it and the release itself would still look perfectly fine.
The `publish` job's endpoint check would catch it on the next release; nothing would catch it
in between.

## When a job fails

Nothing is tagged and nothing is published. What to do depends on why it failed:

- **Not the code** — the job never got a runner, a download timed out, GitHub had a bad moment:
  use **Re-run failed jobs**. The legs that succeeded keep their bundles as artifacts of the run,
  so only the missing ones build. v1.12.3 needed this on 2026-12-08, when two macOS jobs sat
  without a runner and were cancelled after 15 minutes. The artifacts are kept for seven days;
  after that, re-run everything.
- **The code** — fix it on `develop` and merge again.

A draft left on the releases page is deleted by the next run that gets as far as `draft`. Never
publish one named *incomplete* by hand. `publish` verifies `latest.json` and every `.sig` first;
the button on the releases page does not.

## When the changelog gate fails

The gate runs before anything is created, so nothing was published and there is nothing to
clean up — no tag, no draft. Fix `CHANGELOG.md` on `develop` and merge again.

Under the **old** tag-triggered workflow the recovery was different and worth knowing if you
find an old tag lying around:

```bash
git tag -d "$VERSION" && git push --delete origin "$VERSION"
```

## Regenerating an old release body

`scripts/release-notes.sh` reads `CHANGELOG.md` and adds the boilerplate. Editing an entry and
re-running it over a published tag rewrites the body and touches nothing else:

```bash
bash scripts/release-notes.sh v1.5.1 | gh release edit v1.5.1 --notes-file -
```

To do it for every release at once — generate, review, then apply:

```bash
OUT="$(mktemp -d)"
unset MAC_SIGNING_IDENTITY   # the condition under which the published bodies were written
TAGS=$(gh release list --limit 50 --json tagName --jq '.[].tagName')

for T in $TAGS; do bash scripts/release-notes.sh "$T" > "$OUT/$T.md" && echo "ok   $T" || echo "MISS $T"; done
for T in $TAGS; do echo "===== $T"; diff <(gh release view "$T" --json body --jq '.body' | tr -d '\r') "$OUT/$T.md"; done
for T in $TAGS; do gh release edit "$T" --notes-file "$OUT/$T.md"; done
```

Both caveats are load-bearing. `unset MAC_SIGNING_IDENTITY` reproduces the condition the
published bodies were written under — the script emits the macOS quarantine block only when
that variable is unset, and `release.yml` does not set it. And `tr -d '\r'` is **not optional**: the API
returns bodies with CRLF, so without it every line reports as different. `MISS` names a
version with no `CHANGELOG.md` section.

## The one thing regeneration cannot fix

`latest.json` carries a **copy** of the notes, baked in at build time, and the in-app updater
reads that copy. So rewriting `CHANGELOG.md` corrects the releases page and leaves an old
release's update notes exactly as they shipped.

That is the strongest argument for getting the changelog right *before* the release, and it is
why `/release` reads the stamped section back in popover order before committing.

## `release-notes.sh` is fragile in one specific way

The extracting `awk` exits at the next `## [` heading, so anything piping *into* it takes
`SIGPIPE` once the changelog outgrows the pipe buffer — 64 KB on Linux, 16 KB on macOS.
v1.6.9 built on Windows and Linux and failed on both macOS targets, with the script reporting
a missing section for a section that was plainly there. Fixed in `87a21c6` by having `awk`
read the file itself. **Do not reintroduce an upstream `tr`.**

It also needs the previous tag passed as `$2` under the current workflow. Its default is
`git describe --tags --abbrev=0 "${TAG}^"`, which cannot resolve a tag that does not exist
yet; `|| true` swallows the failure and the `**Full changelog:**` compare link silently
disappears from the body and from every update popover.

## Changing how releases work

- **Nothing that runs code of a dependency may see a secret**, and that includes a step in the
  same job as one that does: a build script can leave a process running. `build` is the job for
  such code, `sign` installs the Tauri command line with `--ignore-scripts` and runs nothing else
  from npm.
- `tauri-action` is **no longer used**. It wants to build, sign and upload in one job, which is
  what the split is about. With it went two repairs of its `latest.json`: entries lost when two
  legs finished at the same time, and URLs on `api.github.com`, which allows 60 requests an hour
  per address.
- `scripts/updater-manifest.mjs` names every bundle in full. A new bundle target, or a new name
  for an old one, has to be added there and in *Collect the bundles*; until then the release stops.
- `latest.json`'s `notes` and the body of the release page are the same file, `release-notes.md`,
  composed once in `prepare`.
- Apple's signature needs a macOS job of its own between `build` and `sign`, because the `.dmg` and
  the `.app.tar.gz` are packed after it. `release-notes.sh` leaves out the "damaged" notice when
  `MAC_SIGNING_IDENTITY` is set, which `prepare` then has to do.
- `npm run sync-version` **does not run in CI.** The workflow runs `npx tauri build`, which has
  no npm hook; `tauri.conf.json`'s `beforeBuildCommand` is `npm run vite:build`, whose hook would
  be `previte:build`. That does not exists, so `predev`/`prebuild` are never reached. CI builds whatever is committed, which is
  why `prepare` asserts the three version fields agree.
- `src-tauri/Cargo.lock` carries the crate's own version and is part of every bump commit, but
  `sync-version.mjs` does not write it.
- `package-lock.json` carries the version twice and is part of every bump commit too.
  `scripts/check-lockfiles.mjs` fails, locally and in the Tests workflow, when any of these
  disagree, or when an `@tauri-apps` npm package and its Rust crate are on different minors -
  which `tauri build` refuses, and which only the release itself would otherwise reach.

## Verifying a run

**Never use `gh run watch --exit-status`.** It returned exit 0 on the v1.6.9 run where both
macOS legs had failed. Read the per-job conclusions:

```bash
RUN=$(gh run list --workflow=Release --limit 1 --json databaseId --jq '.[0].databaseId')
gh run view "$RUN" --json jobs --jq '.jobs[] | .name + ": " + .conclusion'
```
