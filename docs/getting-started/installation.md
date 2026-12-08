# Installation

`spm` ships as a single self-contained binary. It needs the system `git` on your
`PATH` at runtime — it shells out to `git` rather than bundling libgit2.

## From npm (recommended)

The zero-setup path on every platform. It puts `spm` on your `PATH` with no
manual steps:

```bash
npm i -g @camunda8/spm
spm --help
```

`@camunda8/spm` is a thin launcher that pulls in the matching prebuilt binary for
your OS/CPU via an optional dependency (`@camunda8/spm-<os>-<cpu>`), so nothing is
compiled or downloaded outside npm.

Supported platforms: `darwin-x64`, `darwin-arm64`, `linux-x64`, `linux-arm64`,
`win32-x64`.

Update with:

```bash
npm i -g @camunda8/spm@latest
```

## Update notice

When a newer `spm` release exists, the commands that check print one notice to **stderr**
after their own output, with the update command for how this binary was
installed (npm, `cargo install` or a release binary):

```
spm 0.13.0 is available (you have 0.12.0). Update with:
  npm i -g @camunda8/spm@latest
```

The newest release is the highest `vX.Y.Z` tag of `github.com/camunda/spm-cli`
(one `git ls-remote`, pre-releases ignored). Only commands that contact remotes
anyway check: `add`, `install` (not `--locked`), `update`, `outdated` and
`doctor --online`. The check runs alongside the command, which waits for it at
most 1s once done; it never changes stdout or the exit status. It is skipped
when stdout or stderr is not a terminal, when `CI` is set, with `SPM_NO_UPDATE_CHECK=1`,
for `--json` output and in development builds. It contacts spm's own
repository, so a machine source policy (`SPM_POLICY`) that does not allow it
skips the check.

## From crates.io

Build and install from source via Cargo (needs a Rust toolchain). The crate is
`spm-cli`; the installed binary is `spm`:

```bash
cargo install spm-cli
```

## Prebuilt binary

The repo is **internal**, so release assets require authentication. Download with
the [GitHub CLI](https://cli.github.com/) — you must be signed in via `gh auth
login` and be a Camunda org member — then put the binary on your `PATH`:

```bash
# pick the asset for your platform (see list below); example: Apple Silicon macOS
gh release download --repo camunda/spm-cli \
  --pattern 'spm-aarch64-apple-darwin' --output spm
chmod +x spm && sudo mv spm /usr/local/bin/
```

`--repo camunda/spm-cli` with no tag grabs the latest release; add a tag such as
`v0.1.0` as the first positional argument to pin a specific version.

Available assets:

- `spm-x86_64-unknown-linux-gnu`
- `spm-aarch64-unknown-linux-gnu`
- `spm-x86_64-apple-darwin`
- `spm-aarch64-apple-darwin`
- `spm-x86_64-pc-windows-msvc.exe`

## From source

```bash
git clone https://github.com/camunda/spm-cli && cd spm-cli
make install                  # release build → /usr/local/bin/spm
make install PREFIX=~/.local  # or a custom prefix
# or: cargo install --path .
```

## In GitHub Actions

```yaml
- uses: camunda/spm-cli@v0   # verified against the release's SHA256SUMS, then on PATH
- run: spm install --locked
```

See [CI & Automated Updates](/guide/ci) for pinning a version and for automated
update pull requests.

## Next steps

- [Quick Start](/getting-started/quick-start) — add your first skill in a few commands.
- [Why spm?](/guide/why-spm) — the problem it solves and how.
