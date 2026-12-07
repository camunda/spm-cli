# Architecture

How spm's source is put together, for contributors. For the user-facing model,
see [How It Works](/guide/how-it-works); for the principles behind it, see
[Design Notes](/guide/design-notes).

## Module layering

Every top-level module under `src/` and the modules it is allowed to depend on
(`a --> b`: `a` uses `b`). `cli` is the top of the stack and the leaves at the
bottom depend on nothing else in the crate. `main` is the entry point: it
declares the modules and calls into `cli`, the only module allowed to.

The graph is pinned: `tests/cli/architecture.rs` derives the real module graph
from the source and fails when it differs from its `ALLOWED_EDGES` table, when
it has a cycle, or when the diagram below differs from that table. After a
deliberate layering change, update `ALLOWED_EDGES` and regenerate the diagram
with `SPM_BLESS=1 cargo test module_graph_diagram` (the failing test also prints
the expected block).

<!-- module-graph: generated from ALLOWED_EDGES in tests/cli/architecture.rs; regenerate with `SPM_BLESS=1 cargo test module_graph_diagram` -->
```mermaid
flowchart TD
  cli --> fetch
  cli --> fsutil
  cli --> git
  cli --> gitignore
  cli --> ids
  cli --> jsonutil
  cli --> links
  cli --> lockfile
  cli --> manifest
  cli --> materialized
  cli --> owned
  cli --> pathid
  cli --> paths
  cli --> plugin
  cli --> policy
  cli --> remote
  cli --> resolver
  cli --> scan
  cli --> scope
  cli --> selfupdate
  cli --> shell
  cli --> skillcheck
  cli --> store
  cli --> transitive
  cli --> vendor
  cli --> version
  fetch --> ids
  fetch --> lockfile
  fetch --> manifest
  fetch --> store
  git --> ids
  git --> policy
  git --> remote
  gitignore --> atomic
  ids --> version
  jsonfile --> atomic
  jsonutil --> jsonfile
  links --> atomic
  links --> ids
  links --> jsonfile
  links --> lockfile
  links --> paths
  links --> scope
  links --> shell
  lockfile --> ids
  lockfile --> jsonfile
  lockfile --> manifest
  lockfile --> version
  main --> cli
  manifest --> ids
  manifest --> jsonfile
  manifest --> policy
  manifest --> schema
  manifest --> scope
  manifest --> version
  materialized --> ids
  materialized --> scan
  owned --> ids
  owned --> jsonfile
  owned --> links
  owned --> lockfile
  owned --> pathid
  owned --> paths
  owned --> scope
  owned --> vendor
  plugin --> fsutil
  plugin --> ids
  plugin --> manifest
  plugin --> skillcheck
  policy --> paths
  policy --> remote
  resolver --> git
  resolver --> ids
  resolver --> lockfile
  resolver --> manifest
  resolver --> version
  scan --> fsutil
  scan --> jsonutil
  scope --> paths
  selfupdate --> git
  selfupdate --> jsonfile
  selfupdate --> paths
  selfupdate --> shell
  selfupdate --> version
  skillcheck --> fsutil
  store --> git
  store --> lockfile
  store --> paths
  store --> policy
  transitive --> fetch
  transitive --> fsutil
  transitive --> ids
  transitive --> links
  transitive --> lockfile
  transitive --> manifest
  transitive --> materialized
  transitive --> policy
  transitive --> remote
  transitive --> resolver
  transitive --> scan
  transitive --> skillcheck
  vendor --> atomic
  vendor --> fsutil
  vendor --> gitignore
  vendor --> ids
  vendor --> jsonutil
  vendor --> materialized
  vendor --> paths
  vendor --> plugin
  vendor --> scope
```

## Command flow

Every command that syncs a scope — `add`, `remove`, `update`, `install`,
`target add`, `link` and `unlink` — runs the same path through `src/cli/`. It
first opens a `ScopeSession` (`src/cli/session.rs`), the only way to take the
scope's state lock, and holds it until its last write, so nothing it read can
change underneath it. The shared sync pipeline (`src/cli/sync/`) then plans
everything without writing outside the global store, and only a fully checked
plan is applied.

`spm target remove` and `spm clean` also take a `ScopeSession` (`Write`) but
bypass the sync pipeline: they resolve and fetch nothing, and remove spm's
output from the targets themselves (`target remove` also rewrites `ai.json`),
behind the same overlap guard (`sync::guard_working_copies`).

