<!-- SPDX-License-Identifier: Apache-2.0 OR LicenseRef-MIND-UCAL-1.0 -->
<!-- Copyright James Ross / FLYING ROBOTS <https://github.com/flyingrobots> -->

# Write path - consume Echo's file-aperture contract

Status: ACCEPTED with amendments (2026-12-21). The owner approved the direction, required five changes to this record, and ruled on the Echo contract questions it raised. "Rulings" lists all of them. That revision added three rules of its own, on the operation ID, on `close()` and on the stale-save errno. The owner ruled on those three on 2026-12-22, in [#39](https://github.com/flyingrobots/warp-drive/issues/39#issuecomment-7948640263). Applying that ruling left four rules for this record to choose, and the owner ruled on those four the same day, in [#41](https://github.com/flyingrobots/warp-drive/issues/41#issuecomment-7949944702): three approved and one amended. A revision applied that second ruling. The next added what the kernel was measured to do around a staged write and the five rules the staging task follows from it, under "Staging before admission". This one records that the staging task is built: the five rules run on a real mount behind the experimental capability, three invariants have the staging half of their assertions, and one thing the mount showed that the probe could not, under "What the mount showed". Two rules here are this record's own and are listed under "Choices made here", and direct I/O on every open of a staging mount is a third choice, argued where it is made. The revision after that records the owner's third ruling and the first save, under "The first save".

Tracking issues: [#20](https://github.com/flyingrobots/warp-drive/issues/20) (G4a) and [#21](https://github.com/flyingrobots/warp-drive/issues/21) (G4b).

Evidence: [flyingrobots/echo#1741](https://github.com/flyingrobots/echo/pull/1741), nineteen tests, merged into Echo's `main` as `45c6241b1`. They run in Echo's CI on every change.

Contract authority: Echo. The owner's decisions are on [echo#447](https://github.com/flyingrobots/echo/issues/447#issuecomment-7937243892) (identity), [echo#719](https://github.com/flyingrobots/echo/issues/719#issuecomment-7937250168) (contract) and [echo#1154](https://github.com/flyingrobots/echo/issues/1154#issuecomment-7937255082) (read-path scaffold). Where this record and Echo's file-aperture documentation disagree about the contract, Echo's is right and this record is wrong.

Supersedes: decisions 1, 2 and 3 of the G4a design record, `docs/design/g4a-intent-admission-receipts.md` on branch `gate/g4a`, and that record's rules for `flush()` and for staged bytes at `release()`. The branch is kept for reference. Nothing new is built on it.

## Purpose

The G4a design decided admission inside the membrane. A pure `admit(attempted, current)` in `warp-drive-core` compared two mount-global `Basis(u64)` ticks, a test-only handle advanced the tick to make a write stale, and the adapter minted the intent identifier. G4b was then to connect that to Echo.

Echo has moved since that record was written. Its ownership map names `echo-file-aperture` as the contract WARP DRIVE consumes. It has a fixed compare-and-set operation whose validity Echo decides for each target across ticks. It has a durable write-ahead log. This record states what was measured against Echo and the write-path design that follows. It covers both gates because the measurements move the line between them.

## Rulings

Each row of the first table is a decision the owner made on 2026-12-21. The first six came from the owner's review of this record, which was not given on a public thread, so they are restated here. The rest are on the Echo issues linked above.

| Ruling | Applied in |
| --- | --- |
| Echo owns admission. WARP DRIVE owns the filesystem membrane. | [The seam](#the-seam) |
| A clean handle is distinct from an explicitly staged write of identical bytes. A staged proposal has its basis validated. A stale writer never receives confirmation of a save that did not occur. | [Clean and staged handles](#clean-and-staged-handles) |
| A basis token is derived from the coordinate of the read, not minted for each read. Restart and reissuance are established by executable tests. | [Basis tokens](#basis-tokens) |
| An obstructed proposal is recoverable: its original bytes, proposed bytes, basis, obstruction and provenance. This blocks G4b. G4a may show admission without it. | [Recovery](#recovery) |
| `write()` followed by `close()` without `fsync()` is characterized. Bytes a write accepted are never lost silently. It has acceptance coverage and a tracked resolution. | [Close](#close) |
| Runtime evidence is never synthesized. Evidence that is unavailable is represented as unavailable. Every normative invariant has an executable assertion. | [Receipts](#receipts), [Invariants](#invariants) |
| A host file site, a causal site and an optic reading are three identities. | [Identity](#identity) |
| A proposal is `Committed`, `Unchanged` or `Obstructed`. An obstruction keeps its kind. | [Decisions](#decisions) |
| An operation ID, a submission ID and a commit ID are three identifiers. | [Identifiers](#identifiers) |
| Echo's contract is a versioned, in-process Rust API, consumed through a Git dependency pinned to a revision. No wire format. | [The seam](#the-seam) |
| The contract work in Echo may run alongside G4a. G4a introduces no temporary compatibility layer that is known to be thrown away. | [Sequencing](#sequencing) |
| Retiring the read path's scaffold is a separate condition. A working write path does not satisfy it. | [What changes in G4b](#what-changes-in-g4b) |
| Echo is the target runtime. Ambyte stays deferred for authored content policies. File content uses the fixed operation. | [Ambyte](#ambyte) |

Each row of the second table is part of the owner's ruling of 2026-12-22 on the three rules this record had proposed. The ruling is quoted in full in [#39](https://github.com/flyingrobots/warp-drive/issues/39#issuecomment-7948640263).

| Ruling | Applied in |
| --- | --- |
| The mount issues the operation ID. An operation's identity and its proposal are frozen together at submission. A retry keeps that identity. A new staged state after a settlement gets a new one. Uniqueness, retention and retry semantics are agreed with Echo in flyingrobots/echo#1746, which merged on 2026-12-22. | [Identifiers](#identifiers) |
| `flush()` and `fsync()` submit staged content that has no decision. A truncation stages a handle. | [Clean and staged handles](#clean-and-staged-handles), [Close](#close) |
| A terminally stale handle rejects every later write, truncation and synchronization. Reopening makes a new handle and a new basis. The mount never silently rebases. | [Clean and staged handles](#clean-and-staged-handles) |
| A terminal obstruction is distinct from an indeterminate settlement. An uncertain outcome keeps its original operation identity while it is reconciled. | [Close](#close) |
| An early flush can commit intermediate content and advance causal history, and the record says so. The rule is not claimed to end silent success in a shell. | [Early flushes](#early-flushes) |
| Repeated flushes with no staging between them never submit twice. Concurrent flush and write callbacks have a defined serialization order. | [Close](#close) |
| An acceptance probe covers an early truncation flush that succeeds, a competing writer that then commits, and a final implicit close on the stale basis. It characterizes the shell's actual exit status and proves the refused proposal is recoverable. | [Early flushes](#early-flushes) |
| Recoverability remains a prerequisite for production readiness. Keep is a candidate for retaining refused proposals. No hard dependency on it is introduced yet. | [Recovery](#recovery) |
| A stale-basis refusal returns `ESTALE`. The receipt keeps the specific Echo obstruction. Other errno values are reserved for their own failure classes. | [Decisions](#decisions) |

Each row of the third table is part of the owner's second ruling of 2026-12-22. It answered four rules the previous revision of this record had chosen for itself, split the admission task, and reviewed the operation-ID rules Echo had merged. It is quoted in full in [#41](https://github.com/flyingrobots/warp-drive/issues/41#issuecomment-7949944702).

| Ruling | Applied in |
| --- | --- |
| A stale basis permanently ends write eligibility on its handle. That rule is not generalized to every obstruction until each kind's semantics are established. Terminal obstructions are told apart from retryable ones. | [Clean and staged handles](#clean-and-staged-handles), [Not settled](#not-settled) |
| An uncertain handle accepts no new change. It is frozen until its outcome is reconciled. | [Close](#close) |
| A truncation by path stays refused, for G4a. | [Clean and staged handles](#clean-and-staged-handles) |
| An infrastructure failure and an indeterminate settlement return `EIO`. The receipt keeps the two apart. | [Decisions](#decisions), [Receipts](#receipts) |
| An indeterminate settlement is never reclassified as a definitive refusal of the original operation solely because its retry was answered as stale. | [Identifiers](#identifiers), [Close](#close) |
| Forgetting a decision does not permit a new decision under the same operation identity. Echo's rule for a retry after its record expired is to be reconsidered, in a design issue that blocks neither staging nor the two Echo tasks ahead of admission. | [Identifiers](#identifiers) |
| Staging is split from admission. Behavior that stages and cannot save sits behind an explicit experimental or test capability until admission exists. A mount started with `--writable` alone keeps refusing writes until then. The page cache and the delivery of a truncation are measured before the staging implementation is chosen. | [Staging before admission](#staging-before-admission) |
| Keep is approved as a recovery candidate behind a port. No hard dependency. | [Recovery](#recovery) |
| Recovery capacity is reserved before a speculative change is accepted, a truncation included. A change that cannot be reserved for is refused with `ENOSPC`. A reservation is released on definitive success, becomes the record on obstruction and is held through an indeterminate settlement. Ruled 2026-12-22, with the three rows below. | [Recovery](#recovery) |
| A kept proposal is released only at unmount while records are volatile. The destructive consequence of an unmount is documented and reported. Durable recovery gets an explicit management command, not deletion through the filesystem. | [Recovery](#recovery) |
| Kept proposals are exposed in fixed numbered slots for G4b. A slot is an address and never an identity. Directories named by operation ID remain the eventual target. | [Recovery](#recovery) |
| A record may carry a wall-clock time the host observed. It is kept apart from the tick and the operation ID, and out of ordering, admission, identity and replay. | [Recovery](#recovery) |
| A staged change must not invalidate an unrelated reader's existing mapping of committed content. An experimental flag permits incomplete functionality, and it does not waive that. The staging capability does not merge while it breaks this. Ruled 2026-12-22, with the two rows below. | [Speculative isolation](#speculative-isolation) |
| What `fstat` promises a staged handle was narrowed for experimental staging only: its own length where the kernel names the handle, and the saved length otherwise. The staging mount no longer needs it, since each open has a node of its own. | [Speculative isolation](#speculative-isolation) |
| A synchronous write is refused with `EIO`, and the 16 MiB limit applies to each request. That `copy_file_range` from a staged handle copies the saved bytes stays visible as an unresolved consistency concern for a mount that saves. | [Not settled](#not-settled) |
| Each independent open gets a kernel node of its own, under the experimental staging flag. Duplicated and inherited descriptors go on sharing a session. "This authorizes the implementation and investigation. Production adoption remains undecided." No mutual exclusion is claimed where none exists, `fuser` is not forked, and refusing staged truncation is the fallback. Ruled later on 2026-12-22. | [Speculative isolation](#speculative-isolation) |
| Whether a mount that saves uses separate nodes is decided before flyingrobots/warp-drive#41 enables it, in flyingrobots/warp-drive#68. | [Not settled](#not-settled) |
| Capability-first covers reads as well as saves. A caller without the authority to discover a site cannot tell an absent one from an inaccessible one. Echo enforces it, in flyingrobots/echo#1752. | [Not settled](#not-settled) |

Each row of the fourth table is part of the owner's third ruling of 2026-12-22, which settled what stood before the first save.

| Ruling | Applied in |
| --- | --- |
| Each open has a kernel node of its own on an explicitly experimental, in-memory G4a admission mount. The documented exception for file leases extends to that volatile capability and to nothing else. Ordinary `--writable` stays unavailable. The gate records its filesystem compatibility limitations explicitly. Ruled in flyingrobots/warp-drive#68. | [The first save](#the-first-save) |
| Production compatibility is a decision of its own, and it blocks a production writable mount. A bounded investigation comes first, into speculation scoped to a workspace, explicit transaction objects over shared canonical inodes, and honest refusal of leases for a mount. No kernel patches and no dependency forks. | [Not settled](#not-settled) |
| The namespace is live, and each open is a coherent reading. A new open observes admitted history at the current frontier. An existing handle keeps its captured projection and its private staged changes. A successful settlement advances the writer's projection. A directory enumeration captures one coherent reading. A mount pinned to history is a future extension. Ruled in flyingrobots/warp-drive#29. | [The first save](#the-first-save) for opens. The rest is G4b's |
| Persistence is an explicit state directory, with a log and recovery Echo owns, exclusive ownership of the runtime, a deliberate genesis, a compatibility check, and recovery that fails closed. Nothing is reinitialized silently. Admitted history is stored apart from rejected and indeterminate proposals. Ruled in flyingrobots/warp-drive#30. | [What changes in G4b](#what-changes-in-g4b) |
| A forgotten operation is never evaluated afresh merely because its record expired. When the original decision cannot be established the answer is `OutcomeUnknown`. Ruled in flyingrobots/echo#1756. | [Identifiers](#identifiers), [Not settled](#not-settled) |
| A site's binding is versioned and has a witnessed lifetime. Replacing a file or upgrading its identity is an explicit transition that invalidates the bases it affects. Two names share a site only on demonstrated coherent content authority. Ruled in flyingrobots/echo#1760. | [Identity](#identity) |

Each row of the fifth table is part of the owner's fourth ruling of 2026-12-22, on what a production mount promises. It was made in flyingrobots/warp-drive#72, which has its full text, on the evidence of the [speculation research](../research/speculation-scope.md).

| Ruling | Applied in |
| --- | --- |
| A change is private to a workspace. A read-only committed view stands beside the workspaces. A workspace is an environment that cooperating processes share. It is not by itself a worldline, a Kitten or an authority boundary. | [Workspaces](#workspaces) |
| Content admitted elsewhere appears in the committed view. A workspace takes it in through an explicit refresh. A successful save advances the basis of the file it saved. Unsaved changes keep their bytes and their original basis. Nothing is rebased silently. | [Workspaces](#workspaces) |
| A workspace is selected explicitly. The identity of a workspace, the identity of a Kitten, delegated authority, causal coordinate and target worldline are independent of each other. Several Kittens may take part in one worldline. | [Workspaces](#workspaces) |
| A proposal is one file at first. The recovery guarantees hold, and a partly settled workspace is reported as one. Creation, atomic replacement, rename and removal are investigated before the complete production workspace is built. | [Workspaces](#workspaces) |
| The experimental mounts must refuse file leases honestly. They do not yet: a lease is still granted and excludes nobody. | flyingrobots/warp-drive#84 |
| Forking is an explicit semantic operation, and copy-on-write is an optimization. Ordinary filesystem activity never forks a worldline by implication. Historical recordings stay immutable. | WP-29 under [Invariants](#invariants) |
| A speculative effect must not disturb an established reading outside its declared speculative scope. This amends the ruling on flyingrobots/warp-drive#29. | WP-28 under [Invariants](#invariants) |
| Writing under `--writable` stays off until conformance is demonstrated. | flyingrobots/warp-drive#91, then flyingrobots/warp-drive#73 |

The owner's fifth ruling of 2026-12-22 is on names: creating, replacing, renaming and removing files in a workspace. [Names in a workspace](workspace-namespace.md) has its text and applies it.

## What was measured

The witness binds the types of `echo-file-aperture` to a real Echo runtime. Each file site is a typed atom on its own node in one worldline. A projection keeps the evaluation basis Echo named at that read. A proposal is Echo's fixed compare-and-set Action submitted on that kept basis. The binding compares nothing itself.

Its nineteen tests are in two groups. Sixteen are conformance tests: behavior the contract intends and Echo already has. Three are characterization tests: places where Echo disagrees with the contract today.

### What Echo already does

| Measured in Echo | What it means for the mount |
| --- | --- |
| A save on the basis its writer read commits. Echo's receipt names the submission, the commit, both state roots and the tick. | The mount can report Echo's identifiers. It mints none of them. |
| A save on a basis the site has left is obstructed with `BasisChanged`. That holds after the site returns to the same bytes, and when the proposed bytes equal what the writer read or what the site holds now. | Echo decides staleness. Content equality is not basis validity, and the membrane needs no comparison of its own. |
| A commit to one file leaves a basis for another file valid. | A basis belongs to a file, not to the mount. Saving `README.md` does not stale an open handle on `src/main.rs`. |
| An obstruction takes a Tick and moves no basis. | A refused save is recorded history and costs no other writer anything. |
| Saves to two files submitted before one Tick share one commit. A second save to the same file in that Tick is `RejectedFootprintConflict`, not `BasisChanged`. | Echo has two kinds of late writer once saves share a Tick. A receipt keeps them apart. |
| A token the host never issued is unknown, and nothing is submitted for it. | An unknown basis is not a stale basis. |
| Two reads at one coordinate reissue the same token. Reads of unchanged content at different coordinates issue different tokens, and both stay valid. | A token names a site and a coordinate. It does not name a read. |
| A token issued before a restart is unknown to a fresh host until that host reads the site at the same coordinate, which reissues the identical token. A token for a coordinate the site has left stays unknown. | After a remount, a handle must read again. The host does not call a token stale when it cannot show the token was ever valid. |
| A fresh host on the same filesystem log holds the saved bytes, still reports the save's outcome, and keeps saving. A second live host cannot open that log. | Durable history works today, and one process owns it. |
| 300 KiB of content commits. | The fixed operation is not bound by the 64 KiB input ceiling of authored packages. |

### Where Echo disagrees with the contract today

| Measured in Echo | What the contract requires |
| --- | --- |
| A valid proposal of identical bytes commits a Tick whose state root does not move, and makes a competing writer's basis stale. | `Unchanged`, with every other valid basis left valid. |
| A submission is identified by the bytes of its envelope. A second writer that read at the same coordinate and proposes the same bytes sends the same submission. Echo runs nothing and answers `Committed` with the first writer's receipt. It still answers `Committed` after a third writer has replaced those bytes. | Each logical operation has its own identity. A stale writer is never told a save occurred. |
| The contract's types have one refusal, the `StaleBasis` error. A stale basis and an unknown basis both become it. | Distinct, typed obstructions. |

This table is the measurement of 2026-12-21. The contract has since got distinct obstructions, and Echo has a crate, `echo-file-aperture-runtime`, that puts the runtime behind the contract. Nothing here links that crate or has measured it: that is flyingrobots/warp-drive#30.

The first two are in the runtime. Closing them needs a change in Echo. A mount that read the current content and compared it before submitting would open a gap between the check and the submission, and the contract forbids that gap.

The tests pass on macOS and in Echo's CI on Linux.

A mutation check shows the tests depend on the kept basis. A binding that submits on a basis taken at submission time fails ten of the nineteen.

`echo-file-aperture` also resolves as a Git dependency pinned by revision and compiles under Rust 1.100.1. The main workspace can use the contract's types without a sibling Echo checkout.

## Design

### The seam

Echo owns admission. WARP DRIVE owns the filesystem membrane: FUSE callbacks, host I/O, errno, and the `/.warp/` files.

The write path speaks the file-aperture contract and nothing below it: a file site, a basis token, a content projection, a content proposal, and a decision. `warp-drive-core` holds no admission rule and compares no bases.

Echo owns three things behind the contract: the pure contract crate, an in-memory reference with no runtime, and a binding to its trusted runtime. WARP DRIVE receives an application handle. This repo's `runtime` axis (`in-memory`, `echo-rlib`) selects between the reference and the binding, so the FUSE code is the same for both.

WARP DRIVE links the contract in process, as a Git dependency pinned to a revision. There is no wire format.

### Identity

Three identities are kept distinct.

| Identity | What it is in the mount |
| --- | --- |
| Host file site | The mount's identity for a file within this mount. The mount assigns it, as it assigns an inode. |
| Causal site | The logical target in Echo that a save is about. In Echo today that is a node and its content attachment. |
| Optic reading | What a handle holds after `open()`: a projection of the causal site at one worldline coordinate. |

A host file site resolves to a causal site through an explicit binding the mount declares, scoped to that mount. A file with no binding, or with more than one, is a typed obstruction. A path alone grants no authority, and two files with equal paths or equal bytes are not thereby the same causal site.

The basis token stands for an optic reading. It is opaque to the mount.

### Clean and staged handles

A handle is **clean** from `open()` until something stages a change on it. A clean handle proposes nothing. `open()` then `close()` submits nothing, and so does `open()`, `fsync()`, `close()`.

A handle is **staged** once a `write()` or a truncation has changed what it holds, and further changes keep it staged. A truncation is an `open()` with `O_TRUNC`, or an `ftruncate()` on the handle. A handle opened with `O_TRUNC` is therefore staged from the start: it holds no bytes, on the basis its `open()` read. Without this an emptied file would never be saved.

A staged handle always proposes, and the aperture always validates its basis first. That is true when the staged bytes equal what the handle read, and when they equal what the file holds now. The mount never skips a proposal because the bytes look the same.

A handle is **stale** once the aperture has obstructed one of its proposals for a stale basis. Stale is terminal. Every later `write()`, truncation, `fsync()` and `flush()` on the handle returns `ESTALE`, and nothing more is staged or submitted. The handle's basis can never become valid again, so accepting more bytes on it would be accepting bytes the mount already knows it will refuse. The writer reopens the file. That makes a new handle on a new basis, and the writer decides what to do with what it now reads. The mount never moves a handle to a newer basis on its own.

Only a stale basis does that. The contract has five other kinds of obstruction: unknown basis, footprint conflict, policy denial, missing evidence and unresolved site. The owner ruled on 2026-12-22 that the stale handle's rule is not extended to them until each kind's semantics are established, and none has been. So an obstruction of another kind decides the staged state and leaves the handle as it is. `fsync()` or `flush()` returns that kind's errno. The handle still holds its staged bytes and still reads them back. Its staged state now has a decision, so a later `flush()` or `fsync()` with nothing new staged submits nothing and returns the same errno. A change staged afterwards is a new staged state and goes out as a new operation, on the handle's unchanged basis. This default ends nothing and retries nothing by itself. It is this record's choice and not a ruling, and [Not settled](#not-settled) lists what replaces it.

A handle is **uncertain** when a submission ended with no decision. That is not an obstruction, and the handle is not stale. A handle is **unresolved** when the retry of an uncertain submission was answered with an obstruction, which does not show what happened to the first submission. [Close](#close) covers both.

A truncation by path, `truncate()`, arrives with no handle. There is no basis it was read on, and a path alone grants no authority, so it stays refused. The owner approved that for G4a.

```mermaid
stateDiagram-v2
    [*] --> Clean: open()
    [*] --> Staged: open() with O_TRUNC
    Clean --> Staged: write() or truncation
    Clean --> [*]: close(), nothing proposed
    Staged --> Clean: Committed or Unchanged
    Staged --> Stale: Obstructed, stale basis
    Staged --> Staged: Obstructed, another kind
    Staged --> Uncertain: no decision
    Uncertain --> Clean: same operation retried, Committed or Unchanged
    Uncertain --> Uncertain: same operation retried, no decision
    Uncertain --> Unresolved: same operation retried, Obstructed
    Staged --> [*]: release(), bytes to recovery
    Uncertain --> [*]: release(), bytes and operation ID to recovery
    Unresolved --> [*]: release(), bytes and operation ID to recovery
    Stale --> [*]: release(), proposal recoverable
```

Every `open()` reads a projection and keeps its basis. Each arrow out of Staged or Uncertain that names a decision is a `flush()` or an `fsync()`.

Stale has no way back to staged, and neither has Unresolved. The earlier revision of this record let a `write()` revive an obstructed handle, and the first ruling of 2026-12-22 removed that for the stale handle.

The decisions a staged handle can receive:

| Handle's basis | Staged bytes | Decision |
| --- | --- | --- |
| Valid | Differ from current content | `Committed` |
| Valid | Equal current content | `Unchanged` |
| Stale | Differ from current content | `Obstructed` |
| Stale | Equal what the handle read | `Obstructed` |
| Stale | Equal current content | `Obstructed` |
| Stale, and the file has returned to the bytes the handle read | Any | `Obstructed` |

### One save

```mermaid
sequenceDiagram
    participant A as Writer A
    participant B as Writer B
    participant M as Mount (FUSE)
    participant F as File aperture
    participant E as Echo
    A->>M: open(README.md)
    M->>F: projection(site)
    F-->>M: bytes, basis a
    B->>M: open(README.md)
    M->>F: projection(site)
    F-->>M: bytes, basis b
    A->>M: write(), fsync()
    M->>F: propose(operation 1, site, basis a, bytes)
    F->>E: compare-and-set on the basis read
    E-->>F: Committed
    F-->>M: Committed, new basis
    M-->>A: ok
    B->>M: write(), fsync()
    M->>F: propose(operation 2, site, basis b, bytes)
    F->>E: compare-and-set on the basis read
    E-->>F: Obstructed (BasisChanged)
    F-->>M: Obstructed (stale basis)
    M-->>B: ESTALE
```

- `open()` asks for a projection and keeps its basis token on the handle.
- `write()` stages bytes on the handle. Nothing reaches the aperture.
- `fsync()` on a staged handle submits one proposal: the operation ID, the site, the handle's basis token and the staged bytes. `Committed` and `Unchanged` return success, and the handle is clean again on the basis the decision returned. `Obstructed` returns the obstruction's errno and the file is unchanged. For a stale basis the errno is `ESTALE` and the handle is stale.
- `close()` is covered under [Close](#close).
- `release()` moves a staged state that has no decision to [Recovery](#recovery) and drops the rest of the handle's state. It cannot report a failure.

### Decisions

The aperture answers a proposal with one of three decisions. The mount maps them to errno and reports them in full in the receipt.

| Decision | `fsync()` and `close()` return | File content |
| --- | --- | --- |
| `Committed` | Success | The staged bytes |
| `Unchanged` | Success | As it was |
| `Obstructed`, stale basis | `ESTALE` | As it was |
| `Obstructed`, any other kind | An errno for that kind. Never success | As it was |

`ESTALE` is the errno of a stale-basis refusal, as the owner ruled on 2026-12-22. Its message, "Stale file handle", says what happened. The acceptance run has to show the kernel delivers it unchanged from both `fsync()` and `close()`.

An obstruction keeps its kind in the receipt: stale basis, unknown basis, footprint conflict, policy denial, missing evidence, or unresolved site. The receipt carries the obstruction Echo returned and never merges two kinds, including where two kinds share an errno.

A malformed request, an infrastructure failure and an indeterminate settlement are not obstructions. They are reported as errors, and a receipt for one says no decision was reached. When the proposal had been sent before the failure, it also says the save may have landed. That is every indeterminate settlement, and it is an infrastructure failure that came after the proposal was sent. It does not say the save was refused. None of them returns `ESTALE`, which would tell a writer its basis was stale when nothing has shown that.

An infrastructure failure and an indeterminate settlement both return `EIO`, as the owner ruled on 2026-12-22. `fsync()` returning `EIO` already means "this may not have been written" to every program, and that is exactly what is known. One errno covers two different facts, so the receipt keeps them apart: it says which of the two happened, and only the indeterminate settlement says a submission was accepted. Either one can follow a proposal that was sent, and [Receipts](#receipts) says how the receipt reports that.

### Basis tokens

The mount treats a token as opaque. It stores the token `open()` returned, hands it back in the proposal, and replaces it with the token a decision returns. It never compares two tokens and never derives one.

What the witness shows about tokens, and what the mount may rely on:

- Several tokens can be valid for one file at once.
- A change to another file leaves a token valid.
- A token is not unique to a read. Two handles that opened a file at the same coordinate hold the same token.
- A token from before a remount is unknown until the file is read again.

The third point has a consequence. Two handles with the same token that stage the same bytes send identical proposals unless something else distinguishes them. The operation ID is that something.

### Identifiers

| Identifier | What it names | Who issues it |
| --- | --- | --- |
| Operation ID | One logical save | The mount |
| Submission ID | One submission to the runtime | Echo |
| Commit ID | One commit in a worldline | Echo |

The mount issues the operation ID, as the owner ruled on 2026-12-22. Only the mount knows whether an `fsync()` followed by a `close()` is one save reported twice or two saves, so only the mount can say when two requests are the same operation.

An operation's identity and its proposal are frozen together when the mount submits them: the ID, the site, the basis and the staged bytes. A retry of that submission sends the same four. A handle gets a new operation ID when it stages a change after a settlement, and not before.

Echo's contract fixes the rest, in version 2. Its rules are in Echo's [file aperture topic](https://github.com/flyingrobots/echo/blob/b8468ab7be7e6ebcdd9919b37fb3b516eee0ee36/docs/topics/FileAperture.md), and the pin here has included them since 2026-12-23.

- **Format.** An operation ID is a session and a number. The aperture issues the session, and names it by the aperture's own incarnation and an ordinal. The mount gives the number, which counts from one. The ID is printed as `<incarnation>/<session>/<number>`.
- **Uniqueness.** A session's identity is never issued twice. The mount opens one session for its saves when it starts, numbers every handle's saves in it, and never sends one number with two different inputs. No later mount opens it again. [The first save](#the-first-save) says how the mount makes its IDs.
- **Retry.** A retry is the same ID with the same site, basis and bytes. It gets the decision the operation first got, and nothing is written a second time. A retry of an obstructed operation gets the same obstruction.
- **Reuse.** The same ID with a different site, basis or bytes is refused as a malformed request. It is never answered with the earlier success.
- **Retention.** The aperture remembers a decision until the mount acknowledges it. A proposal acknowledges every number up to the one it names, and the aperture takes no acknowledgement that covers an operation it did not decide.
- **Window.** A session takes numbers up to 64 past the last one acknowledged. The aperture answers a higher one with `WindowFull`, and decides and remembers nothing.
- **After it is forgotten.** An operation that was acknowledged, or whose session ended, is answered `OutcomeUnknown` and is never decided again. The owner ruled that on 2026-12-22 in flyingrobots/echo#1756. Before, the aperture decided a forgotten operation afresh, and one operation could get two different settlements.

**What the mount acknowledges.** Each proposal acknowledges the operations up to the first one the mount is not finished with. The mount is finished with a save that was made. It is finished with a refusal once the recovery record exists, and not before. It is never finished with an operation that got no decision, not even after the handle is released and a record says that the outcome is unknown. That record carries the operation ID so that the outcome can be looked up, and an acknowledgement would let the aperture forget the answer.

**What a full window does.** One operation that got no decision holds the acknowledgement back, because the contract takes no acknowledgement of a number that was never decided. Its outcome may be unknown, or the aperture may have turned the request away as malformed. After 63 more the mount has no number to give. It counts by itself, so it proposes nothing then, and the `fsync()` or `close()` fails with `ENOSPC`, the errno of a mount with no room for a record. The handle keeps its bytes and still takes changes, and the next such call saves them if the older operation is settled by then. If the handle is released first, a record keeps the bytes as never submitted. Nothing is dropped to make room. When the handle of the older operation is gone, nothing can settle it today, and that mount saves nothing more once its window is full. [Reconciling an uncertain operation](#reconciling-an-uncertain-operation) says what has to replace that. A change that was never submitted gets the name in its record from a second session in which nothing is ever proposed. A number of the first session that was given and not proposed could never be acknowledged past.

**What an unknown outcome does.** `OutcomeUnknown` is not a refusal, not a success, and not leave to try again as something new. The call returns `EIO`, the handle stays uncertain and takes no change, and a later `fsync()` or `close()` asks about the same operation.

**What content that is too large does.** An aperture may hold no more than so many bytes in one file. The mount checks that before it gives the save a number. The call fails with `EFBIG`, nothing is proposed, no other save is affected, and the handle keeps its bytes, so that it can be made shorter and saved. If it is released first, a record keeps them as never submitted. The mount cannot ask the contract for the limit. The contract names it only in the error for content past it, and by then a number is spent that will never be decided: one ID names one input, so the number cannot carry a shorter content, and it cannot be acknowledged. So the code that connects an aperture states its limit, in `Propose::content_limit`. An aperture that turns content away without having stated a limit is connected wrongly. The bytes are kept at once then, and the operation holds its place in the window. Answered to a retry, that error settles nothing. The in-memory aperture has no limit, so only a scripted aperture has shown any of this.

**What an obstructed retry does.** The owner ruled that an indeterminate settlement is never reclassified as a definitive refusal of the original operation solely because its retry was answered as stale. The handle becomes unresolved, as [Close](#close) describes, and its outcome stays unknown.

#### Reconciling an uncertain operation

The owner ruled on 2026-12-23 that what the mount does with an uncertain operation is approved as temporary, in these words:

> Require durable reconciliation rather than restart as the eventual escape from an exhausted window. Distinguish an authoritative recovered settlement from an obstruction encountered while querying an uncertain operation.

- **An authoritative recovered settlement** is the original decision of the operation, replayed from the runtime's record. Only that establishes what happened. A replayed refusal is a refusal, and a replayed commit is a save.
- **An obstruction met while asking** is new. It says that the question was obstructed, and nothing about the first submission. The outcome stays unknown.

A receipt does not say which of the two it is. Version 2 answers a retry with the decision the first submission reached, and decides the operation now if the first reached none. Both arrive in the same type. So the mount treats every obstruction of a retry as the second kind, and only `Committed` or `Unchanged` settles an uncertain operation.

At the mount's own port the difference would be a type: `Propose::propose` would return a recovered settlement or a new decision as two variants, and only the first could turn an uncertain handle into a refused one. It is not built, because nothing could fill it in truthfully. Echo has to say it first, by a mark in the receipt or by a call that looks an operation up and never decides it.

Starting the mount again is not the recovery strategy. It gives a new window on the in-memory mount only because everything else is gone too. A durable mount has to reconcile each uncertain operation against the runtime's record, also after its handle is gone, and only then acknowledge it. flyingrobots/warp-drive#30 owes that.

Reusing an operation ID with different input never silently succeeds, and Echo's reference asserts that.

The in-memory reference has no submission and no commit. A receipt from it says so. The membrane does not invent a value for either.

### Close

`close()` reaches a FUSE filesystem as two callbacks. `flush()` runs whenever a copy of a descriptor is closed, and its result becomes that `close()`'s return value. `release()` runs once, after the last copy is gone, and its result is discarded.

The G4a record said `flush()` never submits and `release()` drops staged bytes. Under those rules a program that writes and closes and never calls `fsync()` would see success and change nothing. That is silent loss, and it is not acceptable.

The rule that replaces it, as the owner ruled on 2026-12-22:

1. `flush()` and `fsync()` on a staged handle whose staged state has no decision submit the proposal and return the result. `Committed` and `Unchanged` are success, and the handle is clean on the basis the decision returned. `Obstructed` is the obstruction's errno. For a stale basis that is `ESTALE` and the handle is stale. For another kind the handle keeps its staged bytes, as [Clean and staged handles](#clean-and-staged-handles) says. This is the rule for a first submission. The retry of an uncertain submission follows the rules below, and an obstruction answered to it returns `EIO`.
2. A staged state is one operation and is submitted once. A `flush()` or `fsync()` that finds nothing staged since the last decision submits nothing. On a clean handle it returns success. On a stale handle it returns `ESTALE`. On a handle whose staged state was obstructed for another reason it returns that obstruction's errno. So repeated flushes with no staging between them never send a second submission, and a descriptor that was duplicated and closed twice saves once.
3. `release()` on a handle whose staged state still has no decision does not drop the bytes. It moves them to [Recovery](#recovery).
4. Callbacks on one handle are applied one at a time, in the order the mount takes them from the kernel. A submission is part of the callback that makes it, so nothing else touches the handle while the aperture decides. A `flush()` taken before a `write()` submits exactly what was staged before it, and the `write()` then stages on whatever state the decision left. A `write()` taken first is part of what the `flush()` submits. No proposal ever holds part of a write.

A staged state with no decision is in one of two situations, and the handle tracks which. It may never have been submitted. Or it may have been submitted and ended in an infrastructure failure or an indeterminate settlement, and then the runtime may already have committed it. The second is the uncertain handle. It is not a terminal obstruction and the handle is not stale: nothing has shown its basis was refused. The mount keeps the two situations apart:

- The uncertain proposal stays frozen as it was submitted, and the handle is frozen with it. A `write()` or a truncation on an uncertain handle returns `EIO` and stages nothing, because the mount cannot say which basis a new change would be staged on. The owner approved that on 2026-12-22: frozen until reconciled.
- A later `fsync()` or `flush()` retries the frozen proposal under its original operation ID, so a save that did land is not applied a second time. A retry answered `Committed` or `Unchanged` reconciles the outcome. The bytes are saved, the call returns success, and the handle is clean on the basis the decision returned. A retry that again ends with no decision leaves the handle uncertain.
- A retry answered `Obstructed` reconciles nothing. When this was ruled, Echo decided a retry afresh once it had forgotten the operation, so an obstruction could be the first submission's real refusal or its own commit seen from the other side. Echo no longer does that. The answer still does not say whether it is the original settlement or an obstruction met while asking, so the rule stands: see [Reconciling an uncertain operation](#reconciling-an-uncertain-operation). The call returns `EIO` and not the obstruction's errno. The handle is unresolved: it takes no new change, every later `write()`, truncation, `fsync()` and `flush()` returns `EIO`, and nothing more is sent for it, because the aperture's answer cannot change. The outcome is recorded as unknown, with the answer the retry got beside it. The owner ruled this for a stale answer. This record applies the same rule to the other kinds, because none of them shows the first submission was refused either.
- A recovery record says "never submitted" only for bytes that never reached the aperture. For a submitted state it says the outcome is unknown and carries the operation ID, so the outcome can still be looked up. A record that said nothing was submitted, when the save may have landed, would invite its reader to replay it.

Many programs ignore what `close()` returns. For those programs an obstruction at `close()` is invisible. Rule 1 cannot fix that, and it is the reason an obstructed proposal has to be recoverable.

G4a's acceptance run covers `write()` then `close()` without `fsync()` for a valid basis and for a stale one. The close task, [#42](https://github.com/flyingrobots/warp-drive/issues/42), owns that coverage.

### Early flushes

A `flush()` is not the writer saying it is done. The kernel sends one when any copy of a descriptor is closed, and three ordinary things make copies:

- A process that spawns a child gives the child a copy of each descriptor. The child closes its copy when it reaches `exec`.
- A program duplicates a descriptor and closes one of the two.
- A shell that runs `command > file` opens the file, duplicates it onto standard output and closes the original, all before the command writes.

Two real-mount tests from flyingrobots/warp-drive#38 show the first two on a clean handle. The third is a trace of `echo text > file` under `bash` 5.2.15 and under `dash` in the acceptance image, taken with `strace` on 2026-12-22. Both shells make the same calls:

```text
openat("file", O_WRONLY|O_CREAT|O_TRUNC) = 3
fcntl(1, F_DUPFD, 10)                    = 10
dup3(3, 1, 0)                            = 1
close(3)                                 = 0    first flush, before any byte is written
write(1, "text\n", 5)                    = 5
dup3(10, 1, 0)                           = 1    closes the file: last flush, result discarded
close(10)                                = 0
```

Under rule 1 an early flush of a staged handle submits what is staged at that moment. Three consequences follow, and none of them is hidden:

- **An early flush can commit intermediate content.** If the aperture commits it, that content is a commit in causal history like any other. Every reader sees it, and it makes every other handle's basis for that file stale. For `command > file` the intermediate content is the empty file. For a writer that spawns a child between two writes it is the half that was written.
- **One writer can make several saves.** After an early flush commits, the handle is clean on the new basis. What the writer stages next is a new operation on that basis, so a handle's own earlier save never obstructs its later one.
- **A shell can still report success for bytes that were not saved.** The last `flush()` of `echo text > file` runs inside `dup3()`, which does not report what that close returned. So no rule can fail that command through `close()`. The ruling does not claim otherwise.

What the rule does give a shell depends on when the writer went stale:

| When a competing writer commits | What the shell's writer sees |
| --- | --- |
| Before the shell opens the file | Nothing. The `open()` reads the competitor's content as its basis, and the save is an ordinary one. |
| Between the shell's `open()` and its first `close()` | The early flush submits the truncation and is obstructed. The handle is stale, the `write()` that follows returns `ESTALE`, and shells check `write()`. |
| After the first `close()` and before the last | The early flush committed the truncation. The final flush is obstructed, and `dup3()` discards that result. The shell exits as if the save happened. The refused proposal is recoverable, and nothing else tells the writer. |

Every row was a prediction from the trace and the rules when this was written. The third is the one the owner asked to have probed, and flyingrobots/warp-drive#42 ran it on 2026-12-22, in `bash` and in `dash`. It came out as predicted: a builtin exits with 0, the file keeps the other writer's bytes, and the shell's last proposal is refused as stale. An external command depends on the program. In `cat source > file`, GNU `cat` closes its own standard output, reports the error, and exits with 1. The uutils `cat` that Ubuntu 26.04 installs does not check that close, and exits with 0. The [method surface topic](../topics/fuse-method-surface/README.md#what-a-shells--does) has the measurements. The second row has not been run through a shell. That the refused proposal is recoverable is not built, and the recovery task has to prove it.

### Recovery

An obstructed proposal is not discarded. The minimum the mount keeps for each one:

| Part | Content |
| --- | --- |
| Original bytes | What the handle's basis read |
| Proposed bytes | What the handle staged |
| Basis | The token the proposal held |
| Obstruction | Its kind, and the evidence the aperture returned with it |
| Provenance | The operation ID, the host file site and its path when the proposal was made, and which callback submitted it |

The same record is kept for staged bytes that have no decision at `release()`. In place of an obstruction it says one of two things: the proposal was never submitted, or it was submitted and its outcome is unknown. [Close](#close) says why those two stay apart.

The record outlives the handle. It is still there after `release()`.

flyingrobots/warp-drive#46 built this for the experimental in-memory mount. A record is a numbered directory under `/.warp/intents/` with `original`, `proposed` and `receipt`, listed in `index` and named from `last`. A slot is shown only once it holds a record. [The recovery topic](../topics/write-path-recovery/README.md#what-is-built) describes it. There an unmount destroys every record. For the Echo runtime a record should survive a remount, which flyingrobots/warp-drive#76 owes.

The investigation's findings are in [the recovery topic](../topics/write-path-recovery/README.md). In short: a directory that appears while the mount runs needs a tree that can change, which the mount does not have, and a fixed set of slots does not. Echo's log holds a submitted proposal's bytes and can return them, and it never holds a proposal that was not submitted. So the mount keeps every record behind a port of its own.

The owner ruled on the investigation's four open questions on 2026-12-22, and the topic records each ruling where it applies. Recovery capacity is reserved before the mount accepts a speculative change, so that every accepted change has room for its record, and a change that cannot be reserved for is refused with `ENOSPC`. Records are exposed in fixed numbered slots and, while records are volatile, released only at unmount. That makes an unmount with records outstanding a destructive operation, which the mount has to report. Durable records are released by an explicit management command. A record may carry the wall-clock time the host observed, which nothing in ordering, admission, identity or replay reads.

This blocks G4b. A runtime-backed write path that loses refused proposals is not complete, and recoverability is a prerequisite for production readiness. G4a may pass without it.

[Keep](https://github.com/flyingrobots/keep) is a candidate for holding kept proposals. It is content-addressed storage that returns the exact bytes an identity names or refuses, with staging, explicit commit and retention roots. A recovery record that names its original and proposed bytes by Keep identity would get that guarantee for the one set of bytes the membrane holds on its own. The owner ruled Keep an appropriate candidate on 2026-12-22 and ruled out a hard dependency, and said so again in the second ruling that day: a recovery candidate behind a port. So kept proposals sit behind a port the mount owns, and the investigation says what Keep would have to provide before anything links it. File content is a different matter and is not a candidate: Echo owns admission, and content reaches storage through Echo or not at all.

### Receipts

`/.warp/intents/last` reports the aperture's decision for the most recent proposal. It reports what the aperture returned and adds nothing.

A receipt accounts for: the disposition; the obstruction kind, if any; the operation ID; the site; digests of the proposed bytes and of the resulting content; the basis the proposal held and the basis that replaced it; and the runtime's identifiers, which for Echo are the submission, the commit, the state roots and the tick.

A proposal that got no decision has a receipt too. It says no decision was reached and which failure that was, an infrastructure failure or an indeterminate settlement. The two return the same errno, and only the second says a submission was accepted.

That receipt also says whether the proposal had been sent when the failure happened. If it had, the receipt says the save may have landed. That covers every indeterminate settlement, and it covers an infrastructure failure after the proposal was sent, because the runtime may have committed a proposal whose answer never arrived. Only a failure before anything was sent is reported as a save that did not happen. A mount that cannot tell whether the proposal was sent reports that it may have been.

"Adds nothing" has one consequence that is easy to get wrong. When the retry of an uncertain submission is answered with an obstruction, the aperture's answer is an obstruction and the first submission's outcome is still unknown. A receipt that reported only the answer would tell its reader the save was refused, which is the reclassification the owner ruled out. So that receipt says it answers a retry, reports the first submission's outcome as not known, and carries the obstruction beside it as what the retry got. Its disposition is not `Obstructed`.

Every field the aperture could not supply is present and marked unavailable, with the reason. A field is never left out so that a reader has to guess, and never filled with a value the membrane made up. The in-memory runtime's receipts mark every runtime identifier unavailable.

Field names follow Echo's contract and are fixed there. The members, and what each is when it is missing, are in [the diagnostics topic](../topics/dotwarp-diagnostics/README.md#warpintentslast).

### Who owns the runtime

One live host owns an Echo log. Echo's rule is that application crates do not enable `trusted_runtime`: the host ticks, installs operations and owns the log, and an application receives a handle that can submit and observe. WARP DRIVE is an application in that sense.

Echo therefore supplies a file-aperture host: an Echo-owned binding that wraps the trusted runtime and offers projection and proposal in the contract's types. WARP DRIVE links it in process, as the `echo-rlib` runtime links Echo today. A second process reaches the worldline through that owner, by saving through the mount. Echo does not have this binding yet. The witness is a test package that acts as the trusted host itself.

### Sequencing

Three pieces of work are in Echo. The first revises the contract crate to the accepted contract: three decisions, typed obstructions, the three identifiers, and receipts with explicit unavailable evidence. It includes the runtime changes the two disagreements above need. The second is the Echo-owned runtime binding. The third, separate from both, is the read path's scaffold.

G4a starts at once on the parts that do not consume a decision: the dependency, a site and a projection for each file, and the refusals for everything G4a does not support. The parts that consume a decision wait for the revised contract. Building them now would mean writing an adapter from today's `Result` to three decisions, and that adapter is known to be thrown away.

G4b needs the runtime binding and needs [Recovery](#recovery).

### Staging before admission

Staging needs no decision from the aperture, so it does not wait for Echo. The owner approved splitting it from admission on 2026-12-22. [#56](https://github.com/flyingrobots/warp-drive/issues/56) gives each `open()` a write session that stages writes and truncations in memory and proposes nothing. [#41](https://github.com/flyingrobots/warp-drive/issues/41) then adds proposing, the three decisions and the retry.

Between the two, a mount that staged would accept writes it cannot save. The owner ruled that out for ordinary use. So #56 puts staging behind an explicit experimental capability, a second flag beside `--writable` whose name and help text say it saves nothing. A mount started with `--writable` alone keeps refusing an `open()` for writing, exactly as it does now, until admission exists. With the capability, `fsync()` and `flush()` on a staged handle return `EIO`, and a failed call leaves what the session holds as it was. An earlier revision had #41 remove the capability and make `--writable` save. The owner's third ruling replaced that: saving is a second experimental capability, and both stay until the production decision. See [The first save](#the-first-save).

Four things were measured on 2026-12-22, before any staging code was written, because the design of a session depends on each. The owner asked for the first two. The other two were added when per-handle bytes made them obvious questions.

The measurements come from a probe, `crates/warp-drive-fuse/tests/kernel_probe.rs`. It is a small filesystem of its own, mounted for real. It keeps a private copy of one file for each open for writing and answers every other open with the saved bytes, so anything a second open is shown that is not the saved bytes came from the kernel. The [method surface topic](../topics/fuse-method-surface/README.md#what-the-kernel-does-around-a-staged-write) lists every observation with the test that asserts it and the kernels it ran on.

- **How a truncation reaches the mount.** By default the kernel strips `O_TRUNC` from the `open()` and afterwards sends a `setattr` that names no handle. A mount that keeps bytes for each handle cannot tell whose truncation that is. When the mount asks for atomic `O_TRUNC`, the `open()` carries the flag and no `setattr` follows. `ftruncate()` arrives as a `setattr` that names its handle either way.
- **Whether the page cache keeps a session's bytes to itself.** It does not, in either direction. With the page cache on every open, a reader that had read the file was shown bytes another open wrote and nobody saved. The writer was shown the saved bytes in place of its own once a later open had read the file. With direct I/O on the writing open, every `read()` returned its own open's bytes in every sequence the probe ran. Where the writer's seek to the end landed was wrong while the kernel kept the file's attributes, and right when it kept none. What `fstat` told the writer differs between the two kernels measured, and is under [What the mount showed](#what-the-mount-showed).
- **Where an append starts.** The kernel chooses the offset of each write on an `O_APPEND` open from the length it last heard for the file. After a `stat` of the path, which a staging mount answers with the saved length, the second of two appends arrived at the offset of the first. A mount that used that offset would write the second append over the first.
- **What a mapping is shown.** The kernel refuses a shared `mmap` of a file opened with direct I/O with `ENODEV`, read-only or writable. It allows a private one, and a private mapping reads through the page cache even then. So direct I/O on every open did not isolate mappings: a reader's private mapping was shown bytes another open wrote and nobody saved, after the writer read through a mapping of its own. The probe also showed how to tell the two kinds of read apart. A `read()` call on a direct I/O open arrives naming a lock owner, and a read the kernel makes to fill its page cache names none. When the probe answered every read that named no owner with the saved bytes, no mapping held anything else, and the writer still read its own bytes with `read()`.

So a staging mount does five things, and #56 implemented them. `fuser` 0.17 offers each, so nothing here was a reason to stop.

1. It asks the kernel for atomic `O_TRUNC`. An `open()` that carries the flag starts its session staged and empty.
2. It replies to every `open()` of a regular file with direct I/O, for reading as well as for writing.
3. It gives the kernel no lifetime for attributes. A `getattr` that names a handle is answered with that session's length, and one that names none with the saved length. A seek to the end names its handle on both kernels measured. `fstat` names it on one and not on the other.
4. It places a write on an `O_APPEND` open at the end of the session's own bytes, whatever offset the kernel sent.
5. It answers a read that names no lock owner with the saved bytes, whatever handle the read names. The page cache then never holds a staged byte.

The fifth has a consequence for the writer: a private mapping of a staged handle shows the saved file and not what the handle staged. A mapping is not how a staged handle reads its own bytes back. `read()` is.

The second is this record's choice and not a finding. Direct I/O on the writing open alone also kept every open's `read()` apart in every sequence the probe ran, including a reader whose reads were too small to make the kernel ask for the file's length. With the fifth rule the page cache holds only saved bytes either way. This record still chooses direct I/O on every open, because a `read()` then depends on nothing the sessions share. Each one reaches the mount and is answered for its own handle. A reader left on the page cache has its reads cut to the kernel's one length for the file, which a writer's own length passes through whenever the writer asks for it. Whether the kernel always corrects that in time was observed in a handful of sequences and never under calls that race.

The choice has a cost, and it falls only on a mount started with the capability. There no `read()` is served from the page cache, no open can be mapped shared, a reader's included, and the name of every regular file is looked up again each time it is used, because `fuser` gives a name and its attributes one lifetime. A mount without either experimental capability opens files exactly as it did before. Whether a production mount pays it is under [Not settled](#not-settled).

#### What the mount showed

The staging task is built. The capability is the flag `--experimental-staging-saves-nothing`, which is a usage error without `--writable`, and `MountAccess::ExperimentalStagingSavesNothing` for a caller of the library. The write session is `crates/warp-drive-fuse/src/staging.rs`. It holds the file site and the basis token its `open()` read, the bytes, and whether a change was staged, and it holds at most 16 MiB. The [method surface topic](../topics/fuse-method-surface/README.md#the-staging-capability) has every reply and the test for each.

The five rules behaved on WARP DRIVE's own mount as they had on the probe. On the kernel the probe was written on, every acceptance check of #56 that was written before the code passed on the first run through a real mount, with one exception. On CI's kernel five more failed. In both cases the check was wrong and the mount was not, and both are recorded here because each changes what a staged handle can be promised.

**`fstat` of a staged handle is the kernel's to answer.** The third rule answers a `getattr` for the handle it names. On Linux 7.2.12 under OrbStack `fstat` reaches the mount naming its handle, and a staged handle is told its own length. On Linux 7.0.0-1024-azure, CI's kernel, `fstat` reaches the mount naming no handle. The mount cannot tell that call from a `stat` of the path, and it answers a `stat` of the path with the saved length so that no open is shown another's. So on that kernel a staged handle's `fstat` reports the saved length, while its `read()` returns what it holds. A seek to the end names its handle on both kernels, and lands at the handle's own end on both.

The probe had printed this difference on CI's kernel and no test asserted it, so the first revision of this section said that `fstat` names its handle. The acceptance checks were written from that sentence. They now assert a handle's own length through a seek to the end, and assert of `fstat` only what holds on both kernels: it reports the handle's own length or the saved one, and never the length another open staged. The kernel probe asserts that `fstat` reports the handle's own length exactly when its request named the handle, and prints which form the kernel it ran on sent. It does not assert which kernel sends which, so a kernel that changed from one form to the other would still pass. The mount's rule did not change. What changed is that #56 no longer promises `fstat` a staged handle's length, because on one of the two kernels no mount built this way can keep that promise.

**A staged truncation to nothing ended another process that reads its mapping of the file.** It no longer does: see [Speculative isolation](#speculative-isolation). This was the one place found where a staged change reached another open, and it was found by a reviewer reading the code after every check had passed. The record had it as a guess that could not be tested. It can, with a second process. That process mapped a file privately and read it, the first process staged a truncation to nothing on its own open, and the second was ended by `SIGBUS` when it read its mapping again. An `ftruncate()` did it and so did an open with `O_TRUNC`, which is what a shell's `>` sends. Nothing was saved. A `stat` of the path afterwards gave the second process its mapping back with the saved bytes, so the harm lasts until something asks for the path's length. A staged write did no harm, and neither did a staged truncation that left the mapped page inside the file.

The rules themselves are the source, and the kernel keeps one length for the file. For `ftruncate()` it is the third rule, which replies the truncating handle's own length to the call that names that handle. For an open with `O_TRUNC` it is the first: the mount asks for atomic `O_TRUNC`, and the kernel then cuts the file short whatever the mount replies. The five rules keep staged bytes out of every other open. They do not keep a staged length out of the kernel. What would was measured afterwards and is under [Speculative isolation](#speculative-isolation).

The same review found two smaller things in the limit. It is checked on each write request, and the kernel splits a large `write()`, so a `write()` that crosses the limit is a short write whose earlier requests stay staged: the mount is not told where a system call ends. And nothing checked the limit at `open()`, so a file saved longer than the limit would have had a session past it, in which a write inside the file was refused as too big. Such a file now gets no session unless its open truncates it. No fixture file is that long, so only the session's own refusal is tested.

A second review, by CodeRabbit, found two things in the write path. A `write()` on a descriptor opened with `O_SYNC` or `O_DSYNC` returned success, and that success says the bytes were saved. Nothing is saved, so such a write is now refused with `EIO` and stages nothing, which is the same honesty the failing `fsync` already had. #41 has to give that write a real answer. And after two appends with a `stat` of the path between them, the descriptor's position is four bytes short of the end of what its handle holds: the kernel sent the second append to the offset of the first and moved the descriptor from there. The bytes are held in order, and a `read()` from the position returns the second append where it should find the end. The review asked for that append to be refused. It is not, because anything that stats the path would then fail an appending program, and the mount cannot set a descriptor's position. It is a third thing a staged handle is told about itself that is not true, with `fstat` and with the two ways of reading saved bytes below, and it has the same root as the truncation above: the kernel keeps one length for a file.

The second wrong check said `copy_file_range` onto a write handle fails with `EOPNOTSUPP`. The mount does refuse the call with that errno, and counts it. The kernel then makes the copy itself, with reads and writes, and the system call succeeds. The bytes arrive as an ordinary `write` and are staged on the target's session. So a refusal by the mount of this call is not a refusal the caller ever sees, and the check now asserts what happens.

The same test showed a second consequence of the fifth rule. When the source of the copy is a handle that staged bytes of its own, the copy carries the source file's saved bytes. A `read()` of that same handle returns what it staged. So there are two ways a staged handle hands out bytes it did not stage, a private mapping and a copy made by the kernel, and on some kernels a third thing it is told that is not its own, its length by `fstat`. None of them shows one open the bytes of another. Which reads the kernel made for the copy was not looked at, and `sendfile` and `splice` were not tried.

Two things were built that this record had not said. A write of no bytes stages nothing, so a handle that only ever wrote nothing closes cleanly. And all the sessions of a mount sit behind one lock. That is what applies the calls on one session one at a time, which WP-20 asks for, and it also makes calls on different sessions wait for each other. That is harmless while a call only copies bytes in memory. #41 must not hold that lock across a proposal to the aperture, and it gave each session a lock of its own.

#### Speculative isolation

The owner ruled on 2026-12-22, on the measurement above: "A staged change must not invalidate an unrelated reader's existing mapping of committed content. This is an architectural invariant." The owner also proposed the general form as a potential invariant: "An unadmitted proposal must not alter another observer's established reading outside the explicitly declared scope of speculation." The ruling is WP-27 under [Invariants](#invariants). The staging mount broke it when the ruling was made, and flyingrobots/warp-drive#59 was held for that.

flyingrobots/warp-drive#66 asked whether a handle's own state can coexist with the state the kernel keeps for a file. It was measured on the probe, with a second process holding the mapping. The [method surface topic](../topics/fuse-method-surface/README.md#can-a-handles-staged-state-stay-out-of-the-kernels-state-for-the-file) has the table and the test for each cell.

- **With one node for a file they cannot all hold.** Any reply that tells a truncated handle its own end cuts the file short for everyone, whether it answers the truncation, a later seek or an `fstat`. Never replying a length shorter than the saved one keeps the reader, and the truncated handle then seeks to the saved end. An open with atomic `O_TRUNC` cuts the file short in the kernel and no reply prevents it. The mount would have to decline atomic `O_TRUNC` and match the truncation that follows to its open by the thread that sent both.
- **With a node for each open they all hold.** When every lookup of a name is answered with a new node, an open by path has the kernel's length and append position to itself. Whether two opens that race can be given one node was not settled, and the guard below covers it if they can. The reader survives every truncation, a truncated handle finds its own end, `fstat` is right on a kernel that does not name the handle, and a `stat` of the path moves nobody's append.
- **On the probe the price was identity.** Two opens of one file reported two inode numbers, `flock` between them stopped excluding, and an open descriptor's path in `/proc` read `(deleted)` once anyone looked the name up again.
- **A node can still be shared,** through `/proc/PID/fd/N`. Two rules kept the reader in that case: never a shorter length for a node with more than one open, and `ESTALE` for an open of such a node with `O_TRUNC`.

**What was built.** The owner ruled for a node for each open under the staging flag, and asked for real programs to be run before flyingrobots/warp-drive#59 merges. The staging mount gives each lookup of a regular file its own node, with the guard for a shared one. The [topic](../topics/fuse-method-surface/README.md#one-node-for-each-open) has the results.

Running real programs changed the picture. The first version reported each node's number as the inode number, as the probe had, and `cp` refused to copy any file out of the mount. No test of ours had looked for that. It led to the finding that matters most here: `fuser` takes the node number from the reply to `lookup` and from nothing else, so the reply to `getattr` can carry the file's own inode number, and that is what a program sees. No change to `fuser` was needed. The identity that this record had called the price of isolation was mostly the probe's own doing.

The owner named three guarantees that compete. This is how the staging mount stands on each.

| Guarantee | On the staging mount |
| --- | --- |
| Isolation: an uncommitted change does not affect an unrelated reader | Kept in every case tested, a shared node included. A node the kernel holds short is not opened again |
| Local coherence: a writer sees its own changes accurately | Kept for `read()`, `fstat`, seeks and appends. Not kept for a private mapping of its own or for `copy_file_range`, which give the saved bytes, nor for the length of a truncated open whose node is shared |
| Identity: opens of one file agree that it is one file | Kept for the inode number and for exclusion by `flock()` and `fcntl()` locks. Not kept for leases. Not kept for the path in `/proc`, which reads `(deleted)` |

**Locks belong to the host file site.** The mount asks the kernel for every `flock()` and `fcntl()` lock request and keeps the locks for the file, whichever node a request names. So exclusion holds between opens that share no node. Two things are weaker than on an ordinary filesystem, and both are refusals: a caller that would have to wait gets `ENOLCK`, and `flock()` and `fcntl()` locks exclude each other. The mount never says one of these is held when it excludes nobody.

**Leases are not kept.** The kernel grants `fcntl(F_SETLEASE)` on the node without asking the mount, and an open through another node does not break the lease. A program that relies on a lease is told it has one that protects nothing. Nothing the mount can reply changes that. The owner accepted that on 2026-12-22 for the experimental staging capability only, and ruled that it does not authorize ineffective leases on a mount that saves. The [method surface topic](../topics/fuse-method-surface/README.md#locks) has the measurement.

This fits the three identities of flyingrobots/echo#447. The site is what the inode number and the locks belong to. The open session is what the length, the append position and the unsaved bytes belong to. The kernel's node carries the second. A program sees its number only from a `statx` that asks not to synchronize.

It should not reach `--writable` as it stands. A durable mount is what programs would trust with their only copy, and here a caller cannot wait for a lock, a lease protects nothing, and the path of an open descriptor can read as deleted. flyingrobots/warp-drive#68 allows it for the volatile experimental mount of [The first save](#the-first-save) and for no other.

The alternative, if the identity cost is refused, is never replying a shorter length and matching `O_TRUNC` by thread. It keeps the reader and the file's identity. A program that truncates its file and then seeks to the end would write after a gap of zeros as long as the saved content, and the match by thread can be wrong: a truncation through `/proc/PID/fd` was given to the thread's newest open instead of the one it named. Refusing a staged truncation altogether keeps the invariant too, and refuses every `>` redirection.

### The first save

flyingrobots/warp-drive#41 built it on 2026-12-22. A mount started with `--experimental-in-memory-writes` stages as the staging mount does, and its `fsync()` proposes. Since flyingrobots/warp-drive#42 so does its `close()`. The flag stands alone and is refused beside the other two. The [method surface topic](../topics/fuse-method-surface/README.md#the-in-memory-writes-capability) has every reply, and under [What this mount does not promise](../topics/fuse-method-surface/README.md#what-this-mount-does-not-promise) the limitations the gate record has to carry.

The task had to settle five things this record left to it.

- **An operation ID** is a session of the mount's own aperture and a number that counts from one. The aperture is named by sixteen random bytes the mount reads from the operating system when it starts, and two mounts share an ID only if those bytes are the same. A mount that cannot read them does not start. A mount that ran out of numbers proposes nothing and says `EIO`. Until 2026-12-23 an ID was ten random bytes and a six-byte counter.
- **An open's reading belongs to the kernel's node.** The ruling keeps an existing handle on its captured projection. The page cache and the length it is cut to belong to the node, so two opens of one node that kept two readings would share pages of both. The node therefore fixes one reading at its first open. A save through its only open moves it on. A save through a shared node does not, and the node catches up when that writer is its only open again. An open that would share a node with an older reading is refused with `ESTALE`, which only `/proc/PID/fd/N` can meet. Two readings are the same there when their bytes are. Their bases do not decide it, because since version 2 a save to one file gives every other file a new basis beside the older one, which stays valid.
- **The errno of an obstruction that is not a stale basis:** `EACCES` for a policy denial, `EBUSY` for a footprint conflict, `ENXIO` for an unresolved site, and `ENODATA` for an unknown basis or missing evidence. A malformed request is a fault of the mount and is `EIO`. `EINVAL`, `EROFS` and `ENOTSUP` were passed over because programs ignore them from `fsync()`. This is the task's choice and not a ruling.
- **A synchronous write** is staged and then saved for each write request, and returns what `fsync()` would. A large `write()` is then several saves, because the mount is not told where a system call ends.
- **The capability** a proposal carries is thirty-two zero bytes, named `NO_GRANT` in the source. Echo's reference checks none, and a made-up grant would look like evidence of one.

Two differences from the staging mount are worth stating. After a save, the bytes a staged handle's private mapping and `copy_file_range` give are the ones it last saved, no longer the ones it opened. And the lock on a mount's table of sessions is not held while the aperture decides. Each session has its own, which is held, so the table makes a write on a handle wait for that handle's save and for no other's. `a_save_that_waits_for_its_decision_holds_up_no_other_handle` asserts that for the table. It is not yet true of a mount. `fuser` serves one call at a time unless it is given more threads, and the in-memory aperture is behind one lock. Both have to change before a slow decision holds up only its own handle.

### Workspaces

Nothing in this section is built. It says what the ruling in flyingrobots/warp-drive#72 asks for, and which task builds each part.

**The unit of speculation is the workspace.** A workspace is a named directory over the content files. Inside it each file has one kernel node, so the processes that work there share unsaved changes as they would in any directory. Beside the workspaces is a committed view that nobody can write to. It shows what Echo has admitted.

**What moves a file's basis.** A workspace holds a basis for each file. Two things move it: a save of that file from that workspace that Echo admits, and a refresh that somebody asked for. A refresh moves only files with nothing unsaved. A file with an unsaved change keeps its bytes and its original basis, the refresh reports it, and its next save is refused if the admitted file has moved. No other event moves a basis.

**Identities that stay apart.** The mount knows a workspace by its name. It does not derive a worldline, a Kitten, an authority or a coordinate from that name, and does not derive the name from any of them. Two workspaces can propose to one worldline, and making a workspace forks nothing.

**What a program is promised.** The first two columns of evidence come from the [research](../research/speculation-scope.md), on a filesystem built for it. flyingrobots/warp-drive#91 has to show each row on the mount before `--writable` saves anything.

| Guarantee | Inside a workspace | Between workspaces, and in the committed view | Measured |
| --- | --- | --- | --- |
| Isolation of an unsaved change | None. Every open sees it, and a truncation can end a process that has the file mapped | Complete | Yes |
| Inode number | One for a file | A different one in each workspace | Yes |
| `flock()` and `fcntl()` locks | Exclude, independently of each other | Do not exclude: these are different files | Yes |
| Waiting for a lock | Works | Does not apply | Yes |
| File leases | The kernel's own. A competing open waits for the holder | A lease covers the file it was taken on. In the committed view a new version does not tell the holder, as when an ordinary file is replaced by `rename()` | Yes |
| Path of an open descriptor in `/proc` | Valid | In the committed view, reads as deleted once a newer version has the name | In a workspace |
| Page cache and shared `mmap` | Shared between the processes of the workspace | Separate. A mapping in the committed view keeps the version it opened | Yes |
| `copy_file_range` from a file with unsaved changes | Copies the unsaved bytes | Does not apply | No |
| Modification times | Ordinary | The host's time at admission, marked as the host's. Nothing in Echo reads it | No |
| `truncate()` on a path | A change like any other | Refused in the committed view | No |

No program is told that it holds a lock or a lease on a file that excludes nobody from that file.

**What sharing costs.** Echo sees one proposer for a workspace, so two writers who share one can overwrite each other and no conflict is reported. Writers who need to be kept apart need workspaces of their own.

**One file for each proposal.** A set of changes can therefore settle in part. The workspace reports which of its files were admitted, refused, undecided or never proposed, and names the recovery record of each one that was refused or is undecided.

| Part | Task |
| --- | --- |
| What creating, replacing, renaming and removing a file would propose | flyingrobots/warp-drive#85 |
| Named workspaces over existing files | flyingrobots/warp-drive#86 |
| The committed view | flyingrobots/warp-drive#87 |
| Refresh | flyingrobots/warp-drive#88 |
| The report of a partly settled workspace | flyingrobots/warp-drive#89 |
| Creating, replacing, renaming and removing files | [Names in a workspace](workspace-namespace.md#who-builds-what) lists the tasks, from flyingrobots/warp-drive#90 on |
| Demonstrated conformance | flyingrobots/warp-drive#91 |
| Saving under `--writable`, over the Echo runtime | flyingrobots/warp-drive#73 |

Still to be designed in flyingrobots/warp-drive#86: which `close()` proposes when several processes have one file open, and what the others see when that proposal is refused.

## What changes in G4a

| G4a record | Outcome |
| --- | --- |
| Decision 1: `Basis(u64)`, a mount-global tick | Replaced. The basis is the contract's opaque token. |
| Decision 2: `BasisControl.advance()` through an in-process mount | Replaced. A second handle that saves first makes the basis stale. |
| Decision 3: `IntentId(u64)` minted by the adapter | Replaced. A receipt carries the operation ID and the runtime's identifiers, and marks the ones it lacks unavailable. |
| Decision 4: a `WriteSession` for each file handle | Kept. It holds the basis token, the staged bytes, the operation ID of a submitted state, and whether the handle is clean, staged, uncertain, unresolved or stale. Descriptors duplicated from one `open()` share it. |
| Pure `admit()` in `warp-drive-core` | Removed. The aperture decides. |
| `fsync()` admits | Kept. A clean handle's `fsync()` submits nothing. |
| `flush()` never submits | Replaced. See [Close](#close). |
| `release()` cannot fail | Kept. |
| Staged bytes dropped at `release()` | Replaced. See [Close](#close) and [Recovery](#recovery). |
| Scope perimeter and documented refusals | Kept. |
| Receipt shape | Changed. See [Receipts](#receipts). |

A stale save needs a second writer, not a control seam. Two handles open the same file. The first to save commits and the second is obstructed. The probe drives real FUSE callbacks through the subprocess `MountGuard` the repo already has, and it is the same probe in both runtimes.

The two failing tests on `gate/g4a` are the starting point for the new ones. `fresh_basis_write_is_admitted_and_the_new_bytes_are_visible` carries over as written. `stale_basis_write_is_obstructed_and_the_file_is_unchanged` keeps every assertion and changes how the basis becomes stale.

G4a proves the FUSE semantics over the in-memory reference. It needs `echo-file-aperture` as a dependency of the main workspace and no Echo runtime.

## What changes in G4b

G4b runs the same FUSE code and the same probe over the runtime binding. It adds what only a runtime can show: a receipt that names a commit, an obstruction after a file returns to the same bytes, and saved bytes that survive a remount.

The owner's blocker list for G4b, from the August comment on #21, stands as follows.

| Blocker | State |
| --- | --- |
| #20 (G4a) | Passed on 2026-12-22. |
| Echo-side file-intent artifact, handler and runtime binding | The handler exists: the fixed compare-and-set. The artifact is the contract, which is being revised. The binding is prototyped in the witness and has no Echo-owned home yet. |
| Recovery of obstructed proposals | New. Required by the owner on 2026-12-21. |
| [#30](https://github.com/flyingrobots/warp-drive/issues/30) (durable persistence) | Echo's filesystem log works. Reopening rebuilds the same genesis and replays the log, so the mount must build an identical genesis on every start. Ruled on 2026-12-22: an explicit state directory, initialized deliberately, checked for compatibility, owned by one runtime, and never reinitialized silently. That ties #30 to [#6](https://github.com/flyingrobots/warp-drive/issues/6). Ruled on 2026-12-23: an uncertain operation is reconciled durably against the runtime's record, also after its handle is gone, and only a recovered original settlement settles it. A restart is not the recovery strategy. See [Reconciling an uncertain operation](#reconciling-an-uncertain-operation). #30 also writes the session down before it confirms it, acknowledges only after a durable record, and states the runtime's content limit. |
| [#29](https://github.com/flyingrobots/warp-drive/issues/29) (mount consistency) | Ruled on 2026-12-22: a live namespace, with each open a coherent reading. Built for file opens in #41. Amended the same day: in a workspace the reading belongs to the workspace and moves by refresh. It no longer blocks G4b. What remains of it is coherent directory enumeration, flyingrobots/warp-drive#74, which matters once a tree changes while the mount runs. That waits for flyingrobots/warp-drive#22 and belongs to the production milestone. |

Issues #21 and #30 describe "another process advancing the worldline". One live host owns a log, so the second writer is another handle or another process saving through the same mount.

The read path still uses Echo's `experimental-warp-drive-g2b` scaffold. Retiring it has its own condition in Echo, "WARP DRIVE scaffold replacement conformance", which requires the read path's behavior to be inventoried and each item replaced by a named check. A passing write path does not satisfy it and G4b does not retire the scaffold.

## Invariants

Each rule the write path must keep, and the assertion that checks it. "Echo" names a test in the witness package of flyingrobots/echo#1741. "Planned" names the work that owes the assertion.

| ID | Invariant | Asserted by | State |
| --- | --- | --- | --- |
| WP-01 | A staged save on a valid basis commits and the new bytes are visible. | Echo: `a_save_on_the_basis_it_read_commits_and_names_its_commit`. Mount: `crates/warp-drive-fuse/tests/saving.rs`, `a_save_on_a_valid_basis_is_admitted_and_the_next_open_reads_it`. Every mount test named in this table without a file is in that one. | Asserted. |
| WP-02 | A staged save on a stale basis is obstructed and the file is unchanged, whatever bytes it proposes, including after the file returns to the same bytes. | Echo: `a_save_on_a_basis_the_site_left_is_obstructed_and_nothing_changes`, `a_stale_save_of_identical_bytes_is_obstructed`, `a_site_that_returned_to_the_same_bytes_still_refuses_the_older_basis`. Mount: `a_save_on_a_stale_basis_is_obstructed_and_the_file_is_unchanged`, `two_writers_of_the_same_bytes_get_two_decisions`, `a_stale_writer_that_stages_the_current_bytes_is_refused`. | Echo asserted, with one known hole: `an_identical_proposal_on_a_stale_basis_is_answered_with_the_earlier_commit` shows a stale writer told `Committed`. Closed by WP-09. Mount asserted, except for a file that returned to the same bytes. |
| WP-03 | A clean handle proposes nothing. | Mount: `a_handle_that_staged_nothing_proposes_nothing`, by counting proposals. And `a_clean_handle_leaves_the_receipt_as_it_was`, by reading `/.warp/intents/last` before and after. | Asserted. |
| WP-04 | A valid staged save of identical bytes is `Unchanged` and leaves every other valid basis valid. | Echo reference: asserted inside `a_valid_identical_write_commits_and_stales_a_competing_basis`. Mount: `a_save_that_changes_nothing_succeeds_and_makes_nobody_stale`. | Reference and mount asserted. Runtime contradicts it today. Planned in Echo's contract revision. |
| WP-05 | A commit to one file leaves a basis for another file valid. | Echo: `a_save_commits_across_another_sites_commit`. Mount: `a_save_to_one_file_leaves_a_writer_of_another_able_to_save`. | Asserted. |
| WP-06 | An obstruction moves no basis. | Echo: `an_obstruction_takes_a_tick_and_moves_no_basis`. | Echo asserted. |
| WP-07 | A token is opaque, several can be valid at once, and one never issued is unknown, not stale. After a restart a token is valid only on recoverable evidence. | Echo: `a_basis_the_host_never_issued_is_unknown_and_nothing_is_submitted`, `tokens_read_at_different_coordinates_are_both_valid_for_an_unwritten_site`, `a_read_at_the_same_coordinate_reissues_the_same_token`, `a_token_from_before_a_restart_is_unknown_until_the_site_is_read_again`, `a_token_the_site_left_before_a_restart_stays_unknown`. | Echo asserted. |
| WP-08 | A receipt keeps the kind of an obstruction, including where two kinds share an errno. | Echo: `saves_to_two_sites_share_one_commit_and_a_same_site_rival_is_a_footprint_conflict` for the runtime. Mount: `a_refused_save_is_receipted_with_the_obstruction` for a stale basis, and `every_obstruction_has_a_name_of_its_own` for all six, of the receipt's rendering. | Asserted. The in-memory aperture obstructs a mounted writer for a stale basis only. |
| WP-09 | Operation, submission and commit IDs are distinct, and an operation ID reused with different input never silently succeeds. | Echo reference, at `6b4946fac949`: `an_operation_id_reused_with_different_input_is_refused_and_nothing_changes`, `the_same_operation_id_on_a_second_site_is_refused_as_reuse`, `two_writers_with_one_basis_and_the_same_bytes_get_two_decisions`. | Reference asserted. The mount also runs the contract's shared cases over the aperture it opens: `the_mounts_aperture_passes_every_case_of_echos_contract` in `crates/warp-drive-fuse/src/sites.rs`. No mount links Echo's runtime behind this contract yet. |
| WP-10 | A receipt never carries synthesized evidence, and marks unavailable evidence as unavailable. | Mount: `a_committed_save_is_receipted_with_what_the_aperture_answered`, over the in-memory aperture, which has no runtime identifiers. | Asserted. |
| WP-11 | An obstructed proposal stays recoverable after `release()`: original bytes, proposed bytes, basis, obstruction, provenance. | Mount, in `crates/warp-drive-fuse/tests/recovery.rs`: `a_refused_save_is_readable_after_its_handle_is_closed` and `every_accepted_change_has_its_record_up_to_the_last_slot`. | Asserted, while the mount is up. An unmount destroys the records. Surviving one is planned and blocks G4b. |
| WP-12 | `write()` then `close()` without `fsync()` never loses bytes silently. The close commits them, returns an errno, or leaves them recoverable. | Mount: `a_close_saves_what_was_never_synchronized` and `a_close_on_a_stale_basis_is_refused_and_the_file_is_unchanged`. | Asserted for a program that reads what `close()` returns. For one that cannot, a shell builtin, or does not, such as uutils `cat`, the bytes are in a recovery record until the unmount: `what_a_shell_lost_without_a_word_is_in_the_record`. |
| WP-13 | Saved bytes survive a restart of the runtime host. | Echo: `a_fresh_host_on_the_same_wal_holds_the_saved_bytes_and_keeps_saving`. Mount: G4b acceptance across a remount. | Echo asserted. Mount planned. |
| WP-14 | One live host owns a log. | Echo: `a_second_live_host_cannot_open_the_same_wal`. | Echo asserted. |
| WP-15 | A recovery record tells apart a proposal that was never submitted, one that was submitted with an unknown outcome, and one that was obstructed. A submitted state that is retried keeps its operation ID. | Session, in `crates/warp-drive-fuse/src/staging_save_tests.rs`, over an aperture that is told what to lose: `a_lost_answer_is_kept_at_the_release_as_unknown`, `an_obstructed_retry_is_kept_as_unknown_with_the_retrys_answer` and `a_change_that_was_never_submitted_is_kept_and_says_so`. | Asserted, without a mount. |
| WP-16 | A truncation stages a handle. A file emptied through `O_TRUNC` or `ftruncate()` and closed is saved as empty. | Mount, for the staging: `crates/warp-drive-fuse/tests/staging.rs`, `a_handle_opened_with_o_trunc_is_staged_and_holds_no_bytes` and `ftruncate_stages_a_shorter_and_a_longer_length`. For the save: `a_file_truncated_and_synchronized_is_saved_empty`. | Asserted for `fsync()`, and for a file that is only closed by the first save of `a_shell_redirection_saves_the_empty_file_and_then_the_content`. |
| WP-17 | A handle whose proposal was obstructed for a stale basis is terminal. Every later `write()`, truncation, `fsync()` and `flush()` on it returns `ESTALE`, nothing more is submitted, and the same writer saves after it reopens the file. | Mount: `a_save_on_a_stale_basis_is_obstructed_and_the_file_is_unchanged`. | Asserted. |
| WP-18 | A staged state is submitted once. Repeated flushes with no staging between them send no second submission. | Mount: `closing_every_copy_of_a_descriptor_saves_once` and `closing_every_copy_of_a_refused_writer_is_refused_and_asks_once`, by counting proposals. | Asserted. |
| WP-19 | An operation's identity and its proposal are frozen at submission. A retry after an uncertain outcome sends the same ID and the same proposal, and a change staged after a settlement gets a new ID. | Echo reference, at `6b4946fac949`, for what a retry may assume: `a_retry_with_the_same_operation_id_and_input_returns_the_first_decision`, `a_retry_of_an_obstructed_operation_returns_the_same_obstruction`. Session: `crates/warp-drive-fuse/src/staging_save_tests.rs`, `a_lost_answer_is_retried_as_the_same_operation_and_then_settles` and `a_session_saves_again_after_it_saved`. | Asserted, for the mount without a mount. What a retry gets after the aperture forgot the operation is WP-31. |
| WP-20 | Callbacks on one handle are applied one at a time. A proposal never holds part of a write, and neither does a session. | Session: `crates/warp-drive-fuse/src/staging.rs`, `two_writes_racing_on_one_session_never_leave_part_of_a_write`, with two threads writing through one session and a third reading. Proposal: `staging_save_tests.rs` beside it, `a_save_racing_a_write_proposes_whole_writes_only`. | Asserted, on the session's own lock and without a mount. |
| WP-21 | An early flush of a staged handle commits what is staged then, and a later save on the same handle is not obstructed by it. | Mount: `an_early_close_of_a_copy_saves_the_half_and_the_rest_follows` and `a_child_spawned_between_two_writes_saves_the_half_and_the_rest_follows`. | Asserted. |
| WP-22 | After an early truncation flush commits and a competing writer then commits, the original writer's final implicit close is obstructed, the shell's exit status is recorded as measured, and the refused proposal is recoverable. | Mount: `a_shell_redirection_can_succeed_although_its_content_was_refused` for the status, and `what_a_shell_lost_without_a_word_is_in_the_record` for the recovery, in `bash` and `dash`. | Asserted. The status is 0 for a builtin and for uutils `cat`, 1 for GNU `cat`. |
| WP-23 | A stale-basis refusal returns `ESTALE` from `fsync()` and from `close()`, delivered unchanged by the kernel. No other failure to save returns `ESTALE`. An `open()` may: it asks the kernel or the program to look the path up again. | Mount: `a_save_on_a_stale_basis_is_obstructed_and_the_file_is_unchanged` and `a_close_on_a_stale_basis_is_refused_and_the_file_is_unchanged`, which read the errno from the system call. | Asserted. |
| WP-24 | An uncertain outcome is never reported as a refusal. When the retry of a submission that ended with no decision is answered with an obstruction, the call returns `EIO` and not the obstruction's errno, the handle takes no new change, nothing more is sent for it, and its receipt and its recovery record say the outcome is unknown. | Session: `crates/warp-drive-fuse/src/staging_save_tests.rs`, `a_stale_answer_to_a_retry_leaves_the_outcome_unknown` and `any_obstruction_of_a_retry_leaves_the_outcome_unknown`. Receipt: `an_obstructed_retry_is_not_receipted_as_a_refusal` in the same file. Record: `an_obstructed_retry_is_kept_as_unknown_with_the_retrys_answer`, there too. | Asserted for the session, the receipt and the record, without a mount. |
| WP-25 | Only an obstruction for a stale basis ends a handle. After an obstruction of another kind, answered to a submission that was not the retry of an uncertain one, the handle still reads its staged bytes, a `flush()` or `fsync()` with nothing new staged submits nothing and returns that kind's errno, and a change staged afterwards is submitted as a new operation. An obstruction answered to the retry of an uncertain submission is WP-24's case and not this one. | Session: `crates/warp-drive-fuse/src/staging_save_tests.rs`, `another_obstruction_keeps_the_session_and_what_it_staged`. | Asserted, without a mount. |
| WP-26 | Bytes staged on one `open()` are read by that open and its duplicated descriptors only. Every other open reads the file's saved content until a decision commits them, through `read()` and through a mapping, and after a failed `write()`, truncation or synchronization the session holds exactly what it held before. | Mount: `crates/warp-drive-fuse/tests/staging.rs`. Two independent opens: `two_opens_each_read_back_their_own_bytes_and_neither_reads_the_others` and `a_handle_reads_back_what_it_wrote_and_every_other_open_reads_the_saved_bytes`. A duplicated descriptor: `a_duplicated_descriptor_shares_the_session_of_its_original`. A mapping: `a_private_mapping_of_any_open_holds_the_saved_bytes` and `a_shared_mapping_is_refused_as_no_such_device`. A failed change: `a_write_past_the_limit_is_refused_and_changes_nothing`, `an_ftruncate_past_the_limit_is_refused_and_changes_nothing` and `fsync_of_a_staged_handle_fails_and_keeps_what_it_staged`. Kernel: `crates/warp-drive-fuse/tests/kernel_probe.rs` asserts what the kernel does to a filesystem that keeps bytes for each handle, and that the five rules under [Staging before admission](#staging-before-admission) answer it. | Mount asserted, behind the experimental capability and one call at a time, for bytes that are never committed. For bytes that are, and for bytes that are refused: `a_refused_change_is_never_read_by_anyone_else`. By the third ruling a commit is read by new opens and by the writer, and an open that existed keeps its reading: `an_open_made_before_a_save_keeps_what_it_read`. Kernel asserted, on a probe filesystem. |
| WP-27 | A staged change does not invalidate another process's existing mapping of committed content. | Mount: `a_staged_truncation_to_nothing_leaves_another_process_its_mapping`, `a_staged_truncation_leaves_a_process_that_reopened_the_descriptor_its_mapping`. Probe, for why: `a_node_for_each_open_keeps_every_guarantee_at_once` and `a_shared_node_ends_the_process_unless_the_mount_guards_it`. | Kept on the staging mount, and on the mount that saves, which stages through the same code. There a committed truncation does not end a mapping either: `an_open_made_before_a_save_keeps_what_it_read`. In a workspace the unrelated reader is one outside it, by WP-28. |
| WP-28 | A speculative effect does not disturb an established reading outside its declared speculative scope. The scope is one `open()` on the experimental mounts and the workspace on a production mount. | For an open: the tests of WP-26 and WP-27. For a workspace: planned, flyingrobots/warp-drive#86 and flyingrobots/warp-drive#87. | Kept on the experimental mounts. Nothing has a workspace yet. |
| WP-29 | Ordinary filesystem activity never forks a worldline. A fork is an explicit operation, and a recording of the past is never changed. | Planned: flyingrobots/warp-drive#86. | No code here forks a worldline. No test says so. |
| WP-30 | The basis of a staged change moves only when its own proposal is admitted. A refresh leaves a staged change and its basis as they are. | Planned: flyingrobots/warp-drive#88. For an open today: the gate `g4a`, whose second writer keeps its basis past the first one's save and is refused for it. | An open's basis is fixed when it opens and moves only with its own save. Refresh does not exist. |
| WP-31 | An operation the aperture has forgotten is never reported as refused or saved, and never sent as a new operation. The call returns `EIO`, the handle takes no change, and only the same operation is asked about again. | Session: `crates/warp-drive-fuse/src/staging_save_tests.rs`, `a_forgotten_operation_stays_unknown_and_is_asked_about_under_its_own_id` and `a_forgotten_operation_is_kept_at_the_release_as_unknown`. | Asserted, without a mount. |
| WP-32 | The mount acknowledges an operation only when it was decided and, if it was refused, its recovery record exists. It acknowledges nothing at or past an operation that got no decision. | Session, in the same file: `a_decided_operation_is_acknowledged_by_the_next_proposal`, `a_refusal_is_not_acknowledged_before_its_record_is_kept` and `an_unknown_outcome_holds_back_acknowledgement_until_the_window_is_full`. | Asserted, without a mount. |
| WP-33 | A save the session has no room for is not proposed. It fails with `ENOSPC`, its bytes stay, and nothing is dropped for it. | Session, in the same file: `an_unknown_outcome_holds_back_acknowledgement_until_the_window_is_full` and `a_change_released_while_the_window_is_full_is_kept`. | Asserted, without a mount. |
| WP-34 | All saves of a mount are numbered in one session, which no other mount has. | Adapter: `crates/warp-drive-fuse/src/adapter_staging_tests.rs`, `a_mount_has_one_session_and_no_other_mount_has_it`. Mount: `a_committed_save_is_receipted_with_what_the_aperture_answered`. | Asserted. |
| WP-35 | Content longer than the aperture's stated limit is not proposed and takes no number. It fails with `EFBIG`, stops no other save, and its bytes are kept. | Session: `crates/warp-drive-fuse/src/staging_save_tests.rs`, `content_past_the_limit_takes_no_number_and_stops_no_other_save` and `content_past_the_limit_is_kept_at_the_release`. | Asserted, without a mount. |

## Ambyte

Ambyte, formerly Edict, compiles authored laws that Echo executes. Its authored routes cap input at 64 KiB and use whole-frontier validity, so a commit to any file after `open()` would stale a save. Replacing opaque bytes through an authored law has not been shown to reach a committed Tick.

The owner's ruling: Echo is the target runtime, file content uses the fixed operation, and Ambyte stays deferred for authored content policies.

## Choices made here

The previous revision listed four rules here. The owner ruled on all four on 2026-12-22, and they are in the third table under [Rulings](#rulings): three approved, and "every obstruction ends its handle" amended to the stale basis alone.

That amendment and the retry rule leave two things the admission task needs a rule for. This record decides them. Neither is the owner's ruling, and each can be overruled without changing anything the owner ruled.

- **An obstruction that is not a stale basis keeps everything and decides nothing more.** The handle stays open with its staged bytes. The staged state is not submitted again, and a change staged afterwards is a new operation. This is the default that claims least: it does not end the handle, which the owner said not to generalize, and it does not retry by itself, which would be deciding that a kind is retryable. Its cost is a handle that can stay open on bytes that will never save, answering an error every time it is asked.
- **Any obstruction answered to the retry of an uncertain submission leaves the outcome unknown, and the mount stops retrying.** The owner ruled this for a stale answer. An unknown basis is the same case after a restart: Echo's witness shows a token the site left before a restart is unknown, so a save that landed and was forgotten can be answered that way too. The other kinds get the same treatment because nothing about them shows the first submission was refused. The mount stops retrying because the aperture now remembers the answer it gave, so asking again cannot change it.

## Not settled

- **Which obstructions are terminal and which may be retried.** A stale basis is terminal, by ruling. For unknown basis, footprint conflict, policy denial, missing evidence and unresolved site, nothing is established. Each kind's rule is fixed by the task that first produces it, with the owner's ruling where the answer is a policy and not a fact. Until then the default under [Choices made here](#choices-made-here) applies.
- **How Echo says that a settlement is a recovered one.** The owner's ruling needs it, under [Reconciling an uncertain operation](#reconciling-an-uncertain-operation), and version 2 has no word for it.
- **How the mount learns an aperture's content limit.** The contract has no call for it, so the code that connects an aperture states it. A limit stated too high costs one place in the window for each content that is turned away. Echo could offer the limit in the contract, or let a caller acknowledge a number whose request was turned away.
- **Whether readers keep the page cache on a mount that saves.** A staging mount gives every open direct I/O, which is this record's choice under [Staging before admission](#staging-before-admission). Direct I/O on the writing open alone kept every `read()` apart in every sequence the probe ran, and would give readers the page cache and shared `mmap` back. With saved bytes for every read that names no lock owner, that cache could hold no staged byte. What the alternative lacks is evidence about lengths under racing calls. The first save kept the cost. A production mount decides it with that evidence.
- **What a refusal does to the neighbours in a workspace.** One process saves a file that another has open in the same workspace, and Echo refuses. Whether the other's next save is refused too, and what a descriptor that nobody told reads, is designed in flyingrobots/warp-drive#86.
- **How a file is refreshed while it is open or mapped.** To leave it behind and report it is the safe answer. flyingrobots/warp-drive#88 decides.
- **What `copy_file_range` from a staged handle copies.** A workspace keeps one node for a file, and there the copy should be of the unsaved bytes, which flyingrobots/warp-drive#91 has to show. On both experimental mounts it copies the bytes the handle opened or last saved, with no error, while a `read()` of the same handle returns what it staged. The owner ruled on 2026-12-22 that this stays visible as an unresolved consistency concern for the production write path. A private mapping of the handle's own descriptor has the same difference. Nothing was tried against either.
- **Recovery's retention.** How long a kept proposal lives, what bounds the space, and whether Echo should hold refused proposals as history. The investigation under [Recovery](#recovery) reported on 2026-12-22, in [the recovery topic](../topics/write-path-recovery/README.md). It found that a bound forces a choice between refusing new saves and dropping old records. The owner ruled on 2026-12-22: refuse, with capacity reserved before a change is accepted, and release only at unmount while records are volatile. What is still open is whether Echo should hold refused proposals as history, and how a durable record is released, for which the owner prefers a management command.
- **Create, unlink and rename.** The owner ruled on them on 2026-12-22, and [Names in a workspace](workspace-namespace.md) records it. Nothing is built. How Echo's contract holds names is open, in flyingrobots/echo#1770.
- **Time in provenance.** Whether a kept proposal records when it was made. The membrane can read a clock, and Echo's deterministic paths may not. [The recovery topic](../topics/write-path-recovery/README.md#time) recommended a wall-clock time kept as host evidence and never used for ordering, and the owner approved it on 2026-12-22 as an optional field. Built: `the_hosts_time_changes_nothing_but_itself`.

## Not verified

- The witness is itself the trusted host. An application-level handle is not shown.
- The witness reads the host's worldline state directly. Reads that return evidence are not shown. One reading of Echo's source found no built-in observation that returns attachment bytes under `trusted_runtime` alone, and that finding is unchecked.
- The `flush()` and `release()` behavior under [Close](#close) is how the Linux kernel's FUSE client is documented to behave. Since flyingrobots/warp-drive#38 two parts of it are tested on a real mount: a `close()` of a file produces a `flush()`, and the reply to that `flush()` is what `close()` returns. Nothing tests `release()`.
- Until flyingrobots/warp-drive#42 nothing under [Early flushes](#early-flushes) had been run against a handle that submits. The second row of its table still has not been run through a shell. The two real-mount tests from flyingrobots/warp-drive#38 show a `flush()` arriving for a file its opener still holds open, on a clean handle. Since #56 one test closes a duplicate of a staged handle, on a mount that saves nothing: that `close()` fails with `EIO` and the session is kept. The shell trace shows the calls a shell makes, on an ordinary filesystem. What a submission does with an early flush, and what a shell's exit status is in each row of that section's table, wait for the admission task and the close task.
- The kernel measurements under [Staging before admission](#staging-before-admission) are of a probe filesystem. Since #56 the five rules they led to also run on WARP DRIVE's own mount, with a test for each. That mount saves nothing. The rules that speak of a decision are tested on the mount of [The first save](#the-first-save), where the aperture gives only three of the answers it could.
- The probe and the mount's tests make one system call at a time. Nothing has shown what two opens see when their calls race through the kernel. The session's lock is tested with racing threads, without a mount.
- The staging mount has run on two kernels: Linux 7.2.12 under OrbStack and Linux 7.0.0-1024-azure in CI. They differ in what `fstat` tells a staged handle. Which of the two another kernel does is unknown, and so is whether the difference comes from the version or from who built the kernel.
- The record said that `fstat` names its handle, from a line the probe printed on one kernel and no test asserted. It was wrong for the other kernel. Every row of the method surface topic's table of kernel observations has since been read against its test's assertions, and so have the four measurements under [Staging before admission](#staging-before-admission). Each is asserted. The explanations this record gives for why the kernel behaves so are not observations, and none of them is tested.
- The fifth rule rests on one observation: a `read()` call names a lock owner and a read for the page cache names none. Nothing in the FUSE interface promises that. If a kernel named an owner on a read for the page cache, a mapping could be shown staged bytes again, and the probe's test of the observation would fail on that kernel. If a kernel stopped naming one on a `read()` call, a staged handle would read the saved bytes back, and the staging mount's tests of a handle reading its own bytes would fail.
- A staged handle is copied from as its file was saved, by `copy_file_range`. That was seen once, through the staging mount, and the reads the kernel made for the copy were not looked at. `sendfile` and `splice` were not tried.
- What a staged length does to a mapping was a guess here until #56's review, and is now measured for a file shorter than a page: see [What the mount showed](#what-the-mount-showed). It is unmeasured for a longer file, where a mapping can have a page wholly past a staged length that is not nothing. The alternative, never telling the kernel a staged length, would give a staged handle the wrong end for `lseek(SEEK_END)`, was not chosen, and was not tried.
- The measurements needed a way to call `mmap`, which is an `unsafe` function in every binding, and this workspace forbids `unsafe` with a lint no crate in it can relax. The probe uses the `vmap` crate, a test-only dependency whose mapping calls are safe functions. Its last release was in March 2024.
- A repeated run of the real-mount tests hung on 2026-12-21 with ten unmounted mounts whose processes never exited. Its cause is a hypothesis and not a measurement. The [integration test harness topic](../topics/fuse-integration-test-harness/README.md#why-the-wait-for-the-process-has-a-limit) records what was observed. The owner closed the investigation on 2026-12-22, to be reopened if it happens again. It did, the same day, and the harness failed one test in ten seconds as it was changed to. One bounded measurement then placed it: under OrbStack it happens to one mount made in a container's first seconds, and to none when the first mount waits twenty seconds. The cause is still a hypothesis. Every real-mount test this record plans runs on that harness.
- Echo writes a submission to its log before the Tick that decides it, and the submission carries the proposed bytes. A test in Echo's witness package now shows the trusted host returning the witnessed envelope of an obstructed save and of one refused at admission, before and after a restart. What comes back is a whole invocation in Echo's canonical encoding, with no typed call for the proposed bytes, and a save that was never submitted is not in the log at all. [The recovery topic](../topics/write-path-recovery/README.md#can-echo-return-the-bytes) has the detail. Whether an application-level handle can make that call is unchecked.
- Each save is one log-acknowledged submission and one Tick. The cost is unmeasured.
- The Ambyte statements come from reading its repository and tests, not from running it.
