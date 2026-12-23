<!-- SPDX-License-Identifier: Apache-2.0 OR LicenseRef-MIND-UCAL-1.0 -->
<!-- © James Ross Ω FLYING•ROBOTS <https://github.com/flyingrobots> -->

# The `fuser::Filesystem` method surface

**Status:** living reference, current as of `main`.
**Established by:** [`docs/gates/G1.md`](../../gates/G1.md) (the original
seven read-path methods). Extended by the 2026-07-22 backlog-crunch PR
(closing issue #23) to make every genuinely-silent `fuser` default
explicit. Extended on 2026-12-21 by [#38](https://github.com/flyingrobots/warp-drive/issues/38), the first G4a task to touch it: every write-adjacent method is overridden and has one documented reply. Extended on 2026-12-22 by [#56](https://github.com/flyingrobots/warp-drive/issues/56): a mount started with [the experimental staging capability](#the-staging-capability) grants an open for writing and stages what is written, and saves nothing. Extended the same day by [#41](https://github.com/flyingrobots/warp-drive/issues/41): a mount started with [the in-memory writes capability](#the-in-memory-writes-capability) saves at `fsync()`, and since [#42](https://github.com/flyingrobots/warp-drive/issues/42) at `close()`, for as long as the mount lasts.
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
| `release` | `reply.ok()`. On a read-only or a writable mount there is nothing to release, because `open()` allocates no per-handle state. With the staging capability it discards the write session of the handle, the locks of the open, and the node if nothing else has it. What the session staged is discarded too on a mount that saves nothing. A mount that saves keeps [a recovery record](../write-path-recovery/README.md#what-is-built) of what has no decision. | It has stopped. |
| `opendir` | `reply.opened(FileHandle(0), …)` unconditionally — mirrors `open()`'s pattern; existence/kind validation is `readdir()`'s job, not this method's. | A future gate that gives directory handles their own state (e.g. a cursor). |
| `releasedir` | `reply.ok()` — same rationale as `release`. | Same trigger as `opendir`. |
| `statfs` | Reports the real fixture node count (`FixtureTree::node_count()`) for `files`; `blocks`/`bfree`/`bavail` are genuinely `0` — there is no write path, so there truthfully is no free space. | G4a: once writes exist, `blocks`/`bfree`/`bavail` need real values instead of an honest zero. |

## Write-adjacent calls

Added by [#38](https://github.com/flyingrobots/warp-drive/issues/38). Every method that changes a file or a directory, or asks for one to be made durable, is overridden. Each counts its call in `/.warp/stats` and sends one fixed reply. On a mount with neither experimental capability none of them changes anything.

### Two kinds of mount

A mount is read-only unless it is started with `--writable` (`MountAccess::Writable` through `mount_tree_with`). Only the in-memory binary, `warp-drive-fuse`, has the flag. The Echo-backed binary calls `mount_tree` and is always read-only.

Two experimental flags give a mount more. [The staging capability](#the-staging-capability) stages and saves nothing. [The in-memory writes capability](#the-in-memory-writes-capability) stages and saves until the unmount. A mount with either is mounted, owned and permitted exactly as the Writable column says, and answers some calls from a write session. This section describes a mount with neither.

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

**What #56 and #41 replaced.** On a mount started with the staging capability, #56 replaced `open` for writing on a content file, `write`, and the part of `setattr` that truncates. `flush` and `fsync` on a staged handle return `EIO` there, because nothing can be saved. #41 added a second capability, on which `fsync` submits, and #42 made `flush` submit there too. The plain `--writable` mount this section describes was changed by neither, by the owner's ruling in [#68](https://github.com/flyingrobots/warp-drive/issues/68): it saves once the production compatibility question is decided. Every other row stays until a later gate supports the operation. [What the kernel does around a staged write](#what-the-kernel-does-around-a-staged-write) records what was measured first.

## The staging capability

Added by [#56](https://github.com/flyingrobots/warp-drive/issues/56) on 2026-12-22. It is experimental, and it saves nothing. It exists so that staging could be built and tested before Echo could decide a save. It stays beside [the in-memory writes capability](#the-in-memory-writes-capability), because it is where a rule about staging is tested with no save to confuse it.

A mount has the capability when it is started with `--experimental-staging-saves-nothing` beside `--writable`, or with `MountAccess::ExperimentalStagingSavesNothing` through `mount_tree_with`. The flag without `--writable` is a usage error, so a read-only mount cannot be asked to stage. The mount is a writable mount in every respect the table under [Two kinds of mount](#two-kinds-of-mount) lists: the same mount options, owner and modes. A mount started with `--writable` alone is not changed by anything in this section. It still refuses every open for writing.

### Write sessions

An `open()` for writing of a content file is granted and gets a **write session**: the file site and the basis that `open()` read, the bytes the handle holds, and whether a change has been staged on it. The file handle the mount gives the `open()` names the session. Descriptors duplicated from one `open()` share its handle, and so its session. Every `open()` gets a session of its own, two opens of one file included. An open for reading has no session and is given handle 0.

A session is **clean** until a `write()` or a truncation is staged on it, and **staged** from then on. A handle opened with `O_TRUNC` is staged from the start and holds no bytes. A truncation stages its handle whatever it changes, because whether the bytes differ is for the aperture to decide. A write of no bytes stages nothing. A refused change leaves the session exactly as it was, and clean if it was clean.

A session holds at most 16 MiB, `SESSION_BYTE_LIMIT` in `crates/warp-drive-fuse/src/staging.rs`. A file saved with more than that gets no session: an open of it for writing is refused with `EFBIG` unless it carries `O_TRUNC`, which starts from nothing. The limit is checked on each write request the kernel sends, and the kernel splits a large `write()` into several. So a `write()` that crosses the limit can be a short write and not a refusal: the requests before the refused one stay staged, and the call returns their bytes. Each session has a lock of its own. The calls on one session are therefore applied one at a time, and nothing that reads a session sees part of a write. Since #41 a save holds that lock while the aperture decides, and calls on other handles do not wait for it.

### What each call is answered with on a mount with the capability

| Call | Reply |
| --- | --- |
| `open` for writing, on a content file | Granted, with direct I/O and a new write session. With `O_TRUNC` the session starts staged and empty |
| `open` for writing, on a diagnostic file | `EACCES`. The kernel gives it to an ordinary user, because the file carries no write bit. Root passes that check and the mount gives the same errno |
| `open` for writing, on a directory | `EISDIR`, from the kernel |
| `open` for reading | Granted, with direct I/O and a handle of its own. No session |
| `open` for reading with `O_TRUNC` | `EOPNOTSUPP`. A read-only open has no session to stage the truncation on |
| `read` that names a lock owner, through a handle with a session | What the session holds |
| Every other `read` | The file's saved bytes |
| `getattr` about an open with a session | The length the session holds. The mount knows the open by the handle the call names or, when it names none, by the node: see [One node for each open](#one-node-for-each-open) |
| Every other `getattr`, and `lookup` | The saved length. A regular file is given no attribute lifetime, so the kernel asks every time |
| `write` | Staged on the handle's session. On an `O_APPEND` open it goes to the end of what the session holds, whatever offset the kernel sent. A gap past the end is zero bytes. `EFBIG` when it would end past the limit. `EIO`, staging nothing, for a write of any bytes on an open made with `O_SYNC` or `O_DSYNC`: it asks to be saved before it returns, and nothing is saved |
| `setattr` with a size and the handle of a session, which is what `ftruncate()` sends | Staged on that session: cut, or filled with zero bytes. `EFBIG` for a length past the limit. A time sent with it is ignored, because the mount keeps no times |
| Every other `setattr`, `truncate()` on a path included | `EOPNOTSUPP`, as on a writable mount |
| `flush` or `fsync`, on a staged handle | `EIO`. Nothing is saved, and the session keeps what it holds |
| `flush` or `fsync`, on a clean handle or one with no session | Success |
| `release` | The handle's session is discarded with whatever it staged, and so is every lock taken through the open |
| `flock()` and `fcntl()` locks | Kept by the mount, for the file. `EAGAIN` when another owner's lock excludes the one asked for, and `ENOLCK` when the caller asked to wait for it. See [Locks](#locks) |
| `forget` | The mount drops the node once no open of it is left |
| `open` with `O_TRUNC` of a node that is open already | `ESTALE`. A path is then looked up again and gets a node of its own, so only an open through `/proc/PID/fd` or `/dev/stdout` sees the error |
| `fallocate` | `EOPNOTSUPP`, as on a writable mount |
| `copy_file_range` | `EOPNOTSUPP` from the mount. The kernel then makes the copy with reads and writes, and the system call succeeds. See [below](#what-a-staged-handle-reads-that-it-did-not-stage) |
| `mmap`, shared | `ENODEV`, from the kernel, for every open of every file |
| `mmap`, private | The kernel grants it. The mapping holds the file's saved bytes, on any open, and no staged write shows in it. No staged truncation of another open reaches it: see [What a staged truncation does to another process](#what-a-staged-truncation-does-to-another-process) |

Every other call is answered as [the table for a writable mount](#what-each-call-is-answered-with) says. The counters in `/.warp/stats` go on counting each call the adapter is sent, staged or refused.

Each row has a test through a real mount in `crates/warp-drive-fuse/tests/staging.rs` or `staging_programs.rs`. The mount's own rules are also asserted without a mount, in `crates/warp-drive-fuse/src/staging.rs` for the session, `nodes.rs` for the nodes, `locks.rs` for the locks and `adapter_staging_tests.rs` for the adapter. The [test plan](test-plan.md) lists them from FUSEM-26.

### One node for each open

The kernel keeps one length and one append position for each **node**, which is what FUSE calls the object behind a name. A file with one node has one length for everyone who has it open, and that is how one open's unsaved truncation reached another process. The owner approved the way out on 2026-12-22, for this capability only. Whether a mount that saves uses it is [#68](https://github.com/flyingrobots/warp-drive/issues/68).

On a mount with the capability every `lookup` of a regular file is answered with a node number never given before. An open by path therefore has the kernel's length and append position to itself. The mount keeps a table from node number to file, in `crates/warp-drive-fuse/src/nodes.rs`, and every other part of it works on the file.

**A program still sees one inode number.** `fuser` takes the kernel's node number from the inode number in the reply to `lookup`, and from no other reply. The reply to `getattr` carries the file's own inode number. The attributes of a `lookup` have no lifetime here, so a `stat` or an `fstat` always asks again and is told that one. When the mount did not do this, `cp` refused to copy any file out of it: `cp` compares the file it looked up with the file it opened, and reported each one as "replaced while being copied".

**A node can be shared.** An open of `/proc/PID/fd/N` looks no name up and gets the node that descriptor has. While a node has more than one open, the kernel is never told a length shorter than the saved one, and an open of it with `O_TRUNC` is refused with `ESTALE`. A process that mapped the file through such a node before the truncation keeps its mapping. The price is paid by the open that truncated: until it is alone on the node again it reads nothing, which is right, and a seek to its end lands at the saved end, which is not.

**A node already cut short is not shared.** Once the kernel has been told a length shorter than the saved one, any further open of the node is refused with `ESTALE` until it is told a longer one. No reply to an open can correct the length the kernel holds. A review found that a process which opened `/proc/PID/fd/N` after the truncation and mapped it without asking for the length first was ended by `SIGBUS`. An open by path gets a node of its own and is not refused for this. On a mount that saves it can be refused when a save comes between its lookup and its open: see [What this mount does not promise](#what-this-mount-does-not-promise).

**A node goes away.** The mount drops it when the kernel has forgotten every lookup of it and released every open. After 8,003 lookups and 2,000 opens of one file the mount held two nodes. With a hundred files open it held 101, and two again after they closed. `/.warp/stats` reports the number as `kernel_node_count`, on this kind of mount only. Nothing limits how many a process can hold by keeping files open.

### Locks

The kernel would keep `flock()` and `fcntl()` locks on the node, and two programs would each be told they hold an exclusive lock. So the mount asks to be sent both kinds, and keeps them for the file, in `crates/warp-drive-fuse/src/locks.rs`. An exclusive lock taken through one open excludes every other open of the file, in the same process or another. Nobody is told they hold one of these locks when it excludes nobody.

**A lease is the exception, and nothing the mount replies prevents it.** `fcntl(F_SETLEASE)` asks the kernel to say when another process opens the file. The kernel keeps leases on the node and sends the mount nothing. So a write lease is granted, a competing open is granted too, and the holder is told nothing. A read lease is granted beside an open writer. On an ordinary file the competing open gets `EAGAIN`, the holder is told, and the read lease is refused. A test runs one probe on both, `tests/programs/file_lease.py`. The owner accepted this on 2026-12-22 for the two experimental capabilities only. The test shows that the limitation is understood. It does not show that a mount that saves for good may have it, which is [#72](https://github.com/flyingrobots/warp-drive/issues/72). A server that holds each node open for writing would have the kernel refuse every lease. That was measured on a filesystem of its own and is not built here: see [refusing a lease](../../research/speculation-scope.md#f-refusing-a-lease).

Two things differ from an ordinary Linux filesystem.

- **A caller that would have to wait is refused**, with `ENOLCK`. That includes `flock FILE COMMAND` without `-n`, and `flock -w`. The mount could hold the reply until the lock comes free. A process waiting for that reply could not then be interrupted, because `fuser` answers the kernel's `FUSE_INTERRUPT` with `ENOSYS`. A lock that is free is given at once, whether or not the caller would have waited.
- **`flock()` and `fcntl()` locks exclude each other.** On Linux they are independent. `fuser` reads the flag that tells them apart and does not pass it on. The mount errs toward refusing.

A `flock()` lock and a lock of an open file description (`F_OFD_SETLK`) end with their open, also when another open shares its node. The kernel names no owner for the second when its open goes away. The mount gives every open a handle of its own and ends what was taken through it.

### What real programs do

Run on 2026-12-22 against a mount with the capability. The saved bytes were unchanged after each. The first table is about identity, which is what a node for each open puts at risk.

| Program | What it did |
| --- | --- |
| `cp FILE FILE` | Said the two are the same file, and wrote nothing |
| `cp` out of the mount | Copied the file whole |
| `cp` onto a file of the mount | Wrote, then reported "failed to close" and failed |
| `git diff-files`, `git diff`, `git status`, with the repository outside the mount | Reported no change, also while another open held an unsaved one |
| `vim`, saving | Found that the file was still the one it opened. Then said "Close failed" and exited with an error |
| `vim`, watching for outside changes | Found none when another open staged a truncation while Vim had the file open. It found a change to an ordinary file made the same way |
| `flock -n` in a second process | Kept out while the lock was held, and let in after |
| `sh`, writing to an inherited descriptor | Staged on the session of the open it inherited |

These refusals come from operations the mount does not support, and say nothing about identity.

| Program | What it met |
| --- | --- |
| `sed -i` | Cannot create its temporary file. No mount here creates files |
| `flock` without `-n` on a held lock, and `flock -w` | "No locks available", as above |
| `echo > /dev/stdout`, with standard output a file of the mount | "Stale file handle": the `O_TRUNC` of a shared node, as above. `echo >> /dev/stdout` is granted, unless what the descriptor staged is shorter than the saved file |

`sed -i` and `/dev/stdout` were run by hand. A test makes the same open as `> /dev/stdout`. The rest are in `staging_programs.rs`. A shell's `echo > FILE` exits with success although nothing is saved, because the shell does not check what `close()` returns.

### What is still asked of `fuser`

No fork or change of the dependency has been made. These would remove what is left.

1. **Say whether a lock request is `flock()` or `fcntl()`.** The kernel sends `FUSE_LK_FLOCK`. `setlk` and `getlk` do not receive it.
2. **Deliver `FUSE_INTERRUPT`,** so that a mount can let a caller wait for a lock and still be killed.
3. **Let a reply to `lookup` carry a node number apart from the inode number.** The mount does without it, by giving entry attributes no lifetime. A program that asks `statx` not to synchronize (`AT_STATX_DONT_SYNC`) is shown the node number, and a test pins that.

### The five rules, as built

The [write-path design](../../design/echo-file-aperture-write-path.md#staging-before-admission) drew five rules from [what the kernel does](#what-the-kernel-does-around-a-staged-write). Each is one place in `crates/warp-drive-fuse/src/adapter.rs`.

1. `init` asks the kernel for atomic `O_TRUNC`. A kernel that does not offer it fails the mount.
2. `open_file` answers every open with direct I/O.
3. `ttl` gives a regular file no attribute lifetime. `attr_of_node` answers a `getattr` for the handle it names, or for the one open of its node.
4. `stage_write` places a write on an `O_APPEND` open at the end of the session.
5. `staged_read` serves a session only to a read that names a lock owner.

### What `fstat` tells a staged handle

Its own length, on both kernels measured. A seek to the end tells it the same.

Linux 7.2.12 names the handle in the `getattr` an `fstat` sends. Linux 7.0.0-1024-azure, the kernel of CI's hosted runner, names none. The node says which open is asking, because it has only one, so the mount does not need the handle.

One case is left. While a node is shared, a truncated handle is told the saved end by both, and on a kernel that names no handle an extended one is told the saved length by `fstat`.

Before each open had a node of its own, `fstat` on the second kernel told a staged handle the saved length. The owner had accepted that for experimental staging on 2026-12-22. It is no longer needed. `kernel_probe.rs` still asserts that with one node `fstat` reports the handle's own length exactly when its request named the handle.

### What a staged handle reads that it did not stage

A staged handle reads back what it staged with `read()`. Two other ways of reading through it return the file's saved bytes. Both come from the fifth rule, which keeps staged bytes out of the page cache.

- **A private mapping of the handle** holds the saved bytes.
- **`copy_file_range` from the handle** copies the saved bytes. Measured on 2026-12-22 through a real mount: the mount refused the call and counted it, the kernel made the copy itself, and the sixteen bytes that arrived at the target were the source file's saved bytes, while a `read()` of the same source handle returned what it had staged. Which reads the kernel made for the copy was not looked at. `sendfile` and `splice` were not tried.

Neither shows one open the unsaved bytes of another, which is what the rule is for. Both let a program copy bytes out of its own handle that are not the ones it wrote, with no error. The bytes a `copy_file_range` writes are staged on the target's session like any other write.

### What a staged truncation does to another process

Nothing. One open stages a truncation to nothing, by `ftruncate()` or by opening with `O_TRUNC`, and a second process that has the file mapped privately still reads every saved byte. That holds when the second process opened the path, and when it opened the writer's own descriptor through `/proc/PID/fd`.

It was not always so. When a file had one node for every open, each of those truncations ended the second process with `SIGBUS` the next time it read its mapping, although nothing had been saved. A shell's `>` was enough. The owner ruled that out on 2026-12-22: "A staged change must not invalidate an unrelated reader's existing mapping of committed content." The probe keeps the failing behavior as a measurement, and the mount's tests for it are now regression tests.

Every fixture file fits in one page. A longer file was measured only on the probe. The probe also showed what caused the harm, and that a node for each open removes it: see [Can a handle's staged state stay out of the kernel's state for the file](#can-a-handles-staged-state-stay-out-of-the-kernels-state-for-the-file).

### What the capability costs

It falls on every file of the mount, read or written. No `read()` is served from the page cache. No open can be mapped shared, a reader's included, so a tool that maps a file to read it gets `ENODEV`. And every use of a regular file's name is a lookup, because `fuser` gives a name and its attributes one lifetime. A mount without the capability pays none of it.

### Every close of a staged handle fails

`flush` is answered `EIO` for a staged handle, and the kernel sends a `flush` for every close of every copy of the descriptor. So `close()` fails for the writer, for a duplicate of its descriptor, and for the copy a spawned process inherits, which has nobody to tell. The session is not touched by any of them. It is discarded at `release`, when the last copy is closed. That is the honest reply while nothing is saved, and it is loud on purpose. On a mount that saves, the same calls save: see [What a save is answered with](#what-a-save-is-answered-with).

## The in-memory writes capability

Added by [#41](https://github.com/flyingrobots/warp-drive/issues/41) on 2026-12-22. It is experimental, and what it saves is gone when the mount ends. It exists to show the write path deciding between two writers, which is G4a.

A mount has it when it is started with `--experimental-in-memory-writes`, or with `MountAccess::ExperimentalInMemoryWrites` through `mount_tree_with`. The flag stands alone. Beside `--writable` or the staging flag it is a usage error, so nobody reaches it by asking for an ordinary writable mount. The owner ruled for that on 2026-12-22 in [#68](https://github.com/flyingrobots/warp-drive/issues/68):

| Mount | Stages | Admits | Durable | A lease may exclude nobody |
| --- | --- | --- | --- | --- |
| Read-only | No | No | — | No |
| `--writable` | No | No | — | No |
| `--writable --experimental-staging-saves-nothing` | Yes | No | No | Yes |
| `--experimental-in-memory-writes` | Yes | Yes | No | Yes |
| Production writable, not built | Yes | Yes | Yes | No |

Everything under [The staging capability](#the-staging-capability) holds here too, except what this section says.

### What a save is answered with

`fsync()`, `fdatasync()` or `close()` of a staged handle proposes the handle's bytes to Echo's in-memory file aperture, on the basis the handle read at `open()`.

| What the aperture decides | The call returns | The handle afterwards |
| --- | --- | --- |
| Committed | Success | Clean, on what it saved. It can save again |
| Unchanged, because the bytes are the ones saved | Success | Clean. No other writer is made stale |
| Obstructed, stale basis | `ESTALE` | Finished. Every later write, truncation, `fsync()` and `close()` is `ESTALE`, and nothing more is proposed. `read()` still returns what it staged. Opening the file again starts over |
| Obstructed, permission | `EACCES` | Open, with its bytes. Nothing is proposed again until something more is staged |
| Obstructed, footprint conflict | `EBUSY` | The same |
| Obstructed, unresolved site | `ENXIO` | The same |
| Obstructed, unknown basis or missing evidence | `ENODATA` | The same |
| Nothing. The content is longer than it holds in one file, and the mount does not ask | `EFBIG` | Open, with its bytes. A shorter file can be saved |
| No decision, or that it has forgotten the operation | `EIO` | Uncertain. It takes no change. The next `fsync()` or `close()` sends the same proposal under the same operation ID |
| Any obstruction, to that second sending | `EIO` | Unresolved. The mount does not know what became of the first. Nothing more is sent, and no change is taken |
| Nothing. The mount has too many unsettled saves and does not ask | `ENOSPC` | Open, with its bytes. It takes changes, and the next `fsync()` or `close()` tries again |

Every refusal in the table leaves [a recovery record](../write-path-recovery/README.md#what-is-built) before the call returns ([#46](https://github.com/flyingrobots/warp-drive/issues/46)). The last four rows leave one when the last copy of the descriptor is closed.

A mount numbers its saves in one session of the aperture, and acknowledges those it is finished with. It is never finished with one that got no decision. The aperture takes numbers up to 64 past the last one acknowledged, so the last row begins when 63 more have followed such a save. Content that is longer than the limit the mount was told takes no number and does not count. If an aperture turns content away as too long without having stated that limit, a first submission returns `EFBIG` and does count, because its number got no decision. To a retry the same answer returns `EIO`, and the handle stays uncertain. Starting the mount again gives a new session and loses everything saved, and it is not how a durable mount will recover: see [Reconciling an uncertain operation](../../design/echo-file-aperture-write-path.md#reconciling-an-uncertain-operation). An `ENOSPC` from `fsync()` or `close()` is this. From a `write()`, an `ftruncate()` or an open it is the room below, except on an `O_SYNC` descriptor, whose `write()` can return either.

The mount sets room aside for that record before it takes a change. A `write()`, an `ftruncate()` or an open with `O_TRUNC` that finds no room fails with `ENOSPC` and stages nothing. Only an unmount frees a record, and it destroys all of them.

The in-memory aperture as the mount uses it is expected to give only the first three. The rest are tested in `src/staging_save_tests.rs`, over an aperture that is told what to answer, and the errno of each row in `src/adapter_staging_tests.rs`. The errnos of the middle rows are this mount's choice. `EINVAL`, `EROFS` and `ENOTSUP` were passed over because programs ignore those from `fsync()`, taking them for a file that cannot be synchronized.

- **`O_SYNC` and `O_DSYNC`.** Each write request on such a descriptor is staged and then saved before it is answered, and returns what `fsync()` would. A `write()` large enough for the kernel to split is therefore several saves.
- **One staged state is one save.** An `fsync()` or `close()` that finds nothing staged since the last decision proposes nothing. It returns success on a clean handle and the refusal again on a refused one. So a program that synchronizes and closes saves once.
- **A `close()` of any copy of a descriptor saves what is staged then** ([#42](https://github.com/flyingrobots/warp-drive/issues/42)). A program that spawns a child between two writes saves the half it had written, and then the rest. Everyone who opens the file in between reads the half.

### What a shell's `>` does

`command > file` is two saves: the empty file, when the shell closes the descriptor it opened, and then the content. The middle state can be read, and another writer can save in it. Measured on 2026-12-22 through real mounts, with `{ read -r line < fifo; echo "$line"; } > file` for a builtin and `cat fifo > file` for an external command, in `bash` and in `dash`, which gave the same results:

| Another writer saves between the two | Command | Exit status | The file holds | Proposals |
| --- | --- | --- | --- | --- |
| No | builtin or `cat` | 0 | the command's output | 2, both committed |
| Yes | builtin | **0** | the other writer's bytes | the shell's second is refused as stale |
| Yes | GNU `cat` (Debian 12) | 1 | the other writer's bytes | the same |
| Yes | uutils `cat` 0.10.0 (Ubuntu 26.04) | **0** | the other writer's bytes | the same |

The second and fourth rows are silent failures, and the mount cannot prevent them. The shell closes the file inside `dup2()`, which does not pass on what that close returned. An external command learns of the refusal only if it checks what closing its own output returned. GNU `cat` does. The uutils `cat` does not, and it is the default on Ubuntu 26.04. The refused bytes are lost today. Keeping them is [#46](https://github.com/flyingrobots/warp-drive/issues/46).

`/.warp/stats` counts proposals and each kind of decision, on this kind of mount only. See [the diagnostics topic](../dotwarp-diagnostics/README.md#warpstats).

### What an open reads when someone else saves

What it read before. The owner ruled for a live namespace with coherent opens on 2026-12-22 ([#29](https://github.com/flyingrobots/warp-drive/issues/29)): a new open reads the file as it is saved now, and an open that exists keeps its reading.

The mount keeps that reading on the kernel's node and not on the handle, because the kernel has one page cache for each node. The first open of a node fixes what the node shows, and it shows that until every open of it is released. So a reader's `read()`, its `fstat()` and the pages of its mapping that it has not touched yet all stay with one version of the file, also when the file was since saved shorter. A mapping that followed the save would end the process.

A save through the only open of a node moves the node on, so the writer's later mappings show what it saved. When the node has another open, it is not moved.

`/proc/PID/fd/N` opens the same node again. When the node shows a version that is no longer the saved one, that open is refused with `ESTALE`, because it would be given old bytes as if they were current. An open by path is never refused for this. It gets a node of its own.

### What this mount does not promise

G4a's gate record has to carry these. Each differs from what a program may expect of an ordinary Linux filesystem.

- **A shell's `>` can lose its output and exit with success,** when another writer saves in the middle of it. It happens with every builtin, and with every command that does not check what `close()` returns. See [What a shell's `>` does](#what-a-shells--does).
- **A save lasts until the unmount.** `fsync()` says that the change was decided and that others can read it. It does not say that it is on a disk.
- **A file lease excludes nobody.** `fcntl(F_SETLEASE)` succeeds, a competing open is granted, and the holder is not told. Here the file under the lease can change. The owner accepted that for the two experimental capabilities and for no other mount.
- **The modification time never changes.** A program that looks for changes by time, or by time and length, misses a save that keeps the length. Git and build tools do that.
- **An open does not follow the file.** `tail -f` and any program that keeps a file open to see it grow will not. On an ordinary filesystem it would.
- **Two writers do not interleave.** The second to save is refused, where an ordinary filesystem would let the last write win.
- **A program that saves by writing a new file and renaming it** is refused at the create. Most editors do that, some of the time.
- **`truncate()` on a path is refused.** `ftruncate()` and `O_TRUNC` are not.
- **A staged handle's private mapping and `copy_file_range` from it give the bytes it read at `open()`** or last saved, and not what it has staged. A mapping page the writer read before its save stays old until it maps the file again. A page it had not read yet comes from what was saved, so that one mapping can hold parts of both.
- **A writer can copy older bytes from its own handle after a successful save,** with no error. `copy_file_range` and `sendfile` read the kernel's page cache. A page they read while a change was staged stays there through the save, until the writer maps the file. The writer's `read()` and every other open have the saved bytes. Programs that copy a file they opened by path are not affected.
- **A writer that maps staged content longer than the saved file is ended by `SIGBUS`** when it touches a page past the saved end. After the save it has to ask for the length, with `fstat` for example, before it maps again. Reading the page made the kernel take the saved length for the file, and nothing in the reply to `fsync()` corrects that. A process that opens the file later is not affected, because the kernel asks for the length before each open.
- **A writer that shares its node is not shown its own save by the kernel** while the other open lasts. Only `/proc/PID/fd/N` gives two opens one node. `read()` gives the writer what it saved, and its new mappings, its copies and, after a save that made the file shorter, its `fstat` give the older version. Closing the other open ends that.
- **An open by path can fail with `ESTALE`** when the file is saved longer between the kernel's lookup and its open, twice in a row. In a review 12 of about 10,600 opens did, against a writer that saved in a tight loop. Trying again succeeds.
- **A synchronous append that is refused stays staged.** A program that answers the failure of an `O_APPEND` and `O_SYNC` write by writing the same bytes again has staged them twice.
- **No shared `mmap`,** no waiting for a lock, and no `read()` from the page cache, as on a staging mount.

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

Measured on 2026-12-22 for [#66](https://github.com/flyingrobots/warp-drive/issues/66), on the probe. The staging mount then let one process's unsaved truncation end another process that maps the file. The question was whether any way of answering the kernel prevents that, and what it costs the handle that truncated.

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

**What a node for each open costs.** On the probe a file stopped looking like one file. Two opens of a path reported two inode numbers and a `stat` of the path a third, `flock` between two opens stopped excluding, and an open descriptor's path in `/proc/PID/fd` read `(deleted)` once anyone had looked the name up again. The staging mount pays only the last. It reports the file's own inode number from `getattr`, which the probe did not try, and it keeps the locks itself: see [One node for each open](#one-node-for-each-open).

**A node can still be shared.** An open that looks no name up, such as one of `/proc/PID/fd/N`, gets the node that descriptor has. A process that maps the file through a shared node is ended by the other open's truncation, as with one node for the file. A mount can see this coming, because it is told of every open and release of a node. The guard that was measured has two rules: while a node has more than one open, never answer for it with less than the saved length, and refuse with `ESTALE` an open of it with `O_TRUNC`. With the guard the process kept the file in both cases. A handle whose node is shared is then told the saved end if it was truncated.

It ran on Linux 7.2.12 under OrbStack, as root and as an ordinary user, and twenty more times as an ordinary user with every test in parallel. No run differed. CI's hosted runner then ran it on Linux 7.0.0-1024-azure, and every measurement in the table was the same there. That kernel names no handle for `fstat`, so on it `fstat` told a truncated handle its own length only with a node for each open.

What is not shown:

- Calls that race, beyond one test: eight threads opened the path at once, half of them with `O_TRUNC`, a hundred times. Every open was granted and read its own bytes. Whether two racing opens can be given one node is not settled by that. The guard is what a mount would rely on if they can.
- Change notification (`inotify`) and hard links, with a node for each open.
- A shared mapping, which every column refuses because every open has direct I/O.
- An open whose thread the mount cannot see. In a container with another process namespace the mount may be told no thread for every caller. "`O_TRUNC` by thread" would then take them all for one thread, and could give one caller's truncation to another's open.

## Not overridden — `fuser`'s own default applies

Everything else falls through to `fuser::Filesystem`'s default
implementation (`fuser` 0.17.0). Checked directly against `fuser`'s
source rather than assumed, because an earlier bad-code card assumed most
of these were silent no-ops and that assumption was stale. None of them changes a file or a directory:

- **Already explicit `ENOSYS` + a `warn!` log by default**, so nothing
  silent is happening: `getxattr`, `listxattr`, `access`, `readdirplus`,
  `lseek`, the `ioctl`/`poll`/`bmap` family, and on macOS
  `getxtimes`. The kernel turns the `ENOSYS` from `getxattr` and
  `listxattr` into `EOPNOTSUPP`, which matches the reply of `setxattr`
  and `removexattr`.
- **`batch_forget`** calls `forget` for each node in it. `forget` is overridden: it does nothing on a mount without the staging capability, whose nodes live as long as the mount, and has no reply to send either way.

## Known gaps

- Nothing outlives the mount, and only a mount with [the in-memory writes capability](#the-in-memory-writes-capability) saves at all. What programs can get wrong there is under [What this mount does not promise](#what-this-mount-does-not-promise). There is no receipt to read yet ([#43](https://github.com/flyingrobots/warp-drive/issues/43)), and a refused change is lost when its handle closes ([#46](https://github.com/flyingrobots/warp-drive/issues/46)).
- The staging mount's tests make one system call at a time. The session's own lock is tested with two threads writing through one session, in `staging.rs`, without a mount. What two processes see when their calls race through the kernel is untested.
- The staging mount has run on two kernels: Linux 7.2.12 under OrbStack, as root and as an ordinary user, and Linux 7.0.0-1024-azure in CI, as an ordinary user. A kernel that sends a `read()` call with no lock owner would make a staged handle read the saved bytes back, and the tests for a handle reading its own bytes would fail there.
- Nothing limits how many nodes a mount holds while files are open. See [One node for each open](#one-node-for-each-open).
- While a node is shared, through `/proc/PID/fd`, an open that truncated is told the saved end. An open that shares the node of a handle that had already truncated it was not measured with a mapping: the kernel's length for the node is short until something asks for it again.
- The path of an open descriptor in `/proc/PID/fd` reads `(deleted)` once anyone looks the name up again. A program that recovers a path that way gets a wrong one.
- A caller cannot wait for a lock, and `flock()` and `fcntl()` locks exclude each other. See [Locks](#locks).
- `sendfile` and `splice` from a staged handle are untested. `copy_file_range` from one copies the saved bytes, and those two may do the same.
- A `write()` that crosses the 16 MiB limit in more than one request is a short write, and the request that would have crossed is refused whole. On both kernels a 2 MiB write that started 1 MiB below the limit returned 1,048,560 bytes, which left sixteen bytes of room unused. The mount is not told where a system call ends.
- The open of a file saved with more than 16 MiB is refused with `EFBIG`, and only the session's own refusal is tested, because no fixture file is that long.
- A synchronous write is recognized by `O_SYNC` or `O_DSYNC` on the write request, and refused. A `pwritev2()` that asks for the same with `RWF_SYNC` or `RWF_DSYNC` on an ordinary open is untested, and it is not known whether its request says so.
- A write is placed at the end of its session only when the request carries `O_APPEND`. A `pwritev2()` with `RWF_APPEND` on a handle opened without `O_APPEND` is untested, and it is not known whether its request says it is an append.
- A session's 16 MiB limit is for each handle. Nothing limits how many handles a process opens, so nothing limits the memory a mount can be made to hold. [#46](https://github.com/flyingrobots/warp-drive/issues/46) moves staged bytes out of memory.
- A writable directory says `0755` and then refuses every entry change. A tool that asks `access()` first is told it may create a file there. Vim has been run against a mount with the capability, saving in place, and no editor against one without it. An editor that saves by writing a new file and renaming it over the old one is refused at the `create`. The first task that runs one is the stale-save demo, [#11](https://github.com/flyingrobots/warp-drive/issues/11).
- The write-path design's close rule submits a staged write at `flush`. A `flush` also arrives when a spawned child or a duplicated descriptor is closed, while the writer is still writing. On a staging mount each of those `flush` calls is answered `EIO` and the session is kept, which is tested for a duplicate. On a mount that saves, each one saves what is staged, which is tested for a duplicate, a spawned child and two shells. See "A `flush` is not the opener saying it is done" above.
- The two macOS-only refusals have never run. They compile on macOS and no gate mounts there.
- `opendir`'s no-validation behavior is only correct because the kernel is assumed to call `opendir()` only against inodes it already resolved via a prior `lookup()`. That assumption is unverified against a malicious or buggy FUSE client bypassing normal lookup order — not a concern for the read-only mount this describes today, but worth re-examining if this mount's threat model ever changes.
