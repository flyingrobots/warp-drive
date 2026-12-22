---
title: "BEARING"
generated_at: "2026-12-21"
provenance_level: artifact_history
---

# BEARING

This signpost summarizes direction. It does not create commitments or replace backlog items, design docs, gate records, or acceptance runs.

## Where are we going?

**Current gate:** G4a ([#20](https://github.com/flyingrobots/warp-drive/issues/20)), in progress on `gate/g4a`. It proves the write path's contract in memory: a fresh-basis write is admitted, a stale-basis write is obstructed, and `/.warp/intents/last` reports the receipt. The design's decisions are resolved and its failing tests are committed on that branch. No implementation exists yet.

Read the design on `gate/g4a`, not here. `main` carries an earlier draft of `docs/design/g4a-intent-admission-receipts.md` that still lists as open the questions the branch has since resolved.

**After that:** G4b ([#21](https://github.com/flyingrobots/warp-drive/issues/21)) wires the same contract to Echo. Echo has since gained a compare-and-set edit path that G4b can target; see [`docs/topics/echo-observation-seam/README.md`](topics/echo-observation-seam/README.md).

## What just shipped?

- **The Echo seam runs in CI** (2026-12-21). Every pull request runs the three `echo-rlib` gates and lints both Echo-backed crates against a pinned Echo commit, and a daily workflow runs the same checks against Echo's `main`. The seam had gone five months without a run. See [How CI runs the seam](topics/echo-observation-seam/README.md#how-ci-runs-the-seam).
- **Echo seam re-validated, toolchain raised to Rust 1.100.1** (2026-12-21). All three `echo-rlib` gates pass against Echo `845b53191fa4`, 2,788 commits past the commit G3 validated, with no change to the seam's source. The pin moved because Echo's crates now require Rust 1.96.0 and the old 1.90 image could no longer build them. The seam has a living reference at [`docs/topics/echo-observation-seam/`](topics/echo-observation-seam/README.md).
- **Topic references for the FUSE method surface and the integration test harness** (PRs #25 and #28, 2026-07-23).
- **`MountGuard` integration test harness** (PRs #26 and #27, 2026-07-23, closes #5): a real mount in `cargo test`, with a missing `/dev/fuse` a visible skip locally and a hard failure in CI.
- **Backlog crunch** (PR #25, 2026-07-23, closes #18, #19, #23, #24): every `fuser` default that silently succeeded is now an explicit, documented override. See [`docs/topics/fuse-method-surface/README.md`](topics/fuse-method-surface/README.md).
- **G3 gate** (`ae4c5a7`, merged via PR #14 at `94bb3d5`, 2026-07-22): live `/.warp/stats` and `/.warp/runtime` for both runtimes. See [`docs/gates/G3.md`](gates/G3.md).
- **Branch protection on `main`** (2026-07-22, closes #7): requires `Clippy + fmt`, `Unit tests`, and `G1 + G3 gate acceptance (Linux / Docker)`, strict. Force-push and branch deletion are blocked.
- **G2b gate** (`49f96ac`, 2026-06-01), **G2a gate** (`d32254e`, 2026-05-31), **G1 gate** (`25a5f0a`, 2026-05-30), **G0 gate** (2026-05-29). See [`docs/gates/`](gates/).

## What feels wrong?

- There is no write path. Every write is refused with `EROFS`. This is the project's thesis and it is unbuilt.
- The new `Echo pinned` checks are not required by branch protection, so a pull request can merge with them red. A failed daily drift run opens no issue; someone has to look at the Actions tab or the failure email.
- The Echo backend crate has no unit tests. Its refusal branches have never executed under test.
- `FixtureTree::new()` still mixes fixture data with tree-traversal logic ([#6](https://github.com/flyingrobots/warp-drive/issues/6)), and inode assignment is still sequential and hardcoded ([#22](https://github.com/flyingrobots/warp-drive/issues/22)). G4a defers both on purpose.
- Two decisions about the Echo mount are open: whether a mount is live or pinned to the coordinate it observed at startup ([#29](https://github.com/flyingrobots/warp-drive/issues/29)), and how the embedded kernel's persistence is made explicit ([#30](https://github.com/flyingrobots/warp-drive/issues/30)).
- `crates/warp-drive-g0-spike` no longer parses. Its manifest inherits from a workspace that excludes it, so `cargo` fails with "failed to find a workspace root". It is frozen G0 work and nothing builds it.
- A local mount on macOS still does not work on the development machine: macFUSE is installed but not loaded. Linux in Docker remains the authoritative gate runner.
- The diagnostics ideas are untouched: a doctor command (#8), a trace mode (#9), and a published refusal suite (#10).
