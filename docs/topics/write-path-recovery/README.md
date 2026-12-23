<!-- SPDX-License-Identifier: Apache-2.0 OR LicenseRef-MIND-UCAL-1.0 -->
<!-- © James Ross Ω FLYING•ROBOTS <https://github.com/flyingrobots> -->

# Recovering a kept proposal

> **Unmounting destroys every record.** Records are in the memory of the mount's process. Copy what you want to keep out of `/.warp/intents/` before you unmount. `/.warp/stats` says how many records there are, and the process prints how many an unmount destroyed.

**Status:** built for the experimental in-memory mount ([#46](https://github.com/flyingrobots/warp-drive/issues/46)), 2026-12-22. [What is built](#what-is-built) describes it. The sections after that are the findings of the investigation before it ([#40](https://github.com/flyingrobots/warp-drive/issues/40)) and the owner's rulings of the same day. They describe the mount as it was then.
**Read against:** WARP DRIVE `main` at `d2becef`, Echo's witness package with the test named under [Can Echo return the bytes](#can-echo-return-the-bytes), and Keep at `56db0407`.
**Design:** [Recovery](../../design/echo-file-aperture-write-path.md#recovery) in the write-path design says what a kept proposal is and why recovery blocks G4b.

A save that the aperture refuses is not thrown away. The mount keeps a record of it: the bytes the writer read, the bytes the writer proposed, the basis, the obstruction and the provenance. The same record is kept for staged bytes that reach `release()` with no decision. This page is about where that record lives, how a person gets it back, and what limits it.

## What is built

A mount started with `--experimental-in-memory-writes` keeps records. A mount with `--experimental-staging-saves-nothing` keeps none: it saves nothing, says so in its name, and fails every `fsync` and `close` of a changed file.

### Getting bytes back

```sh
cat /mnt/.warp/intents/index          # every record: slot, operation, outcome, path, lengths
cat /mnt/.warp/intents/last           # the last save, and where its record is
cp  /mnt/.warp/intents/000/proposed ~/rescued.txt
```

| File | What it holds |
| --- | --- |
| `NNN/original` | The bytes the writer's handle last read or saved: its basis |
| `NNN/proposed` | The bytes the writer staged |
| `NNN/receipt` | The receipt of the save, as [`last` has it](../dotwarp-diagnostics/README.md#warpintentslast), with a `record` member added |
| `index` | One entry for each record, in the order they were kept |

The number is an address. The operation ID in the receipt and in the index is the record's identity. A slot that holds no record is not listed and not found. One that holds a record keeps it until the unmount, so a slot is never used twice and an open descriptor never moves to another record.

The `record` member of a receipt in a slot says `outcome`, `path`, `submitted_by`, `original_digest`, `original_bytes`, `proposed_bytes` and `survives_unmount`.

### When a record is made

| What happened | `outcome` | When the record appears |
| --- | --- | --- |
| The save was refused | `Obstructed` | Before the refused call returns |
| The save was sent, and its outcome is not known | `Unknown`, with the operation ID. An obstruction that answered a retry is under `retry_answer` | When the last copy of the descriptor is closed. Until then a retry can still settle it |
| The change was never sent, also because the mount had too many unsettled saves or the content is longer than the aperture holds in one file | `NeverSubmitted`. The operation ID was issued for the record, in a session of its own, and no proposal carried it | When the last copy of the descriptor is closed |
| The aperture turned the content away as too long the first time it was sent, although the mount had been told no such limit. The same answer to a retry leaves the outcome unknown, as in the second row | `NeverSubmitted`, with the operation ID the proposal had. `failure` in the receipt says why | Before the call returns |

The mount tells the aperture that it is finished with a refused save only after the record exists. It never says so of a save with an unknown outcome, so the mount never allows the aperture to drop a decision that it may hold. That does not show that a decision exists: the aperture may never have made one, or may have forgotten it.

`submitted_by` is the call that sent the save: `write`, `fsync` or `flush`, which is what a `close()` sends. It is `null` for a change that was never sent. For an unknown outcome it is the call that sent it first.

### Room

The first change on a handle reserves one slot, and room for the original bytes, 16 MiB of proposed bytes and 64 KiB of metadata. There are 64 slots and 1.5 GiB. A `write()`, an `ftruncate()` or an open with `O_TRUNC` that finds no room fails with `ENOSPC`, and nothing is staged. So a save that is refused always has its record.

A commit gives the room back. A refusal turns it into the record. An unknown outcome holds it. A later change on the same handle reserves again.

**Nothing frees a record but an unmount.** After 64 refused saves the mount takes no more changes, by the owner's ruling: it refuses where the writer can see it, and does not drop an old record where nobody can. `unlink` in `/.warp/intents/` is refused.

### Where it is in the code

`crates/warp-drive-core/src/recovery.rs` has the port, `RecoveryStore`, and its in-memory adapter. `crates/warp-drive-fuse/src/recovering.rs` decides when a record is made. The tests are `crates/warp-drive-fuse/tests/recovery.rs`, on a real mount, and the last part of `crates/warp-drive-fuse/src/staging_save_tests.rs`, for the answers a mounted process cannot be made to lose.

### What differs from the investigation

- It said that a name that appears while the mount runs is out of reach. Hiding a slot until it holds a record was enough, because the inodes are fixed. A real-mount test lists the directory and looks the name up before and after, which also settles the first point under [Not checked](#not-checked).
- It asked what an empty slot should read as. There is none to read.

## Summary

| Question | Answer |
| --- | --- |
| How does a kept proposal appear under `/.warp/`? | In fixed numbered slots, for G4b. A directory named by operation ID is the eventual target and needs something the mount cannot do today. See [Exposure](#exposure). |
| How long is it kept? | Until the mount is unmounted, while records are volatile. Unmounting destroys them. See [Retention and space](#retention-and-space). |
| What bounds the space? | 64 slots and 1.5 GiB. Capacity for a record is reserved before a change is accepted, and a change that cannot be reserved for is refused with `ENOSPC`. See [Room](#room) and [Retention and space](#retention-and-space). |
| Does it survive a remount? | Not with the in-memory runtime. With the Echo runtime it can, and only if the mount keeps its own durable store. See [Durability](#durability). |
| Does it record a time? | Yes: an optional wall-clock time kept as host evidence and never used for ordering. See [Time](#time). |
| Can Echo return the bytes of a submission it obstructed? | Yes, as a whole invocation, before and after a restart. It cannot return the proposed bytes on their own. See [Can Echo return the bytes](#can-echo-return-the-bytes). |
| What would Keep have to provide? | One call for a durable write, which a caller can put together from public steps today, and a way to reclaim space. See [Keep](#keep). |
| What does the mount own? | A port for kept proposals, with an in-memory adapter first. See [The port](#the-port). |

## Exposure

The design sketches a directory for each kept proposal under `/.warp/intents/`, named by operation ID and holding the original bytes, the proposed bytes and the receipt, with `/.warp/intents/last` naming the most recent.

**What the mount can do today.** The mounted tree does not change while the mount runs.

- The adapter holds a `FixtureTree` by value (`crates/warp-drive-fuse/src/adapter.rs:153`), and the tree is a map from inode to node that is filled once (`crates/warp-drive-core/src/lib.rs:212`). Every `fuser::Filesystem` method takes `&self`.
- Inodes are fixed numbers. `/.warp/stats` is inode 13 (`crates/warp-drive-core/src/lib.rs:35`), and `/echo/` and `/echo/head.json` are 14 and 15.
- `lookup` answers from the tree, with a one-second entry lifetime for every node but one (`adapter.rs:53`, `adapter.rs:373`). Every reply names generation 0.
- One file is live. `/.warp/stats` has a fixed inode and a sentinel in the tree, and its bytes are made on each read. Three things keep it live: a fixed-width document, a zero attribute lifetime and direct I/O on open. [The diagnostics topic](../dotwarp-diagnostics/README.md#why-the-stats-file-is-actually-live-not-just-correctly-sized) explains each.

So the mount can serve a file whose content changes. It cannot serve a name that did not exist at mount.

**Shape A: a directory for each kept proposal.** This is the design's sketch. It needs entries that appear while the mount runs, and that is four new things:

1. inodes given out at run time, and a rule for when a number may be used again, which the fixed generation 0 does not allow;
2. `lookup` and `readdir` that answer from something other than the fixed tree;
3. an answer for an inode the kernel still holds after its record is gone;
4. interior mutability in the adapter, because the methods take `&self`.

None of that exists. It is the same capability that [#22](https://github.com/flyingrobots/warp-drive/issues/22) and [#6](https://github.com/flyingrobots/warp-drive/issues/6) need, so Shape A puts that work ahead of recovery.

What the kernel does with a directory whose listing changes is not measured here. From the FUSE protocol, a name that was answered `ENOENT` is asked for again on the next lookup, because the adapter replies with an error and not with a cached negative entry, and a listing is asked for again on each `readdir`, because `opendir` sets no caching flag (`adapter.rs:570`). A real-mount test would settle both: create a record while a directory is open, then list it and look the new name up.

**Shape B: a fixed set of slots.** `/.warp/intents/` holds a fixed number of slot directories, each with fixed inodes for `original`, `proposed` and `receipt`, all assigned at mount. A slot's files are served the way `/.warp/stats` is, and an index file says which operation ID each slot holds. `/.warp/intents/last` is one more fixed file.

Shape B needs nothing the mount cannot already do, and the number of slots is a bound on the number of records. It costs something too. A record's path is a slot number and not its operation ID. A slot that is reused changes size and content under a name that stays the same, so every slot file needs the zero lifetime and direct I/O that `/.warp/stats` has. And an empty slot has to read as something: an empty file, or a refusal.

**Recommendation.** Shape B for G4b, because it does not put [#22](https://github.com/flyingrobots/warp-drive/issues/22) in front of a G4b blocker. Shape A is the better surface and can replace it when the tree can change. Shape B is only honest if a full set of slots refuses new saves and does not overwrite an old record, so the choice depended on the retention ruling below.

**Ruled, 2026-12-22.** Shape B is approved for G4b:

```text
/.warp/intents/
  index
  last
  000/
    original
    proposed
    receipt
  001/
    original
    proposed
    receipt
```

The owner set one constraint on it: "a slot is an address, never an identity." The operation ID stays the record's identity. The three files of a slot describe the same operation consistently. If slots ever become reusable, a descriptor that is already open never silently moves to another operation's record. Directories named by operation ID remain the eventual target.

## Retention and space

Nothing bounds how many proposals a mount could keep, and nothing releases one.

The design says an obstructed proposal is not discarded and that its record outlives the handle. A bound on space and "never discarded" cannot both hold without a rule for what happens at the bound. There are three rules, and no measurement chooses between them:

| At the bound | What the writer sees | What is lost |
| --- | --- | --- |
| Refuse to start a new save | An error on the open or the first write, before any byte is staged | Nothing. Saving stops until a record is released. |
| Drop the oldest record | Nothing | A refused save's bytes, without a word to anyone |
| Keep without a bound | Nothing, until the host runs out of memory or disk | The mount, eventually |

The owner ruled that silent loss of written bytes is unacceptable and that recoverability is an architectural invariant. Dropping the oldest record is a silent loss. Refusing at the bound is the only rule of the three that fails where the writer can see it.

Refusing needs a way to release a record, and there is none. The mount refuses every entry change, `unlink` included ([write-adjacent calls](../fuse-method-surface/README.md#write-adjacent-calls)), so a person cannot delete a record through it. The candidates are an `unlink` that is allowed under `/.warp/intents/` and nowhere else, a command outside the mount, or releasing only at unmount. With the in-memory runtime the last one is what happens anyway.

A size for one record follows from what it holds: the original bytes the handle read at its basis, the proposed bytes, and a receipt with its metadata. The two contents are bounded separately. The proposed bytes are at most the session limit. The original bytes are the length of the file at the basis, and the session limit does not bound that: an open with `O_TRUNC` is granted for a file longer than the limit, stages no bytes at first, and still needs the original kept. So a reservation is the length at the basis, plus the session limit, plus the receipt and metadata. A file whose original cannot be reserved for is refused, like any other change without capacity.

**Ruled, 2026-12-22: refuse, and reserve first.** New speculative changes are refused with `ENOSPC` when recovery capacity is exhausted. The owner added that checking free space is not enough. Ten writers could each stage a change while one slot is left, and all ten could then be obstructed, with room to keep one of them. So the mount reserves capacity before it accepts a change, and the invariant is the owner's: "Every accepted speculative change has sufficient reserved capacity to preserve its recovery record."

- The reservation is taken atomically before the first staging mutation on a handle, and an open with `O_TRUNC` counts as one.
- It accounts for the original bytes, the proposed bytes and metadata.
- It is released when the save definitively succeeds.
- It becomes the record's storage when the save is obstructed.
- It is kept while a settlement is indeterminate.
- A change that cannot be reserved for is refused with `ENOSPC` before any of it is accepted.

Concurrent exhaustion has to be tested. The owner called this resource admission: a change is accepted only when the space to keep its record is already set aside.

**Ruled, 2026-12-22: release only at unmount, for now.** That is approved for the volatile experimental implementation. It makes an unmount a destructive operation whenever records exist, and the owner asked that this be painfully obvious in the documentation, in the statistics and in the shutdown diagnostics. Once records are durable, the owner prefers an explicit management command to any deletion through ordinary filesystem cleanup:

```sh
warp-drive recovery list
warp-drive recovery inspect <operation-id>
warp-drive recovery export <operation-id>
warp-drive recovery release <operation-id>
```

So `unlink` under `/.warp/intents/` stays refused.

## Durability

**The in-memory runtime** keeps nothing across a remount, and the design accepts that.

**The Echo runtime.** The design says a record should survive a remount. There are three kinds of kept proposal, and Echo holds the bytes of two of them at most:

| Kept proposal | Was it submitted? | Does Echo's log hold the proposed bytes? |
| --- | --- | --- |
| Obstructed, or refused at admission | Yes | Yes. See the next section. |
| Submitted, outcome unknown | Yes, if the submission was accepted | Yes, if it was accepted. The mount may not know that it was. |
| Staged, never submitted | No | No. The bytes exist only in the mount. |

So Echo's log cannot be the only place a kept proposal lives. A handle that is released with staged bytes and no submission has bytes that Echo never saw. The mount needs its own store for those, and once it has one, keeping every record there is simpler than keeping two kinds of record in two places.

The original bytes are the mount's as well. They are what the handle read at its basis, and the mount has them only if it kept them when it read them. Whether Echo can return a site's content at a coordinate the worldline has left was not checked.

A store that survives a remount needs a place on the host to live. The mount has no state directory today. The Echo runtime's filesystem log needs one for [#30](https://github.com/flyingrobots/warp-drive/issues/30), and kept proposals can share it.

A record also names the host file site it was made for. For that name to mean the same file after a remount, the mount has to build the same tree on every start, which is the tie between [#30](https://github.com/flyingrobots/warp-drive/issues/30) and [#6](https://github.com/flyingrobots/warp-drive/issues/6) that the design already records.

## Can Echo return the bytes

Yes, with one limit.

The evidence is a test in Echo's witness package, `echo_returns_the_request_of_a_save_it_did_not_commit_before_and_after_a_restart` in `tests/file-aperture-host-consumer/conformance.rs`. It was written for this investigation and merged in flyingrobots/echo#1761, which is Echo's `main` at [`58b34594c`](https://github.com/flyingrobots/echo/commit/58b34594c). It submits a save on a basis the site has left, which Echo obstructs as `BasisChanged`, and a save under a capability the host did not grant, which Echo's admission policy refuses. For each it asks the runtime for the envelope it witnessed, with `WorldlineRuntime::witnessed_submission_envelope`. Then it drops the host, opens a fresh one on the same filesystem log, and asks again. It shows that:

- the runtime returns the envelope for both, and the canonical bytes of the invocation in it hold the proposed bytes;
- a fresh host on the same log returns the same bytes for both, and after a Tick of its own still reports the first save as obstructed and the second as refused;
- the runtime returns nothing for a submission it never saw;
- a returned request is no sign of a failed save: the runtime returns the request of a save that committed, and of one still waiting for its Tick.

The limit: what comes back is a whole invocation in Echo's canonical encoding. `EchoOperationInvocation::from_canonical_bytes` decodes it, and the decoded value has accessors for the node, the basis, the grant and the budget, and none for the replacement bytes. That is read from Echo's source, and no test would notice an accessor appearing. The test finds the proposed bytes as a run of bytes inside the encoding. A mount that wanted them back would have to read Echo's encoding itself, which is Echo's representation and not a contract.

Two more things bear on using Echo's log for recovery, and neither was tested:

- The call is on the trusted host. The witness is itself the trusted host. Whether an application-level handle can make it is not shown, which the design already lists as not verified.
- Echo identifies a submission by the bytes of its envelope. The mount would have to keep each submission ID beside its operation ID to ask for the right one.

**Conclusion.** Echo's log is a second copy of some records and a way to check them. It is not a store the mount can build recovery on today. Returning the replacement bytes through a typed call would be a small change in Echo, and it is worth asking for only if the mount decides to lean on the log.

## Keep

**Ruled, 2026-12-23.** [Keep](https://github.com/flyingrobots/keep) is the durable store behind the port. Keep owns the storage of the bytes and freeing it. WARP DRIVE owns reservations, manifests, recovery records, receipts and what is released when. Echo alone admits. The ruling is quoted on [#76](https://github.com/flyingrobots/warp-drive/issues/76), which builds it. Until then the only adapter is the one in memory. The owner had ruled on 2026-12-22, in [a comment on #39](https://github.com/flyingrobots/warp-drive/issues/39#issuecomment-7948640263), that Keep was a candidate and no dependency yet.

**What Keep provides today**, from its README at `56db0407`:

- an identity for exact content, and reads that return the exact bytes an identity names or refuse;
- `DurableStore`, which gives authenticated whole-blob reconstruction and exact-range reads from an initialized store on disk;
- retention roots and generations, with a publication that is tested against killed writer processes;
- an in-memory `ReferenceStore` that a caller can stage into and commit;
- a core that holds no clock, no paths and no policy.

**What it lacks for this use.** Its README lists these as gaps:

| Gap | Keep issue | Why it matters here |
| --- | --- | --- |
| Bounded production ingestion through the durable store | [keep#82](https://github.com/flyingrobots/keep/issues/82) | There is no single call that writes a blob. A caller can write one durably from Keep's public steps, see below. |
| Garbage collection and compaction | [keep#21](https://github.com/flyingrobots/keep/issues/21) | Releasing a record would publish a new generation and reclaim nothing, so the space bound could not hold. |
| Encrypted representations | [keep#86](https://github.com/flyingrobots/keep/issues/86) | A refused save's bytes sit on disk in the clear. |

Keep also says it does not claim secure deletion, and that its crash evidence is process death and not power loss.

**Correction, 2026-12-23.** This page said that a caller can write only into the in-memory store, and that Keep could stand behind the port only as another in-memory adapter until keep#82 lands. That was read from the list of gaps and it is wrong. Keep's own tests write whole blobs to disk through its public interface, retain them, and read them back from a store opened again. They were run at Keep `a783487f` on macOS: `cargo test --locked --test catalog_writer`, 12 passed. What is missing is convenience and reclaiming space:

- The steps are chunking, a segment, a catalog and a retention root. Keep's tests put them together in about 490 lines of shared support code. That code belongs in Keep, as one call, and not in the mount.
- Releasing a record frees no space until keep#21. The port's bound has to count released records until then.

A store of plain files in the state directory would have to earn the same evidence against killed processes that Keep already has.

**What the mount would have to link and pin.**

- **A revision.** Keep is version 0.0.0 and unpublished, so the mount would take it as a Git dependency pinned to one full revision, the way it takes `echo-file-aperture`, with the same check that CI builds that revision.
- **Toolchain and license.** Keep needs Rust 1.96 and the workspace builds with 1.100.1. Keep is Apache-2.0.
- **Exact dependency pins.** Keep pins `blake3 =1.8.9`, `rustix =1.1.6`, `cap-std =4.0.3` and `cap-fs-ext =4.0.3`. The workspace's lockfile already holds `blake3 1.8.9`. It holds `rustix 1.1.7`, and Cargo keeps one 1.x of a crate in a lockfile, so linking Keep moves the whole workspace to 1.1.6 or fails to resolve. Tried on 2026-12-23 at Keep `a783487f`: Cargo refuses until `cargo update -p rustix --precise 1.1.6`, and then `warp-drive-core` and `warp-drive-fuse` compile. The lockfile gains thirteen packages, `keep`, `cap-std` and `cap-fs-ext` among them.
- **A filesystem Keep admits.** Keep's durable store admits non-casefolded Linux ext4 or local writable macOS APFS, with one writer. Checked on 2026-12-23 in containers on the development Mac: the root is overlayfs, a mounted host directory is FUSE and a Docker volume is Btrfs, so Keep refuses all three. An ext4 image mounted through a loop device is admitted, and Keep's 12 `catalog_writer` tests pass on it there. The mount needs `SYS_ADMIN` and access to loop devices. Keep's own suite passes on the hosted `ubuntu-latest` runner. Whether that runner's disk, mounted into the container, is admitted was not run.

**Correction, 2026-12-23.** This page said that a container on that Mac could have ext4 only from the host, because the kernel does not list it. The kernel has it as a module and loads it on demand.

**Ruled, 2026-12-23: a record is not its content.** Two refused saves can propose identical bytes. Keep stores them once, and its retention is membership of a namespace and not a count. So releasing one record must not release content that another record names. The mount keeps that relationship and computes it from the records. It publishes content before the record and removes the record before it releases the content. When it starts, it compares every record with the whole listing of the namespace, and finishes or undoes a publication or a deletion that was interrupted. It releases nothing while a record cannot be read. Space is counted as what the store occupies, with its metadata, and not as the sum of content lengths.

**Ruled, 2026-12-23: Keep's list of filesystems is ours.** It applies to the state directory only, whatever the mount presents. Durable storage on anything else is refused with a message that says what is needed, and the mount never falls back to volatile storage. The full durable test with a mount has to run in CI on Linux, on a directory whose admission the job has checked, and the job fails if it cannot run it. Elsewhere that test may be skipped if it says so. More filesystems are Keep's work and hold nothing up here.

Echo made the same decision about Keep for its own content, in `docs/architecture/echo-keep-physical-content-boundary.md`: an Echo-owned port, a Keep adapter behind it, and no production adoption until crash and migration evidence exists. That adapter lives in a separate workspace against a pinned Keep revision. The mount should follow the same arrangement.

File content is not a candidate for Keep. Echo owns admission, and content reaches storage through Echo or not at all.

## The port

The mount owns one port for kept proposals. It belongs in `warp-drive-core`, beside the tree, so that it carries no FUSE types and both the adapter and a command outside the mount can use it.

What the port promises, whatever stands behind it:

1. **Whole records.** A record is kept whole or not at all. A reader never sees a record with one of its parts missing.
2. **Exact bytes or a refusal.** A read returns the bytes that were kept, or a typed refusal. It never returns other bytes or fewer bytes.
3. **Capacity reserved first.** The port grants a reservation for a record before the mount accepts the change the record would be for, or refuses and says which bound. A granted reservation is released, turned into the record or held, and it is never lost. This was "a bound that refuses first" before the owner's ruling under [Retention and space](#retention-and-space).
4. **A stated durability.** Each adapter says whether its records survive a remount. The mount reports that, and never implies more.
5. **Deterministic listing.** Records are listed in the order they were kept, by a sequence number the store issues.
6. **Explicit release.** A record leaves the store only when something asks for that record to be released. Nothing ages out. For the in-memory adapter the only release is the unmount, which releases all of them.

Three adapters are in view:

| Adapter | Survives a remount | When |
| --- | --- | --- |
| In memory | No | First. It is all the in-memory runtime needs, and it lets the surface under `/.warp/` be built and tested. |
| A directory on the host, each record written to a temporary name, synced and renamed | Yes, against process death | Not built. The owner chose Keep instead. |
| Keep | Yes, with Keep's evidence | [#76](https://github.com/flyingrobots/warp-drive/issues/76). It waits for [keep#475](https://github.com/flyingrobots/keep/issues/475), which retains a blob, releases it, lists a namespace and measures the space in use. Keep frees space only after keep#21, so until then what was released counts against the bound. |

## Time

The mount reads no clock for anything it reports: every file's times are the Unix epoch (`adapter.rs:268`). Echo's receipt carries a tick and a commit, which place a submitted proposal in history. A proposal that was never submitted has neither.

Recommendation: a record carries the wall-clock time the mount kept it, labelled as something the host observed. It is never used to order records, which the store's sequence number does, and never sent to Echo. A person looking for the save they lost an hour ago needs it, and nothing else in the record tells them. The cost is that the record is not reproducible from the mount's inputs alone.

**Ruled, 2026-12-22.** Yes, and a record keeps three things apart:

| Field | Meaning |
| --- | --- |
| `observed_at` | The wall-clock time the host reported |
| `tick` | Echo's settlement position, when there is one |
| `operation_id` | The identity of the logical operation |

`observed_at` is optional and is attributed to the host. It is excluded from causal ordering, admission, operation identity and any decision of a deterministic replay.

## Findings that need work

None of these needs a new issue. Each was a decision for the owner or belongs to an issue that exists.

| Finding | Where it goes |
| --- | --- |
| The rule at the space bound, how a kept proposal is released, which shape exposes it, and whether it carries a time | Ruled by the owner on 2026-12-22, as each section above records. The reservation, the slots, the release at unmount and its diagnostics are scope and acceptance of [#46](https://github.com/flyingrobots/warp-drive/issues/46). The three fields of time are in [#43](https://github.com/flyingrobots/warp-drive/issues/43) as well. |
| A port for kept proposals in `warp-drive-core`, with an in-memory adapter | [#46](https://github.com/flyingrobots/warp-drive/issues/46), whose scope already names the port |
| A real-mount test of a directory whose entries appear while the mount runs | Needed only for Shape A. It belongs with the changing tree, in [#22](https://github.com/flyingrobots/warp-drive/issues/22). |
| A state directory for the mount, shared by the Echo log and a durable store of kept proposals | [#30](https://github.com/flyingrobots/warp-drive/issues/30) |
| Echo: return an invocation's replacement bytes through a typed call | Not asked for. The mount would need it only if it leaned on Echo's log, and [Durability](#durability) says why it should not. |

## Not checked

- What the Linux kernel does with a changing directory on this mount. The statements under [Exposure](#exposure) come from the FUSE protocol. Settled since for names that appear: `a_new_record_appears_in_a_listing_and_by_name`.
- Whether an application-level handle can ask Echo for a witnessed envelope.
- Whether Echo can return a site's content at a past coordinate.

- Whether an ext4 directory of a hosted runner, mounted into the acceptance container, is admitted by Keep.
- Keep's durable write was run on macOS only, by Keep's own tests, and not from the mount.
