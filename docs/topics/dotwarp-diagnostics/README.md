<!-- SPDX-License-Identifier: Apache-2.0 OR LicenseRef-MIND-UCAL-1.0 -->
<!-- © James Ross Ω FLYING•ROBOTS <https://github.com/flyingrobots> -->

# The `.warp/` diagnostics surface

**Status:** living reference, current as of `main`.
**Established by:** [`docs/gates/G3.md`](../../gates/G3.md). Original design:
[`docs/design/g3-dotwarp-diagnostics-and-counters.md`](../../design/g3-dotwarp-diagnostics-and-counters.md)
(historical — describes the plan, not necessarily today's exact shape).
**Test plan:** [`test-plan.md`](test-plan.md).

Every WARP DRIVE mount, regardless of gate or runtime, serves three diagnostic files: `/.warp/stats`, `/.warp/runtime` and `/.warp/intents/last`. A mount that saves also has `/.warp/intents/index` and a numbered directory for each save it refused, which are in [the recovery topic](../write-path-recovery/README.md#what-is-built). All are synthesized from in-process state. Nothing under `/.warp/` today is backed by persisted bytes on disk.

## `/.warp/stats`

Returns a fresh JSON snapshot of `warp_drive_fuse::MountStats` on every
`read()`:

```json
{"gate":"G3","runtime":"in-memory","schema_version":1,"lookup_count":9,"getattr_count":11,"readdir_count":3,"open_count":3,"read_count":2,"readlink_count":2,"runtime_observe_count":0,"runtime_observe_error_count":0,"create_count":0,"mknod_count":0,"mkdir_count":0,"unlink_count":0,"rmdir_count":0,"rename_count":0,"symlink_count":0,"link_count":0,"setattr_count":0,"fallocate_count":0,"setxattr_count":0,"removexattr_count":0,"copy_file_range_count":0,"write_count":0,"fsync_count":0,"fsyncdir_count":0,"flush_count":3}
```

The example drops the padding. In the file every number is right-aligned in a field of 20 characters (see below).

Each `*_count` field is an independent, per-process `AtomicU64` owned by
the `FuseAdapter`, incremented with `Ordering::Relaxed`. That's a real
constraint on what the snapshot means: reading two fields "at once" is not
transactionally coherent — a fast concurrent operation could land between
them. Nothing in this repo needs cross-field coherence yet; if something
eventually does, that's new work, not an implicit guarantee this file
already gives you.

Counter semantics:

| Field | Bumped by |
| --- | --- |
| `lookup_count` | Every `LOOKUP` the adapter handles, hits and misses alike. |
| `getattr_count` | Every `GETATTR`. |
| `readdir_count` | Every `READDIR`. |
| `open_count` | Every `OPEN`, both accepted read-only opens and rejected write opens. |
| `read_count` | Every `READ` **except** a read of `/.warp/stats` or of a file in `/.warp/intents/`. |
| `readlink_count` | Every `READLINK`. |
| `runtime_observe_count` | Successful `warp_wasm::observe_cbor()` calls the Echo backend made during mount startup. Always `0` for `in-memory`; `2` for the current `echo-rlib` gates (one head observation, one query-projected `/echo/head.json` observation). Does not increment after mount — there is no live refresh yet. |
| `runtime_observe_error_count` | Always `0` for any mount you can observe: an Echo observation error aborts startup before a mount exists to report from. Not a durable record of failed attempts. |

The seventeen counters after `runtime_observe_error_count` came with [#38](https://github.com/flyingrobots/warp-drive/issues/38). Each counts one write-adjacent FUSE call the adapter answered, whatever the answer was:

| Field | Bumped by |
| --- | --- |
| `create_count`, `mknod_count`, `mkdir_count`, `unlink_count`, `rmdir_count`, `rename_count`, `symlink_count`, `link_count`, `setattr_count`, `fallocate_count`, `setxattr_count`, `removexattr_count`, `copy_file_range_count` | Every call of that kind, each of which the adapter refuses. Always `0` on a read-only mount, where the kernel refuses the call before the adapter sees it. |
| `write_count` | Every `WRITE`. Always `0` on a mount without an experimental write capability: no open for writing succeeds there, so no descriptor can carry one. |
| `fsync_count`, `fsyncdir_count` | Every `FSYNC` of a file and of a directory, whatever it returned. |
| `flush_count` | Every `FLUSH`. The kernel sends one for each `close()` of each copy of a file's descriptor, including a `close()` of `/.warp/stats` itself and the copy a spawned process closes when it reaches `exec`. So it can exceed the number of files opened. A directory's `close()` sends none. |

What each call is answered with is in the [method surface topic](../fuse-method-surface/README.md#write-adjacent-calls). A refused open for writing is counted in `open_count`, as it was before.

Adding these counters did not change `schema_version`. The eight G3 counters keep their names, their order and their width, and the new ones follow them, so a reader that knows the G3 keys still finds them. A reader that compared the whole document byte for byte would break: the document is longer.

A mount started with `--experimental-in-memory-writes` adds six more ([#41](https://github.com/flyingrobots/warp-drive/issues/41)). They are absent on every other mount, which cannot propose anything.

| Field | Bumped by |
| --- | --- |
| `proposal_count` | Every proposal sent to the file aperture. It is the sum of the five below in the same snapshot. A retry of a proposal that got no decision counts again. |
| `proposal_committed_count` | A proposal that changed the file. |
| `proposal_unchanged_count` | A proposal of the bytes the file already held, on a valid basis. |
| `proposal_obstructed_stale_count` | A proposal refused because its basis was stale. The writer was told `ESTALE`, or `EIO` when this answered a retry. |
| `proposal_obstructed_other_count` | A proposal refused for another reason. |
| `proposal_undecided_count` | A proposal that ended with no decision. |

The same mount then says what its recovery records use ([#46](https://github.com/flyingrobots/warp-drive/issues/46)). These are amounts now and not counters. All of them come from one look at the store.

| Field | What it is |
| --- | --- |
| `recovery_record_count` | How many records there are. **An unmount destroys them.** |
| `recovery_reserved_count` | How many open files hold a change that is not decided, each with room set aside for its record. An unmount destroys those changes too. |
| `recovery_slot_limit` | How many records and reservations there can be together. |
| `recovery_bytes`, `recovery_byte_limit` | What the records and reservations take, and may take. |
| `recovery_survives_unmount` | Whether the records outlive the mount. `false`. |

The `read_count` exemption is deliberate, not an oversight: if reading
`/.warp/stats` counted as an ordinary read, the acceptance proof could pass
by observing its own counter instead of proving that unrelated reads are
counted. `lookup_count`/`getattr_count` are intentionally not exact
acceptance targets — kernel and FUSE caching can change their totals
without the membrane contract changing — but every operational field is a
genuine lower bound: watch it, perform *n* distinct operations of that
kind, and it moves by at least *n*.

### Why the stats file is actually live, not just correctly-sized

Three mechanisms work together, and each is load-bearing on its own:

1. **Constant-width JSON.** Every counter is right-aligned in a fixed
   20-character field, so the document's byte length never changes as
   counters grow — no race between a cached `stat()` size and a freshly
   grown `read()` body.
2. **Zero attribute-cache TTL**, for this inode and the receipt's. Ordinary fixture
   files keep a normal 1-second TTL; `/.warp/stats` gets `Duration::ZERO`
   on both its `lookup()` entry reply and `getattr()` attribute reply, so
   the kernel always re-fetches rather than trusting a cached size.
3. **`FOPEN_DIRECT_IO`** on open, for this inode and the receipt's. Without it, the
   kernel's ordinary page cache could serve a second `read()` from the
   first `open()`'s cached content. This is what actually makes repeated
   reads within one open hit the adapter every time, not just what makes
   the reported size trustworthy.

All three are centralized behind one seam in the adapter
(`FuseAdapter::live_node`), which also refuses to synthesize
anything for this inode unless the underlying fixture tree still backs it
as a regular file — a guessed magic inode number can't get live content it
isn't entitled to.

## `/.warp/intents/last`

The receipt of the most recent proposal, as one line of JSON ([#43](https://github.com/flyingrobots/warp-drive/issues/43)). A mount started with `--experimental-in-memory-writes` proposes a file when it saves it. No other mount proposes, and there the file always says that nothing was proposed:

```json
{"schema_version":1,"disposition":"None","because":"nothing has been proposed on this mount"}
```

This receipt is from a real mount on 2026-12-23, where another writer had saved first. It is laid out here for reading:

```json
{
  "schema_version": 1,
  "disposition": "Obstructed",
  "obstruction": "StaleBasis",
  "answers": "first submission",
  "operation_id": "86741830c4e717e00359c224db3983f0/0/2",
  "site_id": "4f3201f1d573a88b9f9f7c554f4d4dce20727dc56141db33cb9ab86a59ea14f2",
  "previous_basis": "da5aeb4075d571d98fe62aa62750d439c7e5a7a9523dfc9ea611ce0c3c4515b7",
  "updated_basis": {"unavailable": "Refused", "because": "the proposal was refused"},
  "input_digest": "cb46da7993204ff0dcffcf2817850e3a0b02abbd0fa542f07d0463981dd2d2df",
  "result_digest": {"unavailable": "Refused", "because": "the proposal was refused"},
  "prior_revision": "fd03f8de400fec02a771d57a4aeb6b420743b7f7c67d8c86b82dda795cb936b2",
  "settled_revision": {"unavailable": "Refused", "because": "the proposal was refused"},
  "runtime": {
    "reference": {"unavailable": "NoRuntime", "because": "the aperture has no runtime"},
    "submission": {"unavailable": "NoRuntime", "because": "the aperture has no runtime"},
    "commit": {"unavailable": "NoRuntime", "because": "the aperture has no runtime"},
    "state_root_before": {"unavailable": "NoRuntime", "because": "the aperture has no runtime"},
    "state_root_after": {"unavailable": "NoRuntime", "because": "the aperture has no runtime"}
  },
  "tick": {"unavailable": "NoRuntime", "because": "the aperture has no runtime"},
  "observed_at": {"clock": "host", "unix_ms": 1798049692913},
  "failure": null,
  "retry_answer": null,
  "record": "/.warp/intents/000"
}
```

Every receipt has every one of these members. A value that nobody could supply is an object with `unavailable`, the reason's name, and `because`, the reason in words. The mount never fills one in.

| Member | What it is |
| --- | --- |
| `disposition` | `Committed`, `Unchanged` or `Obstructed`, as Echo's file aperture decided. `Unknown` when the operation's outcome is not known. `NotSaved` when the proposal failed before it was sent. `None` before anything is proposed. `NeverSubmitted` only in the receipt of a recovery record. |
| `obstruction` | The contract's name for the obstruction, or `null`. Two obstructions that reach a program as one errno have different names here. |
| `answers` | `first submission`, or `retry` when the operation was sent before and ended with no decision. |
| `operation_id` | The logical identity of the save, as `<aperture>/<session>/<number>`. The aperture part is new with each mount, the session is `0`, and the number counts the mount's saves from one. A retry keeps the whole of it. In the record of a change that was never sent the session is `1`, in which nothing is ever sent. |
| `site_id`, `previous_basis`, `input_digest` | What was asked: the file's site, the basis the handle held, and the digest of the proposed bytes. |
| `updated_basis`, `result_digest`, `prior_revision`, `settled_revision` | What the aperture answered. |
| `runtime` | The runtime's own identifiers. The in-memory aperture has no runtime. |
| `tick` | The runtime's settlement position. It is not a time. |
| `observed_at` | The host's wall clock when the answer arrived. Nothing orders, admits, identifies or replays by it. |
| `failure` | `null`, or how the proposal ended with no decision: `kind`, `sent`, `save_may_have_landed` and `detail`. The kind is `MalformedRequest`, `InfrastructureFailure`, `IndeterminateSettlement`, `WindowFull`, or `OutcomeUnknown` for an operation the aperture has forgotten. |
| `retry_answer` | `null`, or the obstruction a retry got, with its own `runtime` and `tick`. |
| `record` | Where the [recovery record](../write-path-recovery/README.md#what-is-built) of the save is, as a path in the mount. `null` when the file was saved. Unavailable as `StillOpen` while the outcome is not known and the file is open. |

Three things are easy to misread:

- **A proposal that got no decision is not a refused one.** Its disposition is `Unknown` unless it failed before it was sent. The program was told `EIO`, or `EFBIG` when the aperture turned the content away as too long. `failure` says whether the save may have landed. For an operation the aperture has forgotten it says that it may have, although nothing was sent this time.
- **An obstructed retry is not reported as an obstructed save.** The mount does not take the answer to a retry for the answer to the first submission. The disposition stays `Unknown`, and the obstruction is under `retry_answer`.
- **It is the last proposal only, by anyone.** A save that was not proposed, because [too many are unsettled or its content is too long](../fuse-method-surface/README.md#the-in-memory-writes-capability), leaves the receipt as it was. A program that starts another process may cause a save: see [a `close()` of any copy](../fuse-method-surface/README.md). To see the receipts of two saves, read the file after each. There is no log.

The file is live in the way `/.warp/stats` is, by a zero attribute lifetime and direct I/O. Its length changes. A program that reads it in pieces can get the first piece of one receipt and the second of another when a save falls between them, so read it with one `read()` of 8 KiB or more.

## `/.warp/runtime`

A point-in-time identity snapshot — gate, runtime backend, driver, build
profile — not a counter file. Minimum shape, both runtimes:

```json
{"gate":"G3","runtime":"in-memory","driver":"warp-drive-driver-memory","build_mode":"debug","stats":"live","schema_version":1}
```

```json
{"gate":"G3","runtime":"echo-rlib","driver":"warp-wasm","build_mode":"debug","stats":"live","schema_version":1,"worldline":"<64 hex>"}
```

`schema_version` is `warp_drive_core::WARP_DIAGNOSTICS_SCHEMA_VERSION` — one
constant shared by the three files. There is exactly one place that number is
defined; nothing hardcodes it independently.

### The `"gate"` field names the active mount, not payload provenance

This is the one thing worth being careful about. `/.warp/coordinate`,
`/.warp/runtime`, and `/.warp/stats`'s `"gate"` field all identify *which
CLI `--gate` path built this mount* — under `--gate g3 --runtime
echo-rlib`, all three say `"G3"`. `/echo/head.json`'s own `"gate"` field is
a different thing entirely: Echo-side payload content from its query
response, unrelated to which gate is currently mounting. It legitimately
still says `"G2b"` under a G3 mount, because G3 reuses G2b's exact
projection call unmodified. Don't expect that field to track the mount's
gate — it's answering a different question (whose payload is this?, not
who's mounting right now?).

## Known gaps

- Counters are per-mount-process and reset on remount; there is no
  persisted or cross-mount history.
- `runtime_observe_count`/`runtime_observe_error_count` reflect startup
  only — no live refresh exists, so a long-running mount's Echo activity
  after startup is invisible here. See
  [`docs/method/backlog/cool-ideas/GATE_dotwarp-stats-schema-file.md`](../../method/backlog/cool-ideas/GATE_dotwarp-stats-schema-file.md)
  and [`GATE_stats-snapshot-seq.md`](../../method/backlog/cool-ideas/GATE_stats-snapshot-seq.md)
  for related deferred ideas (historical backlog location; new ideas go to
  GitHub issues).
- `/.warp/intents/last` is lost at unmount, and only the most recent receipt is kept. The receipts of refused saves are in their records, which are lost at unmount too.
- `mmap` of `/.warp/stats` is unsupported — direct I/O disables shared
  `mmap` by default for that inode.
- Snapshots are per-read, not per-open: two reads within the same open can
  observe different instants. See
  [`GATE_stats-per-open-frozen-snapshot.md`](../../method/backlog/cool-ideas/GATE_stats-per-open-frozen-snapshot.md).
