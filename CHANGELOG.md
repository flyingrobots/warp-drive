# Changelog

All notable changes to WARP DRIVE are documented here.

Format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/).

---

## [Unreleased]

### Added

- `WorkspaceNames` in `warp-drive-core` decides which file keeps a document's identity when files are created, renamed and removed in a workspace (#95). Its tests run the calls of Vim, `sed -i` and `git checkout`, and every sequence of three calls. It is a model of names: no mount uses it yet, and every mount refuses these calls as before.
||||||| b0457b4
- The recovery topic is corrected: Keep can already write a blob durably through its public interface, and the workspace can link it with `rustix` at 1.1.6. The page had said that it could not write.
- A save that is refused is kept (#46). On a mount with `--experimental-in-memory-writes`, `/.warp/intents/NNN/` holds the bytes the writer read, the bytes it proposed and the receipt, also after the file is closed and after a shell exited with success. A save whose outcome is not known, and a change that was never sent, are kept when the file is closed, and each record says which it is. `/.warp/intents/index` lists the records, and `last` has a new `record` member that names the one of the last save. **Unmounting destroys every record.** `/.warp/stats` says how many there are, and the process prints how many an unmount destroyed.
- Room for a record is reserved before a change is accepted (#46). There is room for 64. A `write()`, `ftruncate()` or open with `O_TRUNC` that finds none fails with `ENOSPC` and changes nothing.
- One CI check, `All required checks`, passes only when every other job of the workflow succeeded (#65). Branch protection on `main` requires it, so `Markdown lint` and `Dependency checks` now block a merge.
- Gate G4a passed (#45). `docs/gates/G4a.md` has the transcript, what the gate does not prove, the filesystem guarantees the experimental mount does not keep, and the state of each of the write-path design's 27 invariants.
- `cargo xtask acceptance --gate g4a --runtime in-memory` checks the G4a gate, and CI runs it on every pull request (#44). Two writers hold one file, one save is admitted, the other is refused, and the script reads a receipt for each. It also checks a clean handle, a close without an `fsync`, and the errno of nine operations the mount refuses. `cargo xtask mount --gate g4a` starts the same experimental mount.
- The first save (#41). `warp-drive-fuse --experimental-in-memory-writes`, or `MountAccess::ExperimentalInMemoryWrites` in the library, starts a mount on which `fsync()` of a changed file proposes it to Echo's in-memory file aperture. The first of two writers is admitted. The second gets `ESTALE`, the file keeps the first one's bytes, and that writer saves after it opens the file again. A write on an `O_SYNC` or `O_DSYNC` descriptor is saved before it returns. `close()` of a file changed since its last save saves it too (#42), and returns the refusal when there is one. Everything saved is gone at the unmount. `--writable` alone goes on refusing every open for writing, by the owner's ruling in #68. The method surface topic lists what this mount does not promise, a file lease that excludes nobody among it.
- On that mount an open keeps the version of the file it read when someone else saves, through `read()`, `fstat()` and a mapping, by the owner's ruling in #29. A new open reads what is saved now.
- `/.warp/stats` counts proposals and each kind of decision, on that mount only (#41).
- `/.warp/intents/last` reports the receipt of the most recent save (#43): what Echo's file aperture decided, for which operation, on which basis, and the kind of an obstruction. What nobody could supply is marked unavailable with the reason. A save whose outcome is not known is reported so, also when its retry was refused. Every mount has the file, and only `--experimental-in-memory-writes` ever proposes. The pinned Echo commit moves to `c9e54e578189`, whose receipts carry these fields.
- What a shell's `>` does on that mount is measured (#42). It is two saves, the empty file and then the content. When another writer saves between them, the content is refused, and a shell builtin still exits with success because the shell is not told what its close returned. So does the uutils `cat` of Ubuntu 26.04, which does not check. GNU `cat` fails.
- Forty real-mount tests, `crates/warp-drive-fuse/tests/saving.rs`, and thirteen of a write session's save and of operation IDs without a mount (#41).
- `docs/research/speculation-scope.md` reports what the kernel does for three ways of scoping an unsaved change, for the production decision in #72 (#71): a workspace with one kernel node for each file, a transaction beside a canonical file, and a mount that refuses leases. Twenty-one real-mount tests, `crates/warp-drive-fuse/tests/speculation_scope.rs`, hold the measurements, on a filesystem made for them, and four more check that filesystem and the means of measuring. Leases work on a FUSE mount when a file has one node. A workspace behaves as an ordinary directory in everything tried, and gives up isolation between opens inside it. No notification breaks a lease, and a publisher that opens the file for writing does. A server that holds each node open for writing has the kernel refuse every lease with `EAGAIN`. It recommends the workspace and decides nothing. No mount's behavior changes.
- `docs/research/namespace-operations.md` reports what creating, atomically replacing, renaming and removing a file would mean as proposals to Echo, and what Echo lacks for each (#85). The calls of Git, Vim, `sed -i` and `cp` are taken from traces. A save by rename over an existing file can be decided with today's contract, as new content for that file. Creating, removing and renaming cannot be proposed. Five tests, `crates/warp-drive-fuse/tests/namespace_operations.rs`, hold what Echo's in-memory aperture answers. It recommends an order and decides nothing. No mount's behavior changes.
- `docs/topics/write-path-recovery/` reports the investigation into how a refused save is kept and recovered (#40). Nothing is built. It finds that a per-proposal directory under `/.warp/` needs a tree that can change while the mount runs, that Echo returns a submitted proposal's request after a restart and never holds one that was not submitted, and that Keep cannot hold a record durably until it has durable ingestion. It describes the port the mount would own, and it records the owner's rulings of 2026-12-22 on what it left open: recovery capacity is reserved before a change is accepted and a change that cannot be reserved for is refused with `ENOSPC`, records are released only at unmount while they are volatile, they are exposed in fixed numbered slots, and a record may carry a time the host observed.
- Git hooks in `scripts/hooks/` (#35): two plain shell scripts that run the commands CI runs. `pre-commit` requires clean `cargo fmt` and `cargo clippy` output, and a clean Markdown lint when `markdownlint-cli2` is installed. `pre-push` requires `cargo test --workspace` to pass. They are off until a clone sets `core.hooksPath`, and `CONTRIBUTING.md` gives the command.
- A mount setting turns the write path on (#38). `warp-drive-fuse --writable`, or `mount_tree_with` and `MountAccess::Writable` in the library, mounts `rw` in place of `ro`. The mount then belongs to the user who started it, with the owner's write bit on content files and directories, so the kernel hands that user's mutating calls to the adapter. No write is admitted yet. Without the setting a mount is read-only as before, and `mount_tree` is unchanged.
- Every write-adjacent FUSE method has one documented reply (#38). `create`, `mknod`, `mkdir`, `unlink`, `rmdir`, `rename`, `symlink`, `link`, `setattr`, `fallocate`, `setxattr`, `removexattr` and `copy_file_range` are refused with `EOPNOTSUPP`. An open for writing and `write` are refused with `EROFS`. `flush`, `fsync` and `fsyncdir` succeed, because every handle is clean. None is left at `fuser`'s `ENOSYS` default, which makes the kernel stop sending the call. The table is in `docs/topics/fuse-method-surface/README.md`.
- `/.warp/stats` counts each of those calls: seventeen new counters, from `create_count` to `flush_count`, after the eight G3 counters. `schema_version` stays `1`.
- Twenty-one real-mount tests, `crates/warp-drive-fuse/tests/write_refusals.rs`, assert each reply's errno and that the adapter counted the call, on a writable mount and on a read-only one. Two of them show that a `flush` arrives for a file its opener still holds open, when the process spawns a child and when a duplicate of the descriptor is closed. The write path's close rule has to account for that.
- Each content file of a mount is projected through Echo's file-aperture contract (#37). `warp-drive-fuse` depends on Echo's `echo-file-aperture` crate as a Git dependency pinned to one revision. At start a mount observes every regular file outside `/.warp/` and `/echo/` into the contract's in-memory aperture, giving each a file site derived from its inode and a projection with a basis token. `read()` serves the projection's bytes and `stat` reports its length. The tree is never a second source: a content file whose projection the aperture cannot give fails with `EIO`. Every read returns the bytes it returned before, and the mount is still read-only. `FixtureTree::content_files()` lists those files with their paths.
- `cargo test -p xtask` fails when the contract's revision in the root `Cargo.toml` and `echo_ref` in `.github/workflows/ci.yml` name different Echo commits, or when either is not a full SHA.
- CI lints Markdown. A `Markdown lint` job runs `markdownlint-cli2 "**/*.md"` at version 0.19.1 on every pull request and on pushes to `main`, which is the command the `pre-commit` hook runs when the tool is installed. Until now nothing checked Markdown for a contributor without the tool. The job is not a required status check.
- CI checks dependencies (#65). A `Dependency checks` job runs `cargo deny check` at version 0.22.3 on every pull request and on pushes to `main`, for the workspace's lockfile and those of the two Echo-backed crates. It fails on a license off the allow-list in `deny.toml`, which has no copyleft license, on a RustSec advisory, on a yanked version, and on a source other than crates.io and Echo's repository. No exception is configured. `crates/warp-drive-g0-spike` has no lockfile and is not checked. `CONTRIBUTING.md` says what to do when the job fails. The job is not a required status check.
- A real-mount test reads every content file through FUSE and compares it byte for byte with the fixture.
- A kernel probe, `crates/warp-drive-fuse/tests/kernel_probe.rs`: fifteen tests on a real mount of a small filesystem that records every call it is sent (#56). They pin what the Linux kernel does around a write that is staged for one handle: how a truncation and an append arrive, what one open is shown of another's unsaved bytes through `read()` and through a mapping, and that answering the kernel's page-cache reads with the saved bytes keeps unsaved bytes out of every mapping. The fifteenth is about how a question about a file's length arrives. It asserts that a seek to the end names its handle, and that `fstat` reports the handle's own length exactly when its request named the handle. `fstat` named it on one of the two kernels measured and not on the other, which the test prints and does not assert. They test the kernel and not WARP DRIVE. `docs/topics/fuse-method-surface/` lists each observation.
- Eighteen more kernel probe tests ask whether a handle's staged state can stay out of the state the kernel keeps for a file (#66). With one node for a file it cannot: telling a truncated handle its own end takes the file's pages from every process that maps it. With a node for each open every guarantee measured holds, and the file no longer has one inode number, one set of `flock` locks, or a path in `/proc` that stays valid. The write-path design records speculative isolation as an invariant the staging mount does not keep yet, and recommends a node for each open. No mount's behavior changes.
- CI runs on pull requests that target any branch, so a stacked pull request is checked (#66). It ran only on those that target `main`.
- An experimental staging capability that saves nothing (#56). `warp-drive-fuse --writable --experimental-staging-saves-nothing`, or `MountAccess::ExperimentalStagingSavesNothing` in the library, grants an `open()` for writing of a content file and gives it a write session: the site and basis the open read, and up to 16 MiB of bytes. A `write`, an `ftruncate` and an open with `O_TRUNC` are staged on the session in memory. The handle reads its own bytes back, and a seek to the end lands at its own end. Every other open reads the saved file through `read()`, and through a private mapping no staged write shows. `fsync()` and `close()` of a staged handle fail with `EIO`, and the staged bytes are discarded when the handle is released. A write request or a truncation past the limit fails with `EFBIG` and changes nothing, a `write()` large enough to be several requests can be a short write when it crosses the limit, and a file saved longer than the limit can only be opened for writing with `O_TRUNC`. A write on an open made with `O_SYNC` or `O_DSYNC` fails with `EIO` and stages nothing, because success would say the bytes were saved. The flag is a usage error without `--writable`. The capability goes away when admission (#41) makes `--writable` save.
- On a staging mount each open of a file has a kernel node of its own, so an unsaved truncation through one open leaves every other process its mapping of the saved file (#56, #66). `fstat` tells a staged handle its own length on both kernels measured, and an append after a `stat` leaves the descriptor at its end. A program still sees one inode number for a file. The mount keeps `flock()` and `fcntl()` locks for the file, so they exclude between opens. A caller that would have to wait for a lock is refused with `ENOLCK`, the two kinds exclude each other, and an open through `/proc/PID/fd` is refused with `ESTALE` when it has `O_TRUNC` or when that descriptor staged a shorter file. A file lease (`F_SETLEASE`) is granted by the kernel and excludes nobody, which a test characterizes against an ordinary file and the owner accepted for this capability only. `/.warp/stats` on such a mount has `kernel_node_count`. `tests/staging_programs.rs` runs `cp`, Git, Vim and `flock` against the mount. Whether a mount that saves does the same is #68.
- A mount with that capability costs every file something: every open is answered with direct I/O, so no `read()` is served from the page cache and a shared `mmap` of any file fails with `ENODEV`, and a regular file's name and attributes are asked for on every use. A mount without it pays none of this.
- Thirty-four real-mount tests, `crates/warp-drive-fuse/tests/staging.rs`, assert the capability's behavior and that a mount without it is unchanged. Several of them start a second process to read a mapping beside a staged change. `fallocate` and `copy_file_range` are called through a real mount for the first time. Forty-three unit tests cover the session and the adapter's rules without a mount, one of them with two threads writing through one session.
- Write-path design, `docs/design/echo-file-aperture-write-path.md`, accepted by the owner with amendments. The write path consumes Echo's file-aperture contract and Echo decides staleness for each file. A clean handle proposes nothing and a staged one is always validated. An obstructed proposal stays recoverable, and `write()` then `close()` without `fsync()` may not lose bytes silently. It supersedes three decisions of the unmerged G4a design and rests on nineteen tests merged in flyingrobots/echo#1741.
- CI runs the Echo seam. `.github/workflows/echo-seam.yml` runs the `g2a`, `g2b`, and `g3` `echo-rlib` gates and checks format, lints, and tests for both Echo-backed crates. `ci.yml` calls it on every pull request against a pinned Echo commit, and `echo-drift.yml` calls it daily against Echo's `main`.
- `rust-toolchain.toml` pins the toolchain for local builds, so a local build uses the same compiler as CI and the acceptance images.
- `docs/topics/echo-observation-seam/` is the living reference for what WARP DRIVE calls in Echo, the sibling-checkout build arrangement, and the Echo commit the seam is currently validated against.

- G3 passed: `/.warp/stats` and `/.warp/runtime` are live for both the
  in-memory and echo-rlib runtimes. `MountStats` counts every FUSE callback
  the adapter handles (constant-width JSON, `FOPEN_DIRECT_IO` and a zero
  attribute TTL on the stats inode so counters are genuinely live, not just
  correctly-sized), and `runtime_observe_count`/`runtime_observe_error_count`
  come from real accounting the Echo backend reports, not a downstream
  constant.
- G3 acceptance passed 44 / 44 (in-memory) and 74 / 74 (echo-rlib)
  assertions, with every prior gate's own historical CLI command
  (bare G1, G2a default, G2b) reconfirmed still passing unmodified.
- G2b passed and merged: `/echo/head.json` proves the first Echo-projected
  normal regular-file bytes through
  `ObservationProjection::Query -> ObservationPayload::QueryBytes`.
- G2b acceptance passed 60 / 60 assertions in the copy-in Docker runner.
- Echo PR #389 merged the temporary `warp-wasm`
  `experimental-warp-drive-g2b` scaffold behind a non-default feature.
- WARP DRIVE PR #2 merged the G2b FUSE integration, gate record, and sanitized
  copy-in Docker acceptance path.
- Copy-in Docker acceptance now stages sanitized source copies instead of
  bind-mounting live host repositories, excludes Git metadata before Docker
  build context creation, and refuses to run if Git metadata appears inside the
  container.
- G2a passed: Echo coordinate metadata is surfaced through a real FUSE mount
  via the local Echo rlib path.

### Changed

- The design records the owner's ruling on a production writable mount (#72). An unsaved change is private to a named workspace, beside a read-only committed view. A workspace takes in outside changes only through an explicit refresh, and nothing is rebased silently. Three invariants are new: WP-28, WP-29 and WP-30. Nothing of it is built, and `--writable` still refuses every open for writing.
- `docs/design/workspace-namespace.md` records the owner's ruling on creating, replacing, renaming and removing files in a workspace, and defines which file keeps an identity when a file and its replacement both survive. The work is split into #90, #95 to #103, and flyingrobots/echo#1770 to flyingrobots/echo#1774.
- CI lints test code. The `Clippy + fmt` check runs `cargo clippy --workspace --all-targets -- -D warnings`, where it had linted only library and binary code. The tests were already clean under it on Linux and macOS.
- `pin-project-lite` is updated from 0.2.17, which was yanked from crates.io, to 0.2.19. It reaches `warp-drive-fuse` through `tracing`. `cargo audit` then reports no vulnerability and no warning.
- The lockfiles of the two Echo-backed crates no longer hold yanked versions (#65). `pin-project-lite` moves from 0.2.17 to 0.2.19 in both. In `warp-drive-echo-backend`, `serde`, `serde_core` and `serde_derive` move from 1.0.229 back to 1.0.228, the version the workspace and Echo use. The new dependency check found them, and it found no vulnerability.
- `flush`, `fsync` and `fsyncdir` reach the adapter on every mount, read-only ones included, and are counted. They succeeded before as well, but through `fuser`'s `ENOSYS` default, after which the kernel stopped sending them.
- `/.warp/stats` is longer: 17 more keys. A reader that finds the G3 keys by name is unaffected. One that compared the whole document would not be.
- `warp-drive-fuse` depends on `nix` directly, for the effective user and group that own a writable mount. `fuser` already linked it with the same feature. `rustix` is a new development dependency: the refusal tests use it for `mknod` and extended attributes, which `std` has no wrapper for. Both are MIT or Apache-2.0. The lockfile's `libc` moves from 0.2.186 to 0.2.192.
- The write-path design's "Not verified" list now says what is tested about `close()` and `flush()`, and records that a `flush()` does not mean the writer has finished.
- The write-path design applies the owner's ruling of 2026-12-22 on its three proposed rules (#39), and nothing in it is marked "Proposed" any more. The mount issues the operation ID, and an operation's identity and proposal are frozen together at submission. `flush()` and `fsync()` submit staged content, a truncation stages a handle, and a staged state is submitted once. A handle whose proposal was obstructed is finished: every later write, truncation and synchronization on it is refused, and the writer reopens. A stale-basis refusal returns `ESTALE`. A new section, "Early flushes", says that an early flush can commit intermediate content and that a shell can still report success for bytes that were not saved. Invariants WP-16 to WP-23 name the test each new rule owes. "Choices made here" lists four rules the record adds that the owner has not ruled on.
- The write-path design records the operation-ID rules Echo fixed in flyingrobots/echo#1746: sixteen opaque bytes, unique across the aperture, a retry answered with its first decision, a reused ID refused as a malformed request, and a bounded memory of decided operations. It also records what that last rule means for a handle whose outcome is unknown: a retry sent after the aperture forgot the operation can be told `ESTALE` for a save that landed, and is never told a save landed that did not. Invariants WP-09 and WP-19 now name Echo's tests. No source changed, and the Echo pin did not move.
- The write-path design applies the owner's second ruling of 2026-12-22 (#41). An uncertain outcome is never reported as a refusal: when the retry of a submission that ended with no decision is answered with an obstruction, the call returns `EIO`, the handle takes no new change and its outcome is recorded as unknown. That replaces the previous entry's "can be told `ESTALE` for a save that landed". Only an obstruction for a stale basis ends a handle, where the design had ended a handle on every kind. An uncertain handle is frozen until reconciled, a truncation by path stays refused for G4a, and `EIO` covers an infrastructure failure and an indeterminate settlement with the receipt keeping them apart: the owner approved those three. Echo's rule for a retry after its record expired is marked as under review (flyingrobots/echo#1756). Three invariants are new, WP-24 to WP-26, and WP-16, WP-17, WP-19 and WP-20 changed. No source changed.
- Staging is split from admission (#56, from #41), and the design says how. A write session stages in memory and proposes nothing, behind an experimental flag that `--writable` alone does not turn on, until admission makes `--writable` save. Two measurements come before the staging code: how an `O_TRUNC` reaches the mount, and whether the kernel's page cache serves one open's unsaved bytes to another reader.
- Branch protection on `main` requires the four `Echo pinned` checks, by the owner's ruling of 2026-12-22. A pull request that breaks the seam at the pinned Echo commit can no longer merge. The `Echo main` checks stay advisory. The Echo observation seam topic says so and names the upkeep this adds.
- The integration test harness topic records that the investigation of the hang of 2026-12-21 is closed with its cause unmeasured, to be reopened if it happens again.
- The write-path design says how a mount stages in isolation, from what was measured (#56). A staging mount asks for atomic `O_TRUNC`, replies to every open of a regular file with direct I/O, gives the kernel no lifetime for attributes, places an append at the end of the handle's own bytes, and answers a read that names no lock owner with the saved bytes. Direct I/O on every open is the design's choice and its cost is stated. WP-26 now covers mappings.
- `vmap` is a new development dependency, for one thing: mapping a file without `unsafe`, which the workspace forbids. It is MIT licensed, and its last release was in March 2024.
- `MountAccess` has a third variant, `ExperimentalStagingSavesNothing`. Code outside this workspace that matches on `MountAccess` without a wildcard arm no longer compiles. Nothing is published, and no such code is known.
- `nix` is also a development dependency of `warp-drive-fuse`, with its `fs` feature, for one call in the staging tests: `truncate()` on a path, which `std` and `rustix` do not offer. The crate was already in the build.
- `copy_file_range` is refused by the mount and still succeeds for the caller, because the kernel then copies with reads and writes. Issue #56 asked for the call to fail. Its test asserts what was measured through a real mount: the mount is asked once and counts it, the call returns the bytes asked for, they are staged on the target and nothing is saved. When the source handle had staged bytes of its own, the copy carried the source file's saved bytes. The method surface topic and the write-path design record both.
- A correction to what was recorded with the kernel probe. The method surface topic and the write-path design said that `fstat` names its handle when it reaches a filesystem. That was read from a line the probe printed on Linux 7.2.12 and that no test asserted. On Linux 7.0.0-1024-azure, CI's kernel, `fstat` names no handle. So on that kernel a mount with one node for a file told a staged handle the saved length, where issue #56 had promised the handle's own. A node for each open, above, keeps that promise on both kernels. Five staging tests that asserted a handle's length through `fstat` failed in CI and passed locally. They now assert it through a seek to the end, and one test asserts `fstat` too.
- The write-path design records that the staging task is built, names the tests that now assert the staging half of WP-16, WP-20 and WP-26, and says two things the mount showed: what `copy_file_range` does, and that all sessions sit behind one lock that admission must not hold across a proposal.
- The integration test harness topic records that a mount's process outlived its unmount again on 2026-12-22, and one measurement of where: under OrbStack it happened to one mount made in a container's first seconds, four times in four, and never after a twenty-second wait. The cause is still a hypothesis.
- The rule for whether a missing `/dev/fuse` skips a real-mount test or fails it moved to `crates/warp-drive-fuse/tests/support/environment.rs`, so the subprocess harness and the kernel probe share it.
- `MountGuard` waits at most ten seconds for a mount's process to exit after its unmount succeeded. A process still running then is killed and the test fails, naming the mount. The wait had no limit, and on 2026-12-21 a repeated run of the suite under OrbStack stopped for hours on ten processes that outlived their unmounts. What kept them alive is not established: see the harness topic.
- Every CI job has a 20 minute time limit. The jobs take one to three minutes, and a job with no limit runs for GitHub's six hours when a mount hangs.
- `MountGuard` takes further arguments for the mount binary, and retries a failed unmount for up to a second before it kills the mount. One unmount in eighteen parallel mounts reported "Device or resource busy" and succeeded on the next attempt.
- The Echo pin moves from `b2c1cecc6c5f` to `c653ba6ca84d`, in the root `Cargo.toml` and in `ci.yml` together. The one change between them is flyingrobots/echo#1754: `echo-file-aperture` answers a content proposal with a typed decision. WARP DRIVE proposes nothing yet, so no source here changed.
- The Echo seam's pin moves from `845b53191fa4` to `b2c1cecc6c5f`, so that the seam and the file-aperture contract name one Echo commit. The seven commits between them change no crate's source. All three `echo-rlib` gates pass at the new commit with no change to the seam: G2a 38 / 38, G2b 60 / 60, and G3 74 / 74. `docs/topics/echo-observation-seam/README.md` says which place pins what and how to move both in one pull request.
- The default workspace, the default `Dockerfile`, and both Echo-backed crates now fetch `echo-file-aperture` from Echo's Git repository at build time. They still need no Echo checkout and link no Echo runtime crate.
- The plan is filed as GitHub issues. A ROADMAP (#48) holds two milestones, G4a (#20) and G4b (#21). G4a is split into eight tasks and G4b into five, and the nine older issues carry frontmatter. `docs/BEARING.md` points at them.
- The process is Taskalisk. GitHub issues with `issue-dag/2` frontmatter are the plan, and `docs/PROCESS.md` is rewritten to say how work moves from an issue to `main`. METHOD is retired: `docs/method/` stays as an archive behind a notice in `docs/method/README.md`, and nothing in it is a rule. `CONTRIBUTING.md` and `docs/DOCUMENTATION_STANDARDS.md` no longer present METHOD or its legends as current.
- Markdown lints clean across the repository. Sixteen errors in thirteen archived cards are fixed without changing their wording, and `.markdownlint-cli2.yaml` keeps the lint out of directories Git ignores. `.gitignore` now ignores `.parley/`, where Taskalisk writes its run receipts.
- `docs/TESTING.md` linked a backlog card at a path that never existed. It now links issue #6 and the archived card.
- The Rust toolchain is raised from 1.90.0 to 1.100.1: `rust-version` in every manifest, the CI toolchain, and both Docker acceptance images. Echo's crates now require Rust 1.96.0, so the `echo-rlib` gates could no longer build on the old pin.
- The Echo seam is re-validated against Echo `845b53191fa4` with no change to its source: G2a 38 / 38, G2b 60 / 60, and G3 74 / 74 assertions on `echo-rlib`, plus G1 29 / 29 and G3 44 / 44 in memory.
- `docs/BEARING.md` now names G4a as the gate in progress and drops the concerns that PRs #25 through #27 resolved.
- `NodeContent` debug output now uses bounded previews for file bytes, symlink
  targets, and directory child entries.
- Gate status documentation now records the G2b caveat explicitly: G2b proves
  only `/echo/head.json` as Echo-projected normal file content. G1 fixture files
  and directories remain mostly fixture-backed.

### Fixed

- The `MountGuard` test harness gave two mounts of the same gate in one test binary the same mount point, because the directory was named from the process ID and the gate alone. Each mount now gets its own directory.
- `docs/BEARING.md` and the Echo seam topic said Echo moved 2,788 commits between the commit G3 validated and `845b53191fa4`. The count is 3,052. The earlier figure was measured from a later commit than the one G3 validated.
- Cargo can read the manifest of `crates/warp-drive-g0-spike` again (#36). The crate still said `workspace = true` for its package fields and its two Echo dependencies after the workspace excluded it, and an excluded crate has no workspace to inherit from. Those values are now written out in its manifest. The crate still needs the sibling Echo checkout to build. `cargo test -p xtask` fails when Cargo cannot read the manifest of any crate the workspace excludes.

---

## G1 — 2026-05-30

### Gate: PASSED (29/29 assertions)

First gate where normal POSIX tools touch a WARP-shaped filesystem and get
coherent answers.

### Added

- `warp-drive-fuse` binary: FUSE adapter serving the G1 in-memory fixture tree.
- `warp-drive-core`: `FixtureTree` — 13-node hardcoded fixture (README, src/, links/, .warp/).
- `cargo xtask install-deps` — installs macFUSE via Homebrew (macOS).
- `cargo xtask mount` / `unmount` — mount and unmount helpers.
- `cargo xtask acceptance` — Docker build + 29-assertion acceptance run; exits 0 on pass.
- `Dockerfile` — single-stage Linux build for acceptance testing.
- `scripts/acceptance.sh` — `ls`, `cat`, `find`, `rg`, `stat`, `readlink`, write-rejection.
- `docs/gates/G1.md` — gate record with full acceptance transcript.
- `docs/TESTING.md` — testing strategy: fixture library, `MountGuard` harness, backend progression.
- `.github/workflows/ci.yml` — Linux Docker acceptance CI (non-blocking pending first run).

---

## G0 — 2026-05-29

### Gate: PASSED

Proof that `warp-wasm` embeds as a native rlib and `observe_cbor` round-trips
from outside the echo workspace.

### Added

- `crates/warp-drive-g0-spike`: spike binary proving rlib embedding.
- `docs/gates/G0.md` — gate record.
- `docs/IMPLEMENTATION_PLAN.md` — operational plan v0.0.1 → v0.1.
- `docs/TECHNICAL_DEEP_DIVE.md` — architecture reference.
- `docs/ENGINEERING_STANDARDS.md` — coding standards and lint policy.
