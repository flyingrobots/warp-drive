<!-- SPDX-License-Identifier: Apache-2.0 OR LicenseRef-MIND-UCAL-1.0 -->
<!-- © James Ross Ω FLYING•ROBOTS <https://github.com/flyingrobots> -->

# Test plan: the Echo observation seam

Companion to [`README.md`](README.md). Requirement IDs are stable within this file; do not renumber on edit, append instead.

Every row marked "local run" was run by hand on 2026-12-21 against Echo `845b53191fa4` on Rust 1.100.1. None of them runs in CI.

| ID | Behavior | Oracle | Evidence | Status |
| --- | --- | --- | --- | --- |
| SEAM-01 | The Echo-backed crates build against the sibling checkout | `cargo build --manifest-path crates/warp-drive-fuse-echo/Cargo.toml --target-dir target/echo-rlib` exits 0 | Local run, exit 0 | Implemented (local-only) |
| SEAM-02 | Echo coordinate metadata reaches `/.warp/coordinate` and `/.warp/runtime` | `cargo xtask acceptance --runtime echo-rlib` | Local run: `G2a GATE PASSED  (38 / 38 assertions)` | Implemented (local-only) |
| SEAM-03 | `/echo/head.json` carries Echo-projected bytes that agree with the observed coordinate | `cargo xtask acceptance --gate g2b --runtime echo-rlib` | Local run: `G2b GATE PASSED  (60 / 60 assertions)` | Implemented (local-only) |
| SEAM-04 | `/.warp/stats` reports the observations the backend actually issued | `cargo xtask acceptance --gate g3 --runtime echo-rlib` | Local run: `G3 GATE PASSED (echo-rlib)  (74 / 74 assertions)` | Implemented (local-only) |
| SEAM-05 | A toolchain older than Echo's `rust-version` is refused at build time, not silently accepted | The same G3 command on a `rust:1.90` image | Local run before the pin moved: `error: rustc 1.90.0 is not supported by the following packages`, exit 1 | Observed once; not a repeatable test |
| SEAM-06 | Lint and format are clean in both Echo-backed crates | `cargo clippy --manifest-path <crate>/Cargo.toml --target-dir target/echo-rlib --all-targets -- -D warnings` and `cargo fmt --manifest-path <crate>/Cargo.toml -- --check`, run once for `crates/warp-drive-echo-backend` and once for `crates/warp-drive-fuse-echo`. Each crate is its own package root, so linting the binary does not lint the backend it depends on, and `cargo fmt --all` at the repo root reaches neither | Local run, all four exit 0 | Implemented (local-only) |
| SEAM-07 | A head observation whose `head` and `resolved` coordinate disagree stops the mount with `InconsistentArtifact` | — | — | Gap: no test constructs a disagreeing artifact; the backend crate has no unit tests |
| SEAM-08 | A payload of the wrong kind stops the mount with `UnexpectedPayload` | — | — | Gap: same as SEAM-07 |
| SEAM-09 | A regression in the seam fails CI | — | — | Gap: CI has no sibling Echo checkout and runs no `echo-rlib` gate |

## Coverage note

SEAM-02 through SEAM-04 are the claims the seam's value rests on, and all three are proven only by a person running them. The gates pass or fail honestly when run, but nothing runs them on a schedule or on a pull request, so the seam can drift for months without anyone learning of it. That is what happened between G3 and this validation: Echo raised its `rust-version` and the gates could no longer build, and the first sign was this run.

SEAM-07 and SEAM-08 are the backend's own refusals. The acceptance scripts only ever see Echo return consistent artifacts, so those branches have never executed under test.
