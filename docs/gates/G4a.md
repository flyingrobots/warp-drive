<!-- SPDX-License-Identifier: Apache-2.0 OR LicenseRef-MIND-UCAL-1.0 -->
<!-- © James Ross Ω FLYING•ROBOTS <https://github.com/flyingrobots> -->

# Gate G4a - Two writers, one admitted save, a receipt for each

**Status:** PASS, on a volatile and explicitly experimental mount

**Date:** 2026-12-22

**Branch:** `main`

**WARP DRIVE validated commit:** `250b747d8b5c`

**Echo contract commit:** `c9e54e578189`, the crate `echo-file-aperture`. No Echo runtime takes part.

**Runner:** the repository's `Dockerfile` (`rust:1.100.1-bookworm`), as root, on Linux 7.2.12 under OrbStack. CI ran the same command on the same commit: [run 51165862097](https://github.com/flyingrobots/warp-drive/actions/runs/51165862097).

**Command:**

```sh
cargo xtask acceptance --gate g4a --runtime in-memory
```

**Result:** 78 / 78 assertions passed.

## Gate condition

Two writers. One file. One admitted future. One obstructed alternative. Receipts for both.

G4a passes when a save through the mount is decided by Echo's file aperture: a save on the basis its handle read commits, a save on a stale basis is refused and changes nothing, and `/.warp/intents/last` reports each decision. It is shown over the aperture's in-memory implementation.

