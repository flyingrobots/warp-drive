<!-- SPDX-License-Identifier: Apache-2.0 OR LicenseRef-MIND-UCAL-1.0 -->
<!-- © James Ross Ω FLYING•ROBOTS <https://github.com/flyingrobots> -->

# What a proposal should be private to

**Status:** findings of a bounded investigation, [#71](https://github.com/flyingrobots/warp-drive/issues/71), 2026-12-22. It recommends and decides nothing. The owner decided on 2026-12-22, in [#72](https://github.com/flyingrobots/warp-drive/issues/72), after this was written: a workspace, a read-only committed view, and an honest refusal of leases on the experimental mounts. The [design](../design/echo-file-aperture-write-path.md#workspaces) records it, and the text below is left as it stood. No behavior of any mount changed.
**Tests:** `crates/warp-drive-fuse/tests/speculation_scope.rs`, on a filesystem made for them, `tests/support/scope_fs.rs`. It is not WARP DRIVE. Every test named on this page is in that file unless another is given.
**Measured on:** kernel 7.2.12 (OrbStack, arm64), as root and as an ordinary user, and kernel 7.0.0-1021-aws (CI), as an ordinary user. Every result was the same on both. The 45-second test ran on the first only. Kernel source is cited at tag `v7.0` unless another is given.

A write on a WARP DRIVE mount is a proposal, private until it is admitted. Private to what? The two experimental mounts answer: to one `open()`. Each open has a kernel node of its own, and the kernel then keeps no lease, lock or mapping for the file as a whole. The owner accepted ineffective leases for those experiments and refused them for a production mount. He asked for three alternatives to be measured:

- **D.** A proposal is private to a named workspace. Inside it a file has one kernel node.
- **E.** Committed content has one canonical node. Edits go to a separate transaction file, and publishing takes part in the canonical file's leases.
- **F.** Each open keeps its own node, and the mount has the kernel refuse a lease honestly.

## Results

| Question | Answer | Kind |
| --- | --- | --- |
| Do native leases work on a FUSE mount with one node for a file? | Yes, exactly as on an ordinary file | Measured |
| D: does a workspace behave as an ordinary directory? | Yes, in everything tried: leases, both kinds of lock, waiting for a lock, shared mappings, appends, inode numbers, Git, Vim, `cp`, `sed -i`, `flock` | Measured |
| D: what is lost? | Isolation between two opens in one workspace. All of it. Between workspaces nothing leaks | Measured |
| E: does new content, or any notification, break a lease? | No | Measured |
| E: does a publisher that opens the canonical file for writing take part in leases? | Yes. It is held off, the holder is told, and while it keeps the descriptor no new lease is given | Measured |
| E: can that deadlock? | Not from a thread of its own. A caller with one thread that commits while it holds the lease itself cannot let go, so the server has to give up or wait for the kernel's 45-second limit | Measured |
| F: can a mount refuse leases with nothing but what it controls? | **Yes.** The server opens each node for writing before it answers the client's open. Every lease then fails with `EAGAIN` | Measured |
| F: by reporting somebody else as the owner? | It refuses a lease to an ordinary user and not to root, and `git init` fails | Measured |
| F: by a Linux security module or BPF? | Possible, and privileged and host-wide. It is what the owner ruled out | From source |

## The guarantees, kept apart

"Today" is the experimental staging mount, a node for each open. The mount with experimental in-memory writes, which came later the same day, gives each open a node in the same way and differs in the row on publication.

| | Today | D: workspace | E: transaction beside a canonical file | F: today, with leases refused |
| --- | --- | --- | --- | --- |
| **Speculative isolation** | Between any two opens by path | Between workspaces. None between opens inside one | Between a transaction and the canonical file. None between two opens of one transaction | As today |
| **Filesystem identity** | One inode number for a file. The path of an open descriptor in `/proc` can read as deleted | One number inside a workspace, valid `/proc` paths. Another number in the next workspace | The canonical file has one node, or one for each published version. A transaction is another file with another name | As today |
| **Lease coordination** | None: a lease is granted and excludes nobody | Real, inside the workspace. None across | Real on the canonical file, if the publisher opens it for writing first | None, and the caller is told so |
| **Publication and admission** | None on the staging mount: `fsync()` of a staged handle returns `EIO`, and nothing is proposed or saved. With experimental in-memory writes a handle proposes at `fsync()` and at `close()` | Not settled by this work: a file, or the workspace, proposes | Admission in Echo does nothing to a lease. Publishing is a separate step that can be held off | As today |
| **Unmodified programs** | A waiting lock is refused, shared mappings fail, `flock()` and `fcntl()` locks exclude each other | Work, if the mount can create, rename and remove files. Git and `sed -i` need that | Have to be pointed at the transaction file. Those that save by `rename()` over the canonical name do not fit | As today. A program that needs a lease hears that it has none |
| **Deployment** | A FUSE mount by an ordinary user | The same | The same, and the server writes to its own mount | The same, and one server descriptor for each open |

## Control: leases work with one node

`a_lease_works_on_a_fuse_mount_when_a_file_has_one_kernel_node` runs one lease probe three times. On an ordinary file and on a FUSE file with one node it finds the same: the lease is granted, a competing open gets `EAGAIN`, the holder is told, and a read lease beside a writer is refused. On the same filesystem with a node for each lookup, the lease is granted and excludes nobody. So the lost lease comes from the split node and not from FUSE.

The kernel source agrees. FUSE files use `generic_setlease` (`fs/fuse/file.c:3180`), which keeps leases on the inode and sends the server nothing.

## D: a workspace

To the kernel a workspace is an ordinary directory whose files have nodes of their own. The probe has two, holding a file of the same name. It asks for no lock support, so the kernel keeps the locks, and it uses the page cache.

| Measured | Inside a workspace | Across two | Test |
| --- | --- | --- | --- |
| Write lease | A competing open waits until the holder lets go | Granted at once, holder not told | `a_lease_coordinates_inside_a_workspace_and_not_across_workspaces` |
| `flock()` and `fcntl()` locks | Exclude, can be waited for, and are independent of each other | Do not exclude | `locks_exclude_and_can_be_waited_for_inside_a_workspace_and_not_across` |
| Another process's unsaved write, length and truncation | Seen by every open. The truncation ends a process that reads its mapping, with `SIGBUS` | Not seen. The mapping survives | `inside_a_workspace_every_open_is_shown_every_unsaved_change_as_on_an_ordinary_file`, `an_unsaved_change_in_one_workspace_reaches_no_open_in_another` |
| Append after another process asked for the length | Both appends are kept, in order | Not seen | The same two |
| Shared writable mapping | Shared between processes and with `read()` | Separate | `a_shared_mapping_is_shared_inside_a_workspace_and_not_across` |
| Inode number | One, also from `statx` with `AT_STATX_DONT_SYNC` | A different one | `a_file_has_one_inode_number_in_a_workspace_and_another_in_the_next` |
| Git, Vim, `cp`, `sed -i`, `flock` | The same output as in an ordinary directory, line for line | `cp` copies from one to the other | `programs_work_in_a_workspace_as_in_an_ordinary_directory` |

### What stops holding inside a workspace

These are guarantees of the staging mount today. Inside a workspace each one is gone, and `inside_a_workspace_every_open_is_shown_every_unsaved_change_as_on_an_ordinary_file` shows it.

1. An open does not read bytes that another open wrote and nobody saved.
2. `fstat` and a seek to the end give an open its own length.
3. An append lands after the open's own bytes, whatever another open does.
4. A truncation through one open leaves another process its mapping. This is WP-27 in the [write-path design](../design/echo-file-aperture-write-path.md#speculative-isolation). It would have to say "outside the workspace". The owner's general form already allows that: "outside the explicitly declared scope of speculation".

Two more follow by reasoning and were not measured. An open can no longer be discarded by itself: its bytes are mixed with its neighbours'. And an open has no captured reading of its own, because it sees what its neighbours do. The ruling on [#29](https://github.com/flyingrobots/warp-drive/issues/29) says that existing handles keep their captured projections. Inside a workspace that has to mean the workspace's projection. **This is a conflict with a ruling already made, and the owner has to settle it before D can be built.**

### Moving a workspace's base

A workspace whose base stays put changes only through its own opens, and everything above holds. Moving the base to newer admitted content changes files from the server's side. Then it is a publication, with every question of E, inside the workspace. This was reasoned and not measured separately.

## E: publishing to a canonical file

**Nothing the server does by itself breaks a lease.** The content was changed in the server, the inode was invalidated, pages were stored and the name was invalidated. The holder kept its lease and was told nothing. An open for writing then broke it, so the holder was listening. The test is `neither_new_content_nor_any_notification_breaks_a_lease`. The source shows why: leases are broken in the open and truncate paths (`fs/open.c:940` and `:112`), and the notification handlers call neither.

**An open for writing through the mount does.** In `a_publisher_that_opens_the_canonical_file_waits_for_leases_and_keeps_new_ones_out`, a publisher that does not wait gets `EAGAIN`, and that attempt starts the break. Once the holder lets go it gets in. While it keeps the descriptor, read and write leases are both refused, so the content can change in between. It keeps leases out, and not opens: a reader without a lease can still read during the change.

```mermaid
sequenceDiagram
    participant H as Lease holder
    participant K as Kernel
    participant P as Publisher thread
    P->>K: open canonical for writing, non-blocking
    K-->>P: EAGAIN
    K->>H: SIGIO
    H->>K: give up the lease
    P->>K: open again
    K-->>P: descriptor
    P->>P: change the content, notify the kernel
    H->>K: ask for a lease
    K-->>H: EAGAIN
    P->>K: close
```

| Waiting and deadlock | Found | Test |
| --- | --- | --- |
| The publisher is a thread of the server, and waits | The mount goes on serving with its one other thread. The kernel sends `open` only after the lease is gone | `a_publisher_thread_of_the_server_can_wait_for_a_lease_while_the_mount_serves` |
| A client commits with `fsync()` and somebody else holds the lease | The commit succeeds when the holder lets go | `a_commit_waits_for_a_holder_and_fails_for_a_caller_whose_only_thread_is_the_holder` |
| The client that commits holds the lease itself, and has one thread | It learns of the break only after its own call has returned. The probe gives up with `EBUSY` after two seconds, with nothing published. The source agrees: after a first signal a FUSE call waits for its answer or for a fatal signal (`request_wait_answer`, `fs/fuse/dev.c`) | The same |
| The same, and another of its threads gives up the lease | The commit succeeds | The same |
| The holder ignores the break | The kernel takes the lease away after `/proc/sys/fs/lease-break-time`, 45 seconds by default. Measured: 45.3 and 46.4 seconds | `a_lease_whose_holder_does_not_answer_is_taken_away_after_the_hosts_limit`, run by hand because it takes that long |
| The published file is a program that is running | It cannot be opened for writing: `ETXTBSY`, as for an ordinary file | `a_publisher_cannot_open_a_canonical_file_that_is_running` |

A publisher on the thread that serves the kernel would wait for itself. That was not run: the open sends a request that only that thread can answer.

### What an existing mapping sees

The new content was three bytes and the old one was 131,072. The reader held a read lease throughout and nobody opened the file for writing. The test is `a_reader_keeps_its_mapping_when_the_published_file_is_a_new_node_and_not_when_it_is_the_same`.

| Published as | The mapping's start | Its end | The lease |
| --- | --- | --- | --- |
| New content in the same node | The new bytes and then zeros | `SIGBUS`, once somebody has asked for the new length | Still held, holder not told |
| A new node under the same name | The old bytes | The old bytes | Still held, on content no longer under the name, holder not told |
| An ordinary file replaced by `rename()` | The old bytes | The old bytes | The same as the row above |

**The last two rows are the most useful finding for the committed view.** Publishing as a new node gives a reader exactly what Linux gives it when a program saves by writing a new file and renaming it. That does not break a lease on an ordinary filesystem either. It also keeps what #29 asks for: existing handles keep their reading and new opens get the frontier. Publishing into the same node breaks #29 and can end a reader.

## F: refusing a lease

### A descriptor the server holds

The kernel refuses a lease on a file that somebody else has open for writing (`lease_open_conflict`, `fs/locks.c`). So the server can be that somebody:

1. A client opens a file. The kernel sends `open` for node N and waits.
2. A second thread of the server opens node N for writing, through its own mount. It uses a name that only the server is told of, so it does not wait for a lookup the client has under way.
3. The server answers the client.
4. When the client's open is released, the server closes its own.

The client cannot ask for a lease before step 3, so no open is ever without its guard. This works with a node for each open, and for a file the client has just created.

| Measured | Result | Test |
| --- | --- | --- |
| Read lease on a file opened for reading, and on one just created and opened again for reading. Write lease on a file opened for reading, for writing, and with `O_TRUNC`. Read delegation (`F_SETDELEG`) on a file opened for reading, and no other delegation. The test leaves the delegation out on a kernel that refuses one on an ordinary file with `EINVAL`. Both kernels here have them | `EAGAIN`. Without the guard each is granted | `a_server_that_holds_each_node_open_for_writing_has_the_kernel_refuse_every_lease` |
| Two opens of one node, through `/proc/PID/fd` | Each has a guard. The second stays guarded after the first closes | `a_guard_lasts_as_long_as_the_open_it_guards` |
| Git, Vim, `cp`, `sed -i`, `flock` | No difference | `programs_work_with_every_open_guarded` |
| A file its owner may not write, mode `0444`. Git makes them | An ordinary user's server cannot open it, and the probe then refuses the client. If the server's own thread is told a writable mode, it works, and the client still sees `0444` | The same |
| Running a program from the mount | Works if opens for running are not guarded. The kernel marks them, and with a node for each open the guard of a reader is on another node. With one node for a file it fails with `ETXTBSY` while anybody has the file open | `a_file_can_be_run_beside_a_guard_only_if_the_guard_is_on_another_node` |
| The server is killed while it guards an open | It ends, and the mount can be taken away once the client closes | `a_guarding_server_can_be_killed_and_its_mount_taken_away` |
| Cost | 7 more requests for each open and close, 15 in place of 8. In nine pairs of runs an open and close took between 0.7 and 2.2 times as long with the guard, 48 to 195 µs in all, so the time is too noisy to give one figure | `a_guard_adds_a_handful_of_requests_to_each_open` |

`EAGAIN` is what Linux says when a lease conflicts with another open. It is true here: another process does have the file open. A program that retries until it gets a lease would retry for ever, as it would beside any long-lived writer.

It meets each of the owner's conditions. It is confined to the mount, changes no client, needs no privilege and no host setting, and uses `fuser` 0.17 as it is.

### Reported ownership

The kernel refuses a lease with `EACCES` to a caller who does not own the file and has no `CAP_LEASE` (`vfs_setlease`, `fs/locks.c`). `a_file_reported_as_somebody_elses_refuses_a_lease_to_all_but_a_privileged_user` reports every regular file as another user's. An ordinary user is refused the lease. Root with `CAP_LEASE` is granted it, so it is no refusal for root. The user also can no longer set a file's mode or time: `chmod`, `touch -d` and `cp -p` fail, and so does `git init`, which sets the mode of its configuration file. Vim still saves. If directories are reported so too, Git says "dubious ownership". **This is not usable.**

### A security module or BPF

From source only. The kernel asks security modules through two hooks. `file_lock` is given the kind of lock and not that it is a lease (`fs/locks.c:2062`, `:2229` and `:2446`), so refusing there would refuse `flock()` and `fcntl()` locks too. `file_fcntl` is given the command (`fs/fcntl.c:600`), so a program there could refuse `F_SETLEASE` for one filesystem.

A BPF program for that hook needs a kernel built with `CONFIG_BPF_LSM`, `bpf` in the list of active modules, which is fixed at boot, and `CAP_BPF` and `CAP_PERFMON` to load it (`kernel/bpf/syscall.c`). It would be called for `fcntl()` across the host and have to find the mount itself. That is a privileged, system-wide part of the installation, which the owner rejects.

### Whose limitation it is

It is the kernel's and not `fuser`'s. The FUSE protocol has no request for a lease and no option to refuse one, so another library could not do more. `kernel_setlease` returns `EINVAL` for a filesystem that offers no leases, so a mount option to that effect would be a small change to the kernel. None was made or is proposed here.

## Costs

These are rough sizes in the unit of the `.size_hours` field of this repository's issues, where [#41](https://github.com/flyingrobots/warp-drive/issues/41) is 6. They are judgment and not measurement. None includes work in Echo.

| Piece | Hours | What it covers |
| --- | --- | --- |
| F: guard every open of the staging mount | 4 | The second thread, read-only files, running files, the limit on open descriptors, shutdown, and not counting a guard as a second open in the rules for a shared node |
| D: a workspace over existing files | 10 | A node for each file and workspace, shared bytes, locks handed back to the kernel, the page cache, rules for closing |
| D: creating, renaming and removing files | 12 | Without it Git, `sed -i` and an editor's backup do not work in a workspace. The mount refuses all of them today, and whether Echo's contract can carry them was not looked at |
| D: naming, listing, proposing and discarding a workspace | 8 | Depends on whether a file or the workspace is proposed |
| A committed view with a node for each published version | 6 | Old versions kept for whoever has them open |
| E: a publisher that takes part in leases | 4 | On top of the committed view |

## Recommendation

**Make the workspace the unit of speculation (D), with a read-only committed view beside it that publishes each admitted version as a new node.** It is the only option in which unmodified programs get leases, locks, waiting and shared mappings that mean what they mean elsewhere, and it gets them from the kernel and not from code of ours.

For leases on the committed view, start with what `rename()` gives on any filesystem. If the owner wants a holder to be told, add E's publisher, without waiting and with a limit. E by itself is not recommended as the way to edit: every program would have to be sent to another path.

**Adopt F's guard for the experimental mount now, if that mount is to stay.** It turns a false grant into an honest refusal for about four hours of work. It is also the fallback: if a node for each open is chosen for production after all, F removes the objection about leases. It does not remove the others: a lock cannot be waited for, and shared mappings fail.

### The strongest argument against D

D does not solve isolation. It moves it. The invariant exists because an unsaved truncation in one process ended another. Inside a workspace that happens again, and a person's editor and an agent put in the same workspace damage each other's work with no conflict reported, because Echo sees one proposer. D is only as safe as the rule that decides who shares a workspace, and that rule is not designed. An unmodified program cannot choose for itself. F keeps isolation where it is, is finished in hours, and needs no namespace operations. If the main use is agents and people editing single files, F may be the better product. What decides it is whether writers can each be given a workspace of their own.

## Not settled

1. How #29's captured reading for each handle is to be read inside a workspace.
2. Who puts a process in a workspace, and what a write outside any workspace does. By reasoning: refuse it.
3. Whether a proposal is a file or a whole workspace, and what happens to other open handles when it is refused.
4. Directories in one mount, or a mount for each workspace. In one mount the inode numbers have to differ, or `cp` would take two workspaces' files for one. Two mounts have two device numbers and may use the same. Only the first was measured.
5. How a workspace moves to a newer base while files are open in it.
6. The guard on a read-only mount. No file there can be opened for writing, so it cannot be used. Leases on such a mount were not measured.
7. The guard at the limit on open descriptors. By reasoning the client's open then fails with `EMFILE`.
8. Kernels older than 7.0, hosts with SELinux, other filesystems stacked on the mount, and many opens at once.
