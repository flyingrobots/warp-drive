<!-- SPDX-License-Identifier: Apache-2.0 OR LicenseRef-MIND-UCAL-1.0 -->
<!-- © James Ross Ω FLYING•ROBOTS <https://github.com/flyingrobots> -->

# The Echo observation seam

**Status:** living reference, current as of `main`.
**Established by:** [`docs/gates/G0.md`](../../gates/G0.md) (rlib embedding), [`docs/gates/G2a.md`](../../gates/G2a.md) (coordinate metadata), [`docs/gates/G2b.md`](../../gates/G2b.md) (projected file bytes), and [`docs/gates/G3.md`](../../gates/G3.md) (observation accounting). Those records are frozen at the Echo commit each one validated; this page tracks the Echo commit the seam is validated against now.
**Test plan:** [`test-plan.md`](test-plan.md).

The seam is the whole of what WARP DRIVE asks of an Echo runtime: two crates, five functions, and one build arrangement. It is read-only. No write reaches Echo through this seam today.

WARP DRIVE also compiles one Echo crate that is not a runtime: the file-aperture contract, `echo-file-aperture`. Every build uses it, the default workspace included. [The file-aperture contract](#the-file-aperture-contract) covers it. It is why this repository names its Echo commit in two places, and [Moving the pin](#moving-the-pin) says how the two stay one commit.

Most of an `echo-rlib` mount does not come through the seam. The backend keeps the G1 fixture tree, so `README.md`, `package.json`, `src/`, `empty/`, and `links/` are the same hardcoded fixture bytes the in-memory runtime serves. Three files carry Echo data: `/.warp/coordinate` and `/.warp/runtime` hold coordinate metadata from a head observation, and `/echo/head.json` holds bytes Echo projected. `/.warp/stats` is synthesized by the FUSE adapter; only its two `runtime_observe_*` counters come from the backend.

## Currently validated against

| | |
| --- | --- |
| Echo commit | `b8468ab7be7e` (`origin/main`, 2026-12-23) |
| Echo `ABI_VERSION` | 12 (`echo-wasm-abi/src/kernel_port.rs`) |
| Echo `rust-version` | 1.96.0 |
| WARP DRIVE toolchain | 1.100.1 (`rust-toolchain.toml`) |
| Acceptance image | `rust:1.100.1-bookworm` |
| Date | 2026-12-23 |
| Where the commit is pinned | Two places that name the same commit: `echo_ref` under the `echo-seam` job in `.github/workflows/ci.yml`, and the `rev` of `echo-file-aperture` in the root `Cargo.toml` |

All three `echo-rlib` gates passed in the copy-in Docker runner at that commit, first by hand and then in CI:

```text
G2a GATE PASSED  (38 / 38 assertions)
G2b GATE PASSED  (60 / 60 assertions)
G3 GATE PASSED (echo-rlib)  (74 / 74 assertions)
```

The seam source has needed no change at any move of the pin. Echo moved 3,052 commits between the G3-validated commit (`fd028a961f57`) and `845b53191fa4`, the first commit this page tracked, and `ABI_VERSION` stayed at 12 throughout, which is why. Only the toolchain pin had to move. From there to `b2c1cecc6c5f` is seven commits that change documentation and add a test package. No crate's source changes in them. The pin moved across them so that the seam and the contract name one commit.

From `b2c1cecc6c5f` to `c653ba6ca84d` is one change, [flyingrobots/echo#1754](https://github.com/flyingrobots/echo/pull/1754), and it is the first move that changes a crate WARP DRIVE links. `echo-file-aperture` now answers a content proposal with a typed decision, `Committed`, `Unchanged` or `Obstructed`, where it returned a `Result` whose error doubled as a refusal. WARP DRIVE proposes nothing yet, and what it does call (`observe`, `projection`, and the types they take) is unchanged, so no source here changed either. `ABI_VERSION` is still 12.

From `c653ba6ca84d` to `94e49c8c5b4c` only `echo-file-aperture`, its tests and Echo's documents change. A proposal now carries an operation ID, a causal site bound to the host file site, a capability and a footprint, and a file has to be bound before it can be observed. This is the first move that changed source here: `crates/warp-drive-fuse/src/sites.rs` declares a binding for each content file at mount. The admission task, [#41](https://github.com/flyingrobots/warp-drive/issues/41), is the first to propose, and moved the pin.

From `94e49c8c5b4c` to `c9e54e578189` only `echo-file-aperture`, its tests and Echo's documents change. A receipt now carries the operation, the digest of what was proposed, the revisions, and what a runtime retained, with a reason wherever it has none. [#43](https://github.com/flyingrobots/warp-drive/issues/43) shows it in `/.warp/intents/last`, and moved the pin.

From `c9e54e578189` to `b8468ab7be7e` the contract becomes version 2, and Echo's runtime crates change too. This move changed more source here than any before it. An operation is named by a session the aperture issued and a number, the mount acknowledges what it is finished with, and an operation the aperture forgot is answered `OutcomeUnknown` and never decided again. A save to one file now gives every other file a new basis, and the older one stays valid. The seam's own source needed no change, and `ABI_VERSION` is still 12. Echo also has a new crate, `echo-file-aperture-runtime`, which puts its runtime behind the same contract. Nothing here uses it: that is [#30](https://github.com/flyingrobots/warp-drive/issues/30), which waits for flyingrobots/echo#1752.

## The build arrangement

`crates/warp-drive-echo-backend` and `crates/warp-drive-fuse-echo` depend on Echo by path, through a sibling checkout at `../echo-warp-drive`. Both crates are excluded from the workspace (see the root `Cargo.toml`), so `cargo build --workspace`, the workspace jobs in CI, and the default `Dockerfile` never need an Echo checkout to be present. They do fetch one Echo crate from Echo's Git repository; see [The file-aperture contract](#the-file-aperture-contract). The CI jobs that do need it check Echo out beside the repository; see [How CI runs the seam](#how-ci-runs-the-seam).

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

Branch protection on `main` requires all four `Echo pinned` checks, as the owner ruled on 2026-12-22: the three gate runs and the seam-crates job. It names them one by one, and it also requires `All required checks`, which fails when any job of the seam workflow does. So a job added there is required without a change to the protection. The pinned commit is the supported configuration, so a pull request that breaks it cannot merge. The `Echo main` checks are advisory and are not required, because Echo's `main` can break them with no change here.

The pinned jobs alone cannot notice Echo moving, because a pinned commit does not move. The drift run exists for that. Before it, Echo raised its `rust-version`, the seam stopped building, and nothing reported it for five months.

## The file-aperture contract

`crates/warp-drive-fuse` depends on Echo's `echo-file-aperture` crate as a Git dependency at one revision. The revision is declared in the root `Cargo.toml` and recorded in `Cargo.lock`. The crate holds Echo's file-aperture contract and an in-memory reference implementation of it. It depends on `blake3` and `thiserror` and on no other Echo crate, so the default workspace still builds with no Echo checkout and links no Echo runtime.

When a mount starts, the adapter observes each content file of its tree into the crate's `InMemoryFileAperture`. A content file is a regular file outside `/.warp/` and `/echo/`: in the fixture, `README.md`, `package.json`, `src/main.ts`, and `src/lib.ts`. Each one gets a file site and a projection, which is its bytes with a basis token. The site is derived from the inode the mount assigned, not from the path, so two files with one path would still be two sites. `read()` serves the projection's bytes and `stat` reports the projection's length. The tree is never a second source for a content file: if the aperture cannot give the projection of a site the mount holds, both calls fail with `EIO`. Directories, symbolic links, the `/.warp/` diagnostics, and `/echo/head.json` have no site and are served as they were.

This holds in both runtimes, because both mount through `warp_drive_fuse::mount_tree`. An `echo-rlib` mount therefore holds its fixture files in the in-memory reference, not in the Echo runtime it embeds. Binding the contract to that runtime is G4b ([#21](https://github.com/flyingrobots/warp-drive/issues/21)).

One kind of mount proposes content to the aperture: the one started with `--experimental-in-memory-writes`. It opens a session of the aperture when it starts and saves everything in it. What it saves is in memory and gone at the unmount, and so is the aperture that issued the session. Each mount names its aperture with sixteen random bytes, so no two mounts share a session. The write path is designed in [`docs/design/echo-file-aperture-write-path.md`](../../design/echo-file-aperture-write-path.md). Every other mount only observes and projects.

The contract crate has the cases every implementation has to pass. A test here runs them over an aperture the mount's own code opened and filled.

## Moving the pin

The two places that name the Echo commit serve different builds:

| Place | What it selects | Which builds read it |
| --- | --- | --- |
| `rev` of `echo-file-aperture` in the root `Cargo.toml` | The contract crate, fetched from Echo's Git repository | Every build: the default workspace, the default `Dockerfile`, and both Echo-backed crates through `warp-drive-fuse` |
| `echo_ref` in `.github/workflows/ci.yml` | The Echo checkout placed beside the repository, which supplies `warp-wasm` and `echo-wasm-abi` by path | The `Echo pinned` jobs only |

They name one commit. The test `the_contract_pin_and_the_seam_pin_name_one_echo_commit` in `xtask` reads both files and fails when the two differ, or when either is not a full 40-digit SHA. It runs in `cargo test --workspace`, so the `Unit tests` job enforces it.

To move the pin, do all of this in one pull request:

1. Change `echo_ref` in `ci.yml` and the `rev` in the root `Cargo.toml` to the new Echo commit's full SHA.
2. Refresh the two lockfiles that record the contract. `cargo check --workspace` rewrites the root `Cargo.lock`. With the sibling checkout at the new commit, `cargo check --manifest-path crates/warp-drive-fuse-echo/Cargo.toml` rewrites that crate's. Run the same command for `crates/warp-drive-echo-backend/Cargo.toml`, whose lockfile follows the dependencies of Echo's crates: the `Dependency checks` job uses `--locked` and fails when either is out of date.
3. Update the table under [Currently validated against](#currently-validated-against).

The `Echo pinned` jobs on that pull request validate the seam at the new commit, and the workspace jobs validate the contract's callers.

One commit is the rule because G4b links the contract and Echo's runtime crates into one mount. A contract from one Echo commit and a runtime from another could disagree about the same types, and nothing would report it until that link. The rule has a cost: a contract change the mount needs cannot land here until the seam also passes at that Echo commit.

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

- A failed drift run is reported only as a failed scheduled workflow. It opens no issue. GitHub also stops scheduled workflows in a repository that has had no activity for 60 days.
- The backend crate has no unit tests. Its consistency checks are exercised only through the acceptance scripts, and `cargo test` on both Echo-backed crates runs zero tests.
- The embedded kernel is ephemeral: each mount starts a fresh one ([#30](https://github.com/flyingrobots/warp-drive/issues/30)).
- The namespace is live by ruling ([#29](https://github.com/flyingrobots/warp-drive/issues/29)). An Echo mount is still pinned to the coordinate it observed at startup, by construction.
- `experimental-warp-drive-g2b` is a scaffold on Echo's side, not a supported contract. Echo may remove it.
- The backend's lockfiles are separate from Echo's. Echo's `Cargo.lock` does not govern the versions this seam resolves for Echo's dependencies.
- The drift run moves only the checkout. It builds the runtime crates of Echo's `main` with the contract still at the pinned revision, so it reports a seam that Echo's `main` breaks and says nothing about a change to the contract.
- In an Echo-backed build the contract comes from Echo's Git repository and the runtime crates come from the checkout. Cargo treats those as two sources even at one commit, so a crate in the checkout that used the contract would compile its own copy, and its types would not be the mount's. No crate the seam builds uses the contract today. G4b has to settle this before it binds the two, most likely by patching the Git source to the checkout in the Echo-backed manifests.
