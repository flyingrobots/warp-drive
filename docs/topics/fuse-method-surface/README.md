<!-- SPDX-License-Identifier: Apache-2.0 OR LicenseRef-MIND-UCAL-1.0 -->
<!-- © James Ross Ω FLYING•ROBOTS <https://github.com/flyingrobots> -->

# The `fuser::Filesystem` method surface

**Status:** living reference, current as of `main`.
**Established by:** [`docs/gates/G1.md`](../../gates/G1.md) (the original
seven read-path methods). Extended by the 2026-07-22 backlog-crunch PR
(closing issue #23) to make every genuinely-silent `fuser` default
explicit. Extended on 2026-12-21 by [#38](https://github.com/flyingrobots/warp-drive/issues/38), the first G4a task to touch it: every write-adjacent method is overridden and has one documented reply. The admission task, [#41](https://github.com/flyingrobots/warp-drive/issues/41), extends it next.
**Test plan:** [`test-plan.md`](test-plan.md).

`FuseAdapter` (`crates/warp-drive-fuse/src/adapter.rs`) implements
`fuser::Filesystem`. That trait has ~30 methods with default
implementations; this page tracks which ones this adapter overrides,
which ones it deliberately leaves at their `fuser` default, and why — so
nobody has to re-derive that split by reading `fuser`'s source every time
a new gate needs to touch write-adjacent behavior.

## Overridden with real, read-path logic

Established at G1, unchanged in shape since (G3 added the live-stats
branch inside several of these, not a new method):

| Method | What it does |
| --- | --- |
| `lookup` | Resolves a child by name against `FixtureTree`; `ENOENT` on miss. |
| `getattr` | Returns real `FileAttr` for an existing inode; `ENOENT` on miss. A content file's size is the length of its projection in Echo's file aperture, the same source `read` serves from; `EIO` if the aperture cannot give it. |
| `readlink` | Returns symlink target bytes; `EINVAL` if the inode isn't a symlink. |
| `open` | Refuses any open for writing with `EROFS`, on either kind of mount (see [Write-adjacent calls](#write-adjacent-calls)); otherwise grants a stateless handle. |
| `read` | Returns real byte content. A content file's bytes come from its projection in Echo's file aperture (see [The file-aperture contract](../echo-observation-seam/README.md#the-file-aperture-contract)), and the read fails with `EIO` if the aperture cannot give it. A diagnostic's come from the tree, or from a live `/.warp/stats` snapshot (see the [`.warp/` diagnostics topic](../dotwarp-diagnostics/README.md)). |
| `readdir` | Returns real child entries plus `.`/`..`. |

## Overridden, explicit-and-documented, behaviorally a no-op today

Added by the 2026-07-22 backlog crunch. `fuser`'s own defaults for these
four already succeed silently and do nothing — that's not a bug in
`fuser`, it's the correct default for a filesystem with no stateful
handles or a real backing store, which describes this mount *today*. The
override exists so that fact is a written decision instead of an
unexamined inheritance, and so each has a place to say what changes it:

| Method | Current behavior | What would make this stop being a no-op |
| --- | --- | --- |
| `release` | `reply.ok()` — nothing to release, `open()` never allocates per-handle state. | G4a: file-handle-scoped staged-write state needs real cleanup here. |
| `opendir` | `reply.opened(FileHandle(0), …)` unconditionally — mirrors `open()`'s pattern; existence/kind validation is `readdir()`'s job, not this method's. | A future gate that gives directory handles their own state (e.g. a cursor). |
| `releasedir` | `reply.ok()` — same rationale as `release`. | Same trigger as `opendir`. |
| `statfs` | Reports the real fixture node count (`FixtureTree::node_count()`) for `files`; `blocks`/`bfree`/`bavail` are genuinely `0` — there is no write path, so there truthfully is no free space. | G4a: once writes exist, `blocks`/`bfree`/`bavail` need real values instead of an honest zero. |

## Write-adjacent calls

Added by [#38](https://github.com/flyingrobots/warp-drive/issues/38). Every method that changes a file or a directory, or asks for one to be made durable, is overridden. Each counts its call in `/.warp/stats` and sends one fixed reply. None of them changes anything, and no write is admitted yet: admission is [#41](https://github.com/flyingrobots/warp-drive/issues/41).

### Two kinds of mount

A mount is read-only unless it is started with `--writable` (`MountAccess::Writable` through `mount_tree_with`). Only the in-memory binary, `warp-drive-fuse`, has the flag. The Echo-backed binary calls `mount_tree` and is always read-only.

| | Read-only, the default | Writable |
| --- | --- | --- |
| Mount option | `ro` | `rw` |
| A mutating call | The kernel answers `EROFS`. The adapter never sees it. | The kernel hands it to the adapter, which answers from the table below. |
| Owner of every node | root, `0:0` | The effective user and group of the process that mounted it |
| Directory mode | `0555` | `0755` |
| Content file mode | `0444` | `0644` |
| Diagnostic file mode | `0444` | `0444` |
| Symlink mode | `0777` | `0777` |

Both pass `default_permissions`, so the kernel checks the mode bits itself and the adapter never sees a call they stop. That is why a writable mount belongs to the user who mounted it and gives that user the write bit on content files and directories. Without it the kernel would answer an ordinary user `EACCES`, and the refusal would be the kernel's: not counted, and not the mount's to explain. A diagnostic file carries no write bit on either mount.

A read-only mount is what it was before #38 in every respect but one: `flush`, `fsync` and `fsyncdir` now reach the adapter and are counted. Before, `fuser`'s default answered the first of each with `ENOSYS` and the kernel stopped sending them.

### What each call is answered with

| Method | Reached by | Reply | Counter |
| --- | --- | --- | --- |
| `create` | `open()` with `O_CREAT` on a name that does not exist | `EOPNOTSUPP` | `create_count` |
| `mknod` | `mknod`, `mkfifo` | `EOPNOTSUPP` | `mknod_count` |
| `mkdir` | `mkdir` | `EOPNOTSUPP` | `mkdir_count` |
| `unlink` | `unlink`, `rm` | `EOPNOTSUPP` | `unlink_count` |
| `rmdir` | `rmdir` | `EOPNOTSUPP` | `rmdir_count` |
| `rename` | `rename`, `mv`, onto a new name or onto an existing file | `EOPNOTSUPP` | `rename_count` |
| `symlink` | `symlink`, `ln -s` | `EOPNOTSUPP` | `symlink_count` |
| `link` | `link`, `ln` | `EOPNOTSUPP` | `link_count` |
| `setattr` | `chmod`, `chown`, `truncate`, `utimens`, `touch` | `EOPNOTSUPP` | `setattr_count` |
| `fallocate` | `fallocate`, `posix_fallocate` | `EOPNOTSUPP` | `fallocate_count` |
| `setxattr` | `setxattr`, `setfattr` | `EOPNOTSUPP` | `setxattr_count` |
| `removexattr` | `removexattr` | `EOPNOTSUPP` | `removexattr_count` |
| `copy_file_range` | `copy_file_range` between two files of the mount | `EOPNOTSUPP`. The kernel then copies with ordinary reads and writes. | `copy_file_range_count` |
| `open` for writing | `open()` with `O_WRONLY` or `O_RDWR`, with or without `O_APPEND` or `O_TRUNC` | `EROFS` | `open_count` |
| `write` | `write` | `EROFS` | `write_count` |
| `flush` | every `close()` of every copy of a file's descriptor, including the copy a spawned process inherits | Success | `flush_count` |
| `fsync` | `fsync`, `fdatasync` | Success | `fsync_count` |
| `fsyncdir` | `fsync` of a directory | Success | `fsyncdir_count` |
| `setvolname`, `exchange` | macOS only | `ENOTSUP` | None. No gate runs on macOS. |

The table lives in one function, `write_call_reply` in `crates/warp-drive-fuse/src/adapter.rs`.

**One errno means "not supported".** The first thirteen rows are operations the [G4a perimeter](../../design/g4a-intent-admission-receipts.md#explicit-scope-perimeter) does not implement. Each gets `EOPNOTSUPP`, "Operation not supported", because that is what is true: no privilege and no retry changes the answer. `EPERM` and `EACCES` are kept for a refusal that depends on who asks, and `ESTALE` for a save Echo refuses because its basis is stale. The adapter's constant is `ENOTSUP`. On Linux that is the same number as `EOPNOTSUPP`, 95. On macOS they are two numbers, and `ENOTSUP` is the one whose message is "Operation not supported".

**No reply is `ENOSYS`.** `fuser`'s default for most of these methods is `ENOSYS`, which the kernel reads as "this filesystem will never implement the call". It stops sending the call for the life of the mount, and for `flush`, `fsync` and `fsyncdir` it reports success from then on. A later gate that supported the call would never be asked.

**`open` for writing and `write` are `EROFS`.** Nothing on the mount can be written until admission lands, and "Read-only file system" says so. The refusal is at `open`, the earliest point, so a tool never truncates a file and then fails to fill it: an `open` with `O_TRUNC` is refused before the kernel sends the `setattr` that would truncate. Linux also truncates on `O_RDONLY | O_TRUNC`. That open is read-only, so the adapter grants it, and the `setattr` the kernel sends next is refused, which fails the `open()` with `EOPNOTSUPP`.

**`flush`, `fsync` and `fsyncdir` succeed.** The [write-path design](../../design/echo-file-aperture-write-path.md) says a clean handle proposes nothing, and that `flush()` on a clean handle submits nothing and returns success. While no open for writing succeeds, every handle is clean. Refusing `flush` would fail the `close()` of every file that was only read. Issue #38 asked for a refusal here, and this is where the work departs from its text.

**A `flush` is not the opener saying it is done.** The kernel sends `flush` when any copy of a descriptor is closed. A process that spawns a child gives the child a copy of every descriptor it holds, and the child closes each one on reaching `exec`. So a `flush` arrives for a file its opener still holds open, and one `open()` can be followed by several. The same happens when a descriptor is duplicated and one copy closed, which is how a shell sets up `command > file`: it opens the file, duplicates the descriptor onto standard output, and closes the original before the command writes a byte. This was seen on 2026-12-21: a test that opened one file and closed it once read `flush_count` as 2, because another test thread had spawned a process in between. Two tests now assert the early `flush`, one by spawning a process and one by closing a duplicate. Today every `flush` gets the same harmless reply. Under the write path it matters: the close rule submits a staged write at `flush`, so it submits a half-written one whenever the writing process spawns a child. The owner ruled for that rule on 2026-12-22 in [#39](https://github.com/flyingrobots/warp-drive/issues/39#issuecomment-7948640263), on the condition that the design says so plainly. It does, under [Early flushes](../../design/echo-file-aperture-write-path.md#early-flushes), and [#42](https://github.com/flyingrobots/warp-drive/issues/42) implements the rule.

**Three calls cannot be reached yet.** `write`, `fallocate` and `copy_file_range` need a descriptor that is open for writing, and the mount refuses every such open. The kernel answers `EBADF` to a write on a read-only descriptor before FUSE is involved. So their replies are fixed and unit-tested, a source test fails if an override is deleted, and no real mount can exercise them until #41 hands out a writable handle.

**Root sees the adapter where others see the kernel.** Root passes the kernel's mode check. Opening a diagnostic file for writing is `EACCES` from the kernel for an ordinary user and `EROFS` from the adapter for root.

**What #41 replaces.** `open` for writing on a content file, `write`, `flush` and `fsync` on a staged handle, and the part of `setattr` that truncates. Every other row stays until a later gate supports the operation.

## Not overridden — `fuser`'s own default applies

Everything else falls through to `fuser::Filesystem`'s default
implementation (`fuser` 0.17.0). Checked directly against `fuser`'s
source rather than assumed, because an earlier bad-code card assumed most
of these were silent no-ops and that assumption was stale. None of them changes a file or a directory:

- **Already explicit `ENOSYS` + a `warn!` log by default**, so nothing
  silent is happening: `getxattr`, `listxattr`, `access`, `readdirplus`,
  `lseek`, the file-locking/`ioctl`/`poll`/`bmap` family, and on macOS
  `getxtimes`. The kernel turns the `ENOSYS` from `getxattr` and
  `listxattr` into `EOPNOTSUPP`, which matches the reply of `setxattr`
  and `removexattr`.
- **`forget`/`batch_forget`** have no reply channel at all — `forget` is a
  fire-and-forget kernel notification in the FUSE protocol itself, so
  there is nothing to make "explicit": silence is the only valid response.

## Known gaps

- No method here has any notion of a per-file-handle basis, staged
  writes, or an Intent/Receipt. A writable mount exists and refuses
  everything; the write half of the membrane is still unbuilt. See the
  [write-path design](../../design/echo-file-aperture-write-path.md) for
  what fills it in, starting with admission in
  [#41](https://github.com/flyingrobots/warp-drive/issues/41).
- `write`, `fallocate` and `copy_file_range` have never been called through a real mount. Their replies are asserted on the adapter. The pull request for #41 has to add the mount-level assertion for `fallocate` and `copy_file_range`, because it is the first change that can reach them.
- A writable directory says `0755` and then refuses every entry change. A tool that asks `access()` first is told it may create a file there. No real editor has been run against a writable mount. The first task that does is the stale-save demo, [#11](https://github.com/flyingrobots/warp-drive/issues/11).
- The write-path design's close rule submits a staged write at `flush`. A `flush` also arrives when a spawned child or a duplicated descriptor is closed, while the writer is still writing. Nothing tests what a staged handle does then, because no handle can be staged yet. See "A `flush` is not the opener saying it is done" above.
- The two macOS-only refusals have never run. They compile on macOS and no gate mounts there.
- `opendir`'s no-validation behavior is only correct because the kernel
  is assumed to call `opendir()` only against inodes it already resolved
  via a prior `lookup()`. That assumption is unverified against a
  malicious or buggy FUSE client bypassing normal lookup order — not a
  concern for the read-only mount this describes today, but worth
  re-examining if this mount's threat model ever changes.
