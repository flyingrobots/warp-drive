<!-- SPDX-License-Identifier: Apache-2.0 OR LicenseRef-MIND-UCAL-1.0 -->
<!-- Copyright James Ross / FLYING ROBOTS <https://github.com/flyingrobots> -->

# Write path - consume Echo's file-aperture contract

Status: PROPOSED (2026-12-21)

Tracking issues: [#20](https://github.com/flyingrobots/warp-drive/issues/20) (G4a) and [#21](https://github.com/flyingrobots/warp-drive/issues/21) (G4b).

Evidence: [flyingrobots/echo#1741](https://github.com/flyingrobots/echo/pull/1741), commit `644ea87f4`, twelve tests against Echo `845b53191`.

Would supersede: decisions 1, 2 and 3 of the G4a design record, `docs/design/g4a-intent-admission-receipts.md` on branch `gate/g4a`. That record has not passed its gate. "What changes in G4a" goes through it decision by decision.

## Purpose

The G4a design decides admission inside the membrane. A pure `admit(attempted, current)` in `warp-drive-core` compares two mount-global `Basis(u64)` ticks, a test-only handle advances the tick to make a write stale, and the adapter mints the intent identifier. G4b was then to connect that to Echo.

Echo has moved since that record was written. Its ownership map names `echo-file-aperture` as the contract WARP DRIVE consumes. It has a fixed compare-and-set operation whose validity Echo decides for each target across ticks. It has a durable write-ahead log. This record states what was measured against Echo and the write-path design that follows. It covers both gates because the measurements move the line between them.

## What was measured

The witness binds the types of `echo-file-aperture` to a real Echo runtime. Each file site is a typed atom on its own node in one worldline. A projection keeps the evaluation basis Echo named at that read. A proposal is Echo's fixed compare-and-set Action submitted on that kept basis. The binding compares nothing itself.

| Measured in Echo | What it means for the mount |
| --- | --- |
| A save on the basis its writer read commits. Echo's receipt names the submission, the commit, both state roots and the tick. | `/.warp/intents/last` can carry Echo's identifiers. The membrane mints none. |
| A save on a basis the site has left is obstructed with `BasisChanged`, including after the site returns to the same bytes. | Echo decides staleness. Content equality is not basis validity, and the membrane needs no comparison of its own. |
| A commit to one file leaves a basis for another file valid. | A basis belongs to a file, not to the mount. Saving `README.md` does not stale an open handle on `src/main.rs`. |
| A refusal takes a Tick and moves no basis. | A refused save is recorded history and costs no other writer anything. |
| Saves to two files submitted before one Tick share one commit. A second save to the same file in that Tick is `RejectedFootprintConflict`. | Echo spells a late writer two ways once saves are batched into a Tick. The mount maps both to one refusal. |
| A proposal that changes nothing commits a Tick and stales earlier bases for that file. | Rewriting a file with identical bytes counts as a write. Echo's in-memory reference disagrees (see "Divergences to settle in Echo"). |
| A fresh host on the same filesystem log holds the saved bytes and keeps saving. A second live host cannot open that log. | Durable history works today, and one process owns it. |
| 300 KiB of content commits. | The fixed operation is not bound by the 64 KiB input ceiling of authored packages. |

The tests pass on macOS, and their step passes on Linux in Echo's CI for that pull request.

A mutation check shows the tests depend on the kept basis. Submitting on a basis taken at submit time fails five of the twelve, and the site that returned to the same bytes then commits.

`echo-file-aperture` also resolves as a git dependency pinned by revision and compiles under Rust 1.100.1. The main workspace can use the contract's types without a sibling Echo checkout.

## Design

### The seam

The write path speaks the file-aperture contract and nothing below it: a file site, a basis token, a content projection, a content proposal, and a receipt or an obstruction. `warp-drive-core` holds no admission rule.

Two implementations stand behind the contract. Echo's `InMemoryFileAperture` is the reference and has no runtime. The runtime binding is what the witness prototypes. This repo's `runtime` axis (`in-memory`, `echo-rlib`) selects between them, so the FUSE code is the same for both.

Echo's own map already draws this line. It lists WARP DRIVE as an external consumer of "a versioned Echo file-aperture contract" and marks the `warp-wasm` scaffold, which the read path uses today, for retirement once aperture conformance exists.

### Identity

A file site is the mount's identity for a file. The mount assigns it, as it assigns an inode. Echo's causal focus is a node and its attachment slot in a worldline. These are two identities joined by a mapping the binding records. The basis token is where they meet: it names a site, the coordinate of one read, and the content that read returned.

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
    M->>F: propose(site, basis a, bytes)
    F->>E: compare-and-set on the basis read
    E-->>F: Committed
    F-->>M: receipt, new basis
    M-->>A: ok
    B->>M: write(), fsync()
    M->>F: propose(site, basis b, bytes)
    F->>E: compare-and-set on the basis read
    E-->>F: Obstructed (BasisChanged)
    F-->>M: stale basis
    M-->>B: errno
```

- `open()` asks for a projection and keeps its basis token on the handle.
- `write()` stages bytes on the handle. Nothing reaches the aperture.
- `fsync()` submits one proposal: the site, the handle's basis token and the staged bytes. A commit returns success and replaces the handle's basis with the receipt's. An obstruction returns the stale-save errno and leaves the file unchanged.
- `flush()` reports the last decision and never submits.
- `release()` drops the handle's state. It cannot report a failure.

These are the FUSE rules of the G4a record, unchanged. Only what `fsync()` calls is different.

### The stale save

A stale save needs a second writer, not a control seam. Two handles open the same file. The first to `fsync()` commits and the second is refused. The probe drives real FUSE callbacks through the subprocess `MountGuard` the repo already has, and it is the same probe in both runtimes.

### Receipts

`/.warp/intents/last` reports what the aperture returned. An admitted receipt carries the site, the basis the proposal held and the basis that replaced it. An obstructed receipt carries the site, the basis held, a fresh basis and the obstruction. With the runtime binding both also carry Echo's evidence: the submission, the commit, the state roots and the tick.

The intent identifier is Echo's submission identifier. The in-memory runtime reports none until the contract carries an operation identifier, because the membrane does not invent one.

### Who owns the runtime

One live host owns an Echo log. Echo's rule is that application crates do not enable `trusted_runtime`: the host ticks, installs operations and owns the log, and an application receives a handle that can submit and observe. WARP DRIVE is an application in that sense.

The design therefore needs an Echo-owned file-aperture host: a small Echo API that wraps the trusted host and exposes projection and proposal in the contract's types. WARP DRIVE links it in process, as the `echo-rlib` runtime links Echo today. A second process reaches the worldline through that owner, by saving through the mount. Echo does not have this API yet. The witness is a test package that acts as the trusted host itself.

## What changes in G4a

| G4a record | Outcome |
| --- | --- |
| Decision 1: `Basis(u64)`, a mount-global tick | Replaced. The basis is the contract's opaque token, one for each read of a file. |
| Decision 2: `BasisControl.advance()` through an in-process mount | Replaced. A second handle that saves first makes the basis stale. |
| Decision 3: `IntentId(u64)` minted by the adapter | Replaced. The identifier is Echo's. The in-memory runtime reports none for now. |
| Decision 4: a `WriteSession` for each file handle | Kept. It holds the basis token and the staged bytes. |
| Pure `admit()` in `warp-drive-core` | Removed. The aperture decides. |
| `fsync()` admits, `flush()` never submits, `release()` cannot fail | Kept. |
| Scope perimeter and documented refusals | Kept. |
| Receipt shape | Changed as "Receipts" describes. |
| Staged bytes dropped at `release()` | Open. See "Not settled". |

The gate's two RED tests are on `gate/g4a`. `fresh_basis_write_is_admitted_and_the_new_bytes_are_visible` stands as written. `stale_basis_write_is_obstructed_and_the_file_is_unchanged` keeps every assertion and changes how the basis becomes stale: a second handle saves first, where the test now calls `mount.basis_control().advance()`.

G4a then proves the FUSE semantics over the reference aperture. It needs `echo-file-aperture` as a dependency of the main workspace and no Echo runtime.

## What changes in G4b

G4b runs the same FUSE code and the same probe over the runtime binding. It adds what only a runtime can show: a receipt that names a commit, a refusal after a file returns to the same bytes, and saved bytes that survive a remount.

The owner's blocker list for G4b, from the August comment on #21, stands as follows.

| Blocker | State |
| --- | --- |
| #20 (G4a) | Open. |
| Echo-side file-intent artifact, handler and runtime binding | The handler exists: the fixed compare-and-set. The artifact is the contract. The binding is prototyped in the witness and has no Echo-owned home. |
| [#30](https://github.com/flyingrobots/warp-drive/issues/30) (durable persistence) | Echo's filesystem log works. Reopening rebuilds the same genesis and replays the log, so the mount must build an identical genesis on every start. That ties #30 to [#6](https://github.com/flyingrobots/warp-drive/issues/6). |
| [#29](https://github.com/flyingrobots/warp-drive/issues/29) (mount consistency) | Narrower than it was. Every projection names its coordinate. What remains is whether a handle's reads stay pinned to the coordinate of its `open()`. |

Issues #21 and #30 describe "another process advancing the worldline". One live host owns a log, so the second writer is another handle or another process saving through the same mount.

## Divergences to settle in Echo

The reference and the runtime disagree in ways the contract's types cannot yet express. Each is a contract question for Echo, and G4a should pin only behavior on which both agree until they are settled.

| Divergence | Proposal |
| --- | --- |
| A proposal that changes nothing: the reference answers `Unchanged` and keeps the basis; the runtime commits a Tick and stales other bases. | Define `Unchanged` as a proposal whose bytes equal the bytes its own basis read. Nothing is submitted. Both sides can decide that without reading current state, and an editor that saves an unedited file refuses nobody. |
| Tokens: the reference has one for each generation of a site; the runtime has one for each read, and several stay valid at once. | State that tokens are opaque and that the aperture decides validity. `StaleBasis` names a fresh basis, not "the" current one. |
| Refusals: `StaleBasis` is an `Err` beside malformed-input errors; Echo has `BasisChanged`, `RejectedFootprintConflict` and other obstructions; a token from before a restart is unknown. | Return a decision (`Committed`, `Unchanged`, `Obstructed` with a kind) and keep `Err` for malformed input. Kinds include stale basis and unknown basis. |
| Receipts carry no operation identifier, commit or state roots. | Add them. flyingrobots/echo#719 already lists them as required. |
| An obstructed proposal's bytes are kept nowhere. | Not proposed here. See "Not settled". |

As the consumer, WARP DRIVE's answers to flyingrobots/echo#719 are: it is an in-process Rust consumer; a crate dependency suffices and no serialized contract is needed for it; the binding should come before the representation, because the binding changed the contract's shape in each row above. Its answer to flyingrobots/echo#447 is in "Identity": distinct identities joined by a stated mapping.

## Ambyte

Ambyte, formerly Edict, compiles authored laws that Echo executes. Its authored routes cap input at 64 KiB and use whole-frontier validity, so a commit to any file after `open()` would stale a save. Replacing opaque bytes through an authored law has not been shown to reach a committed Tick. File content therefore uses Echo's fixed operation. An authored law is a later layer for rules about one file's content.

## Not settled

- **Refused bytes.** The project's doctrine is that proposed bytes remain recoverable. Neither the contract nor Echo keeps an obstructed proposal's bytes, and the G4a record drops them at `release()`.
- **The stale-save errno.** The G4a record says "a stable errno" and names none.
- **Create, unlink and rename.** Echo has a create-if-absent operation. Nothing here tests it.

## Not verified

- The witness is itself the trusted host. An application-level handle is not shown.
- The witness reads the host's worldline state directly. Reads that return evidence are not shown. One reading of Echo's source found no built-in observation that returns attachment bytes under `trusted_runtime` alone, and that finding is unchecked.
- Each `fsync()` is one log-acknowledged submission and one Tick. The cost is unmeasured.
- The Ambyte statements come from reading its repository and tests, not from running it.
