<!-- SPDX-License-Identifier: Apache-2.0 OR LicenseRef-MIND-UCAL-1.0 -->
<!-- © James Ross Ω FLYING•ROBOTS <https://github.com/flyingrobots> -->

# What creating, replacing, renaming and removing a file would propose

**Status:** findings of a bounded investigation, [#85](https://github.com/flyingrobots/warp-drive/issues/85), 2026-12-22. It recommends and decides nothing. The owner answered its questions the same day, in [Names in a workspace](../design/workspace-namespace.md). Every mount still refuses these calls.
**Read against:** Echo at `c9e54e578189`, the commit this repository pinned on that day. Every path that starts with `crates/`, `docs/` or `tests/` and has a line number is in Echo at that commit.
**Tests:** `crates/warp-drive-fuse/tests/namespace_operations.rs` in this repository, on Echo's in-memory file aperture. Nothing is mounted.
**Traces:** `strace` 6.1 in the Linux test image, on an ordinary directory on `tmpfs`, as root, kernel 7.2.12 (OrbStack, arm64): Git 2.39.5, Vim 9.0, GNU sed 4.9, GNU coreutils 9.1.

The unit of speculation is a workspace: a named directory whose processes share unsaved changes. One file is proposed at a time, and nothing is silently rebased ([#72](https://github.com/flyingrobots/warp-drive/issues/72), [#86](https://github.com/flyingrobots/warp-drive/issues/86)). A workspace that cannot create and rename is of no use to Git, `sed -i` or Vim. This page asks what those calls would ask Echo to decide.

Each finding is marked: **measured** by a trace or a test, **source** when read in Echo, or **reasoning**.

## Results

| Question | Answer | Kind |
| --- | --- | --- |
| Can a save by rename over an existing file work with today's contract? | **Yes.** It is a proposal of new content for the file whose name is taken, on the basis the workspace read it at. A second writer on that basis is refused | Measured |
| Can creating a file be proposed? | No. A proposal needs a basis, and a file that does not exist has none. Echo's runtime has an operation for it that the contract does not reach | Measured and source |
| Can removing a file be proposed? | No. The contract has no such request, and no program Echo runs deletes a node | Source |
| Can renaming be proposed? | No. Echo's file aperture holds no names. A rename changes nothing it can see | Source |
| Which site is a file after a rename over it? | The mount can choose. Keeping the old file's site needs nothing new. Giving it the temporary file's site is refused today, and would still be after flyingrobots/echo#1768 as that task is written | Measured and source |
| Can several files be one decision? | The runtime can commit several records in one operation. That operation is refused if anything at all was committed since it was prepared, and it deletes nothing | Source |

## What the programs do

All of this is measured. The table counts successful calls in one run of each command. It leaves out files outside the directory.

| Command | Files created | Hard links | Renames | Removals | Directories made |
| --- | --- | --- | --- | --- | --- |
| `sed -i` | 1 | | 1, over the original | | |
| `cp a b`, `b` new | 1, `O_EXCL` | | | | |
| `cp a b`, `b` exists | 0, opened with `O_TRUNC` | | | | |
| `vim`, one `:wq`, its `defaults.vim` | 5 | | 1, the original to `x~` | 5 | |
| `mv a b` | | | 1, `RENAME_NOREPLACE` | | |
| `rm` | | | | 1 | |
| `git init` | 21 | | 5 | 2 | 10 |
| `git add`, one file | 2 | 1 | 1 | 1 | 1 |
| `git commit` | 9 | 2 | 2 | 4 | 5 |
| `git checkout`, two files differ | 3 | | 2 | 2 | |
| `git mv` | 1 | | 2 | | |
| `git rm` | 1 | | 1 | 1 | |

Four shapes cover them:

| Shape | Calls, in order | Used by |
| --- | --- | --- |
| New file over the old name | Create a temporary name with `O_EXCL`, write, **close, then rename** over the target | `sed -i`, and Git for its index, references and configuration |
| Old file out of the way | Rename `x` to `x~`, create `x`, truncate, write, `fsync`, close, remove `x~` | Vim with `backupcopy=auto`, its default on Unix |
| Removed and made again | Remove `x`, create `x` with `O_EXCL`, write, close | `git checkout`, `cp --remove-destination` |
| A lock | Create `x.lock` with `O_EXCL`. Rename it over `x`, or remove it | Git |

What this says about proposals:

- **The temporary file is closed before it is renamed.** When `close()` arrives, nothing tells the mount that the name will not last. Today's rule proposes at `close()`. Applied here it would propose every one of the names below.
- **Most new names are gone within the command.** Of the five files Vim makes, one is left: the others are `.x.swp` twice, `.x.swx`, and `4913`, with which it tests that it can create a file there.
- **`fsync` is not a signal.** `sed -i`, `cp`, `git add`, `git commit` and `git checkout` never called it. Vim called it once, on the new file.
- **`O_EXCL` is used as a lock.** Git holds `index.lock` to keep other Git processes out. The answer has to be immediate and exact among the processes of a workspace, whatever Echo later decides.
- **The replaced file has another inode number afterwards.** `sed -i` moved it from 3 to 4.
- **Git does not need hard links.** When `link()` was made to fail with `EOPNOTSUPP`, `git add` still succeeded.
- `cp` asks for a clone (`FICLONE`) and then uses `copy_file_range`. `sed -i` copies the mode with `fsetxattr` of `system.posix_acl_access`. `mv` over an existing file tries `RENAME_NOREPLACE`, gets `EEXIST`, and renames again without it.

Vim keeps no backup for a file under `/tmp`, so a trace made there shows it writing in place. These were made elsewhere.

### What they do when the call is refused

Measured, with `strace` making one call fail with `ESTALE` without running it.

| Refused | What the program does | What is left in the directory |
| --- | --- | --- |
| The rename of `sed -i` | Exits with 4, and **removes its temporary file** | The old content. The new content is nowhere |
| The second rename of `sed -i.bak` | The same | `x.bak`, and **no `x`** |
| Vim's rename to `x~` | Says nothing and writes `x` in place | The new content |
| Vim's `fsync` of the new `x` | Reports `E667` | The old content, which Vim put back |
| `git add`: the rename of the index | Exits with 128 | The old index, and an object nobody names |
| `git commit`: the rename of the branch | Exits with 128 | The old branch. The commit's objects are there, unreferenced |
| `git mv`: the second rename, of the index | Exits with 128 | The file under its new name and the index with the old one |

Every one of these programs checks what `rename()` returns. So a rename is a better place to report a refusal than the `close()` before it, which many programs ignore. The last row is also what happens on any filesystem: a program that needs two changes to land together does not get that from Linux.

## What Echo has to work with

| Part | What it does | Where |
| --- | --- | --- |
| A proposal | Names a host file site, a basis and the bytes. There is one kind | `crates/echo-file-aperture/src/lib.rs:861-875` |
| A basis | Evidence of one read of one site. A site that holds nothing cannot be read, so it has none | `lib.rs:1303-1313`, `docs/topics/FileAperture.md:199` |
| Observation | Puts content on an empty site, or replaces what is there. It reports what the host holds. It is not a request, and nothing decides it | `lib.rs:1339-1395` |
| A binding | Joins one host file site to one causal site. It never ends and never moves | `lib.rs:1244-1269`, `FileAperture.md:69-80` |
| Names, directories, modes | None. The path is evidence for a site and nothing else, and the metadata is a length | `lib.rs:345-351`, `lib.rs:421-424` |
| Compare-and-set, in the runtime | Replaces the bytes of one existing node | `crates/warp-core/src/echo_operation.rs:675-682` |
| Create-if-absent, in the runtime | Makes one node with its bytes, if neither exists | `echo_operation.rs:684-691`, `docs/adr/0024-anchored-node-creation-from-absence.md:78-96` |
| Authored effects, in the runtime | A compiled program that creates and replaces several nodes and edges in one commit | `crates/warp-core/src/edict_effects/mutations.rs:6-12` |

The test binding of the contract to the runtime uses compare-and-set only (`tests/file-aperture-host-consumer/support/mod.rs:233`). It writes its directory and the edge to each file once, before the worldline starts (`support/mod.rs:245-289`).

flyingrobots/echo#1752, which makes that binding a crate, leaves creation, removal and rename out of scope.

## Creating

| Case | What Echo can answer today | What is missing |
| --- | --- | --- |
| A new name in a workspace, for whatever reason | Nothing is asked. The workspace answers `O_EXCL` for its own processes | Nothing in Echo |
| Propose a file that exists nowhere | `Obstructed`, unresolved site. The test is `a_creation_cannot_be_proposed_and_an_observation_decides_nothing` | A basis that says "this name held nothing when I looked", and a request that carries it |
| Two workspaces create one name | By observation: the second replaces the first and nobody is told. The same test | The same |
| The same, in the runtime | The second is obstructed with `BasisChanged`: `a_creation_whose_node_appeared_is_obstructed_in_a_later_tick`, `crates/warp-core/tests/executable_operation_pipeline_tests.rs:5197` | The contract does not reach this operation |
| Two workspaces create one name with the same bytes, as Git does for an object | Obstructed all the same (`docs/architecture/authored-operation-effects.md:205-206`) | A ruling. For content the contract has `Unchanged`, but only on a valid basis |
| Save a file that was created | An ordinary compare-and-set. It committed in a probe | Nothing |
| The file's mode, a directory, a symbolic link | No place for any of them | A decision on whether Echo holds them. `git init` made ten directories, and set the mode of its configuration file |

**A file made by create-if-absent is outside the worldline's state root.** Create-if-absent makes no edge to the new node, and the root covers only what can be reached (`docs/architecture/application-contract-hosting.md:166`, `docs/spec/merkle-commit.md:28`). A probe in a scratch copy of Echo confirmed it: the root did not move when the node was created, and did not move when the file was saved afterwards. The commit and the retained patch still name the write. Receipts on a WARP DRIVE mount are to report state roots, so for such a file they would show no change.

Creating needs a second thing decided: that the name now leads to the new content. That is either one operation on two records, or two operations with the content first. In the second form an unfinished creation leaves content without a name, which harms nobody. The probe ran that case: both operations were decided in one Tick, the creation committed and the change to the directory was refused as stale.

## Replacing

| Case | What Echo can answer today | What is missing |
| --- | --- | --- |
| A temporary file is renamed over a file the workspace read | `Committed`, as new content for that file's site on the basis the workspace holds. `a_save_by_rename_can_be_decided_as_a_save_of_the_file_it_replaces` | Nothing in Echo |
| The same, and somebody else saved in between | `Obstructed`, stale basis. The same test. The `rename()` can return `ESTALE` | Nothing in Echo |
| The original is moved or removed and made again under its name: Vim, `git checkout` | The same proposal, if the mount takes the name to be the same file | The owner's word that it may. See [below](#which-site-a-replaced-file-is) |
| The temporary file already has a site of its own, because its `close()` was proposed | Binding it to the old file's causal site is refused: `a_file_with_a_site_of_its_own_cannot_take_over_the_site_it_replaces` | flyingrobots/echo#1767 and flyingrobots/echo#1768, and more |
| An admitted file is renamed over another admitted file | Nothing. Two names change | A rename, below |

A `rename()` tells the mount two names and no open file. So the mount cannot know which reading the new content came from. With a node for each open that would have been fatal. In a workspace it is answered: the workspace has one basis for the file. A process that read an older state of the file inside the workspace is not protected from its neighbour, as the workspace ruling already accepts.

## Renaming

| Case | What Echo can answer today | What is missing |
| --- | --- | --- |
| A name that was never proposed gets another | Nothing is asked | Nothing |
| An admitted file gets a new name | Nothing. In WARP DRIVE the file keeps its host file site, because the mount assigns it and the path is no part of it (`FileAperture.md:75`, `platform_identity_keeps_file_site_stable_across_path_move`, `crates/echo-file-aperture/tests/file_aperture_tests.rs:96`). Echo is not told that a name changed | Names in Echo |
| Two workspaces rename one file differently, or take one name | Undetected | The same, with a basis for both names |
| Rename without replacing (`RENAME_NOREPLACE`) | As above | The new name's basis says it held nothing |
| A rename that is a save | See [Replacing](#replacing). No rename is proposed | |

A rename is the only one of the four that has to change two things in one decision. Splitting it leaves the file with two names, or with none.

## Removing

| Case | What Echo can answer today | What is missing |
| --- | --- | --- |
| A name that was never proposed is removed | Nothing is asked | Nothing |
| An admitted file is removed | Nothing | A request to remove, with a basis |
| The same, and somebody saved the file in between | Undetected | The same. It should be refused as stale |
| The mount ends its own binding, once flyingrobots/echo#1767 is built | The file no longer resolves on that mount. The content and the evidence stay (`FileAperture.md:80`) | It is not a removal. It is not decided against a basis, and it says nothing to another mount |
| A node is deleted in the runtime | The runtime knows the change (`WarpOp::DeleteNode`, `crates/warp-core/src/tick_patch.rs:140-144`). Neither fixed operation makes it (ADR 0024, `:217-219`), and effects refuse it: "No deletes in this profile" (`authored-operation-effects.md:468`, `edict_effects/derive.rs:160-187`) | Not needed. See below |

**Removing a name does not need a deletion.** A record that says "this name holds nothing" can replace the one that says which file it holds, with today's compare-and-set. Echo's own collections do that, and say why: a removed place stays "because its version still decides conflicts" (`crates/warp-core/src/collections_slot/graph.rs:7-9`). It also fits the ruling that unbinding keeps the evidence and the causal content.

## Where names could live

The aperture has no names, so three of the four operations wait for a place to put them. This is reasoning, except where a test is named.

| | A directory is one record | Each name is one record | An authored effect |
| --- | --- | --- | --- |
| Create, remove, rename in one directory | One compare-and-set each. `a_directory_held_as_one_site_decides_every_change_and_refuses_unrelated_ones` | One for a creation or a removal. A rename needs two at once | One commit |
| Rename between directories | Two proposals | Two records at once | One commit |
| Two unrelated new files in one directory | **The second is refused.** The same test | Both are admitted | The second is refused, with every other change since |
| Listing | The record | Something has to list the names, and to notice one that appeared | Typed edges, which it can read |
| New in Echo | No operation. A meaning for the listing, which somebody has to own | An operation on two records | A basis that ignores unrelated commits, and an application package |

The first column runs on what exists today and is the wrong shape for several workspaces. A refused creation would have to be tried again on the new listing, and doing that without asking is the silent rebase the owner has ruled out. It would also put the meaning of a directory in the mount.

## Which site a replaced file is

flyingrobots/echo#1760 rules that a new host object "may represent the same logical content through an explicit witnessed transition", that a rename preserves identity, and "No implicit rebinding based solely on matching path names."

**Recommended reading: the file keeps its site, and the rename is a new version of it.** The host file site is the mount's identity for a file and not the inode number. The mount assigns both. After `sed -i` the kernel's node and the inode number are the temporary file's, as programs expect, and the mount lets them stand for the old file's site. The temporary file never had a site. No binding changes, so no basis is invalidated and no transition is needed.

The alternative is that the temporary file's site takes over. It meets three obstacles in flyingrobots/echo#1768 as that task is written:

1. A transition to a host file site that already has a binding is an error. A temporary file that was proposed has one, so its binding would have to be ended first.
2. A transition carries the old content to the new site. The new content still has to be proposed.
3. A transition makes every basis read before it stale. If it comes first, the writer's own basis is gone, and a new one would hide the save the writer never saw. So the content has to be proposed **before** the transition.

**Two rows of the ruling pull in different directions.** In `sed -i.bak` and in Vim's save the old object is renamed first, and a new one is made under its old name. By "a rename preserves identity" the site follows the object to `x~`, which Vim then removes, and `x` begins a new history at every save. By "a replacement may represent the same content" the site stays with `x`. Both are lawful readings of the calls. Only the second gives a document one history whichever editor saves it. The mount's evidence for it is more than an equal path: it saw the rename and the creation in one workspace. Whether that is the explicit witnessed transition the ruling asks for is for the owner to say.

An open file whose name was taken keeps its bytes, as on Linux. By reasoning, what is written to it afterwards must not be proposed for the site, because its name no longer leads there. It belongs in a recovery record.

## When one half is admitted and the other is not

| Operation | Halves | If the second is refused | Recovered |
| --- | --- | --- | --- |
| Save by rename, as recommended | One proposal | Nothing is half done. `rename()` returns `ESTALE` and both names stay as they were in the workspace | **Record the bytes before replying.** `sed` removes its temporary file as soon as the rename fails, and after that nobody has them |
| Save by rename, with a transition | Content, then transition | The content is right and the file has its old host site | Nothing is lost. The transition can be tried again |
| The same, in the other order | Transition, then content | The file has a new host site with the old content, and every basis is stale | The new bytes, in a recovery record |
| Creation as two operations | Content, then name | Content without a name | The content is in Echo, and the record names its site |
| Rename between two directory records | Add, then remove | **Two names** | Both are listed. A later removal ends it |
| The same, in the other order | Remove, then add | **No name.** The content is in Echo and no path leads to it | Only by a record that names the site |
| Vim's save, each call proposed | Rename, creation, removal | The backup's name is admitted and the new file is not: `x~` and no `x` | The new bytes |
| `git commit`, each file proposed | Objects, index, branch | The branch is refused: harmless. **An object is refused and the branch is admitted: the committed view holds a broken repository** | Each object's bytes. Nothing repairs the branch |

The rows on two directory records are measured, in `half_a_rename_between_two_directories_leaves_two_names_or_none`. The first row's `sed` is measured. The others are reasoning.

Two rules follow. When an operation has to be split, content goes before the name that leads to it, and a name is added before another is removed. And a rename of an admitted file should not be split at all.

The recovery task, [#46](https://github.com/flyingrobots/warp-drive/issues/46), keeps a record for a handle. A refused rename has no handle, so that task needs one more source of records.

## Several files in one proposal

Two different things look alike here:

- **Several proposals in one commit exist today**, for up to 64 (`echo_operation.rs:171`). Each is decided on its own, so one can be refused beside another that commits. The test is `saves_to_two_sites_share_one_commit_and_a_same_site_rival_is_a_footprint_conflict`, `tests/file-aperture-host-consumer/conformance.rs:218`.
- **One proposal over several files** is all or nothing. Only an authored effect can do that. One commits in a Tick (`an_admitted_effect_commits_in_one_tick`, `crates/warp-core/src/trusted_runtime_host/effect_tick_tests.rs:717`) and survives a restart (`a_committed_effect_recovers_in_a_fresh_host`, `effect_tick_tests/wal_recovery.rs:76`). `docs/architecture/authored-operation-effects.md:1997-2004` still says such an invocation is refused. `docs/architecture/one-admission-path.md:1936-1945` and the tests are newer. The two tests that commit make one edge. The other kinds of change are tested only as far as the patch derived from them (`crates/warp-core/tests/edict_effect_package_tests/derivation.rs:410`), and no test was found that commits several nodes.

What stands between that and a workspace:

| Need | Today |
| --- | --- |
| A basis for each file, so that a change to an unrelated file does not matter. The contract requires it (`FileAperture.md:122`) | **An effect is refused if anything was committed since its basis** (`echo_operation.rs:5192-5202`, `a_deferred_effect_on_an_old_parent_is_refused_stale`, `effect_tick_tests.rs:864`). The two fixed operations are exempt from that rule for their one node (`echo_operation.rs:6113-6141`) |
| Room for the files | One Tick takes 128 changes to the graph (`echo_operation.rs:175`). A new file with a name is about two to five of them, so 25 to 60 files. `git init` alone made 21 files and ten directories |
| Removal | By a record that says "nothing here" |
| A contract request with several sites, a decision for the whole, and a reason for each site that stood in the way | None of it |
| Somebody to write and own the program | The mount may not own admission rules, so it would be Echo's |

A rough estimate, in the unit of `.size_hours`. It is judgment and not measurement.

| Piece | Hours |
| --- | --- |
| A third fixed operation: compare or require absence on a small fixed number of records, then write them all. Enough for a rename, and for a creation with its name | 24 to 40 |
| The contract's request and the reference for that | 10 to 16 |
| An effect whose basis covers only what it read, with recovery | 40 to 80, and a design first |
| The contract's request for many files, partial reasons, limits, conformance | 20 to 30 |

The first estimate rests on ADR 0024, which lists what a new fixed operation has to define, from its schemas and footprint to the shape recovery accepts (`:88-99`). That record also defers a program over several records until a real consumer shows the smallest one needed (`:286-287`). A rename is such a case.

## Recommendation

**Keep a workspace's names private, as its bytes are, and propose what a change comes to and not each call.** Then build in this order:

| Step | What | Needs from Echo | Hours |
| --- | --- | --- | --- |
| 1 | Creating, renaming and removing inside a workspace, private to it. The report of [#89](https://github.com/flyingrobots/warp-drive/issues/89) lists every name that is not proposed | Nothing | 14 |
| 2 | A save over an existing name, in all three shapes, is one content proposal for that file | Nothing | 6 |
| 3 | Creating is proposed | A basis for absence, a request, and the content reachable from the root | 6, and about 16 in Echo |
| 4 | Removing is proposed | A request with a basis | 4, and about 8 in Echo |
| 5 | Renaming an admitted file is proposed | Two names in one decision | 4, and the first two rows of the estimate |
| 6 | Several files in one proposal | The rest of the estimate | Not planned |

After step 2 `sed -i`, Vim and `cp` over a file save existing files with real decisions, and Git runs. flyingrobots/echo#1767 and flyingrobots/echo#1768 are not prerequisites of any step, because the mount assigns its own file identities.

### The strongest argument against it

**After step 1 a program is told that it created a file, and nobody has saved it.** The write-path design calls that silent loss when a program writes, closes and hears nothing, and changed a rule to stop it. Here a whole Git repository can look committed and be gone at the unmount. The report names it only to someone who asks. Refusing to create, as today, is more honest, and building steps 3 to 5 first would mean no name is ever accepted that cannot be proposed. The answer is that the workspace is explicitly speculative and the first mount explicitly volatile. If that is not enough, steps 1 and 3 have to ship together, and Echo comes first.

A second argument is about identity. Keeping the site when a name is removed and made again joins two histories on the mount's word. A person who deletes `notes.txt` and starts an unrelated `notes.txt` gets one history with an odd jump in it, and nothing undoes it.

## Questions for the owner

1. **When is a new file proposed?** At its `close()`, which makes a permanent record of every `4913` and `index.lock`. When the workspace is asked to. Or never, until it replaces something.
2. **Does a file keep its site when its name is moved away or removed and then made again in one workspace?** And is the mount's own record of those calls the explicit witnessed transition of flyingrobots/echo#1760?
3. **Who owns the meaning of a name?** The recommendation assumes Echo: the contract gains names, and the mount invents no format for a directory.
4. **Is a creation refused when the name exists with the same bytes?** Git makes the same object in two workspaces.
5. **Does a `.git` directory belong in a workspace's proposals at all?** One file at a time, a branch can be admitted without its objects.
6. **Does Echo hold modes, directories and symbolic links?** A checked-out script that loses its executable bit is not the same file.
7. **May step 1 ship before step 3**, given the argument above?

## Not verified

- Nothing was mounted. That a FUSE mount can put the temporary file's node under the old name and serve the old site through it is reasoning from the protocol. It should be the first test of step 2.
- Each program ran one version, with little configuration, on small files, as root. No other editor was traced. Programs that exchange two names (`RENAME_EXCHANGE`) or make unnamed files (`O_TMPFILE`) did not appear.
- The refusals were injected by `strace`. A real refusal also leaves the mount's own state to be considered.
- The runtime probe is not in either repository. It is one test added to a scratch copy of `executable_operation_pipeline_tests.rs` at the pinned commit. It ran on an in-memory log and was not restarted.
- That an authored effect can hold a workspace's changes is read from the list of its mutations. No such program was compiled or run.
- Echo issues flyingrobots/echo#1767 and flyingrobots/echo#1768 are open. What is said of them is said of their text on this date.
- What happens to a directory that is renamed while files in it are open or unsaved was not looked at.
