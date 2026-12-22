<!-- SPDX-License-Identifier: Apache-2.0 OR LicenseRef-MIND-UCAL-1.0 -->
<!-- © James Ross Ω FLYING•ROBOTS <https://github.com/flyingrobots> -->

# The `fuser::Filesystem` method surface

**Status:** living reference, current as of `main`.
**Established by:** [`docs/gates/G1.md`](../../gates/G1.md) (the original
seven read-path methods). Extended by the 2026-07-22 backlog-crunch PR
(closing issue #23) to make every genuinely-silent `fuser` default
explicit. Extended on 2026-12-21 by [#38](https://github.com/flyingrobots/warp-drive/issues/38), the first G4a task to touch it: every write-adjacent method is overridden and has one documented reply. Extended on 2026-12-22 by [#56](https://github.com/flyingrobots/warp-drive/issues/56): a mount started with [the experimental staging capability](#the-staging-capability) grants an open for writing and stages what is written, and saves nothing. The admission task, [#41](https://github.com/flyingrobots/warp-drive/issues/41), extends it next.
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
| `getattr` | Returns real `FileAttr` for an existing inode; `ENOENT` on miss. A content file's size is the length of its projection in Echo's file aperture, the same source `read` serves from; `EIO` if the aperture cannot give it. With [the staging capability](#the-staging-capability), a call that names a handle with a write session is told the length that session holds. |
| `readlink` | Returns symlink target bytes; `EINVAL` if the inode isn't a symlink. |
| `open` | Refuses any open for writing with `EROFS`, on a read-only and on a writable mount (see [Write-adjacent calls](#write-adjacent-calls)); otherwise grants a stateless handle. With [the staging capability](#the-staging-capability), an open for writing of a content file is granted and gets a write session. |
| `read` | Returns real byte content. A content file's bytes come from its projection in Echo's file aperture (see [The file-aperture contract](../echo-observation-seam/README.md#the-file-aperture-contract)), and the read fails with `EIO` if the aperture cannot give it. A diagnostic's come from the tree, or from a live `/.warp/stats` snapshot (see the [`.warp/` diagnostics topic](../dotwarp-diagnostics/README.md)). With [the staging capability](#the-staging-capability), a `read()` call through a handle with a write session returns what that session holds. |
| `readdir` | Returns real child entries plus `.`/`..`. |

## Overridden, explicit-and-documented, behaviorally a no-op today

Added by the 2026-07-22 backlog crunch. `fuser`'s own defaults for these
four already succeed silently and do nothing — that's not a bug in
`fuser`, it's the correct default for a filesystem with no stateful
handles or a real backing store, which describes this mount *today*. The
override exists so that fact is a written decision instead of an
unexamined inheritance, and so each has a place to say what changes it:

`release` stopped being a no-op on 2026-12-22 for a mount with [the staging capability](#the-staging-capability), and only there.

| Method | Current behavior | What would make this stop being a no-op |
| --- | --- | --- |
| `release` | `reply.ok()`. On a read-only or a writable mount there is nothing to release, because `open()` allocates no per-handle state. With the staging capability it discards the handle's write session and whatever the session staged. | [#46](https://github.com/flyingrobots/warp-drive/issues/46): staged bytes are kept past `release` for recovery, where today they are discarded. |
| `opendir` | `reply.opened(FileHandle(0), …)` unconditionally — mirrors `open()`'s pattern; existence/kind validation is `readdir()`'s job, not this method's. | A future gate that gives directory handles their own state (e.g. a cursor). |
| `releasedir` | `reply.ok()` — same rationale as `release`. | Same trigger as `opendir`. |
| `statfs` | Reports the real fixture node count (`FixtureTree::node_count()`) for `files`; `blocks`/`bfree`/`bavail` are genuinely `0` — there is no write path, so there truthfully is no free space. | G4a: once writes exist, `blocks`/`bfree`/`bavail` need real values instead of an honest zero. |

## Write-adjacent calls

Added by [#38](https://github.com/flyingrobots/warp-drive/issues/38). Every method that changes a file or a directory, or asks for one to be made durable, is overridden. Each counts its call in `/.warp/stats` and sends one fixed reply. None of them changes anything, and no write is admitted yet: admission is [#41](https://github.com/flyingrobots/warp-drive/issues/41).

### Two kinds of mount

A mount is read-only unless it is started with `--writable` (`MountAccess::Writable` through `mount_tree_with`). Only the in-memory binary, `warp-drive-fuse`, has the flag. The Echo-backed binary calls `mount_tree` and is always read-only.

A writable mount can also be given [the experimental staging capability](#the-staging-capability). It is then mounted, owned and permitted exactly as the Writable column says, and answers some calls from a write session. This section describes a mount without it.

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

**Three calls cannot be reached on this mount.** `write`, `fallocate` and `copy_file_range` need a descriptor that is open for writing, and a mount without the staging capability refuses every such open. The kernel answers `EBADF` to a write on a read-only descriptor before FUSE is involved. So on this mount their replies are fixed and unit-tested, and a source test fails if an override is deleted. A mount with [the staging capability](#the-staging-capability) hands out a handle that is open for writing, and all three are tested through a real mount there.

**Root sees the adapter where others see the kernel.** Root passes the kernel's mode check. Opening a diagnostic file for writing is `EACCES` from the kernel for an ordinary user and `EROFS` from the adapter for root. With the staging capability the adapter answers root `EACCES` as well.

**What #56 replaced and #41 replaces.** On a mount started with the staging capability, #56 replaced `open` for writing on a content file, `write`, and the part of `setattr` that truncates. `flush` and `fsync` on a staged handle return `EIO` there, because nothing can be saved. #41 makes those two submit and moves all of it to `--writable`. Every other row stays until a later gate supports the operation. [What the kernel does around a staged write](#what-the-kernel-does-around-a-staged-write) records what was measured first.

## The staging capability

Added by [#56](https://github.com/flyingrobots/warp-drive/issues/56) on 2026-12-22. It is experimental, and it saves nothing. It exists so that staging could be built and tested before Echo can decide a save. [#41](https://github.com/flyingrobots/warp-drive/issues/41) removes it when `--writable` saves what it stages.

A mount has the capability when it is started with `--experimental-staging-saves-nothing` beside `--writable`, or with `MountAccess::ExperimentalStagingSavesNothing` through `mount_tree_with`. The flag without `--writable` is a usage error, so a read-only mount cannot be asked to stage. The mount is a writable mount in every respect the table under [Two kinds of mount](#two-kinds-of-mount) lists: the same mount options, owner and modes. A mount started with `--writable` alone is not changed by anything in this section. It still refuses every open for writing.

### Write sessions

An `open()` for writing of a content file is granted and gets a **write session**: the file site and the basis that `open()` read, the bytes the handle holds, and whether a change has been staged on it. The file handle the mount gives the `open()` names the session. Descriptors duplicated from one `open()` share its handle, and so its session. Every `open()` gets a session of its own, two opens of one file included. An open for reading has no session and is given handle 0.

A session is **clean** until a `write()` or a truncation is staged on it, and **staged** from then on. A handle opened with `O_TRUNC` is staged from the start and holds no bytes. A truncation stages its handle whatever it changes, because whether the bytes differ is for the aperture to decide. A write of no bytes stages nothing. A refused change leaves the session exactly as it was, and clean if it was clean.

A session holds at most 16 MiB, `SESSION_BYTE_LIMIT` in `crates/warp-drive-fuse/src/staging.rs`. A file saved with more than that gets no session: an open of it for writing is refused with `EFBIG` unless it carries `O_TRUNC`, which starts from nothing. The limit is checked on each write request the kernel sends, and the kernel splits a large `write()` into several. So a `write()` that crosses the limit can be a short write and not a refusal: the requests before the refused one stay staged, and the call returns their bytes. All the sessions of a mount sit behind one lock. The calls on one session are therefore applied one at a time, and nothing that reads a session sees part of a write. The lock also makes calls on different sessions wait for each other, which costs nothing a fixture file can show and is something #41 has to look at before a call holds it across a proposal.

### What each call is answered with on a mount with the capability

| Call | Reply |
| --- | --- |
| `open` for writing, on a content file | Granted, with direct I/O and a new write session. With `O_TRUNC` the session starts staged and empty |
| `open` for writing, on a diagnostic file | `EACCES`. The kernel gives it to an ordinary user, because the file carries no write bit. Root passes that check and the mount gives the same errno |
| `open` for writing, on a directory | `EISDIR`, from the kernel |
| `open` for reading | Granted, with direct I/O and handle 0. No session |
| `open` for reading with `O_TRUNC` | `EOPNOTSUPP`. A read-only open has no session to stage the truncation on |
| `read` that names a lock owner, through a handle with a session | What the session holds |
| Every other `read` | The file's saved bytes |
| `getattr` that names a handle with a session | The length the session holds. A seek to the end sends one. Whether `fstat` does depends on the kernel: see [What `fstat` tells a staged handle](#what-fstat-tells-a-staged-handle) |
| Every other `getattr`, and `lookup` | The saved length. A regular file is given no attribute lifetime, so the kernel asks every time |
| `write` | Staged on the handle's session. On an `O_APPEND` open it goes to the end of what the session holds, whatever offset the kernel sent. A gap past the end is zero bytes. `EFBIG` when it would end past the limit. `EIO`, staging nothing, for a write of any bytes on an open made with `O_SYNC` or `O_DSYNC`: it asks to be saved before it returns, and nothing is saved |
| `setattr` with a size and the handle of a session, which is what `ftruncate()` sends | Staged on that session: cut, or filled with zero bytes. `EFBIG` for a length past the limit. A time sent with it is ignored, because the mount keeps no times |
| Every other `setattr`, `truncate()` on a path included | `EOPNOTSUPP`, as on a writable mount |
| `flush` or `fsync`, on a staged handle | `EIO`. Nothing is saved, and the session keeps what it holds |
| `flush` or `fsync`, on a clean handle or one with no session | Success |
| `release` | The handle's session is discarded with whatever it staged |
| `fallocate` | `EOPNOTSUPP`, as on a writable mount |
| `copy_file_range` | `EOPNOTSUPP` from the mount. The kernel then makes the copy with reads and writes, and the system call succeeds. See [below](#what-a-staged-handle-reads-that-it-did-not-stage) |
| `mmap`, shared | `ENODEV`, from the kernel, for every open of every file |
| `mmap`, private | The kernel grants it. The mapping holds the file's saved bytes, on any open, and no staged write shows in it. A staged truncation to nothing does reach it: see [What a staged truncation does to another process](#what-a-staged-truncation-does-to-another-process) |

Every other call is answered as [the table for a writable mount](#what-each-call-is-answered-with) says. The counters in `/.warp/stats` go on counting each call the adapter is sent, staged or refused.

Each row has a test through a real mount in `crates/warp-drive-fuse/tests/staging.rs`. The mount's own rules are also asserted without a mount, in `crates/warp-drive-fuse/src/staging.rs` for the session and `crates/warp-drive-fuse/src/adapter_staging_tests.rs` for the adapter. The [test plan](test-plan.md) lists them from FUSEM-26.

### The five rules, as built

The [write-path design](../../design/echo-file-aperture-write-path.md#staging-before-admission) drew five rules from [what the kernel does](#what-the-kernel-does-around-a-staged-write). Each is one place in `crates/warp-drive-fuse/src/adapter.rs`.

1. `init` asks the kernel for atomic `O_TRUNC`. A kernel that does not offer it fails the mount.
2. `open_file` answers every open with direct I/O.
3. `ttl` gives a regular file no attribute lifetime, and `attr_for` answers a `getattr` for the handle it names.
4. `stage_write` places a write on an `O_APPEND` open at the end of the session.
5. `staged_read` serves a session only to a read that names a lock owner.

### What `fstat` tells a staged handle

It depends on the kernel, and a mount that gives a file one node cannot change that. The owner accepted the narrower promise on 2026-12-22, for experimental staging only.

The mount answers a `getattr` for the handle it names, which is the third rule. A seek to the end names its handle on both kernels measured, so `lseek(SEEK_END)` on a staged handle lands at the end of what the handle holds. That is the way to ask a staged handle its length.

`fstat` named its handle on Linux 7.2.12, and there a staged handle is told its own length. On Linux 7.0.0-1024-azure, the kernel of CI's hosted runner, `fstat` named no handle. The mount cannot tell that call from a `stat` of the path, and answering a `stat` of the path with one handle's unsaved length would show it to every other open. So there a staged handle is told the saved length. A handle opened with `O_TRUNC` that holds no bytes is told the file's saved length by `fstat`, and a handle that wrote past the end is told a length shorter than what it holds.

A program that sizes a buffer from `fstat` and reads that many bytes will misread its own staged file on such a kernel. A program that reads until `read()` returns nothing is unaffected, because a `read()` call is answered from the session whatever length the kernel was told.

Which of the two another kernel does is not known. The two measured differ in version and in who built them, one being OrbStack's and the other Ubuntu's for Azure, and nothing here shows which difference matters.

On both kernels `fstat` of a staged handle is never told the length another open staged. The mount's tests assert that, and assert each handle's own length through a seek to the end. `kernel_probe.rs` asserts that `fstat` reports the handle's own length exactly when its request named the handle, and the saved length when it named none. It prints which of the two the kernel it ran on did, and does not assert that: a kernel that changed from one to the other would still pass. Whether a mount that saves can live with this is under "Not settled" in the [write-path design](../../design/echo-file-aperture-write-path.md#not-settled).

### What a staged handle reads that it did not stage

A staged handle reads back what it staged with `read()`. Two other ways of reading through it return the file's saved bytes. Both come from the fifth rule, which keeps staged bytes out of the page cache.

- **A private mapping of the handle** holds the saved bytes.
- **`copy_file_range` from the handle** copies the saved bytes. Measured on 2026-12-22 through a real mount: the mount refused the call and counted it, the kernel made the copy itself, and the sixteen bytes that arrived at the target were the source file's saved bytes, while a `read()` of the same source handle returned what it had staged. Which reads the kernel made for the copy was not looked at. `sendfile` and `splice` were not tried.

Neither shows one open the unsaved bytes of another, which is what the rule is for. Both let a program copy bytes out of its own handle that are not the ones it wrote, with no error. The bytes a `copy_file_range` writes are staged on the target's session like any other write.

### What a staged truncation does to another process

**A staged truncation to nothing ends another process that reads its private mapping of the file.** Measured on 2026-12-22 through a real mount, with a second process that mapped a file privately and read it. The first process then staged a truncation to nothing on its own open, by `ftruncate()` in one run and by opening with `O_TRUNC` in another. When the second process read its mapping again it was ended by `SIGBUS`. Nothing had been saved and the file it mapped was unchanged.

This is the one place found where a staged change reaches another open. A `>` redirection in a shell opens with `O_TRUNC`, so it takes nothing unusual to do it.

It lasts until something asks the mount for the length of the path. In a third run the first process made a `stat` of the path after the truncation, the mount answered with the saved length, and the second process then read the saved bytes through its mapping and ended normally.

Two things did not harm the second process. A staged write left it the saved bytes. So did a staged truncation to ten bytes: the file is shorter than a page, the mapped page was still inside the file, and the mapping held every saved byte. That last result was not what was expected, which was a page zeroed past the tenth byte.

Every fixture file fits in one page. A longer file was measured on the probe, where a truncation to ten bytes took a mapping's later pages. The probe also showed what causes the harm. For `ftruncate()` it is the mount's reply. For an open with `O_TRUNC` it is the kernel itself, because the mount asks for atomic `O_TRUNC`. See [Can a handle's staged state stay out of the kernel's state for the file](#can-a-handles-staged-state-stay-out-of-the-kernels-state-for-the-file).

### What the capability costs

It falls on every file of the mount, read or written. No `read()` is served from the page cache. No open can be mapped shared, a reader's included, so a tool that maps a file to read it gets `ENODEV`. A tool that maps it privately can be ended by another process's unsaved truncation, as above. And every use of a regular file's name is a lookup, because `fuser` gives a name and its attributes one lifetime. A mount without the capability pays none of it.

### Every close of a staged handle fails

`flush` is answered `EIO` for a staged handle, and the kernel sends a `flush` for every close of every copy of the descriptor. So `close()` fails for the writer, for a duplicate of its descriptor, and for the copy a spawned process inherits, which has nobody to tell. The session is not touched by any of them. It is discarded at `release`, when the last copy is closed. That is the honest reply while nothing is saved, and it is loud on purpose. #41 and [#42](https://github.com/flyingrobots/warp-drive/issues/42) replace it with a submission.

## What the kernel does around a staged write

Measured on 2026-12-22 for [#56](https://github.com/flyingrobots/warp-drive/issues/56), before any staging code was written. The [write-path design](../../design/echo-file-aperture-write-path.md#staging-before-admission) stages a handle's writes in memory, apart from every other open of the file, and the kernel decides how far that is possible. These are observations of the kernel. None of them is a test of WARP DRIVE.

The probe is `crates/warp-drive-fuse/tests/kernel_probe.rs`. It mounts a filesystem of its own inside the test process, with one file whose saved bytes never change. An open for writing gets a private copy of them. A write, or a truncation that names the handle, changes only that copy. A read or a `getattr` that names a handle with a copy is answered from the copy, and every other one from the saved bytes. So whatever a second open is shown that is not the saved bytes, the kernel gave it.

Each test printed what it saw before any assertion was written, and the assertions were then pinned to that. Guesses were made beforehand from reading the kernel's FUSE source, and four of them were wrong. A writer on the page cache does not read its own bytes back. `fstat` named its handle on the kernel the probe was written on. And a reader left on the page cache was not shown a writer's length as zero bytes, in either of two sequences built to show it. So this section records what was observed and does not say why the kernel does it.

It ran on Linux 7.2.12 under OrbStack, as root and as an ordinary user, and then forty more times as an ordinary user with every test in parallel. No run differed. CI's hosted runner then ran it on Linux 7.0.0-1024-azure, and every test passed there unchanged.

**The two kernels differ, and the first fourteen tests did not show it.** They printed what `fstat` of the writing open reported and asserted nothing about it. On Linux 7.2.12 `fstat` reached the probe as a `getattr` that named its handle, and reported the writer's own length. On Linux 7.0.0-1024-azure it reached the probe naming no handle, and reported the saved length. That is the second of the four guesses, which was right for the older kernel. The staging mount's own tests found it on 2026-12-22, when five of them failed in CI and passed locally. A fifteenth probe test now asserts it in a form that holds on both kernels. Every row of the table below was then read against its test's assertions, and each is asserted. What was wrong was that sentence of prose: it recorded a printed line from one kernel as a fact about the kernel.

| Observation | Test |
| --- | --- |
| An `open()` with `O_TRUNC` arrives as an `open` without the flag, followed by a `setattr` to size 0 that names no handle | `an_open_with_o_trunc_arrives_as_a_plain_open_and_a_setattr_that_names_no_handle` |
| When the filesystem asks for atomic `O_TRUNC`, the `open` carries the flag and no `setattr` follows | `with_atomic_o_trunc_the_open_carries_the_truncation_and_no_setattr_follows` |
| `ftruncate()` arrives as a `setattr` that names its handle | `ftruncate_arrives_as_a_setattr_that_names_its_handle` |
| With the page cache on every open, a reader that had read the file is shown bytes another open wrote and nobody saved | `with_the_page_cache_a_reader_is_shown_bytes_that_were_never_saved` |
| With the page cache on every open, the writer reads the saved bytes in place of its own once a later open has read the file, and its end is the saved length | `with_the_page_cache_a_writer_is_not_shown_its_own_bytes` |
| With direct I/O on the writing open alone, every `read()` returns its own open's bytes. While the kernel keeps attributes, the writer's end is the saved length once a reader has read the file | `with_direct_io_on_the_writer_alone_kept_attributes_hide_the_writers_own_length` |
| With no kept attributes, every `read()` returns its own open's bytes, `stat` of the path and `fstat` of a reader report the saved length, and the writer's end is its own. That holds with direct I/O on the writer alone and on every open | `with_no_kept_attributes_and_direct_io_on_the_writer_each_open_reads_its_own_bytes` |
| With direct I/O on the writing open, a reader's reads of four bytes stop at the saved end after the writer has written past it and asked for its own length | `with_direct_io_on_the_writer_small_reads_by_a_reader_stop_at_the_saved_end` |
| A seek to the end arrives as a `getattr` that names its handle, on both kernels. `fstat` arrives as a `getattr` that names its handle on Linux 7.2.12 and names none on Linux 7.0.0-1024-azure. `fstat` reports the handle's own length exactly when its `getattr` named the handle, and the saved length when it named none | `a_seek_to_the_end_names_its_handle_and_fstat_names_it_only_on_some_kernels` |
| An `O_APPEND` open and each of its writes carry the flag. The kernel chooses each write's offset, and the second append starts where the first ended | `an_append_carries_o_append_and_starts_where_the_kernel_puts_it` |
| After a `stat` of the path that the filesystem answers with the saved length, the second append arrives at the offset of the first | `after_a_stat_of_the_path_a_second_append_arrives_where_the_first_did` |
| A shared mapping of a file opened with direct I/O is refused with `ENODEV`, read-only on a reader's open and writable on a writer's | `a_shared_mapping_of_a_direct_io_open_is_refused_as_no_such_device` |
| A `read()` call on a direct I/O open arrives naming a lock owner. A read the kernel makes to fill its page cache, for a private mapping of the same open, names none | `a_read_call_names_a_lock_owner_and_a_read_for_the_page_cache_names_none` |
| With direct I/O on every open, a reader's private mapping is shown bytes another open wrote and nobody saved, when the reader mapped before the writer read through a mapping of its own. A mapping the reader makes afterwards holds the saved bytes | `a_private_mapping_is_shown_bytes_another_open_wrote_and_nobody_saved` |
| When every read that names no lock owner is answered with the saved bytes, no mapping holds anything else, the writer's own included, and the writer still reads its bytes back with `read()` | `saved_bytes_for_ownerless_reads_keep_unsaved_bytes_out_of_every_mapping` |

**What follows for a staging mount.** The design turns these into five rules: ask for atomic `O_TRUNC`, reply to every `open()` of a regular file with direct I/O, give the kernel no lifetime for attributes and answer a `getattr` for the handle it names, place an append at the end of the session's own bytes, and answer a read that names no lock owner with the saved bytes. Each rule is there because of a row above. The last row is the fifth rule tried out on the probe.

**A writable shared `mmap` is refused with `ENODEV`.** That is the errno #56 documents for `mmap` with `MAP_SHARED` and `PROT_WRITE` on a write handle. The kernel makes the refusal, because the open was answered with direct I/O. The adapter never sees the call and cannot count it.

**What is not shown.**

- Every test makes one call at a time. Nothing here shows what two opens see when their calls race.
- The probe has run on two kernels, both recent. Nothing older has been tried. CI runs it on whatever kernel the hosted runner has, and a kernel that behaves differently fails the test for the row it differs on, if the row is asserted. The `fstat` row was not, and the two kernels differed on it. Other things the probe prints and does not assert may differ too.
- The lock-owner observation is not a promise the FUSE interface makes. It is the one thing the fifth rule rests on.
- The tests in this section do not measure what a staged truncation does to a mapping another open holds. The staging mount's tests and the [next section](#can-a-handles-staged-state-stay-out-of-the-kernels-state-for-the-file) do, with a second process.
- The probe does not implement `fallocate` or `copy_file_range`. Both were first sent to a filesystem here by the staging mount's own tests, and [The staging capability](#the-staging-capability) records what came back.

**How `mmap` is called.** `mmap` is an `unsafe` function in `libc`, `rustix` and `memmap2`, and this workspace forbids `unsafe`. The probe uses `vmap`, whose calls to map a file are safe functions. It is a test-only dependency, MIT licensed, and its last release was in March 2024.

### Can a handle's staged state stay out of the kernel's state for the file

Measured on 2026-12-22 for [#66](https://github.com/flyingrobots/warp-drive/issues/66), on the probe. The staging mount lets one process's unsaved truncation end another process that maps the file. The question was whether any way of answering the kernel prevents that, and what it costs the handle that truncated.

**The answer.** With one node for a file, no: the kernel keeps one length for the node, a truncated handle is told its own end only by changing that length, and changing it takes the pages away from everyone who maps the file. With a node for each open, yes: every guarantee measured holds at once, and the file no longer looks like one file to a program that compares inode numbers or takes a lock.

Six ways of answering were measured. The first five give the file one node.

- **Own:** every question for a handle is answered with its own length. This is what the staging mount does.
- **Hide the truncation:** the truncation is answered with the saved length, and a later question for the handle with its own.
- **Never shorter:** a handle is told its own length when it is longer than the saved one, and the saved length otherwise.
- **Saved:** every question is answered with the saved length.
- **Never shorter, `O_TRUNC` by thread:** as "never shorter", and the mount does not ask for atomic `O_TRUNC`. The truncation then arrives as a call of its own that names no handle, and the mount takes it to be of the open that thread has just made.
- **A node for each open:** every lookup of the name is answered with a new node, and every question with the handle's own length.

| Surface | Own | Hide the truncation | Never shorter | Saved | Never shorter, `O_TRUNC` by thread | A node for each open |
| --- | --- | --- | --- | --- | --- | --- |
| `read()` returns each open its own bytes | yes | yes | yes | yes | yes | yes |
| `lseek(SEEK_END)` lands at the end of a truncated handle | yes | yes | no: the saved end | no: the saved end | no: the saved end | yes |
| `lseek(SEEK_END)` lands at the end of an extended handle | yes | yes | yes | no: the saved end | yes | yes |
| `fstat` reports a truncated handle's own length | where the kernel names the handle | where the kernel names the handle, and it then ends the process | no | no | no | yes |
| `stat` of the path reports the saved length | yes | yes | yes | yes | yes | yes |
| A `stat` of the path by another process leaves a truncated handle's end where it was | yes | yes | yes | yes | yes | yes |
| After two appends with nothing between, the second arrives after the first and the descriptor is at the handle's end | yes | yes | yes | yes | yes | yes |
| After two appends with a `stat` of the path between, the second arrives after the first and the descriptor is at the handle's end | no: it arrives at the offset of the first, and the descriptor is four bytes short | no | no | no | no | yes |
| A process that maps the file survives an `ftruncate()` to nothing | no | yes | yes | yes | yes | yes |
| It survives the truncated handle then seeking to its end | no | no | yes | yes | yes | yes |
| It survives an `open()` with `O_TRUNC` | no | no | no | no | yes | yes |

The `fstat` row comes from `fstat_tells_a_truncated_handle_what_the_reply_allows` for the four replies on one node and from `with_a_node_for_each_open_fstat_reports_the_handles_own_length` for the last column. The fifth column has the reply of the third.

| Observation | Test |
| --- | --- |
| Column "own" | `a_handles_own_length_ends_a_process_that_maps_the_file` |
| Column "hide the truncation" | `hiding_the_truncation_alone_ends_the_process_at_the_handles_next_seek` |
| Column "never shorter". No reply reaches an `open()` that carries `O_TRUNC` | `never_answering_a_shorter_length_keeps_the_process_except_from_atomic_o_trunc` |
| Column "saved" | `always_answering_the_saved_length_costs_an_extended_handle_its_end_too` |
| Column "never shorter, `O_TRUNC` by thread" | `with_atomic_o_trunc_declined_the_process_survives_every_truncation` |
| Column "a node for each open" | `a_node_for_each_open_keeps_every_guarantee_at_once` |
| With the truncation hidden, the process is ended exactly when `fstat` told the truncated handle its own length | `an_fstat_that_reports_a_truncated_handles_own_length_ends_the_process` |
| With a node for each open, `fstat` reports each handle's own length whether or not the kernel names the handle, because the node belongs to one open | `with_a_node_for_each_open_fstat_reports_the_handles_own_length` |
| The truncation of an open with `O_TRUNC` and a truncation by path both name no handle. A thread that truncates by the file's own path looks the name up first, so while names are not kept the mount does not take the one for the other | `a_truncation_with_no_handle_can_be_matched_to_its_open_by_thread` |
| A truncation of `/proc/PID/fd/N` by path looks no name up. Matching by thread gives it to the thread's newest open, which can be the wrong one | `a_truncation_through_proc_is_matched_to_the_wrong_open` |
| With a node for each open, two opens of one path report two inode numbers, a `stat` of the path reports a third, and both opens can hold an exclusive `flock` | `a_node_for_each_open_splits_the_files_identity_and_its_locks` |
| With a node for each open, an open descriptor's path in `/proc/PID/fd` reads `(deleted)` once another process has looked the name up | `with_a_node_for_each_open_a_descriptors_path_is_reported_deleted` |
| Opening `/proc/self/fd/N` looks no name up, so it shares that descriptor's node | `reopening_a_descriptor_through_proc_shares_its_node` |
| A process that maps the file through a shared node is ended by the other open's `ftruncate()` and by an open of the node with `O_TRUNC`. With the guard it survives both, and the second is refused with `ESTALE` | `a_shared_node_ends_the_process_unless_the_mount_guards_it` |
| With the guard, a truncated handle whose node is shared is told the saved end, by a seek and by `fstat` | `a_truncated_handle_on_a_guarded_shared_node_is_told_the_saved_end` |
| `fstat` tells a truncated handle its own length only where the reply allows it and the kernel names the handle | `fstat_tells_a_truncated_handle_what_the_reply_allows` |
| Opens by path that race with truncating ones are all granted, and each reads its own bytes | `racing_opens_by_path_are_all_granted_and_each_reads_its_own_bytes` |
| In a file of 196,608 bytes, a truncation to ten bytes leaves a mapping every byte of its first 4,096 and takes its last page | `a_truncation_inside_the_first_page_takes_the_later_pages_from_a_mapping` |

**One observer changes another.** With one node, a `stat` of the path moves where another process's next append leaves its descriptor, and gives a process back the mapping a truncation took. Both come from the same thing: the answer to one question replaces the length for everyone. With a node for each open neither happens, and another thing does: a `stat` by another process makes the kernel report an open descriptor's path as deleted.

**What a node for each open costs.** A file stops looking like one file. Two opens of a path report two inode numbers, and `stat` of the path reports a third, so a program that compares them to ask whether two names or descriptors are one file is told no. `fuser` forces that part: it takes the kernel's node number from the inode number in the reply, in 0.17.0 and on its main branch on 2026-12-22. The FUSE protocol carries the two separately, so a mount that could set both might report one inode number for every node. That was not tried. The kernel also reports an open descriptor's path in `/proc/PID/fd` as `(deleted)` once anyone has looked the name up again, so a program that recovers a path that way gets a wrong one. And `flock` between two opens stops excluding, because the kernel keeps those locks on the node. A FUSE filesystem can ask to be sent the locks, which was not tried either.

**A node can still be shared.** An open that looks no name up, such as one of `/proc/PID/fd/N`, gets the node that descriptor has. A process that maps the file through a shared node is ended by the other open's truncation, as with one node for the file. A mount can see this coming, because it is told of every open and release of a node. The guard that was measured has two rules: while a node has more than one open, never answer for it with less than the saved length, and refuse with `ESTALE` an open of it with `O_TRUNC`. With the guard the process kept the file in both cases. A handle whose node is shared is then told the saved end if it was truncated.

It ran on Linux 7.2.12 under OrbStack, as root and as an ordinary user, and twenty more times as an ordinary user with every test in parallel. No run differed. CI's hosted runner then ran it on Linux 7.0.0-1024-azure, and every measurement in the table was the same there. That kernel names no handle for `fstat`, so on it `fstat` told a truncated handle its own length only with a node for each open.

What is not shown:

- Calls that race, beyond one test: eight threads opened the path at once, half of them with `O_TRUNC`, a hundred times. Every open was granted and read its own bytes. Whether two racing opens can be given one node is not settled by that. The guard is what a mount would rely on if they can.
- What real programs do with an inode number that changes. Tools that compare them exist: `cp` to detect copying a file onto itself, editors when they save, and Git's index. None was run.
- Record locks (`fcntl`), change notification (`inotify`), and hard links, with a node for each open.
- What it costs the mount to hold a node for each lookup until the kernel forgets it.
- A shared mapping, which every column refuses because every open has direct I/O.
- An open whose thread the mount cannot see. In a container with another process namespace the mount may be told no thread for every caller. "`O_TRUNC` by thread" would then take them all for one thread, and could give one caller's truncation to another's open.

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

- Nothing is saved, on any mount. A mount with the staging capability holds a handle's basis and its staged bytes, and no method proposes them: there is no Intent and no Receipt. A writable mount without the capability refuses everything. See the [write-path design](../../design/echo-file-aperture-write-path.md) for what fills that in, starting with admission in [#41](https://github.com/flyingrobots/warp-drive/issues/41).
- A session records the basis its `open()` read and nothing compares it with anything yet. Two handles that stage different bytes for one file both keep them until they close, and neither is told the other exists. Telling them is what admission is for.
- The staging mount's tests make one system call at a time. The session's own lock is tested with two threads writing through one session, in `staging.rs`, without a mount. What two processes see when their calls race through the kernel is untested.
- The staging mount has run on two kernels: Linux 7.2.12 under OrbStack, as root and as an ordinary user, and Linux 7.0.0-1024-azure in CI, as an ordinary user. They differ in what `fstat` tells a staged handle, and in nothing else the tests assert. A kernel that sends a `read()` call with no lock owner would make a staged handle read the saved bytes back, and the tests for a handle reading its own bytes would fail there.
- On a kernel that sends `fstat` without the handle, a staged handle's `fstat` reports the saved length. See [What `fstat` tells a staged handle](#what-fstat-tells-a-staged-handle). On the probe, a node for each open made `fstat` right without the handle being named. The staging mount does not do that.
- `sendfile` and `splice` from a staged handle are untested. `copy_file_range` from one copies the saved bytes, and those two may do the same.
- A staged truncation to nothing ends another process that reads its private mapping of the file, until something stats the path. See [What a staged truncation does to another process](#what-a-staged-truncation-does-to-another-process). What can be done about it was measured on the probe: see [Can a handle's staged state stay out of the kernel's state for the file](#can-a-handles-staged-state-stay-out-of-the-kernels-state-for-the-file). The staging mount does none of it yet.
- A `write()` that crosses the 16 MiB limit in more than one request is a short write, and the request that would have crossed is refused whole. On both kernels a 2 MiB write that started 1 MiB below the limit returned 1,048,560 bytes, which left sixteen bytes of room unused. The mount is not told where a system call ends.
- The open of a file saved with more than 16 MiB is refused with `EFBIG`, and only the session's own refusal is tested, because no fixture file is that long.
- After an append that followed a `stat` of the path, a descriptor's position is short of the end of what its handle holds. The kernel sends such an append to the offset of the one before it and moves the descriptor from there. The bytes are held in order, and a `read()` from the position, or a seek relative to it, starts four bytes early after two four-byte appends. The mount cannot set a descriptor's position. Refusing the append was considered and rejected: it would fail an appending program whenever anything stats the path.
- A synchronous write is recognized by `O_SYNC` or `O_DSYNC` on the write request, and refused. A `pwritev2()` that asks for the same with `RWF_SYNC` or `RWF_DSYNC` on an ordinary open is untested, and it is not known whether its request says so.
- A write is placed at the end of its session only when the request carries `O_APPEND`. A `pwritev2()` with `RWF_APPEND` on a handle opened without `O_APPEND` is untested, and it is not known whether its request says it is an append.
- A session's 16 MiB limit is for each handle. Nothing limits how many handles a process opens, so nothing limits the memory a mount can be made to hold. [#46](https://github.com/flyingrobots/warp-drive/issues/46) moves staged bytes out of memory.
- A writable directory says `0755` and then refuses every entry change. A tool that asks `access()` first is told it may create a file there. No real editor has been run against a writable mount, with or without the capability. An editor that saves by writing a new file and renaming it over the old one is refused at the `create`. The first task that runs one is the stale-save demo, [#11](https://github.com/flyingrobots/warp-drive/issues/11).
- The write-path design's close rule submits a staged write at `flush`. A `flush` also arrives when a spawned child or a duplicated descriptor is closed, while the writer is still writing. On a staging mount each of those `flush` calls is answered `EIO` and the session is kept, which is tested for a duplicate. What a submission does with an early `flush` is #42. See "A `flush` is not the opener saying it is done" above.
- The two macOS-only refusals have never run. They compile on macOS and no gate mounts there.
- `opendir`'s no-validation behavior is only correct because the kernel is assumed to call `opendir()` only against inodes it already resolved via a prior `lookup()`. That assumption is unverified against a malicious or buggy FUSE client bypassing normal lookup order — not a concern for the read-only mount this describes today, but worth re-examining if this mount's threat model ever changes.
