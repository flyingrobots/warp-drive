<!-- SPDX-License-Identifier: Apache-2.0 OR LicenseRef-MIND-UCAL-1.0 -->
<!-- © James Ross Ω FLYING•ROBOTS <https://github.com/flyingrobots> -->

# The Echo observation seam

**Status:** living reference, current as of `main`.
**Established by:** [`docs/gates/G0.md`](../../gates/G0.md) (rlib embedding), [`docs/gates/G2a.md`](../../gates/G2a.md) (coordinate metadata), [`docs/gates/G2b.md`](../../gates/G2b.md) (projected file bytes), and [`docs/gates/G3.md`](../../gates/G3.md) (observation accounting). Those records are frozen at the Echo commit each one validated; this page tracks the Echo commit the seam is validated against now.
**Test plan:** [`test-plan.md`](test-plan.md).

The seam is the whole of what WARP DRIVE asks of Echo: two crates, five functions, and one build arrangement. It is read-only. No write reaches Echo through this seam today.

Most of an `echo-rlib` mount does not come through it. The backend keeps the G1 fixture tree, so `README.md`, `package.json`, `src/`, `empty/`, and `links/` are the same hardcoded fixture bytes the in-memory runtime serves. Three files carry Echo data: `/.warp/coordinate` and `/.warp/runtime` hold coordinate metadata from a head observation, and `/echo/head.json` holds bytes Echo projected. `/.warp/stats` is synthesized by the FUSE adapter; only its two `runtime_observe_*` counters come from the backend.

## Currently validated against

| | |
| --- | --- |
| Echo commit | `845b53191fa4` (`origin/main`, 2026-12-18) |
| Echo `ABI_VERSION` | 12 (`echo-wasm-abi/src/kernel_port.rs`) |
| Echo `rust-version` | 1.96.0 |
| WARP DRIVE toolchain | 1.100.1 (`rust-toolchain.toml`) |
| Acceptance image | `rust:1.100.1-bookworm` |
| Date | 2026-12-21 |
| Where the commit is pinned | `echo_ref` under the `echo-seam` job in `.github/workflows/ci.yml` |

All three `echo-rlib` gates passed in the copy-in Docker runner at that commit, first by hand and then in CI:

```text
G2a GATE PASSED  (38 / 38 assertions)
G2b GATE PASSED  (60 / 60 assertions)
G3 GATE PASSED (echo-rlib)  (74 / 74 assertions)
```

The seam source needed no change to pass. Echo moved 2,788 commits between the G3-validated commit (`fd028a961f57`) and this one, and `ABI_VERSION` stayed at 12 throughout, which is why. Only the toolchain pin had to move.

## The build arrangement