```mermaid
flowchart TD
  cmd["spm add / remove / target add<br/>spm update / install<br/>spm link / unlink"]
  open["ScopeSession::open<br/>state lock: Write, or Links for link / unlink"]
  read["read ai.json + links file"]
  cmd --> open --> read --> preflight

  subgraph plan ["sync::plan: writes nothing outside the store"]
    preflight["validate::preflight<br/>targets → vendor::for_target, source policy,<br/>linked dirs, ai.lock present when --locked"]
    previous["previous<br/>load ai.lock + target ownership"]
    resolve["resolve<br/>pin direct deps, fetch + scan plugins and skills,<br/>walk transitive deps"]
    collisions["validate::collisions"]
    guard["guard<br/>overlap guard for linked working copies<br/>and spm's state files"]
    verdict["validate::backstop + LockVerdict<br/>--locked and link / unlink only"]
    preflight --> previous --> resolve --> collisions --> guard --> verdict
  end

  verdict --> manifest["write ai.json<br/>add / remove / target add only"]
  verdict --> pending
  manifest --> pending
  subgraph applyphase ["Plan::apply"]
    pending["write pending links file<br/>linked plugins' skills, before any vendor write"]
    apply["materialize into every target<br/>and record ownership"]
    lock["write ai.lock<br/>not with --locked or link / unlink"]
    links["write final links file<br/>only when it changed"]
    pending --> apply --> lock --> links
  end
```

- **`ai.json` is written only after the plan succeeds**, so a failed `add` (an
  unreachable source, a bad ref, a blocked scan, …) leaves it untouched and the
  command can be retried.
- **Linked skills are recorded before they are written.** When the links file
  changes, `apply` first saves a pending one listing the skills planned from
  linked plugins alongside the previous ones, so a materialization that fails part-way never
  leaves spm-written skills unrecorded; the final links file narrows it once
  every target succeeded.
- **`ai.lock` is written only after every target is materialized**, so it never
  pins state that was not installed. `--lock-only` skips materialization and
  writes `ai.lock` alone.
- `spm doctor` runs the same plan read-only and offline (`Mode::Check`) and
  reports its verdict instead of applying it.

## Install data flow

How a dependency travels from `ai.json` into the directory a tool loads it from,
during the `resolve` and `apply` phases above.

```mermaid
flowchart LR
  manifest["ai.json<br/>skill / plugin spec"]
  prev["ai.lock<br/>previous pin"]
  resolver["resolver<br/>tag / branch / commit / version<br/>→ commit SHA + store key"]
  store["store<br/>~/.spm/store/&lt;repo&gt;@&lt;sha&gt;"]
  linked["spm link<br/>private snapshot of the working copy"]
  scan["scan gate<br/>scan::enforce"]
  vendor["vendor::for_target"]
  targets["target dirs<br/>.agents/skills/…, .spm/claude/, …"]
  lock["ai.lock"]

  manifest --> resolver
  prev -- "unchanged pin is reused" --> store
  resolver --> store
  store --> scan
  linked --> scan
  scan --> vendor --> targets
  resolver --> lock
```

1. **Resolve.** Each direct dependency keeps its `ai.lock` pin when its spec is
   unchanged; otherwise `resolver` resolves the spec to an immutable commit SHA
   and store key (`--locked` never re-resolves).
2. **Fetch.** `store` makes sure `<repo>@<sha>` is checked out in the global
   store, cloning it at most once per commit. A dependency overridden with
   `spm link` is read from a private snapshot of its working copy instead.
3. **Scan.** Every skill and plugin passes the `scan` content gate before it can
   be materialized: a vendor only accepts content built from the gate's
   `Scanned` proof (a plugin's bundled skills from their scanned plugin, and
   only from a directory that scan walked). With `resolveTransitive` on, each
   fetched skill's own
   `ai.json` is read too, and its dependencies go through the same
   resolve → fetch → scan steps (see
   [Transitive Dependencies](/guide/transitive-dependencies)).
4. **Materialize.** `vendor::for_target` picks the adapter for each target in
   `ai.json`, which copies the scanned content where that tool loads it from —
   see [Targets & Vendors](/guide/targets).
