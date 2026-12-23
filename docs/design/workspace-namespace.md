<!-- SPDX-License-Identifier: Apache-2.0 OR LicenseRef-MIND-UCAL-1.0 -->
<!-- © James Ross Ω FLYING•ROBOTS <https://github.com/flyingrobots> -->

# Names in a workspace

**Status:** the owner's rulings of 2026-12-22 on the questions of [#85](https://github.com/flyingrobots/warp-drive/issues/85), and the rules the mount derives from them. The naming rule is built as a model that no mount uses. Every mount refuses to create, rename and remove.
**Rests on:** [what these calls would propose](../research/namespace-operations.md), and [workspaces](echo-file-aperture-write-path.md#workspaces) in the write-path design.
**Not here:** how Echo's file-aperture contract holds names. That is Echo's design, in flyingrobots/echo#1770.

## What the owner ruled

> **D1.** Approve workspace-local creation, rename and removal before Echo supports their admission, exclusively for experimental workspaces. Report unsettled namespace changes explicitly. Production requires recoverable pending work or explicit discard.
>
> **D2.** New files require explicit proposal. Do not permanently admit temporary files merely because a descriptor closed. Existing admitted files retain their current submission rules.
>
> **D3.** Distinguish logical content identity, namespace binding identity and host-object identity. Use the last admitted namespace as the reference for interpreting speculative workspace changes.
>
> A temporarily removed or displaced file recreated before namespace settlement may be treated as a replacement of the original logical site, subject to its original basis. Once deletion has been admitted, recreation establishes a new identity by default. Preserve witnessed namespace transitions and allow explicit new-identity selection.
>
> Define the ambiguous case where both the renamed original and its replacement survive. Do not silently assign one causal identity to independently writable files. Add executable cases for Vim, sed, ordinary rename, admitted deletion followed by recreation, and competing replacements.
>
> **D4.** Echo owns authoritative namespace semantics through its file-aperture contract. Keep POSIX presentation in WARP DRIVE and avoid introducing filesystem-specific assumptions into generic runtime machinery. Prepare the namespace design before committing to implementation.
>
> **D5.** Keep Git administrative state workspace-local for now. Leave atomic multi-file admission as a future option. Consider generalizing workspace-local exclusions through explicit policy.
>
> Identical competing creations are still independent proposals. Preserve stale-absence refusal. Record refused replacements and renames before replying to the caller, as recommended.

## Three identities

| Identity | What it answers | Who keeps it | What changes it |
| --- | --- | --- | --- |
| Logical content: the *site* | Which document is this? | Echo | Nothing. An edit adds a revision to it |
| Binding | Which document does this name lead to? | Echo, once its contract has names. The mount until then | A creation, a rename or a removal |
| Host object | Which file does the kernel have open? | The mount | A replacement |

One call can touch all three. A save in Vim makes a new host object, leaves the binding as it was, and adds a revision. A rename changes the binding and nothing else. The mount never takes an equal name, or an equal inode number, as proof of an equal document.

## Which file keeps the identity

The *admitted name* of a site is the name it has in the namespace that was last admitted. A workspace changes names freely, and some sequences leave two candidates for one site: the original object, moved away, and a new file under the name it left.

**The rule.** A file that has a site keeps it when it is renamed. There is one exception. When a file that has no site arrives at a name the site has left, by a creation or by a rename, the site returns to that name and the new file has it. It does not return when a save of the file was admitted since it left that name.

A file that loses its site this way becomes a new file, and counts as having just arrived at the name it has. That matters when Vim's backup name is itself an admitted file: each of the two names then keeps its own site. It is recorded as derived from the site, and it gets an identity of its own if somebody proposes it.

**When several sites left one name**, the one that left it last returns, because its file was the last to be seen there. The others keep their files. They have still left the name, so the next file without a site to arrive there gets the next of them. A site whose file was saved since it left is passed over.

**Names are forgotten.** A site forgets a name when it returns to it, and every site forgets a name when the file there is declared new. It forgets all of them when it is back at its admitted name, because then nothing about its name is pending. And being moved by this rule is not leaving: only a call by a program makes a site leave a name. So every step of the rule uses up a name that was left, and it always comes to an end.

When a removal or a rename of the site is admitted, the names it left before are forgotten. A removed site has ended, so a file made under its name afterwards is new. A renamed one has a new admitted name, and its old name is free. A rename over another document, once admitted, ended that document too.

A decision is applied before the names it was about change again. Whoever proposes a change to names holds them still until it knows.

```mermaid
flowchart TD
    A["A file without a site arrives at a name"] --> B{"Which sites left this name, and had<br/>no removal, rename or save<br/>admitted since?"}
    B -->|None| N["New file, no identity yet"]
    B -->|One or more| E["This file has the site that left last.<br/>The file that had it, if it is still there,<br/>is a new file derived from it"]
    E -.->|"Somebody asks for<br/>a new identity"| N
```

What it gives for the sequences the owner named, and a few more:

| Sequence | Result |
| --- | --- |
| `mv foo bar` | `bar` has the site. A rename is pending |
| Vim: `x` to `x~`, a new `x`, `x~` removed | `x` has the site. The save is a revision |
| Vim, with a backup that stays, and `sed -i.bak` | `x` has the site. The backup is a new file |
| `sed -i`: a temporary file renamed over `x` | `x` has the site. The temporary file never had one |
| `git checkout`: `x` removed, `x` created | `x` has the site |
| `x` removed, the removal admitted, `x` created | `x` is a new file |
| `mv foo bar`, then an unrelated new `foo` | `foo` has the site and `bar` is a new file derived from it. **This is the ambiguous case** |
| `mv foo bar`, a save of `bar` admitted, then a new `foo` | `bar` has the site and `foo` is a new file |
| `mv foo bar`, then Vim saves `bar` | `bar` has the site. It had left `bar` for `bar~`, and returned |
| Two files with sites swap names | Each takes its site along. Two renames are pending |
| Two new files are put in turn under a name a site has left | The last one has the site. The first is gone, or is a new file if it was moved away |
| Two new files are put in turn under a name no site has left | Neither has a site |
| `foo` moves to `tmp`, `bar` to `foo`, that one on to `qux`, then a new `foo` | The new `foo` has the site that was `bar`, which left the name last. `qux` is derived from it, and `tmp` keeps the site that was `foo` |
| The same, but the second file goes back to `bar` instead of on to `qux` | The new `foo` has the site that was `foo`. The file at `bar` is home again and keeps its own |

**Why the name wins the ambiguous case.** When Vim saves, both files exist: the original under `x~` and the new one under `x`. The save of the new one is decided at its `fsync` or `close()`, before Vim removes the other. At that moment nothing tells Vim from a person who moved a file away and began an unrelated one. If the moved file kept the site, every save in Vim would begin a new history, and two people who use Vim would never hear that they overwrote each other.

**What that costs.** The person who did mean two documents gets the old history under the new `foo`, and `bar` starts again with only a note of where it came from. A save makes that permanent. So the workspace's report names every file whose identity this rule decided, and a new identity can be asked for. It has to be asked for before the save.

**What asking for a new identity does.** The answer is as if the file had been new when it arrived, and every other file is what it would be then:

- No site returns to that name any more, unless one goes there and leaves again. So the next save of the new document, by any editor, leaves it a new document.
- So the site goes back to the file it was taken from, and a site that was moved along goes back too. The model does this by making the same calls again with that file new, and not by undoing steps.
- When the site had returned to that name several times in a row, as when the new document was itself saved by an editor, all those files count as new. If that would leave the site with no file, only the last one does.
- What was admitted is not reconsidered. A file that has its site by an admission can still be declared new, and then the site is removed here. So is one that cannot go back without changing what an admission was about.
- It reads every call the workspace ever made, so it costs more in an old workspace. Nothing else does.

**What the note of origin is.** It belongs to the file object. A program that saves `bar` by replacing it leaves a file with no note. The list of what happened to the names still has it.

**What can never happen** is one site on two files. Each step of the rule moves a site and none copies it.

## What a workspace says about a file

A file has a state of its content, a state of its name, and what became of its last proposal. The report shows the ones that are not clean, and a file can have several.

| State | Meaning |
| --- | --- |
| Clean | It is what was admitted |
| Modified | It exists in the admitted namespace, and its content has changed |
| Untracked | It is new and has no identity |
| Removed | Its name is gone here, and that is not admitted |
| Renamed | It has another name here, and that is not admitted |
| Obstructed | Its last proposal was refused |
| Uncertain | It is not known what became of its last proposal |

Paths the workspace keeps to itself, `.git` at first, are counted apart. They are not pending work.

## What is proposed, and when

| Change | Proposed | Refused when |
| --- | --- | --- |
| Content of a file that has a site | As today: at `fsync()` and `close()` | Its basis is stale |
| The same, arriving by a rename over it | By the `rename()`, before it replies | The same, with `ESTALE`. Both names stay as they were |
| A new file | When somebody asks | The name holds anything at all, identical bytes included, or it held something since the workspace saw it free, also when that is gone again |
| A removal or a rename | When somebody asks | A file or a name it depends on has moved |

Asking for everything is a batch of separate proposals, and each is reported. It is not atomic.

**A refusal is recorded before the reply.** `sed` removes its temporary file as soon as its rename fails, and then nobody else has the bytes. So the room for the record cannot be looked for at the rename. The bytes of a new file are a speculative change like any other, and recovery's ruling holds for them: room is reserved before the first of them is accepted, and a write that cannot be reserved for fails with `ENOSPC`. A rename over a file with a site takes the reservation along and needs no more room. Removing the new file gives it back.

A file under a path that stays local has no reservation. A rename that takes one over a file with a site reserves first, and fails with `ENOSPC` when it cannot. Nothing is proposed then, and both files stay.

An open of a file that lost its site keeps working on its own bytes. They are not proposed for the site any more.

## Invariants

| ID | Invariant | Asserted by |
| --- | --- | --- |
| NS-01 | No sequence of calls leaves one site on two files | `no_sequence_of_calls_leaves_one_site_on_two_files`, in the model |
| NS-02 | A common editor's save of an existing file is a revision of its site, and is refused on a stale basis | In the model: `a_save_in_vim_leaves_the_site_with_the_new_file_under_the_name`, `sed_leaves_the_site_with_the_file_it_renamed_over_the_name`, `a_file_removed_and_made_again_has_the_site`. On a mount, planned: #97 |
| NS-03 | A file made under a name whose removal was admitted has no site until it is proposed | `a_file_made_after_an_admitted_removal_is_new`, in the model. On a mount, planned: #101 |
| NS-04 | A new file is never proposed by a `close()`, an `fsync()` or a rename to a free name | Planned: #90, #96, #100 |
| NS-05 | A refused replacement or rename has a readable record before its caller is answered, and never fails for want of room after its bytes were accepted | Planned: #90, #97, #102 |
| NS-06 | Every name a workspace has not saved is in its report | Planned: #98 |
| NS-07 | A pending change survives an unmount, or somebody discarded it, on any mount called production | Planned: #103 |

## Who builds what

| Part | Task |
| --- | --- |
| The rule, as a model without a mount | #95. Built: `WorkspaceNames` in `crates/warp-drive-core/src/names.rs`. No mount uses it yet |
| Create and remove, privately | #90 |
| Rename, privately | #96 |
| Save by replacement | #97 |
| The report | #98 |
| Paths that stay local | #99 |
| `status`, `propose` and `discard` | #100, then #101 for removals and #102 for renames |
| Pending work across an unmount | #103 |
| Names in Echo's contract | flyingrobots/echo#1770, then flyingrobots/echo#1772, flyingrobots/echo#1773 and flyingrobots/echo#1774 |

## Choices made here

The owner asked for the ambiguous case to be defined. These are the answers of this record and not the owner's words:

- The name wins, for the reason above.
- An admitted save of the moved file settles it the other way. By then the history has continued under the new name, and moving it back would give `foo` content it never had.
- When several sites left a name, the last one to leave returns.
- A site that is back at its admitted name has nothing pending, and a new file elsewhere cannot take it from there.
- "A name the site has left" includes a name that was only ever given in the workspace. The admitted name alone would make a file that is renamed and then saved in Vim lose its site.

- A new identity makes the name free of every site that left it. Marking only the file would let the next save undo the answer, because an editor's save makes another file.
- `mv foo bar`, a new `foo`, `mv foo baz`, another new `foo`, and that one is declared new: `bar` gets the site and not `baz`. An editor that keeps a backup makes the same calls.

## Not settled

- Two documents that swapped names cannot be saved one rename at a time, because each rename needs the other's name to be free. A third name in between works. Doing it in one step waits for a proposal of several changes.
- Modes, directories and symbolic links in Echo: flyingrobots/echo#1770.
- Whether derivation is ever admitted, or stays in the workspace's evidence.
- Which paths besides `.git` stay local by default. The owner said that deserves separate consideration.
- How somebody asks for a new identity before a save, when a program does the saving: #100.