**It passed on a mount that keeps nothing.** The mount is started with `--experimental-in-memory-writes`. Every save on it is gone at the unmount. This gate shows nothing about a production writable mount. What such a mount must keep is decided in [#72](https://github.com/flyingrobots/warp-drive/issues/72), and until then `--writable` refuses every open for writing, which this gate also asserts.

## What G4a proves

1. A save on a valid basis commits, by `fsync()` and by a `close()` without one, and the next open reads it.
2. A save on a stale basis is refused with `ESTALE`, from `fsync()` and from `close()`, and the file is unchanged. The refused handle takes no further change and still reads its own bytes.
3. The receipt names the decision, the operation, the site, the bases and the digests. For a refusal it names the obstruction, which is not the errno.
4. Every identifier that a runtime would supply is present and marked unavailable. Nothing is made up.
5. A handle that staged nothing proposes nothing, and leaves the receipt byte for byte as it was.
6. A save to one file leaves a handle of another file valid.
7. Creating, removing, renaming and linking a name, changing a mode, and truncating by path are each refused with `EOPNOTSUPP`.
8. The gate tests the basis. Over a mount changed to claim the current basis for every save, the same command fails 14 of the 78 assertions. The transcript of that run is in [#81](https://github.com/flyingrobots/warp-drive/pull/81).

## What G4a does not prove

1. **The Echo runtime.** The decisions come from the contract's in-memory implementation. Admission by a runtime, with a log and real commit identifiers, is G4b ([#21](https://github.com/flyingrobots/warp-drive/issues/21)).
2. **Durability.** No save survives the unmount.
3. **Recovery.** The bytes of a refused save are lost when its handle is released. Keeping them blocks G4b ([#46](https://github.com/flyingrobots/warp-drive/issues/46)).
4. **macOS.** No gate runs there.
5. **An ordinary editor's save,** with its temporary file and rename ([#11](https://github.com/flyingrobots/warp-drive/issues/11)).
6. **An obstruction other than a stale basis, or a lost answer, through a mount.** The in-memory aperture gives neither to a mounted writer. Tests of the session and of the receipt cover them without a mount.
7. **Calls that race through the kernel.** The mount serves one call at a time. The session's lock is tested with racing threads, without a mount.

## Filesystem guarantees this mount does not keep

Each differs from what a program may expect of an ordinary Linux filesystem. The [method surface topic](../topics/fuse-method-surface/README.md#what-this-mount-does-not-promise) explains each one. The tests are in `crates/warp-drive-fuse/tests/`.

| What is not kept | Shown by |
| --- | --- |
| **A file lease excludes nobody.** It is granted, a competing open is granted too, and the holder is not told, while the file under it can change. The owner accepted this for the experimental mounts only. | `saving.rs`: `a_file_lease_excludes_nobody_although_the_file_can_change` |
| A shell's `>` can lose its output and exit with success, when another writer saves in the middle of it. Every shell builtin does, and so does any command that does not check its `close()`, such as the `cat` of Ubuntu 26.04. | `saving.rs`: `a_shell_redirection_can_succeed_although_its_content_was_refused` |
| `fsync()` does not mean that a save is on a disk. | By construction. No test |
| The modification time never changes, so a program that looks for changes by time misses them. | `saving.rs`: `a_save_does_not_change_the_modification_time` |
| An open does not follow the file. It keeps what it read. | `saving.rs`: `an_open_made_before_a_save_keeps_what_it_read` |
| The last write does not win. The second writer is refused. | This gate |
| A program that saves by a new file and a rename is refused. | This gate, for the create and the rename |
| `truncate()` by path is refused. | This gate |
| A staged handle's private mapping shows the bytes it read, or last saved, and not what it staged. A page read before a save stays old until the file is mapped again. | `staging.rs`: `a_private_mapping_of_any_open_holds_the_saved_bytes`. `saving.rs`: `a_mapping_a_writer_read_before_its_save_stays_old_until_it_maps_again` |
| A writer can copy older bytes from its own handle after a successful save, with no error. | `saving.rs`: `a_page_copied_while_staged_is_copied_again_after_the_save` |
| A writer that maps staged content longer than the saved file is ended by `SIGBUS` past the saved end. | Observed. No test |
| A writer that shares its kernel node with another open is not shown its own save by its mappings and copies, until that open closes. | `saving.rs`: `a_writer_catches_up_when_the_other_open_of_its_node_is_closed` |
| An open by path can fail with `ESTALE` when the file is saved longer twice in a row between lookup and open. | Observed in review, 12 of about 10,600 opens. No test |
| A synchronous append that is refused stays staged, so writing it again stages it twice. | No test |
| No shared `mmap`. | `staging.rs`: `a_shared_mapping_is_refused_as_no_such_device` |
| No waiting for a file lock. The caller is refused. | `staging_programs.rs`: `a_caller_that_would_have_to_wait_for_a_lock_is_refused` |

## The design's invariants

[The write-path design](../design/echo-file-aperture-write-path.md) lists 27 and names the test for each. This is their state at the validated commit.

| State | Invariants |
| --- | --- |
| Asserted at the mount | WP-01, WP-03, WP-05, WP-10, WP-16, WP-17, WP-18, WP-21, WP-23, WP-26, WP-27 |
| Asserted at the mount, with a part that is not | WP-02: not for a file that returned to the same bytes. WP-04: Echo's runtime contradicts it today. WP-08: at the mount for a stale basis, and for the other five obstructions in a test of the receipt. WP-12 and WP-22: a program that does not read what `close()` returned still loses its bytes, which [#46](https://github.com/flyingrobots/warp-drive/issues/46) owes |
| Asserted in this repository without a mount | WP-19, WP-20, WP-25. WP-24, except its recovery record, which [#46](https://github.com/flyingrobots/warp-drive/issues/46) owes |
| Asserted in Echo only | WP-06, WP-07, WP-14. WP-13, whose half at the mount G4b owes |
| Asserted for Echo's reference, contradicted by its runtime | WP-09: flyingrobots/echo#1750 |
| Planned, and blocking G4b | WP-11, WP-15: [#46](https://github.com/flyingrobots/warp-drive/issues/46) |

## Acceptance transcript

The two mount points have random names. Colour codes are removed, and nothing else.

```text
=== WARP DRIVE G4a acceptance (in-memory file aperture) ===

Starting: warp-drive-fuse --gate=g3 --experimental-in-memory-writes
  EXPERIMENTAL: every save is held in memory and is gone at the unmount.
Mounted /tmp/warp-g4a-saving.YoBvIE (fuse pid 10).
Starting: warp-drive-fuse --gate=g3 --writable
Mounted /tmp/warp-g4a-refusing.Pls22h (fuse pid 15).

── a clean handle proposes nothing ─────────────────────────────────────
  PASS  before any save the receipt says nothing was proposed
  PASS  a writer opens the file [open clean /tmp/warp-g4a-saving.YoBvIE/README.md]
  PASS  fsync of a clean handle succeeds [fsync clean]
  PASS  close of a clean handle succeeds [close clean]
  PASS  the receipt is byte for byte what it was
  PASS  no proposal was counted

── two writers, one file ───────────────────────────────────────────────
  PASS  the first writer opens the file [open first /tmp/warp-g4a-saving.YoBvIE/README.md]
  PASS  the second writer opens the file [open second /tmp/warp-g4a-saving.YoBvIE/README.md]
  PASS  a writer opens another file [open other /tmp/warp-g4a-saving.YoBvIE/package.json]
  PASS  the first writer stages its bytes [replace first the first writer was here]
  PASS  the second writer stages its bytes [replace second the second writer was here]
  PASS  the first writer reads its own bytes [read first]
  PASS  the second writer reads its own bytes [read second]
  PASS  nobody else reads either before a save

── a save on a valid basis commits ─────────────────────────────────────
  PASS  the first writer's fsync succeeds [fsync first]
  PASS  the next open reads the save
  PASS  the receipt says Committed
  PASS  the receipt names the site
  PASS  the receipt names the basis it was saved on
  PASS  the receipt names the basis that replaced it
  PASS  the receipt has the digest of the result
  PASS  the result is what was proposed
  PASS  the receipt marks reference unavailable: NoRuntime
  PASS  the receipt marks submission unavailable: NoRuntime
  PASS  the receipt marks commit unavailable: NoRuntime
  PASS  the receipt marks state_root_before unavailable: NoRuntime
  PASS  the receipt marks state_root_after unavailable: NoRuntime
  PASS  the receipt marks tick unavailable: NoRuntime
  PASS  the receipt marks its time as the host's

── a save on a stale basis is obstructed ───────────────────────────────
  PASS  the second writer's fsync is refused [fsync second]
  PASS  the file is unchanged
  PASS  the receipt names the obstruction's kind
  PASS  both writers saved on one basis
  PASS  the two saves are two operations
  PASS  the receipt marks updated_basis unavailable: Refused
  PASS  the receipt marks settled_revision unavailable: Refused
  PASS  the receipt marks result_digest unavailable: Refused
  PASS  the refused writer cannot stage again [replace second once more]
  PASS  the refused writer still reads its own bytes [read second]
  PASS  the refused writer's close is refused too [close second]
  PASS  two saves were two proposals

── a save to one file leaves another valid ─────────────────────────────
  PASS  a handle of another file stages [replace other another file]
  PASS  and saves, though it was opened before [fsync other]
  PASS  the receipt says Committed
  PASS  the next open reads that save
  PASS  it closes [close other]

── write() then close() with no fsync() ────────────────────────────────
  PASS  a third writer opens the file [open third /tmp/warp-g4a-saving.YoBvIE/README.md]
  PASS  the third writer stages its bytes [replace third the third writer never synced]
  PASS  on a valid basis its close saves [close third]
  PASS  the receipt says Committed
  PASS  the next open reads the save
  PASS  the first writer, now stale, stages [replace first too late]
  PASS  on a stale basis its close is refused [close first]
  PASS  the receipt names the obstruction's kind
  PASS  the file is unchanged
  PASS  five saves were five proposals

── operations the mount refuses ────────────────────────────────────────
  PASS  experimental mount refuses create [do create /tmp/warp-g4a-saving.YoBvIE/new]
  PASS  experimental mount refuses mkdir [do mkdir /tmp/warp-g4a-saving.YoBvIE/new]
  PASS  experimental mount refuses symlink [do symlink /tmp/warp-g4a-saving.YoBvIE/new]
  PASS  experimental mount refuses unlink [do unlink /tmp/warp-g4a-saving.YoBvIE/README.md]
  PASS  experimental mount refuses rename [do rename /tmp/warp-g4a-saving.YoBvIE/README.md]
  PASS  experimental mount refuses link [do link /tmp/warp-g4a-saving.YoBvIE/README.md]
  PASS  experimental mount refuses chmod [do chmod /tmp/warp-g4a-saving.YoBvIE/README.md]
  PASS  experimental mount refuses truncate [do truncate /tmp/warp-g4a-saving.YoBvIE/README.md]
  PASS  experimental mount refuses rmdir [do rmdir /tmp/warp-g4a-saving.YoBvIE/empty]
  PASS  --writable mount refuses create [do create /tmp/warp-g4a-refusing.Pls22h/new]
  PASS  --writable mount refuses mkdir [do mkdir /tmp/warp-g4a-refusing.Pls22h/new]
  PASS  --writable mount refuses symlink [do symlink /tmp/warp-g4a-refusing.Pls22h/new]
  PASS  --writable mount refuses unlink [do unlink /tmp/warp-g4a-refusing.Pls22h/README.md]
  PASS  --writable mount refuses rename [do rename /tmp/warp-g4a-refusing.Pls22h/README.md]
  PASS  --writable mount refuses link [do link /tmp/warp-g4a-refusing.Pls22h/README.md]
  PASS  --writable mount refuses chmod [do chmod /tmp/warp-g4a-refusing.Pls22h/README.md]
  PASS  --writable mount refuses truncate [do truncate /tmp/warp-g4a-refusing.Pls22h/README.md]
  PASS  --writable mount refuses rmdir [do rmdir /tmp/warp-g4a-refusing.Pls22h/empty]
  PASS  the receipt cannot be opened for writing [open last /tmp/warp-g4a-saving.YoBvIE/.warp/intents/last]

── --writable alone saves nothing ──────────────────────────────────────
  PASS  an open for writing is refused [open refused /tmp/warp-g4a-refusing.Pls22h/README.md]
  PASS  the file is unchanged
  PASS  nothing was proposed there

════════════════════════════════════════════
G4a GATE PASSED (in-memory, experimental)  (78 / 78 assertions)
```
