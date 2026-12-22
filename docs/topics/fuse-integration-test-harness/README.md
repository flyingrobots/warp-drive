<!-- SPDX-License-Identifier: Apache-2.0 OR LicenseRef-MIND-UCAL-1.0 -->
<!-- © James Ross Ω FLYING•ROBOTS <https://github.com/flyingrobots> -->

# The FUSE integration test harness

**Status:** living reference, current as of `main`.
**Established by:** PR [#26](https://github.com/flyingrobots/warp-drive/pull/26)
(G4a prep, added `MountGuard`), hardened by PR
[#27](https://github.com/flyingrobots/warp-drive/pull/27) (the
`Unavailable`/`Failed` split and `WARP_DRIVE_REQUIRE_FUSE`) — not tied to a
numbered gate; this is test infrastructure, not a gate-acceptance proof.
**Test plan:** [`test-plan.md`](test-plan.md).

**This is not what `docs/TESTING.md` §5/§6 originally planned.** That
document (written at G1 time) sketched a `TempDir`-based `MountGuard::mount(tree:
FixtureTree)` plus a dedicated `warp-drive-fixtures`/`warp-drive-test-harness`
crate pair with `assert_file`/`assert_dir`/`assert_symlink`/`assert_readonly`/
`assert_inode` helpers. None of that got built. What actually exists is
smaller, lives inline in `crates/warp-drive-fuse/tests/`, and is scoped
tightly to what G4a's write-path tests actually need — see "Why this
diverges from the original plan" below.

## What exists

`crates/warp-drive-fuse/tests/support/mod.rs` — `MountGuard`, a subprocess-based
mount lifecycle helper:

- `MountGuard::mount_in_memory(gate: &str, mount_args: &[&str])` spawns the real, compiled
  `warp-drive-fuse` binary (via `env!("CARGO_BIN_EXE_warp-drive-fuse")`, not
  `cargo run`) against a fresh temp directory with the given `--gate` value,
  polls `/proc/mounts` for a `fuse`-family entry at that exact path, and
  returns once it appears (or times out at 5s).
- `mount_args` are passed to the binary after `--gate` and `--mount`. `&[]` is the read-only mount, and `&["--writable"]` turns the write path on.
- Each mount gets its own directory, named from the process ID and a per-process sequence number. Tests in one binary run on parallel threads of one process, so two of them can mount the same gate at once.
- `Drop` unmounts (`fusermount3 -u`, falling back to `fusermount -u`), trying up to twenty times 50 ms apart. If every attempt failed it kills the child, reaps it, and removes the temp directory.
- After a successful unmount, `Drop` waits up to ten seconds for the child to exit and removes the temp directory. A child still running at the limit is killed and the test fails, naming the mount point and the process. If the test is already panicking the report is only printed, because a second panic would abort the whole test binary. See [why the wait has a limit](#why-the-wait-for-the-process-has-a-limit).
- `guard.path()` gives the live mount point for opening files under it.

Two test files use it:

- `crates/warp-drive-fuse/tests/mount_smoke.rs` holds a smoke test proving the harness itself against the existing G1 read-only surface, and a golden test: every content file reads the fixture's bytes through a real mount, and `stat` reports that length.
- `crates/warp-drive-fuse/tests/write_refusals.rs` holds twenty-one tests of what a writable and a read-only mount answer to write-adjacent calls. See the [method surface topic](../fuse-method-surface/README.md#write-adjacent-calls).

A third test file mounts for real and does not use `MountGuard`. `crates/warp-drive-fuse/tests/kernel_probe.rs` tests the kernel and not the `warp-drive-fuse` binary, and it has to read back every call its filesystem was sent. So it mounts a probe filesystem of its own inside the test process, with `fuser::spawn_mount2`. Dropping that session unmounts lazily and there is no process to wait for, so the limit described below does not apply to it. See [what the kernel does around a staged write](../fuse-method-surface/README.md#what-the-kernel-does-around-a-staged-write). `crates/warp-drive-fuse/tests/speculation_scope.rs` does the same with a fuller filesystem, `tests/support/scope_fs.rs`, for the [research on what a proposal is private to](../../research/speculation-scope.md). It also starts processes that run `tests/programs/file_agent.py` and use files as the test tells them to.

`crates/warp-drive-fuse/tests/support/environment.rs` holds the one rule the two kinds of mount share: whether `/dev/fuse` exists, and whether a missing one skips the test or fails it. `MountGuard` calls it, and the probe includes that file alone, so the two cannot disagree about `WARP_DRIVE_REQUIRE_FUSE`.

### Why the unmount retries

The kernel can answer an unmount "Device or resource busy" for a moment after a test closed its last file. It showed once, on 2026-12-21, in the first run that mounted eighteen times from parallel threads: `fusermount3 -u` failed and the `fusermount -u` that followed it at once succeeded. The busy state was gone within a process spawn, so it is transient.

The likeliest cause is that another test thread spawned a process while the file was open. The child gets a copy of every descriptor its parent holds and keeps each until it reaches `exec`, and a mount with an open file is busy. That the copies exist is shown: `a_spawned_process_sends_a_flush_for_a_file_its_parent_still_holds_open` in `write_refusals.rs` asserts the `flush` the child's copy produces. That a copy was what kept that one mount busy was not observed. The busy unmount has not come back in 40 further runs of the suite. Without the retry, a mount that stayed busy through both commands would have had its process killed and its mount point left behind.

The same copies are why no test asserts an exact `flush_count`. See the [method surface test plan](../fuse-method-surface/test-plan.md), FUSEM-19.

### Why the wait for the process has a limit

A successful unmount does not prove the mount's process will exit. A run of the suite repeated sixty times in the acceptance image, started on 2026-12-21 under OrbStack on macOS, stopped in its third repeat and stayed stopped for hours. `Drop` then waited for the child with no limit.

What was observed in that container:

- the test binary had ten threads waiting on ten mount processes;
- each process had a thread blocked reading `/dev/fuse`;
- `/proc/mounts` listed none of the ten mounts, so every `fusermount3 -u` had succeeded;
- the kernel's FUSE control filesystem still listed the ten connections;
- no process examined in the Docker virtual machine had any of the ten mounts in its mount table.

A mount process exits when the kernel ends its connection, and the kernel had not ended these. What kept them alive is not established. One hypothesis is that OrbStack's view of a container's filesystem from the Mac copies the container's mounts when the view is built, and holds them after the container unmounts. Two things fit it. From the Mac, one of those mount points answered "Permission denied" where the container saw an empty directory. And in a later probe, a view built while a FUSE mount was live still answered "Permission denied" at the mount point after the unmount, where a view built before the mount showed a plain directory. Whether a process exits once such a copy is gone was not measured.

The owner closed the investigation on 2026-12-22 with the hypothesis unmeasured. It is reopened if the hang happens again, and the first thing to record then is where it happened.

**It happened again later that day**, in the same image under OrbStack, in two runs of the staging tests. The limit did its job both times: one test failed after ten seconds and named its mount, and the run went on. The test was a different one each time, and one of the two mounts read-only, so the staging capability is not what does it.

Where it happens was then measured, once. Eight fresh containers each ran the staging tests as root, one test at a time. The four that started testing as soon as the container was up each had exactly one mount whose process outlived its unmount. The four that waited twenty seconds first had none. So in this setup it happens to one mount made in the first seconds of a container's life. That fits the hypothesis if OrbStack builds its view of a container shortly after the container starts. It does not show it, and nothing looked at what OrbStack was doing. It also does not account for the first event, which was in the third repeat of a container that had been running for minutes. Nothing further was measured.

The owner ruled on 2026-12-22 that the investigation stops here. The time limit and the wait before a local run stay. That the event follows a container starting is measured, on eight containers. Its root cause is unconfirmed, and eight containers are not enough to assign it to OrbStack.

It has not been seen on a GitHub runner. The limit is there so that the next time it happens, wherever it happens, a test fails in ten seconds and says which mount, in place of a run that never ends. The CI jobs have a time limit of their own for the same reason.

## The `Unavailable` / `Failed` distinction

`mount_or_decide(gate: &str, mount_args: &[&str]) -> Result<MountGuard, MountOutcome>` is the
entry point tests should call — not `MountGuard::mount_in_memory` directly.
It classifies every way a mount attempt can not produce a live mount into
exactly two buckets, and callers MUST NOT collapse them:

| Kind | Meaning | Behavior |
| --- | --- | --- |
| `Unavailable` | `/dev/fuse` genuinely isn't present | Skippable — but only when `WARP_DRIVE_REQUIRE_FUSE` is unset |
| `Failed` | mount-point creation, spawning the binary, or the mount never appearing within the timeout | Always a hard failure, in every environment, regardless of `WARP_DRIVE_REQUIRE_FUSE` |

`WARP_DRIVE_REQUIRE_FUSE=1` turns `Unavailable` into a hard failure too.
This repo's CI sets it in the `Unit tests` job, because that runner's log
was directly inspected (not assumed) to confirm it mounts FUSE for real —
see `.github/workflows/ci.yml`. Locally, on a machine that may not have
`/dev/fuse`, it stays a graceful, visibly-printed skip.

The reason this distinction exists at all: before PR #27, every one of
these cases collapsed into a single `Skip`, printed with `--nocapture` so a
human reading the log could tell them apart — but branch protection only
sees the test's pass/fail color, not its printed text. A future regression
(a missing `fusermount3`, a permission change, a broken binary) could turn
this test back into a green skip with nobody noticing. The fix wasn't
"print more" — it was "make CI's own runner unable to silently degrade,"
since that runner's FUSE support is now a known, asserted fact, not an
assumption.

## What a passing test proves, positively

`mount_smoke.rs`'s test prints `mounted G1 through FUSE and read README.md
successfully` on its real path — proof by explicit statement, not by the
absence of a skip message. CI runs with `--show-output` (not `--nocapture`)
specifically so this line — and any skip/fail reason — is always visible
without interleaving every test's output live.

Each test in `write_refusals.rs` prints `mounted G1 through FUSE with arguments [...]` once its mount is live, for the same reason. Eighteen of the twenty-one then read a counter out of `/.warp/stats`, which only a real mount serves, and that is what shows the adapter made the reply. Three read no counter: the two ownership tests assert `stat` results, and `opening_a_diagnostic_file_for_writing_is_refused_for_an_ordinary_user_and_for_root` asserts an errno that the kernel gives an ordinary user without asking the adapter.

## Why this diverges from the original `docs/TESTING.md` plan

`TESTING.md`'s `MountGuard::mount(tree: FixtureTree)` assumed the harness
could construct a `FixtureTree` directly and hand it to the mount function
in-process. That's not possible today: `FuseAdapter` is private to
`warp-drive-fuse` (`mod adapter;`, not `pub mod`), so an integration test
— which only sees the crate's public API — has no way to construct one
directly. Spawning the real compiled binary as a subprocess sidesteps that
entirely, at the cost of not being able to hold any in-process state (like
a directly-advanceable basis counter).

That cost is exactly why this harness doesn't try to do everything.
G4a's write-path tests need precise control over a shared basis counter
that a subprocess can't provide without inventing IPC — so they'll use a
*second*, separate harness (an in-process mount via `fuser::spawn_mount2`,
see `docs/design/g4a-intent-admission-receipts.md`'s "Resolved decisions").
The two harnesses serve different needs; neither replaces the other.

## Known gaps

- No `assert_file`/`assert_dir`/`assert_symlink`/`assert_readonly`/
  `assert_inode` helpers exist. Tests use `std::fs` directly, and `rustix`
  for the two calls `std` has no wrapper for (`mknod` and extended
  attributes). `write_refusals.rs` keeps its own small helpers for reading a
  counter and for checking that nothing changed. They move here when a
  third test file needs them.
- The cause of the one busy unmount is a hypothesis with its mechanism shown and the event itself not reproduced. The retry is what guards against it.
- What keeps an unmounted mount's process alive is a hypothesis. The event comes back under OrbStack for one mount made in a container's first seconds, four times in four, and the cause is still not shown. The limit on the wait is what guards against it, and it turns the event into one failed test. A local run in a fresh container therefore fails one test unless it waits before its first mount. No test makes a real mount's process outlive its unmount on purpose, so the branch of `Drop` that fails the test is covered only through the helper it calls and by those accidents.
- Whether the acceptance scripts can be caught the same way was not looked at. Each mounts soon after its container starts.
- Tests in one binary share one process, so any test's spawn copies every other test's open descriptors for a moment. A test must not assert an exact count of a call the kernel sends once for each copy of a descriptor, which today means `flush`.
- `MountGuard` only knows how to mount the in-memory (`warp-drive-fuse`)
  binary. Nothing here covers the Echo-backed (`warp-drive-fuse-echo`)
  binary; add that if a future gate needs an Echo-backed integration test.
- No dedicated `warp-drive-fixtures`/`warp-drive-test-harness` crate exists
  (see issue [#5](https://github.com/flyingrobots/warp-drive/issues/5),
  still open). This harness is intentionally smaller than that issue's
  full scope.