`crates/warp-drive-echo-backend` and `crates/warp-drive-fuse-echo` depend on Echo by path, through a sibling checkout at `../echo-warp-drive`. Both crates are excluded from the workspace (see the root `Cargo.toml`), so `cargo build --workspace`, the workspace jobs in CI, and the default `Dockerfile` never need Echo to be present. The CI jobs that do need it check Echo out beside the repository; see [How CI runs the seam](#how-ci-runs-the-seam).

Create the sibling checkout as a worktree of an existing Echo clone:

```bash
git -C ../echo fetch origin
git -C ../echo worktree add -b warp-drive-seam ../echo-warp-drive origin/main
```

The backend enables two `warp-wasm` features: `engine`, and `experimental-warp-drive-g2b`. Echo labels the second one a temporary downstream gate scaffold; it supplies the fixed query that produces `/echo/head.json`.

`cargo xtask acceptance --runtime echo-rlib` never builds from the live checkouts. It copies both repositories into a staging directory without Git metadata, builds an image from the copies, and runs the gate inside it. The details are in [`docs/gates/G2b.md`](../../gates/G2b.md).

## How CI runs the seam

`.github/workflows/echo-seam.yml` is a reusable workflow that takes one input, the Echo ref. It checks WARP DRIVE out to `warp-drive/` and Echo out to `echo-warp-drive/` beside it, which reproduces the sibling layout, and runs four jobs:

- `cargo xtask acceptance --gate <gate> --runtime echo-rlib` for each of `g2a`, `g2b`, and `g3`;
- `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`, and `cargo test` for each of the two Echo-backed crates, by manifest.

Two workflows call it:

| Caller | Echo ref | Runs | A failure means |
| --- | --- | --- | --- |
| `ci.yml`, job `Echo pinned` | The pinned commit in the table above | Every pull request to `main` and every push to `main` | A change in WARP DRIVE broke the seam |
| `echo-drift.yml`, job `Echo main` | Echo's `main` | Daily at 09:17 UTC, on demand, and on a pull request that changes either workflow | Echo moved in a way the seam does not survive |

The pinned jobs alone cannot notice Echo moving, because a pinned commit does not move. The drift run exists for that. Before it, Echo raised its `rust-version`, the seam stopped building, and nothing reported it for five months.

To move the pin, change `echo_ref` in `ci.yml` to the new Echo commit's full SHA and update the table above in the same pull request. The `Echo pinned` jobs on that pull request are the validation.

## What WARP DRIVE calls

All of it is in `crates/warp-drive-echo-backend/src/lib.rs`.

| Echo item | Used for |
| --- | --- |
| `warp_wasm::init_embedded()` | Starts an embedded kernel and returns the worldline to observe. |
| `ObservationRequest::builtin_one_shot(..)` | Builds each request. Every request observes `ObservationAt::Frontier`. |
| `echo_wasm_abi::encode_cbor` / `decode_cbor` | Carries requests and responses across the byte ABI. |
| `warp_wasm::observe_cbor(..)` | The only call that reads Echo state. |
| `ObservationProjection::Head` at `ObservationFrame::CommitBoundary` | Coordinate metadata for `/.warp/coordinate` and `/.warp/runtime` (G2a). |
| `ObservationProjection::Query` at `ObservationFrame::QueryView`, with `experimental_warp_drive_g2b::HEAD_QUERY_ID` and `HEAD_QUERY_VARS` | The bytes of `/echo/head.json` (G2b). |

Responses decode as `OkEnvelope<ObservationArtifact>`, falling back to `ErrEnvelope` so a kernel refusal reports Echo's own code and message.

## Invariants the backend enforces

- A head observation's `head` and `resolved` coordinate must agree on frontier, state root, and worldline tick. A disagreement is `EchoBackendError::InconsistentArtifact`, and the mount does not start.
- The query observation behind `/echo/head.json` must resolve to the same worldline, frontier, and state root as the head observation that preceded it.
- A payload of the wrong kind is `EchoBackendError::UnexpectedPayload`. The backend never substitutes bytes of its own.
- Observation happens once, at startup. The mount serves the cached result for its whole life.
- `RuntimeObservationStats` counts the observations actually issued. `/.warp/stats` reports that count; see the [`.warp/` diagnostics topic](../dotwarp-diagnostics/README.md).

## The toolchain is coupled to Echo's

Echo's crates are built as path dependencies, so the toolchain that builds WARP DRIVE must satisfy the `rust-version` they declare. Echo's own `rust-toolchain.toml` has no effect here, because `cargo` runs from the WARP DRIVE tree.

A run of the G3 gate on the previous `rust:1.90` image against Echo `845b53191fa4` shows the failure a stale pin produces:

```text
error: rustc 1.90.0 is not supported by the following packages:
  bunny-num@0.6.0 requires rustc 1.96
  warp-core@0.1.1 requires rustc 1.96.0
  warp-math@0.1.0 requires rustc 1.96.0
  warp-wasm@0.1.0 requires rustc 1.96.0
```

When Echo raises its `rust-version`, raise the pin here in every place `rust-toolchain.toml` lists.

## Echo surface this seam does not use

Echo's `warp-wasm` gained a `trusted-edit-host` feature after G3 was recorded. It commits a text atom through Echo's scheduler as a compare-and-set, and refuses a proposal whose basis is not the current head. Its basis is a content digest paired with a worldline tick, and its refusal kinds are `stale_basis`, `unknown_basis`, `bad_range`, `too_large`, and `echo`. Echo describes it as a demo artifact with an in-memory write-ahead log, not an app-safe package.

WARP DRIVE does not depend on it. It is the nearest thing Echo has to the write half of this seam, and it is the obvious candidate for G4b ([#21](https://github.com/flyingrobots/warp-drive/issues/21)). Its own tests pass natively on this repo's toolchain with this seam's two features enabled alongside it:

```text
test result: ok. 10 passed; 0 failed; 0 ignored; 0 measured; 56 filtered out; finished in 0.61s
```

That result says the feature builds and behaves on this toolchain. It does not say WARP DRIVE's write contract maps onto it; that mapping is G4b's work.

## Known gaps

- Branch protection on `main` does not require the `Echo pinned` checks. They run and report on every pull request, and a pull request can still merge with them red.
- A failed drift run is reported only as a failed scheduled workflow. It opens no issue. GitHub also stops scheduled workflows in a repository that has had no activity for 60 days.
- The backend crate has no unit tests. Its consistency checks are exercised only through the acceptance scripts, and `cargo test` on both Echo-backed crates runs zero tests.
- The embedded kernel is ephemeral: each mount starts a fresh one ([#30](https://github.com/flyingrobots/warp-drive/issues/30)).
- Whether a mount is live or pinned to the coordinate it observed at startup is undecided ([#29](https://github.com/flyingrobots/warp-drive/issues/29)). Today it is pinned by construction.
- `experimental-warp-drive-g2b` is a scaffold on Echo's side, not a supported contract. Echo may remove it.
- The backend's lockfiles are separate from Echo's. Echo's `Cargo.lock` does not govern the versions this seam resolves for Echo's dependencies.
