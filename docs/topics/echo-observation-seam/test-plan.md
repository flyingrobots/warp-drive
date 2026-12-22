<!-- SPDX-License-Identifier: Apache-2.0 OR LicenseRef-MIND-UCAL-1.0 -->
<!-- © James Ross Ω FLYING•ROBOTS <https://github.com/flyingrobots> -->

# Test plan: the Echo observation seam

Companion to [`README.md`](README.md). Requirement IDs are stable within this file; do not renumber on edit, append instead.

Rows whose status is "Implemented (CI)" run on every pull request to `main` and every push to `main`, in the `Echo pinned` jobs, against the Echo commit `.github/workflows/ci.yml` pins. They were first run by hand on 2026-12-21 against Echo `845b53191fa4` on Rust 1.100.1. How CI is arranged is in [`README.md`](README.md#how-ci-runs-the-seam).

| ID | Behavior | Oracle | Evidence | Status |
| --- | --- | --- | --- | --- |
| SEAM-01 | The Echo-backed crates build against the sibling checkout | `cargo build --manifest-path crates/warp-drive-fuse-echo/Cargo.toml --target-dir target/echo-rlib` exits 0 | The three gate jobs build that crate in the acceptance image, and `Echo seam crates (fmt, clippy, tests)` compiles both crates on the runner. No job runs this exact command | Implemented (CI) |
| SEAM-02 | Echo coordinate metadata reaches `/.warp/coordinate` and `/.warp/runtime` | `cargo xtask acceptance --gate g2a --runtime echo-rlib` | CI job `Echo gate acceptance (g2a / echo-rlib)`: `G2a GATE PASSED  (38 / 38 assertions)` | Implemented (CI) |
| SEAM-03 | `/echo/head.json` carries Echo-projected bytes that agree with the observed coordinate | `cargo xtask acceptance --gate g2b --runtime echo-rlib` | CI job `Echo gate acceptance (g2b / echo-rlib)`: `G2b GATE PASSED  (60 / 60 assertions)` | Implemented (CI) |
| SEAM-04 | `/.warp/stats` reports the observations the backend actually issued | `cargo xtask acceptance --gate g3 --runtime echo-rlib` | CI job `Echo gate acceptance (g3 / echo-rlib)`: `G3 GATE PASSED (echo-rlib)  (74 / 74 assertions)` | Implemented (CI) |
| SEAM-05 | A toolchain older than Echo's `rust-version` is refused at build time, not silently accepted | The same G3 command on a `rust:1.90` image | Local run before the pin moved: `error: rustc 1.90.0 is not supported by the following packages`, exit 1 | Observed once; not a repeatable test |
| SEAM-06 | Lint and format are clean in both Echo-backed crates | `cargo clippy --manifest-path <crate>/Cargo.toml --target-dir target/echo-rlib --all-targets -- -D warnings` and `cargo fmt --manifest-path <crate>/Cargo.toml -- --check`, run once for `crates/warp-drive-echo-backend` and once for `crates/warp-drive-fuse-echo`. Each crate is its own package root, so linting the binary does not lint the backend it depends on, and `cargo fmt --all` at the repo root reaches neither | CI job `Echo seam crates (fmt, clippy, tests)` runs both commands for both crates | Implemented (CI) |
| SEAM-07 | A head observation whose `head` and `resolved` coordinate disagree stops the mount with `InconsistentArtifact` | — | — | Gap: no test constructs a disagreeing artifact; the backend crate has no unit tests |
| SEAM-08 | A payload of the wrong kind stops the mount with `UnexpectedPayload` | — | — | Gap: same as SEAM-07 |
| SEAM-09 | A seam that does not build against the pinned Echo commit fails CI | Point `echo_ref` in `ci.yml` at an Echo commit without the `experimental-warp-drive-g2b` feature; all four `Echo pinned` jobs must fail while the three workspace jobs pass | Demonstrated twice on 2026-12-21. [Run 50974234560](https://github.com/flyingrobots/warp-drive/actions/runs/50974234560) failed all four jobs on Echo `1ac17e70`, and [run 50974536505](https://github.com/flyingrobots/warp-drive/actions/runs/50974536505) passed them on `845b53191fa4`. After the jobs moved into `echo-seam.yml`, [run 50975770728](https://github.com/flyingrobots/warp-drive/actions/runs/50975770728) failed all four again and [run 50976049814](https://github.com/flyingrobots/warp-drive/actions/runs/50976049814) passed them | Implemented (CI). The failing half was shown by hand and is not repeated automatically |
| SEAM-10 | Echo's `main` moving in a way the seam does not survive is reported | The `Echo main` jobs in `echo-drift.yml`, daily against Echo's `main` | Demonstrated on 2026-12-21 with a stand-in ref: [run 50975770781](https://github.com/flyingrobots/warp-drive/actions/runs/50975770781) failed all four jobs on Echo `1ac17e70`, and [run 50976049802](https://github.com/flyingrobots/warp-drive/actions/runs/50976049802) passed them on Echo's `main`, which was `845b53191fa4` that day. No scheduled run has happened yet | Implemented (CI, scheduled). A failure opens no issue; see the gaps in [`README.md`](README.md#known-gaps) |

## Coverage note

SEAM-02 through SEAM-04 are the claims the seam's value rests on. Until 2026-12-21 all three were proven only by a person running them, so the seam could drift for months without anyone learning of it. That is what happened between G3 and that validation: Echo raised its `rust-version`, the gates could no longer build, and the first sign was a hand run five months later. They now run on every pull request against a pinned Echo commit, and daily against Echo's `main`.

SEAM-09 and SEAM-10 show the jobs fail when the seam cannot build. Both demonstrations used a build break. Neither shows that a change in what Echo returns is caught; the assertions in the acceptance scripts are what cover that, and they are counted in SEAM-02 through SEAM-04.

SEAM-07 and SEAM-08 are the backend's own refusals. The acceptance scripts only ever see Echo return consistent artifacts, so those branches have never executed under test.
