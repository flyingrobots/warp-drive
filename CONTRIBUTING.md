# Contributing to WARP DRIVE

WARP DRIVE is a POSIX⇄causal membrane. Contributions are welcome.

## Before you start

Read [`docs/ENGINEERING_STANDARDS.md`](docs/ENGINEERING_STANDARDS.md) and
[`docs/PROCESS.md`](docs/PROCESS.md). The standards are strict by design.
A patch that weakens them is not valid unless the weakening is explicitly
requested by the maintainer.

## Process

WARP DRIVE plans its work with [Taskalisk](https://github.com/flyingrobots/taskalisk). GitHub issues are the plan, and each task issue is one pull request to `main`. [`docs/PROCESS.md`](docs/PROCESS.md) has the rules.

Work is grouped into gates. A gate has a design record, a passing acceptance run and a gate record before it closes.

## Gates

Each passed gate has a record in [`docs/gates/`](docs/gates/) with its condition and its acceptance transcript. [`docs/BEARING.md`](docs/BEARING.md) names the gate in progress.

## Running tests

```bash
# Full G1 acceptance (Linux Docker required)
cargo xtask acceptance

# Unit tests
cargo test --workspace

# Lint
cargo clippy --workspace --all-targets -- -D warnings
cargo fmt --all -- --check
```

## Git hooks

The repository's hooks are plain shell scripts in [`scripts/hooks/`](scripts/hooks/). They do nothing until you turn them on, once for each clone:

```bash
git config --local core.hooksPath scripts/hooks
```

- `pre-commit` refuses a commit unless `cargo fmt --all -- --check` and `cargo clippy --workspace --all-targets -- -D warnings` are clean. It also runs `markdownlint-cli2 "**/*.md"` when that tool is installed, and says so when it skips it. CI runs the same command at version 0.19.1 on every pull request, so a skipped lint is still caught there.
- `pre-push` refuses a push unless `cargo test --workspace` passes.

Both check the working tree with the commands CI runs. Neither runs an acceptance gate or the three crates outside the workspace: CI covers those. CI remains the gate for a pull request.

## Dependency checks

CI's `Dependency checks` job fails when a lockfile holds a crate whose license is not on the allow-list in [`deny.toml`](deny.toml), a crate with a RustSec advisory, a yanked version, or a source other than crates.io and Echo's repository. It can fail on a pull request that changed no dependency, because each run reads the current advisories.

To run it, install the version CI pins with `cargo install --locked cargo-deny@0.22.3`. Version 0.18.9 cannot read `deny.toml`, because the settings changed since. `cargo deny check` checks the workspace. `scripts/check-dependencies.sh` also checks the two Echo-backed crates and needs the sibling Echo checkout, `../echo-warp-drive`, at the commit the root `Cargo.toml` pins. `crates/warp-drive-g0-spike` has no lockfile and is not checked.

When it fails, the output names the crate and what depends on it:

- **An advisory or a yanked version.** Update the crate with `cargo update -p <crate>`, adding `--manifest-path` when the lockfile is an Echo-backed crate's. If no fixed version exists, either drop the dependency or add `{ id = "RUSTSEC-…", reason = "…" }` to `advisories.ignore`. The reason says why the advisory does not affect WARP DRIVE and what would end the exception.
- **A license.** Do not add a copyleft license such as GPL or AGPL: choose another crate. A permissive license compatible with Apache 2.0 can join `licenses.allow`, and the pull request says which crate needs it.
- **A source.** Use the crates.io release, or ask the maintainer before adding a repository.

## Code style

- Zero warnings policy — all clippy lints are errors.
- No `unwrap`, `expect`, `panic`, `todo`, `unimplemented` in production code.
- No `println!` / `eprintln!` outside `xtask`.
- `missing_docs` is a hard error — document public items.

## License

By contributing you agree that your contributions are licensed under
[Apache 2.0](LICENSE).
