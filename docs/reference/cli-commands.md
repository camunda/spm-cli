# CLI Commands

The full `spm` command surface. Run `spm --help` or `spm <command> --help` for
the authoritative, version-specific usage.

<!-- cli-overview:start — generated from the CLI's own help by tests/cli/docs_drift.rs; regenerate with `SPM_BLESS=1 cargo test cli_overview` -->
```bash
# Create a new ai.json in the current directory
spm init [--target <amp|claude|cline|codex|copilot|cursor|gemini|windsurf>] \
    [-g]

# Add a skill dependency and install it
spm add <GIT> \
    [--tag <TAG>|--branch <BRANCH>|--commit <COMMIT>|--version <RANGE>] \
    [--path <PATH>] [[--name <NAME>] [--plugin]|--all] [--force] [--lock-only] \
    [-g] [--protocol <ssh|https>] [--protocol-fallback]

# Add target vendors to ai.json and materialize skills for them
spm target add [amp|claude|cline|codex|copilot|cursor|gemini|windsurf]... [-g] \
    [--protocol <ssh|https>] [--protocol-fallback]

# Remove target vendors from ai.json and clean their output (alias: rm)
spm target remove <amp|claude|cline|codex|copilot|cursor|gemini|windsurf>... \
    [-g]

# Remove a skill (or, with --plugin, a plugin) dependency (alias: rm)
spm remove <NAME> [--plugin] [-g] [--protocol <ssh|https>] \
    [--protocol-fallback]

# Develop a declared skill or plugin from a local directory
spm link <NAME> <DIR> [-g] [--protocol <ssh|https>] [--protocol-fallback]

# Drop a `spm link` override and re-materialize the locked version
spm unlink <NAME|--all> [-g] [--protocol <ssh|https>] [--protocol-fallback]

# Re-resolve branches/tags to latest commits (skills and plugins)
spm update [NAME] [--lock-only] [-g] [--protocol <ssh|https>] \
    [--protocol-fallback]

# Fetch + materialize everything from ai.lock (use after cloning) (alias: i)
spm install [--locked] [-g] [--protocol <ssh|https>] [--protocol-fallback]

# List declared skills and plugins with their locked commits (alias: ls)
spm list [-g] [--json]

# Show which declared skills and plugins are materialized in this checkout
spm status [-g] [--json]

# Report locked skills and plugins with newer upstream versions
spm outdated [NAME] [--exit-code] [-g] [--json] [--protocol <ssh|https>] \
    [--protocol-fallback]

# Diagnose common setup problems, with a fix for each
spm doctor [--online] [-g] [--json] [--protocol <ssh|https>] \
    [--protocol-fallback]

# Remove all generated vendor config for this project
spm clean [-g]

# Remove everything from the global store (fetch cache)
spm prune [--yes]

# Scan skill content for suspicious patterns
spm scan [PATH] [--within <DIR>] [--json]
```
<!-- cli-overview:end -->

Four commands have short aliases that behave identically, including `-g`:
`spm i` for `spm install`, `spm rm <name>` for `spm remove <name>`, `spm ls`
for `spm list`, and `spm target rm` for `spm target remove`.

