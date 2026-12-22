<!-- SPDX-License-Identifier: Apache-2.0 OR LicenseRef-MIND-UCAL-1.0 -->
<!-- Copyright James Ross / FLYING ROBOTS <https://github.com/flyingrobots> -->

# Write path - consume Echo's file-aperture contract

Status: ACCEPTED with amendments (2026-12-21). The owner approved the direction, required five changes to this record, and ruled on the Echo contract questions it raised. "Rulings" lists all of them and this revision applies them. Three items are new in this revision and have not been reviewed; each is marked "Proposed".

Tracking issues: [#20](https://github.com/flyingrobots/warp-drive/issues/20) (G4a) and [#21](https://github.com/flyingrobots/warp-drive/issues/21) (G4b).

Evidence: [flyingrobots/echo#1741](https://github.com/flyingrobots/echo/pull/1741), nineteen tests, merged into Echo's `main` as `45c6241b1`. They run in Echo's CI on every change.

Contract authority: Echo. The owner's decisions are on [echo#447](https://github.com/flyingrobots/echo/issues/447#issuecomment-7937243892) (identity), [echo#719](https://github.com/flyingrobots/echo/issues/719#issuecomment-7937250168) (contract) and [echo#1154](https://github.com/flyingrobots/echo/issues/1154#issuecomment-7937255082) (read-path scaffold). Where this record and Echo's file-aperture documentation disagree about the contract, Echo's is right and this record is wrong.

Supersedes: decisions 1, 2 and 3 of the G4a design record, `docs/design/g4a-intent-admission-receipts.md` on branch `gate/g4a`, and that record's rules for `flush()` and for staged bytes at `release()`. The branch is kept for reference. Nothing new is built on it.

## Purpose

The G4a design decided admission inside the membrane. A pure `admit(attempted, current)` in `warp-drive-core` compared two mount-global `Basis(u64)` ticks, a test-only handle advanced the tick to make a write stale, and the adapter minted the intent identifier. G4b was then to connect that to Echo.

Echo has moved since that record was written. Its ownership map names `echo-file-aperture` as the contract WARP DRIVE consumes. It has a fixed compare-and-set operation whose validity Echo decides for each target across ticks. It has a durable write-ahead log. This record states what was measured against Echo and the write-path design that follows. It covers both gates because the measurements move the line between them.

## Rulings

Each row is a decision the owner made on 2026-12-21. The first six came from the owner's review of this record, which was not given on a public thread, so they are restated here. The rest are on the Echo issues linked above.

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

A handle is **clean** from `open()` until something stages bytes on it. A clean handle proposes nothing. `open()` then `close()` submits nothing, and so does `open()`, `fsync()`, `close()`.

A handle is **staged** once a `write()` has put bytes on it, and further writes keep it staged. A staged handle always proposes, and the aperture always validates its basis first. That is true when the staged bytes equal what the handle read, and when they equal what the file holds now. The mount never skips a proposal because the bytes look the same.

```mermaid
stateDiagram-v2
    [*] --> Clean: open() reads a projection
    Clean --> Staged: write()
    Clean --> [*]: close() proposes nothing
    Staged --> Clean: save is Committed or Unchanged
    Staged --> Obstructed: save is Obstructed
    Staged --> [*]: release() with no decision, bytes go to recovery
    Obstructed --> Staged: write()
    Obstructed --> [*]: release(), proposal stays recoverable
```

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
    M-->>B: errno
```

- `open()` asks for a projection and keeps its basis token on the handle.
- `write()` stages bytes on the handle. Nothing reaches the aperture.
- `fsync()` on a staged handle submits one proposal: the operation ID, the site, the handle's basis token and the staged bytes. `Committed` and `Unchanged` return success, and the handle is clean again on the basis the decision returned. `Obstructed` returns the stale-save errno and leaves the file unchanged.
- `close()` is covered under [Close](#close).
- `release()` drops the handle's state. It cannot report a failure.

### Decisions

The aperture answers a proposal with one of three decisions. The mount maps them to errno and reports them in full in the receipt.

| Decision | `fsync()` and `close()` return | File content |
| --- | --- | --- |
| `Committed` | Success | The staged bytes |
| `Unchanged` | Success | As it was |
| `Obstructed` | The stale-save errno | As it was |

An obstruction keeps its kind in the receipt: stale basis, unknown basis, footprint conflict, policy denial, missing evidence, or unresolved site. Several kinds may share one errno. The receipt never merges them.

A malformed request, an infrastructure failure and an indeterminate settlement are not obstructions. They are reported as errors, and a receipt for one says the outcome is not known. It does not say the save was refused.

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
| Operation ID | One logical save | See below |
| Submission ID | One submission to the runtime | Echo |
| Commit ID | One commit in a worldline | Echo |

**Proposed.** The mount issues the operation ID, one for each staged state of a handle. Only the mount knows whether an `fsync()` followed by a `close()` is one save reported twice or two saves, so only the mount can say when two requests are the same operation. A new `write()` after a decision starts a new staged state and a new operation. Echo's contract decides the ID's format, how long it is remembered, and what a retry may assume; this record fixes none of that.

Reusing an operation ID with different input never silently succeeds.

The in-memory reference has no submission and no commit. A receipt from it says so. The membrane does not invent a value for either.

### Close

`close()` reaches a FUSE filesystem as two callbacks. `flush()` runs on every `close()` of a descriptor, and its result becomes `close()`'s return value. `release()` runs once, after the last descriptor is gone, and its result is discarded.

The G4a record said `flush()` never submits and `release()` drops staged bytes. Under those rules `echo text > file`, which writes and closes and never calls `fsync()`, would return success and change nothing. That is silent loss, and it is not acceptable.

**Proposed.** The rule that replaces it:

1. `flush()` on a staged handle whose staged state has no decision submits the proposal, exactly as `fsync()` would, and returns the result. `close()` then reports `Committed` and `Unchanged` as success and `Obstructed` as the stale-save errno.
2. `flush()` on a staged state that already has a decision submits nothing and returns that decision's result. The operation ID makes a second `flush()` of the same state the same operation, so a descriptor that was duplicated and closed twice saves once.
3. `flush()` on a clean handle submits nothing and returns success.
4. `release()` on a handle whose staged state still has no decision does not drop the bytes. It moves them to [Recovery](#recovery).

A staged state with no decision is in one of two situations, and the handle tracks which. It may never have been submitted. Or it may have been submitted and ended in an infrastructure failure or an indeterminate settlement, and then the runtime may already have committed it. The mount keeps the two apart:

- A later `fsync()` or `flush()` of a submitted state retries it under the same operation ID, so a save that did land is not applied a second time.
- A recovery record says "never submitted" only for bytes that never reached the aperture. For a submitted state it says the outcome is unknown and carries the operation ID, so the outcome can still be looked up. A record that said nothing was submitted, when the save may have landed, would invite its reader to replay it.

Many programs ignore what `close()` returns. For those programs an obstruction at `close()` is invisible. Rule 1 cannot fix that, and it is the reason an obstructed proposal has to be recoverable.

G4a's acceptance run covers `write()` then `close()` without `fsync()` for a valid basis and for a stale one, and the resolution of this rule is tracked as its own task.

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

How it is exposed is to be investigated, starting with `/.warp/`: a directory for each kept proposal, named by operation ID, holding the original bytes, the proposed bytes and the receipt, and named from `/.warp/intents/last`. The investigation has to answer how long a record is kept, what bounds the space, and whether a record survives a remount. For the Echo runtime it should survive one.

This blocks G4b. A runtime-backed write path that loses refused proposals is not complete. G4a may pass without it.

### Receipts

`/.warp/intents/last` reports the aperture's decision for the most recent proposal. It reports what the aperture returned and adds nothing.

A receipt accounts for: the disposition; the obstruction kind, if any; the operation ID; the site; digests of the proposed bytes and of the resulting content; the basis the proposal held and the basis that replaced it; and the runtime's identifiers, which for Echo are the submission, the commit, the state roots and the tick.

Every field the aperture could not supply is present and marked unavailable, with the reason. A field is never left out so that a reader has to guess, and never filled with a value the membrane made up. The in-memory runtime's receipts mark every runtime identifier unavailable.

Field names follow Echo's contract and are fixed there.

### Who owns the runtime

One live host owns an Echo log. Echo's rule is that application crates do not enable `trusted_runtime`: the host ticks, installs operations and owns the log, and an application receives a handle that can submit and observe. WARP DRIVE is an application in that sense.

Echo therefore supplies a file-aperture host: an Echo-owned binding that wraps the trusted runtime and offers projection and proposal in the contract's types. WARP DRIVE links it in process, as the `echo-rlib` runtime links Echo today. A second process reaches the worldline through that owner, by saving through the mount. Echo does not have this binding yet. The witness is a test package that acts as the trusted host itself.

### Sequencing

Three pieces of work are in Echo. The first revises the contract crate to the accepted contract: three decisions, typed obstructions, the three identifiers, and receipts with explicit unavailable evidence. It includes the runtime changes the two disagreements above need. The second is the Echo-owned runtime binding. The third, separate from both, is the read path's scaffold.

G4a starts at once on the parts that do not consume a decision: the dependency, a site and a projection for each file, and the refusals for everything G4a does not support. The parts that consume a decision wait for the revised contract. Building them now would mean writing an adapter from today's `Result` to three decisions, and that adapter is known to be thrown away.

G4b needs the runtime binding and needs [Recovery](#recovery).

## What changes in G4a

| G4a record | Outcome |
| --- | --- |
| Decision 1: `Basis(u64)`, a mount-global tick | Replaced. The basis is the contract's opaque token. |
| Decision 2: `BasisControl.advance()` through an in-process mount | Replaced. A second handle that saves first makes the basis stale. |
| Decision 3: `IntentId(u64)` minted by the adapter | Replaced. A receipt carries the operation ID and the runtime's identifiers, and marks the ones it lacks unavailable. |
| Decision 4: a `WriteSession` for each file handle | Kept. It holds the basis token, the staged bytes, and whether the handle is clean, staged or decided. |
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
| #20 (G4a) | Open. |
| Echo-side file-intent artifact, handler and runtime binding | The handler exists: the fixed compare-and-set. The artifact is the contract, which is being revised. The binding is prototyped in the witness and has no Echo-owned home yet. |
| Recovery of obstructed proposals | New. Required by the owner on 2026-12-21. |
| [#30](https://github.com/flyingrobots/warp-drive/issues/30) (durable persistence) | Echo's filesystem log works. Reopening rebuilds the same genesis and replays the log, so the mount must build an identical genesis on every start. That ties #30 to [#6](https://github.com/flyingrobots/warp-drive/issues/6). |
| [#29](https://github.com/flyingrobots/warp-drive/issues/29) (mount consistency) | Narrower than it was. Every projection names its coordinate. What remains is whether a handle's reads stay pinned to the coordinate of its `open()`. |

Issues #21 and #30 describe "another process advancing the worldline". One live host owns a log, so the second writer is another handle or another process saving through the same mount.

The read path still uses Echo's `experimental-warp-drive-g2b` scaffold. Retiring it has its own condition in Echo, "WARP DRIVE scaffold replacement conformance", which requires the read path's behavior to be inventoried and each item replaced by a named check. A passing write path does not satisfy it and G4b does not retire the scaffold.

## Invariants

Each rule the write path must keep, and the assertion that checks it. "Echo" names a test in the witness package of flyingrobots/echo#1741. "Planned" names the work that owes the assertion.

| ID | Invariant | Asserted by | State |
| --- | --- | --- | --- |
| WP-01 | A staged save on a valid basis commits and the new bytes are visible. | Echo: `a_save_on_the_basis_it_read_commits_and_names_its_commit`. Mount: G4a acceptance. | Echo asserted. Mount planned. |
| WP-02 | A staged save on a stale basis is obstructed and the file is unchanged, whatever bytes it proposes, including after the file returns to the same bytes. | Echo: `a_save_on_a_basis_the_site_left_is_obstructed_and_nothing_changes`, `a_stale_save_of_identical_bytes_is_obstructed`, `a_site_that_returned_to_the_same_bytes_still_refuses_the_older_basis`. Mount: G4a acceptance. | Echo asserted, with one known hole: `an_identical_proposal_on_a_stale_basis_is_answered_with_the_earlier_commit` shows a stale writer told `Committed`. Closed by WP-09. Mount planned. |
| WP-03 | A clean handle proposes nothing. | Mount: G4a acceptance, by reading `/.warp/intents/last` before and after. | Planned. |
| WP-04 | A valid staged save of identical bytes is `Unchanged` and leaves every other valid basis valid. | Echo reference: asserted inside `a_valid_identical_write_commits_and_stales_a_competing_basis`. | Reference asserted. Runtime contradicts it today. Planned in Echo's contract revision. |
| WP-05 | A commit to one file leaves a basis for another file valid. | Echo: `a_save_commits_across_another_sites_commit`. Mount: G4a acceptance. | Echo asserted. Mount planned. |
| WP-06 | An obstruction moves no basis. | Echo: `an_obstruction_takes_a_tick_and_moves_no_basis`. | Echo asserted. |
| WP-07 | A token is opaque, several can be valid at once, and one never issued is unknown, not stale. After a restart a token is valid only on recoverable evidence. | Echo: `a_basis_the_host_never_issued_is_unknown_and_nothing_is_submitted`, `tokens_read_at_different_coordinates_are_both_valid_for_an_unwritten_site`, `a_read_at_the_same_coordinate_reissues_the_same_token`, `a_token_from_before_a_restart_is_unknown_until_the_site_is_read_again`, `a_token_the_site_left_before_a_restart_stays_unknown`. | Echo asserted. |
| WP-08 | A receipt keeps the kind of an obstruction, including where two kinds share an errno. | Echo: `saves_to_two_sites_share_one_commit_and_a_same_site_rival_is_a_footprint_conflict` for the runtime. Mount: G4a acceptance. | Runtime asserted. Contract types contradict it today (`todays_contract_types_cannot_tell_an_unknown_basis_from_a_stale_one`). Mount planned. |
| WP-09 | Operation, submission and commit IDs are distinct, and an operation ID reused with different input never silently succeeds. | Echo's contract revision. | Planned. Contradicted today. |
| WP-10 | A receipt never carries synthesized evidence, and marks unavailable evidence as unavailable. | Mount: G4a acceptance over the in-memory runtime, which has no runtime identifiers. | Planned. |
| WP-11 | An obstructed proposal stays recoverable after `release()`: original bytes, proposed bytes, basis, obstruction, provenance. | Mount: acceptance for the recovery task. | Planned. Blocks G4b. |
| WP-12 | `write()` then `close()` without `fsync()` never loses bytes silently. The close commits them, returns an errno, or leaves them recoverable. | Mount: G4a acceptance, valid basis and stale basis. | Planned. |
| WP-13 | Saved bytes survive a restart of the runtime host. | Echo: `a_fresh_host_on_the_same_wal_holds_the_saved_bytes_and_keeps_saving`. Mount: G4b acceptance across a remount. | Echo asserted. Mount planned. |
| WP-14 | One live host owns a log. | Echo: `a_second_live_host_cannot_open_the_same_wal`. | Echo asserted. |
| WP-15 | A recovery record tells apart a proposal that was never submitted, one that was submitted with an unknown outcome, and one that was obstructed. A submitted state that is retried keeps its operation ID. | Mount: acceptance for the recovery task, over an aperture that fails after it accepts a submission. | Planned. Blocks G4b. |

## Ambyte

Ambyte, formerly Edict, compiles authored laws that Echo executes. Its authored routes cap input at 64 KiB and use whole-frontier validity, so a commit to any file after `open()` would stale a save. Replacing opaque bytes through an authored law has not been shown to reach a committed Tick.

The owner's ruling: Echo is the target runtime, file content uses the fixed operation, and Ambyte stays deferred for authored content policies.

## Not settled

- **The stale-save errno.** The G4a record says "a stable errno" and names none. **Proposed:** `ESTALE`. Its message, "Stale file handle", says what happened. `EAGAIN` invites a retry loop that cannot succeed, and `EIO` hides the cause. The acceptance run has to show the kernel delivers it unchanged from both `fsync()` and `close()`.
- **Recovery's retention.** How long a kept proposal lives, what bounds the space, and whether Echo should hold refused proposals as history. The investigation under [Recovery](#recovery) owns these.
- **Create, unlink and rename.** Echo has a create-if-absent operation. Nothing here tests it.
- **Time in provenance.** Whether a kept proposal records when it was made. The membrane can read a clock, and Echo's deterministic paths may not.

## Not verified

- The witness is itself the trusted host. An application-level handle is not shown.
- The witness reads the host's worldline state directly. Reads that return evidence are not shown. One reading of Echo's source found no built-in observation that returns attachment bytes under `trusted_runtime` alone, and that finding is unchecked.
- The `flush()` and `release()` behavior under [Close](#close) is how the Linux kernel's FUSE client is documented to behave. Since flyingrobots/warp-drive#38 two parts of it are tested on a real mount: a `close()` of a file produces a `flush()`, and the reply to that `flush()` is what `close()` returns. Nothing tests `release()`.
- A `flush()` does not mean the writer has finished. The kernel sends one when any copy of a descriptor is closed. A spawned child closes its copy when it reaches `exec`. A shell that runs `command > file` duplicates the descriptor and closes the original before the command writes. Two real-mount tests added with flyingrobots/warp-drive#38 show a `flush()` arriving for a file its opener still holds open. Rule 1 under [Close](#close) submits at `flush()` for a staged handle. So an early `flush()` that comes after some bytes were written submits a half-written file, and the bytes that follow are a second save. An early `flush()` that comes before any `write()` finds a clean handle, and rule 3 submits nothing. Rule 2 covers only a second `flush()` of a staged state that has not changed. Nothing here says what rule 1 should do with an early `flush()` of a staged handle, and no test covers it.
- This record does not say whether a truncation stages a handle. [Clean and staged handles](#clean-and-staged-handles) names only `write()`. flyingrobots/warp-drive#41 has `O_TRUNC` and `ftruncate` stage one, and without that an emptied file would never be saved. If a truncation stages, the shell case above reaches rule 1 before any byte is written: `command > file` opens with `O_TRUNC`, and the shell's early `close()` submits the empty file.
- Echo writes a submission to its log before the Tick that decides it, and the submission carries the proposed bytes. So an obstructed proposal's bytes may already be durable in Echo. Whether any Echo API can read them back is unchecked.
- Each save is one log-acknowledged submission and one Tick. The cost is unmeasured.
- The Ambyte statements come from reading its repository and tests, not from running it.
