---
title: "BEARING"
generated_at: "2026-12-22"
provenance_level: artifact_history
---

# BEARING

This signpost summarizes direction. It does not create commitments or replace issues, design records, gate records, or acceptance runs.

## Where are we going?

The plan is the [ROADMAP](https://github.com/flyingrobots/warp-drive/issues/48) and its two milestones. `taskalisk plan --repo . --human` lists what is ready.

**Current gate:** G4a ([#20](https://github.com/flyingrobots/warp-drive/issues/20)), a milestone of eight tasks. It proves the write path at the mount, over an in-memory file aperture: a save on a valid basis commits, a save on a stale basis is obstructed, and `/.warp/intents/last` reports the receipt. Two tasks are done. Each content file is projected through the contract and read from Echo's in-memory aperture ([#37](https://github.com/flyingrobots/warp-drive/issues/37)). A mount can be started writable, and it then answers every write-adjacent call with a documented errno ([#38](https://github.com/flyingrobots/warp-drive/issues/38)). Nothing writes yet. The owner ruled on the design's three proposed rules on 2026-12-22 ([#39](https://github.com/flyingrobots/warp-drive/issues/39)): the mount issues the operation ID, `flush()` and `fsync()` submit staged content, a handle whose proposal was obstructed is finished, and a stale save returns `ESTALE`. The other five tasks wait on Echo, or on one another.

The design is [`docs/design/echo-file-aperture-write-path.md`](design/echo-file-aperture-write-path.md), accepted with amendments on 2026-12-21. Echo owns admission and the mount owns the filesystem membrane. The mount proposes a handle's staged bytes on the basis that handle read, and Echo's file aperture answers `Committed`, `Unchanged` or `Obstructed`. The record supersedes decisions 1 to 3 of [`g4a-intent-admission-receipts.md`](design/g4a-intent-admission-receipts.md) and that record's `flush()` and `release()` rules.

Branch `gate/g4a` is kept for reference. Its failing tests were written against the earlier record, and nothing new is built on it.

**Beside it:** Echo revises its `echo-file-aperture` contract to the criteria its owner accepted in flyingrobots/echo#719. Echo records them in its [file aperture topic](https://github.com/flyingrobots/echo/blob/main/docs/topics/FileAperture.md), and the work is the workstream flyingrobots/echo#1743. The parts of G4a that consume a decision wait for that revision, so the mount is not built against types already known to change: admission ([#41](https://github.com/flyingrobots/warp-drive/issues/41)) waits on three Echo tasks and the receipt ([#43](https://github.com/flyingrobots/warp-drive/issues/43)) on a fourth. The first of them is done: flyingrobots/echo#1744 gave a proposal a typed decision, and the pin here moved to the commit that holds it, `c653ba6ca84d`, on 2026-12-22.

**After that:** G4b ([#21](https://github.com/flyingrobots/warp-drive/issues/21)), a milestone of five tasks, puts the Echo runtime behind the same aperture. Recovery blocks it ([#46](https://github.com/flyingrobots/warp-drive/issues/46)): a proposal that Echo refuses has to stay readable after its handle is released. So do the mount's consistency policy ([#29](https://github.com/flyingrobots/warp-drive/issues/29)), its persistence ([#30](https://github.com/flyingrobots/warp-drive/issues/30)) and Echo's runtime binding (flyingrobots/echo#1752).

## What just shipped?

- **The write-path design is accepted** (PR #32, 2026-12-21). It was measured against Echo before it was written: nineteen tests drive Echo's runtime through a file-aperture binding, and they now live in Echo (flyingrobots/echo#1741). The record carries fifteen invariants, each with the assertion that checks it or the work that owes one.
- **A writable mount, and a documented reply to every write-adjacent call** ([#38](https://github.com/flyingrobots/warp-drive/issues/38), 2026-12-21). `--writable` mounts `rw`, owned by the user who mounted it, so mutating calls reach the adapter. Thirteen unsupported operations are refused with `EOPNOTSUPP`, an open for writing with `EROFS`, and `close()` and `fsync()` of a clean handle succeed. `/.warp/stats` counts each call. Twenty-one real-mount tests assert the errnos, as root and as an ordinary user. See [Write-adjacent calls](topics/fuse-method-surface/README.md#write-adjacent-calls).
- **Content files are read through Echo's file-aperture contract** ([#37](https://github.com/flyingrobots/warp-drive/issues/37), 2026-12-21). The main workspace compiles `echo-file-aperture` from Echo's Git repository. A mount observes each content file into the contract's in-memory aperture at start, and `read` and `stat` are answered from the projection. The contract and the seam are pinned to one Echo commit, and a test fails when the two pins differ. See [The file-aperture contract](topics/echo-observation-seam/README.md#the-file-aperture-contract).
- **The plan is filed** (2026-12-21). A ROADMAP ([#48](https://github.com/flyingrobots/warp-drive/issues/48)), two milestones, thirteen new tasks, and frontmatter on the nine older issues. `taskalisk plan` compiles 32 open nodes across this repository and Echo.
- **METHOD is retired and Taskalisk is the process** (PR #34, 2026-12-21). GitHub issues are the plan. See [`docs/PROCESS.md`](PROCESS.md). `docs/method/` is an archive.
- **The Echo seam runs in CI** (2026-12-21). Every pull request runs the three `echo-rlib` gates and lints both Echo-backed crates against a pinned Echo commit, and a daily workflow runs the same checks against Echo's `main`. The seam had gone five months without a run. See [How CI runs the seam](topics/echo-observation-seam/README.md#how-ci-runs-the-seam).
- **Echo seam re-validated, toolchain raised to Rust 1.100.1** (2026-12-21). All three `echo-rlib` gates pass against Echo `845b53191fa4`, 3,052 commits past the commit G3 validated, with no change to the seam's source. The pin moved because Echo's crates now require Rust 1.96.0 and the old 1.90 image could no longer build them. The seam has a living reference at [`docs/topics/echo-observation-seam/`](topics/echo-observation-seam/README.md).
- **Topic references for the FUSE method surface and the integration test harness** (PRs #25 and #28, 2026-07-23).
- **`MountGuard` integration test harness** (PRs #26 and #27, 2026-07-23, closes #5): a real mount in `cargo test`, with a missing `/dev/fuse` a visible skip locally and a hard failure in CI.
- **Backlog crunch** (PR #25, 2026-07-23, closes #18, #19, #23, #24): every `fuser` default that silently succeeded is now an explicit, documented override. See [`docs/topics/fuse-method-surface/README.md`](topics/fuse-method-surface/README.md).
- **G3 gate** (`ae4c5a7`, merged via PR #14 at `94bb3d5`, 2026-07-22): live `/.warp/stats` and `/.warp/runtime` for both runtimes. See [`docs/gates/G3.md`](gates/G3.md).
- **Branch protection on `main`** (2026-07-22, closes #7): requires `Clippy + fmt`, `Unit tests`, and `G1 + G3 gate acceptance (Linux / Docker)`, strict. Force-push and branch deletion are blocked.
- **G2b gate** (`49f96ac`, 2026-06-01), **G2a gate** (`d32254e`, 2026-05-31), **G1 gate** (`25a5f0a`, 2026-05-30), **G0 gate** (2026-05-29). See [`docs/gates/`](gates/).

## What feels wrong?

- There is no write path. A read-only mount has the kernel refuse every write with `EROFS`, and a writable one refuses each in the adapter. This is the project's thesis and it is unbuilt.
- `write`, `fallocate` and `copy_file_range` have never been called through a real mount. Every open for writing is refused, so no system call reaches them. Their replies are asserted on the adapter, and admission ([#41](https://github.com/flyingrobots/warp-drive/issues/41)) is the first change that can test them for real.
- A `flush` is not the writer saying it is done. The kernel sends one whenever any copy of a descriptor is closed, and a spawned child or a shell redirection closes a copy while the writer is still writing. Two tests show it on a real mount. The write path's close rule submits a staged write at `flush`, so an early `flush` commits intermediate content. The owner ruled for that rule on 2026-12-22 knowing this ([#39](https://github.com/flyingrobots/warp-drive/issues/39)), and the design says what it costs under [Early flushes](design/echo-file-aperture-write-path.md#early-flushes).
- A writable mount's directories say `0755` and then refuse every entry change. That is what lets the mount see and count the attempt, and it tells a tool that asks `access()` something that is not true.
- Echo disagrees with the accepted contract in three measured places. A valid save of identical bytes commits and makes a competing basis stale. An identical proposal on a stale basis is answered with an earlier writer's commit. The contract's types cannot tell an unknown basis from a stale one. See [Where Echo disagrees with the contract today](design/echo-file-aperture-write-path.md#where-echo-disagrees-with-the-contract-today). Echo's contract revision owes the fixes.
- G4a cannot finish on this repository's work alone. Its critical path starts with three Echo tasks, and two of the runtime changes Echo owes have no estimate because their approach is not known.
- Nine older issues carry frontmatter and keep their freehand bodies, so `taskalisk doctor` reports 41 warnings about missing sections and estimates. Each is brought to template shape when it is pulled to be worked on.
- The repository has no issue templates and none of the `lane:` and `type:` labels the Taskalisk templates name. Issues are filed from the Taskalisk skill's templates and carry GitHub's default labels.
- The repository has no Git hooks ([#35](https://github.com/flyingrobots/warp-drive/issues/35)). Nothing lints before a commit or runs tests before a push.
- The new `Echo pinned` checks are not required by branch protection, so a pull request can merge with them red. A failed daily drift run opens no issue; someone has to look at the Actions tab or the failure email.
- The Echo backend crate has no unit tests. Its refusal branches have never executed under test.
- An `echo-rlib` mount holds its fixture files in the contract's in-memory reference, not in the Echo runtime it embeds. In that build the contract comes from Echo's Git repository and the runtime from the sibling checkout, which Cargo treats as two sources. G4b has to make them one before it binds the contract to the runtime. See [Known gaps](topics/echo-observation-seam/README.md#known-gaps).
- `FixtureTree::new()` still mixes fixture data with tree-traversal logic ([#6](https://github.com/flyingrobots/warp-drive/issues/6)), and inode assignment is still sequential and hardcoded ([#22](https://github.com/flyingrobots/warp-drive/issues/22)). G4a defers both on purpose.
- Two decisions about the Echo mount are open: whether a mount is live or pinned to the coordinate it observed at startup ([#29](https://github.com/flyingrobots/warp-drive/issues/29)), and how the embedded kernel's persistence is made explicit ([#30](https://github.com/flyingrobots/warp-drive/issues/30)).
- `crates/warp-drive-g0-spike` no longer parses ([#36](https://github.com/flyingrobots/warp-drive/issues/36)). Its manifest inherits from a workspace that excludes it, so `cargo` fails with "failed to find a workspace root". It is frozen G0 work and nothing builds it.
- A local mount on macOS still does not work on the development machine: macFUSE is installed but not loaded. Linux in Docker remains the authoritative gate runner.
- The diagnostics ideas are untouched: a doctor command (#8), a trace mode (#9), and a published refusal suite (#10).