`add`, `install`, `update`, `remove`, `link`, `unlink`, `target add`, `outdated` and `doctor` also accept `--protocol ssh|https` and
`--protocol-fallback` (see [Repo URLs](#repo-urls-https-ssh)).

`list`, `status`, `outdated`, `doctor` and `scan` accept `--json` to print a machine-readable document
instead of text (see [Machine-readable output](#machine-readable-output-json)).

## Scope: project (default) vs. global (`-g`)

Scope-aware commands (`init`, `add`, `remove`, `update`, `install`, `link`,
`unlink`, `list`, `status`, `outdated`, `clean`, `target add`, `target remove`) accept `-g` / `--global`;
`spm prune` and `spm scan` don't (`prune` always wipes the shared global fetch cache and `scan`
always operates on a path). Without `-g`, a scope-aware command operates on the
**project** in the current directory. With it, it manages a **user-global** set
of skills available to your AI tools in *every* project, with its own
manifest/lock under `$SPM_HOME` and its own per-vendor materialization
locations. See [Global Skills](/guide/global-skills) for the full concept, where
each vendor materializes global skills, and how cross-scope name collisions are
handled.

```bash
spm init -g --target copilot
spm add  -g https://github.com/org/repo --tag v1.0.0 --name reviewer
spm status -g
```

## Command details

### `spm init`

Scaffolds an `ai.json`. `--target` is repeatable and comma-separated to declare
one or more vendors up front.

### `spm add`

Adds a skill to `ai.json`, resolves it to an immutable commit, pins it in
`ai.lock`, and materializes it — in one step. Provide at most one version
selector:

| flag       | meaning                                  |
|------------|------------------------------------------|
| `--tag`    | git tag (annotated tags deref to commit) |
| `--branch` | branch tip at install/update time        |
| `--commit` | exact commit                             |
| `--version`| semver range; the highest matching tag (`--version "^1.2"`) |

Quote a `--version` range with double quotes — `^` is an escape character in
Windows `cmd.exe`, and double quotes work there as well as in PowerShell and
POSIX shells. See [version ranges](/reference/ai-json#version-ranges).

The repository can also be given as `github.com/<owner>/<repo>[@<ref>]`, which
expands to `https://github.com/<owner>/<repo>.git`. `@<ref>` stands in for the
version flag: spm looks it up on the remote and treats it as a tag or a branch
(a full 40-character SHA is taken as a commit). It is an error if the ref is
neither, or both a tag and a branch (use `--tag`/`--branch` instead), or if it is
combined with `--tag`, `--branch`, `--commit` or `--version`. `ai.json` records the expanded
URL, never the shorthand; any other input is passed through untouched.

```bash
spm add github.com/org/repo@v1.0.0   # = spm add https://github.com/org/repo.git --tag v1.0.0
```

With **no** selector, `spm add` resolves the remote's default branch (what its
`HEAD` points at), prints the branch it chose, and records it in `ai.json` as an
explicit `branch` entry, so `spm update` keeps working as for any branch
dependency. `ai.lock` still pins the commit the branch pointed at. If the
default branch can't be determined (an empty repository or a detached `HEAD`),
`spm add` fails and asks you to pass a selector. Only `spm add` fills in a
default: a hand-edited `ai.json` entry must still set exactly one selector.

- `--path <subdir>` selects a subdirectory (for monorepos holding many skills).
- `--name <local-name>` sets the `ai.json` key for the skill.
- `--all` adds **every** skill under `--path` (each immediate subdirectory with
  its own `SKILL.md`), keyed by directory name. `--all` cannot be combined with
  `--name`.
- `--plugin` adds a **full plugin** instead of a single skill (see below).
  Point `--path` at the plugin root (the directory holding
  `.claude-plugin/plugin.json`). `--plugin` cannot be combined with `--all`.

```bash
spm add https://github.com/org/repo --tag v1.0.0 --path skills --all
```

`spm add` only writes `ai.json` once resolving, fetching and the content scan
have succeeded, so a failure there (an unreachable source, a bad ref, a blocked
scan) leaves `ai.json` and `ai.lock` untouched and you can fix the cause and
re-run the same command. If it fails later, while writing the targets, `ai.json`
keeps the new entry (so spm still owns any output already written) and the
error tells you to run `spm install` once the cause is fixed. `spm remove` and
`spm target add` behave the same way.

#### Writing only the lock (`--lock-only`)

`spm add --lock-only` and `spm update --lock-only` write `ai.json`/`ai.lock`
without installing anything, like npm's `--package-lock-only`. Only the entries
the command re-resolves (the added or updated dependency; everything for a bare
`spm update`) are fetched into the store and scanned. Every other `ai.lock`
entry is kept exactly as it is — its commit, a plugin's `bundled_skills`, and
the transitive pins below it — without contacting its remote, so an unrelated
dependency whose remote is unreachable does not block the change. An entry
whose `ai.json` request no longer matches its pin is still re-resolved, as in
any sync. Nothing is written into the targets: run `spm install` to materialize
the new lock. The lock is the same one the command writes without
`--lock-only`. [`spm link`](#spm-link-name-dir) overrides never affect
`ai.lock`, so they are ignored (a missing linked directory does not block it).

Skills the new lock drops (say, a plugin's renamed bundled skill or a transitive
pin that went away) stay installed until then, and spm still owns them: it keeps
a machine-local record of what it last installed into each target
(`$SPM_HOME/owned/<project>-<hash>.json` for a project,
`$SPM_HOME/owned-global.json` with `-g`; never in the checkout, so a repository
can't supply it), so the next `spm install` or `spm clean` removes exactly those from
shared skills dirs without touching your own skills. Only an install or clean
updates the record, so names a lock merely passed through — or a target added
since — are never claimed. The same applies when a pulled `ai.lock` drops them.
The record lists what was actually written (a linked plugin's working copy
included), and a target keeps its record until it is cleaned or removed, even
while a branch's `ai.json` omits it. Targets that share one skills dir (codex
and amp both use `.agents/skills/`) share what spm installed there: when a
branch switches from one to the other, the configured target takes over the
other's names, so it removes them once they're no longer wanted. Once one of
them removes a name from the shared dir, the others stop claiming it too, even
if the install fails before reaching them. Likewise, when an install, `spm
clean` or `spm target remove` fails part-way, the record drops every name whose
entry is already gone, so a skill you create under that name afterwards is
yours. Names are released in the record before they're removed, so if the
record can't be written (say `$SPM_HOME` is read-only) the command stops before
deleting anything. Targets with separate dirs never claim each other's names. The record is bound to the
directory spm wrote into: if a target's skills dir later leads to a different
directory (say the original was moved aside, or deleted and recreated, or
replaced by a symlink to your own skills), nothing recorded for the original is
removed from it. On a filesystem that reports no directory birth time spm
can't tell a recreated directory apart, so it leaves such skills installed
rather than risk deleting yours. `--lock-only` itself writes only
`ai.json` and `ai.lock` (no target output, `.gitignore` or links file), so a
[linked](#spm-link-name-dir) working copy that only those other files lead
into does not block it.

With `resolveTransitive` on, every other skill is still read (from the store, or
fetched when missing) for its nested `ai.json`, which decides the transitive
pins; only plugins and the targets are skipped.

```bash
spm update reviewer --lock-only
spm add https://github.com/org/repo --tag v2.0.0 --name reviewer --force --lock-only
```

#### Adding a full plugin (`--plugin`)

Beyond individual skills, spm can install a **Claude Code plugin** — one that
bundles agents, MCP servers, hooks and scripts in addition to (or instead of)
skills. Pass `--plugin` and point `--path` at the plugin root:

```bash
spm add https://github.com/camunda/design-system --branch main \
        --path plugins/camunda-design-system --plugin --name design-system
```

The plugin is written to the `plugins` map in [`ai.json`](/reference/ai-json),
pinned in [`ai.lock`](/reference/ai-lock), and materialized:

- **Claude** gets the whole plugin registered under a dedicated, project-local
  `spm-plugins` marketplace (`.spm/claude-plugins/`), so its agents, MCP servers,
  hooks and scripts all load.
- **Every other target** (Copilot, Gemini, Codex, …) gets the plugin's **bundled
  skills**, flattened into that target's normal skills location.

A bundled skill whose name collides with a standalone `skills` entry (or another
plugin's skill) is a hard error, never a silent overwrite.

### `spm target add`

Adds one or more target vendors and materializes existing skills for them. With
no argument, prompts you to pick interactively. A vendor that is already
configured is skipped. `-g` adds to the global manifest.

### `spm target remove <vendor ...>`

Removes one or more target vendors (repeatable or comma-separated; alias `rm`)
and cleans what spm materialized for them — your own skills in a shared dir are
left alone. Every vendor is validated first, so a typo changes nothing; a vendor
that isn't configured is skipped. A skills dir still used by a remaining target
(`codex` and `amp` share the project's `.agents/skills`) is kept. Removing the
last target is an error: use `spm clean` instead. `.gitignore` is left as is,
like `spm clean`. `-g` removes from the global manifest and user-global
locations.

```bash
spm target remove cursor           # drop Cursor, clean .cursor/skills/<managed>
spm target remove -g claude        # stop targeting Claude globally
```

### `spm remove <name>`

Drops a skill from `ai.json` (and its materialized output). Pass `--plugin` to
remove a **full plugin** (from the `plugins` map) instead of a skill:

```bash
spm remove reviewer              # drop a skill
spm remove design-system --plugin  # drop a plugin
```

### `spm update [name]`

Re-resolves `branch`/`tag` selectors to their latest commit (and `version`
ranges to the newest tag still in the range) and updates
`ai.lock`. With no name, updates **all** skills — including the whole transitive
frontier.

`spm update <name>` is deliberately **surgical**: it advances the named root's
own ref to latest and re-reads its nested manifest (resolving any newly-declared
child, and re-resolving a child whose pin the new manifest changed), but a
transitive child that root still requests by the **same** moving ref stays
pinned. Refresh the whole graph — every transitive child — with a bare
`spm update`. See [Transitive Skill Dependencies](/guide/transitive-dependencies).

`--lock-only` rewrites `ai.lock` without installing, fetching only what it
re-resolves — see [Writing only the lock](#writing-only-the-lock-lock-only).

### `spm link <name> <dir>`

Overrides the source of an **already-declared** skill or plugin with a local
directory, so its current content — uncommitted edits included — is
materialized into every target instead of the locked commit. Use it to iterate
on a skill inside a real consuming project without committing and pushing each
change. See [Authoring Skills](/guide/authoring-skills).

```bash
spm link reviewer ../my-skills/reviewer   # the skill dir (holding SKILL.md)
spm link design-system ../ds/plugins/cds  # or a plugin root
spm install                               # re-run after further edits
```

- The override is recorded in a machine-local file under `$SPM_HOME`, never in
  the checkout — `$SPM_HOME/links/<project>-<hash>.json`, keyed by the
  project's path (relative paths are kept relative to the project root), or
  `$SPM_HOME/links.json` with `-g` (stored as an absolute path). A repository
  can't supply link state: a committed `.spm/links.json` is ignored. `ai.json` and `ai.lock` are **not modified**, so teammates and CI are
  unaffected.
- A linked entry is copied from the directory (skipping `.git`; symlinks may
  not escape the directory) and still passes the
  [content scan](/guide/how-it-works). Each sync first snapshots it into a
  private temporary directory (owner-only on Unix, one numbered slot per link)
  and scans and materializes that snapshot, so edits made
  while the sync runs can't reach a target unscanned (a directory containing
  that temporary directory can't be linked, and a temporary directory inside a
  target's output is refused). It is not fetched into the store; with
  `"resolveTransitive": true` its transitive dependencies still come from its
  locked commit's nested `ai.json`.
- Every sync (`install`, `update`, `add`, …) re-copies linked content; there is
  no file watching.
- `link`/`unlink` never write `ai.lock`: if it is missing or out of sync with
  `ai.json`, they fail and ask you to run `spm install` first.
- The directory may not overlap anything a target writes or deletes (e.g.
  Codex's `.agents/skills/<name>`, or the project root, which contains the
  output), nor be reached by a file spm edits in place (`ai.json`, `ai.lock`,
  the links file, the ownership record, `.gitignore`, Claude's settings) through a symlink or a hard link (detected on Unix) — that would wipe or modify your working copy,
  or copy the output into itself. The path as given counts too: one that
  passes through a symlink inside the output (e.g. `.agents/skills/<name>`
  replaced by a symlink to your clone) is rejected, as syncing would replace it;
  so is a symlink inside the directory whose route passes through the output.
  Likewise, a links file that lies inside a target's output (e.g. through a
  symlinked `$SPM_HOME/links`) makes syncing, `clean` and `target remove`
  refuse, since rebuilding that output would silently drop your links. The same
  goes for any ownership record (e.g. through a symlinked `$SPM_HOME/owned`):
  losing it would leave cleanup trusting a newer `ai.lock` and deleting skills
  spm never installed — this holds before the first install too, when the
  record is yet to be written.
  This protection covers every link on the machine, whichever scope recorded it:
  a global link (or another project's) pointing into this project's output
  makes this project's syncs, `clean` and `target remove` refuse until it is
  unlinked where it was linked. Neither may a file spm or a target patches in
  place (e.g. `.gitignore`, Claude's settings) be a symlink or (on Unix) a hard link to a links file.
  These checks hold even when the linked directory has since been deleted, and
  they can't race: `link`/`unlink` serialize with every command that rewrites
  target output via a machine-wide lock (`$SPM_HOME/links.lock`), and commands
  on the same project (or on the global scope) run one at a time (a lock per
  scope under `$SPM_HOME/locks/`). Both are held from reading `ai.json` and link
  state to the last write, so a waiting command always acts on the manifest and
  links as they are once it resumes (two queued `spm remove`s never undo each
  other). A command that has to wait says so on stderr.
- Under a [source policy](/guide/source-policy) a link is a local source, so it
  needs `file://*` even when the dependency it overrides is an allowed remote.
- A linked plugin's working tree may bundle different skills than its locked
  commit, but names its locked bundle still provides stay taken: `ai.lock` must
  remain installable without the link.
- Linking a name that is not declared in `ai.json` is an error. If you later
  `spm remove` a linked dependency, the leftover link is ignored with a warning
  until `spm unlink` drops it. If a linked directory disappears, syncs fail until
  you re-link or unlink it.
- `spm list` and `spm status` show active links (`linked → <dir>`).

### `spm unlink <name>` / `spm unlink --all`

Drops a link (or, with `--all`, every link in the scope) and re-materializes
the locked version from `ai.lock`. `ai.json` and `ai.lock` are untouched. The
dropped working copy stays protected: if a target's output has come to overlap
it (e.g. through a symlink), `unlink` — like `clean` and `target remove`, which
apply the same check to every recorded link — refuses instead of risking
deleting it; remove the overlap and retry.

### `spm install`

Rebuilds the materialized skills from `ai.lock`. This is the command teammates
run on a fresh clone and in each new worktree. An entry whose `git`, selector or
`path` changed in `ai.json`, or that has no pin yet, is re-resolved and
`ai.lock` is rewritten.

#### `spm install --locked`

Use this in CI. It installs exactly what `ai.lock` pins and **never**
re-resolves a ref (no `ls-remote`), so a branch that moved upstream still
installs the locked commit. Instead of quietly updating the lock it fails when
`ai.lock` is out of sync with `ai.json`:

- a skill or plugin declared in `ai.json` is missing from `ai.lock`;
- its `git`, `tag`/`branch`/`commit`/`version` or `path` changed since the lock was written;
- `ai.lock` still has an entry no longer declared in `ai.json`;
- with `"resolveTransitive": true`, a transitive child has no matching pin (or a
  transitive pin is no longer reached);
- `ai.lock` is missing, or differs in any other way from what spm would write.

Every mismatch is listed in one error, ending with the fix:

```text
error: --locked: ai.lock is out of sync with ai.json (2 problem(s)):
  - skill `reviewer`: changed since ai.lock was written (`tag:v1.0.0` -> `tag:v1.1.0`)
  - skill `linter`: missing from ai.lock
run `spm install` (without --locked) and commit ai.lock
```

`ai.lock` is never written in this mode. Fetching into the store is still
allowed, so it is not an offline mode. Works with `-g` too.

### `spm list`

Shows declared skills and their pinned commits, marking any
[`spm link`](#spm-link-name-dir) override as `linked → <dir>`. `--json` prints them as a
[JSON document](#machine-readable-output-json) with full commit SHAs.

### `spm status`

Checks that declared skills are materialized in the current checkout. **Exits
non-zero** when anything is missing or a Claude marketplace pointer is stale — so
it works in scripts and git hooks. See [Worktrees & Fresh Clones](/guide/worktrees).
Active [`spm link`](#spm-link-name-dir) overrides are listed up front and next to
each linked entry (`linked → <dir>`).
`--json` prints the report as a [JSON document](#machine-readable-output-json),
still exiting non-zero when something is missing.

### `spm outdated [name]`

Reports which locked skills and plugins have newer upstream versions than
`ai.lock` pins, **without changing anything**: it only runs `git ls-remote`
(once per repository, no clone) and never writes `ai.json`/`ai.lock`, fetches
into the store or touches vendor dirs. Use it to decide what to update, or
in a scheduled CI job or bot that reports drift.

| selector | check | status |
| --- | --- | --- |
| `branch` | the remote branch tip vs the locked commit | `behind` when the tip moved |
| `tag` | the newest [semver](https://semver.org) tag on the remote (a leading `v` is allowed; floating or non-semver tags such as `v1` or `latest` are ignored; pre-releases only count when the pinned tag is one) | `newer tag` |
| `tag` | the pinned tag itself now resolves to a different commit | `tag moved`, plus a warning — someone re-pointed the tag |
| `version` | the newest tag in the range vs the locked `resolved_tag` and commit | `behind` — run `spm update` |
| `version` | a newer semver tag exists only outside the range | `newer tag` — widen `version` in `ai.json` |
| `version` | the locked `resolved_tag` now resolves to a different commit | `tag moved`, plus a warning |
| `version` | the locked `resolved_tag` no longer exists on the remote | `error` (never `behind`, which would suggest a downgrade) |
| `commit` | none (never queried) | `pinned` |

```text
name       selector         locked    latest      status
pdf-tools  tag:v1.2.0       11223344  tag:v1.3.0  newer tag
pinned     commit:a1b2c3d4  a1b2c3d4  -           pinned
reviewer   branch:main      a1b2c3d4  9f8e7d6c    behind

2 dependencies outdated:
  reviewer: run `spm update` to re-pin to the moved branch/tag
  pdf-tools: newer tag — change the tag in ai.json, then run `spm install`
```

The summary says how to apply each change. A moved branch (or re-pointed tag)
is refreshed by `spm update`, which re-resolves the **same** selector (for a
transitive skill, use a bare `spm update`; `spm update <name>` leaves unchanged
child pins alone). A newer tag is a **different** selector, so `spm update`
will not adopt it:

- **Direct dependency:** change the tag in your `ai.json`, then run
  `spm install`.
- **Transitive dependency:** the tag is declared in the requesting skill's
  upstream `ai.json`. Publish the bump there, then follow the requester chain
  up until the change reaches something that picks it up. A requester that
  tracks a branch picks it up through a bare `spm update` (`spm install` would
  reuse every locked commit and its old manifest). A requester that tracks a
  `version` range ends the chain too: publish a release of it inside that range
  and run a bare `spm update` — no selector edit above it (a release outside the
  range needs the range widened where it is declared). A transitive requester
  pinned to a tag or commit must publish a new version that *its* requester
  bumps in its own upstream `ai.json`, and so on up. A dependency you declare
  yourself that is pinned to a tag or commit needs its selector changed in
  your `ai.json`, then `spm install`. The summary spells out the chain, e.g.
  for `root` (branch) → `middle` (tag) → `leaf` (tag):

  ```text
  leaf: newer tag — bump it in the upstream ai.json of middle; publish a new middle version and bump middle in the upstream ai.json of root; then run `spm update`
  ```

`outdated` reports the pins in `ai.lock`. When a direct dependency's `ai.json`
entry no longer matches its pin (its `git`, selector or `path` was edited
without re-locking), its row is marked `(ai.json changed)` and a warning says
what changed: run `spm install` to re-lock it first, since the row's status
describes the old request.

In global scope the suggested commands carry `-g`. If any row errored, the
summary says the check is incomplete instead of claiming everything is up to
date.

Plugins are included (marked `(plugin)`), and transitive skills are listed but
marked `(transitive; via <requester>)`, because their pin is set by the
requesting skill's own `ai.json`. With a `name`, only that skill or plugin is
checked.

When several requesters share one deduplicated entry through different
selectors (say `branch: main` and `tag: v1.0.0` at the same commit), every
selector recorded in `ai.lock` is checked, not just the primary one. If one of
them moved or a tag selector has a newer semver tag, the row is outdated and
the note says which, e.g. `(also tag:v1.0.0: tag moved)` or
`(also tag:v1.0.0: newer tag v1.1.0)`; a moved tag also prints a warning. A
secondary tag is declared in a requester's upstream `ai.json`, so a newer one
is adopted the same way as a transitive newer tag (see above).

Exit codes: `0` by default, even when something is outdated. With
`--exit-code`, it exits non-zero when anything is outdated (`behind`,
`newer tag` or `tag moved`), like `git diff --exit-code`, so it can gate a
pipeline. A remote that cannot be reached (or a branch/tag that no longer
exists) fails only its own row — the rest are still checked — but the command
then exits non-zero regardless of `--exit-code`. Accepts `-g`, `--json` (see
[below](#spm-outdated-json)), `--protocol` and `--protocol-fallback`.

### `spm doctor`

A read-only checklist of what commonly breaks a setup — **run it first when
something doesn't work.** Each check prints `✓` (ok), `!` (warning) or `✗`
(error), with a one-line `fix:` for anything that isn't ok:

```console
$ spm doctor
project: /work/my-repo
✓ git version 2.45.1
✓ store /home/me/.spm/store is writable
✓ ai.json is valid
✓ targets: claude, copilot
✓ no machine source policy
✓ every source is allowed by the source policy
✗ ai.lock is out of sync with ai.json (`spm install --locked` would fail)
    skill `pdf`: changed since ai.lock was written (`tag:v1.0.0` -> `tag:v1.1.0`)
    fix: spm install and commit ai.lock
✗ targets are not up to date
    copilot: missing skills: pdf
    fix: spm install
✓ spm's output is gitignored
✓ every installed skill has a loadable SKILL.md
2 errors, 0 warnings
```

It checks:

- **git** is installed (and its version) and the **store** (`$SPM_HOME/store`)
  is writable by you (asked of the OS, never by writing; not checked on
  Windows) — a store that doesn't exist yet is fine if it can be created (a
  relative `SPM_HOME` in the working directory), but
  a dangling symlink in its place or on its path, or a non-directory
  `SPM_HOME`, is an error;
- **`ai.json`** exists, is valid and declares known **targets**;
- the **source policy**: the machine policy (`SPM_POLICY` or
  `$SPM_HOME/policy.json`) parses, and every declared source, linked dir and
  locked transitive source is allowed — the same rule `spm install` enforces;
- **links**: an active [`spm link`](#spm-link-name-dir) override is a warning
  (the working copy replaces the locked version), a link whose directory is gone
  or holds anything install can't read is an error, a link to an undeclared
  name is a warning;
- **`ai.lock`** exists and matches `ai.json` by exactly the rules of
  [`spm install --locked`](#spm-install-locked), including transitive pins. Offline,
  a dependency not in the store can't be fully verified (its nested `ai.json`,
  a plugin's bundled skills); it is reported as a warning rather than fetched;
- what is **installed in each target**, as [`spm status`](#spm-status) reports it:
  missing skills/plugins or a stale Claude marketplace pointer are errors; skills
  and plugins spm no longer manages (even with nothing declared, e.g. after a
  branch switch; in a dir shared with your own skills, only those spm recorded
  installing) and names [installed in both scopes](#scope-project-default-vs-global-g) are
  warnings;
- project scope: the **`.gitignore`** entries `spm install` adds are present
  (also after an install with nothing declared, e.g. Claude's empty marketplace)
  and actually apply — a later rule re-including the output (e.g. `!.spm/`) or
  a committed file under it is a warning, with the fix — and
  `.claude/settings.local.json` (which holds a machine-specific path) is
  gitignored and not committed;
- every installed skill has a **`SKILL.md` with `name` and `description`**
  frontmatter, which agents discover skills by: the frontmatter must be valid
  YAML and both must be non-blank strings;
- environment: `SPM_ALLOW_SUSPICIOUS` turning the [content scan](#spm-scan-path)
  into warnings, and SSH remotes with no `SSH_AUTH_SOCK` (no ssh-agent).

`--online` also checks that every remote in `ai.json` and `ai.lock` answers
`git ls-remote`, through the same source policy and `--protocol` /
`--protocol-fallback` handling as `spm install`; when a remote only answers over
the other protocol, the fix names the flag to pass. Without `--online` doctor
never contacts a remote.

Doctor never writes `ai.json`, `ai.lock`, links, the store or any target. It
reads them under spm's shared state lock; if it can't take that lock, it reports
a `state-lock` error and runs only the checks that read none of them (git, the
store, the content scan setting and the machine policy).
**Exits non-zero only when a check is an error** — warnings alone exit 0 — so it
also works as a CI or git-hook gate. `--json` prints the checks as a
[JSON document](#spm-doctor-json).

### `spm clean`

Removes generated vendor config from the project: whatever spm last installed
into each target, including anything the lock has since dropped (see
[Writing only the lock](#writing-only-the-lock-lock-only)).

### `spm prune [--yes]`

Wipes the global fetch cache (`$SPM_HOME/store`, default `~/.spm/store`). `--yes`
skips the confirmation prompt.

### `spm scan [path]`

Runs spm's deterministic **content scanner** over a path — a single file or a
directory (default: the current directory) — and prints every finding. **Exits
non-zero** when any blocking (high/critical) finding is present, so it works as a
CI gate on skill sources.

Symlinks are followed only when they resolve inside the scanned path. With
`--within <dir>`, a symlink is followed when it resolves anywhere inside `<dir>`,
which must contain the path (the path may itself be a symlink resolving inside
`<dir>`). That is the boundary the install gate uses for a
dependency at a repository subdirectory (its checkout root), so
`spm scan <checkout>/plugins/kit --within <checkout>` sees exactly what
installing that plugin would materialize.

The same scan runs automatically as a **pre-materialize gate**: every skill and
plugin is scanned from its store checkout — fetched only when its pin is new or
the cached checkout is missing or stale, so a cached dependency is scanned with
no network access — and *before* it is copied into any agent-discovered
directory, by every command that syncs skills:
`spm add`, `spm install`, `spm update`, `spm remove`, `spm link`, `spm unlink`, and `spm target add`
(each scans every dependency in `ai.json`). High/critical findings abort the command (nothing is materialized
and `ai.lock` is not written); medium/low findings are surfaced as warnings.

Detected pattern categories:

| category | example signals | severity |
|----------|-----------------|----------|
| prompt injection | "ignore previous instructions", "disregard your system prompt" | high |
| secret exfiltration | `~/.ssh/id_rsa`, `.aws/credentials`, `GITHUB_TOKEN` (escalated when paired with `curl`/`post`/`send`) | low → critical |
| obfuscation | zero-width/bidi Unicode; base64/hex blobs decoding to shell; files exceeding the 8 MiB scan cap | high / critical |
| command execution | `curl \| bash`, `/dev/tcp/…`, `nc -e` reverse shells | critical |
| path traversal | `../../` requested in skill text | medium |
| auto-run | `postinstall` scripts, git hooks, bundled `Makefile` | low / medium |

```bash
spm scan               # scan the current directory
spm scan ./my-skill    # scan a specific path
spm scan --json        # findings as a JSON document (same exit code)
```

To override the gate for content you trust (or a false positive), set
`SPM_ALLOW_SUSPICIOUS=1`: findings are printed as warnings but never block.

## Update notice

When a newer `spm` release exists, every command prints one notice to stderr
after its own output (also when the command failed):

```
spm 0.13.0 is available (you have 0.12.0). Update with:
  gh release download --repo camunda/spm-cli --pattern spm-aarch64-apple-darwin
```

The update command follows how the binary was installed: `npm i -g
@camunda8/spm@latest` when it runs through the npm launcher (which sets
`SPM_INSTALL_CHANNEL=npm`), `cargo install spm-cli` when the binary sits in
`$CARGO_HOME/bin` (default `~/.cargo/bin`), else `gh release download` with the
release asset of the running platform (from `npm/targets.json`, the table the
releases are built from), or `cargo install spm-cli` on a platform without one.

- The newest release is the highest `vX.Y.Z` tag of
  `https://github.com/camunda/spm-cli`, read with one `git ls-remote --tags`;
  pre-release tags are ignored.
- The answer is cached in `$SPM_HOME/update-check.json` for 24 hours. A failed
  check (offline, unreachable, timed out) is silent and cached as well, so it
  is not retried on every run. While the cache is fresh, no network is used.
- A refresh runs alongside the command and is bounded: git is killed after 2
  seconds, and the command waits for it at most 2.5 seconds after it started.
  A refresh first claims the cache, so concurrent runs do not check too. The
  check never changes stdout or the exit status.
- It only passes the machine source policy (`SPM_POLICY` /
  `$SPM_HOME/policy.json`); a project's `allowedSources` does not apply to spm's
  own repository. A machine policy that denies it skips the check.
- It is skipped when stderr is not a terminal, when `CI` is set (to any value), with
  `SPM_NO_UPDATE_CHECK=1` (any value but `0`/`false`/`no`/`off`), for `--json`
  output, for `spm install --locked`, for `spm doctor` without `--online`, and
  in development (debug) builds.

## Machine-readable output (`--json`)

`spm list`, `spm status`, `spm outdated`, `spm doctor` and `spm scan` accept
`--json` (together with `-g` for `list`, `status`, `outdated` and `doctor`). With it:

- stdout holds **exactly one** JSON document and nothing else; errors still go
  to stderr as `error: ...`.
- every document carries a top-level `"schemaVersion": 1`. The number is bumped
  on any breaking change to a shape; new fields may be added without a bump.
- commit SHAs are always the full 40 hex characters.
- **exit codes are unchanged.** `status` still exits non-zero when something is
  missing, `doctor` when a check is an error, `outdated` when a remote errored (or, with `--exit-code`, when
  something is outdated) and `scan` still exits non-zero on a blocking finding — the document
  is printed first, so you get both the data and the status. A hard error that
  happens before a report exists (an unreadable `ai.json`, a `scan` path that
  does not exist) prints no document.

### `spm list --json`

```jsonc
{
  "schemaVersion": 1,
  "scope": "project",                       // or "global"
  "skills": [                               // direct skills, then transitive ones
    {
      "name": "pdf-tools",
      "git": "https://github.com/org/skills",
      "path": "skills/pdf",                 // null when the repo root is the skill
      "selector": { "tag": "v1.2.0" },      // or { "branch": … } / { "commit": … } / { "version": … }
      "resolvedTag": null,                  // for a version range: the tag it is locked to
      "commit": "<40-hex sha>",             // null when ai.lock has no pin
      "installed": true,                    // pinned in ai.lock
      "transitive": false,
      "requestedBy": [],                    // direct requester(s) of a transitive skill
      "linked": null                        // `spm link` dir, when overridden locally
    }
  ],
  "plugins": [
    {
      "name": "design-system", "git": "…", "path": "plugins/cds",
      "selector": { "branch": "main" }, "resolvedTag": null, "commit": "<40-hex sha>",
      "installed": true, "bundledSkills": ["composer"], "linked": null
    }
  ]
}
```

### `spm status --json`

```jsonc
{
  "schemaVersion": 1,
  "scope": "project",                       // or "global"
  "root": "/path/to/project",               // dir holding ai.json / ai.lock
  "expected": [                             // every locked + plugin-bundled skill
    { "name": "pdf-tools", "requestedBy": [] }
  ],
  "plugins": ["design-system"],             // plugins declared in ai.json
  "unlockedPlugins": [],                    // declared but not pinned in ai.lock
  "collisions": [                           // also locked in the other scope
    { "name": "reviewer", "otherScope": "global" }
  ],
  "links": [                                // `spm link` overrides
    { "name": "reviewer", "path": "../my-skills/reviewer", "declared": true }
  ],                                        // declared: false ⇒ ignored, run `spm unlink`
  "targets": [
    {
      "target": "claude",
      "skills": {                           // null when no skills are expected
        "location": "/path/to/project/.spm/claude/plugin/skills",
        "present": ["pdf-tools"],
        "missing": [],
        "stale": [],                        // on disk but not in ai.lock
        "notes": []                         // e.g. a stale marketplace pointer
      },
      "plugins": null                       // same shape; only for targets that
                                            // register full plugins (Claude)
    }
  ],
  "complete": true                          // false ⇔ non-zero exit
}
```

### `spm outdated --json`

```jsonc
{
  "schemaVersion": 1,
  "scope": "project",                       // or "global"
  "skills": [                               // every ai.lock skill, direct and transitive
    {
      "name": "pdf-tools",
      "git": "https://github.com/org/skills",
      "path": "skills/pdf",                 // null when the repo root is the skill
      "selector": { "tag": "v1.2.0" },      // or { "branch": … } / { "commit": … } / { "version": … }
      "resolvedTag": null,                  // for a version range: the tag it is locked to
      "locked": "<40-hex sha>",             // the commit ai.lock pins
      "remoteCommit": "<40-hex sha>",       // what the branch / pinned tag / newest in-range
                                            // tag points at now; null for commits and errors
      "latestInRange": null,                // for a version range: newest tag satisfying it
      "latestTag": "v1.3.0",                // newest semver tag, only when newer than the pin
                                            // (for a range: newer than latestInRange)
      "latestTagCommit": "<40-hex sha>",    // the commit latestTag points at
      "status": "newer-tag",                // up-to-date | behind | newer-tag | tag-moved |
                                            // pinned | error
      "outdated": true,                     // behind, newer-tag or tag-moved here or in
                                            // any alsoSatisfies entry
      "transitive": false,
      "requestedBy": [],                    // direct requester(s) of a transitive skill
      "drift": null,                        // for a direct entry whose ai.json request no
                                            // longer matches this pin: what changed, e.g.
                                            // "`tag:v1.0.0` -> `version:^1`"
      "alsoSatisfies": [                    // other selectors this deduplicated entry
        {                                   // satisfies (ai.lock `also_satisfies`)
          "selector": { "branch": "main" },
          "resolvedTag": null,              // as above, for a version selector
          "remoteCommit": "<40-hex sha>",
          "latestInRange": null,            // as above, for a version selector
          "latestTag": null,                // as above, for a tag selector
          "latestTagCommit": null,
          "status": "up-to-date",           // same values as the row's status
          "error": null
        }
      ],
      "error": null                         // why the remote could not be checked
    }
  ],
  "plugins": []                             // same row shape
}
```

### `spm doctor --json`

```jsonc
{
  "schemaVersion": 1,
  "scope": "project",                       // or "global"
  "root": "/work/my-repo",                  // dir holding ai.json / ai.lock
  "online": false,                          // whether remotes were probed (--online)
  "ok": false,                              // no check is an error ⇔ exit 0
  "errors": 1,
  "warnings": 0,
  "checks": [                               // in the order they ran
    {
      "id": "lockfile",                     // git | store | scan | state-lock | manifest |
                                            // targets | machine-policy | policy | links |
                                            // lockfile | materialized | shadowing |
                                            // gitignore | skills | ssh | remotes
      "status": "error",                    // ok | warn | error
      "message": "ai.lock is out of sync with ai.json (`spm install --locked` would fail)",
      "details": [                          // omitted when empty: one line per item
        "skill `pdf`: changed since ai.lock was written (`tag:v1.0.0` -> `tag:v1.1.0`)"
      ],
      "fix": "spm install and commit ai.lock" // omitted when there is nothing to fix
    }
  ]
}
```

An `id` can appear more than once (e.g. one `links` check per link).

### `spm scan --json`

```jsonc
{
  "schemaVersion": 1,
  "path": "./my-skill",
  "findings": [
    {
      "rule": "prompt-injection",
      "category": "prompt-injection",       // see the table under `spm scan`
      "severity": "high",                   // low | medium | high | critical
      "path": "SKILL.md",                   // relative to the scanned path
      "line": 12,                           // null for file-level findings
      "detail": "instruction-hijacking phrase: \"ignore previous instructions\"",
      "blocking": true                      // high or critical
    }
  ],
  "summary": { "total": 1, "blocking": 1 }
}
```

## Repo URLs (HTTPS & SSH)

`git` accepts any URL the system `git` understands:

```bash
spm add https://github.com/org/repo --tag v1.0.0            # HTTPS
spm add git@github.com:org/repo.git --branch main           # SSH (scp-style)
spm add ssh://git@github.com/org/repo.git --branch main     # SSH (url form)
```

SSH auth goes through your ssh-agent / keys — spm never handles credentials.
Private HTTPS repos use your git credential helper. spm runs git with
`GIT_TERMINAL_PROMPT=0`, so a missing credential fails with a clear error instead
of hanging on a prompt (helpers and ssh-agent still work).

### Protocol override and opt-in fallback

By default spm uses the URL exactly as you gave it: an SSH URL is contacted over
SSH and an HTTPS URL over HTTPS, and a failure is reported as-is. Two opt-in
flags (accepted by the commands that can contact a remote: `add`, `install`,
`update`, `remove`, `link`, `unlink`, `target add`, `outdated` and `doctor`) help when your preferred
protocol isn't set up on the current machine, e.g. no SSH key in CI, or HTTPS
blocked but SSH allowed:

```bash
spm add git@github.com:org/repo.git --branch main --protocol https   # force HTTPS
spm install --protocol-fallback                                      # try as given, then the other one
```

- `--protocol ssh|https` rewrites the URL to that protocol before contacting the
  remote (`https://host/org/repo` <-> `git@host:org/repo`). URLs with no
  equivalent form (a port, `file://`, a local path, or a `#fragment`, `?query`,
  percent-encoding, backslash or `~` path whose meaning differs between the two
  forms) are used as given.
- `--protocol-fallback` retries **once** over the other protocol, and only after
  a connection or authentication failure — never after a missing ref or path.
  When it does, spm prints which protocol worked; if both fail, the error lists
  both attempts.

Neither flag changes what is recorded: `ai.json` and `ai.lock` keep the URL as
recorded — the expanded `https://github.com/<owner>/<repo>.git` form for a
`github.com/...` shorthand, otherwise exactly what you supplied; the protocol
rewrite affects only the URL handed to git. **Use the fallback deliberately:**
switching protocols can hide a real
credential problem (an expired SSH key quietly replaced by an anonymous HTTPS
clone that only works for public repos, or the reverse), which is why it is off
by default.
