// SPDX-License-Identifier: Apache-2.0
// © James Ross Ω FLYING•ROBOTS <https://github.com/flyingrobots>

//! What a writable mount answers to every write-adjacent call, asserted
//! through a real FUSE mount.
//!
//! A mount started with `--writable` admits no write. It lets mutating calls
//! reach the adapter, which answers each with the errno documented in
//! `docs/topics/fuse-method-surface/README.md`. A test of a refusal asserts
//! one specific errno, never just a failure, and then reads `/.warp/stats`
//! to show the adapter counted the call. A refusal the kernel made on its
//! own would leave that counter at zero. Three tests read no counter: the
//! two that assert who owns a mount, and the one that opens a diagnostic
//! file for writing, which the kernel refuses for an ordinary user without
//! asking the adapter.
//!
//! `write`, `fallocate` and `copy_file_range` need a descriptor open for
//! writing, and the mount refuses every open for writing, so no system call
//! reaches them yet. Their replies are asserted on the adapter itself, in
//! `src/adapter.rs`.
//!
//! Requires a real FUSE mount, and skips or fails without one exactly as
//! `mount_smoke.rs` does.

#![allow(
    clippy::print_stdout,
    reason = "printing that a test mounted for real, or why it skipped, so a skip is never mistaken for a pass"
)]

mod support;

use std::fs::{self, File, OpenOptions};
use std::io::{self, Read};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::Path;
use std::process::{Command, ExitStatus, Stdio};
use std::time::SystemTime;

use rustix::fs::{CWD, FileType, Mode, XattrFlags};
use support::{MountGuard, MountOutcome};
use warp_drive_core::FixtureTree;

/// "Operation not supported": the errno of every operation the mount does
/// not support. On Linux `ENOTSUP` and `EOPNOTSUPP` are one number.
const UNSUPPORTED: i32 = libc::ENOTSUP;

/// The names in the fixture's root directory, sorted.
const ROOT_NAMES: [&str; 6] = [
    ".warp",
    "README.md",
    "empty",
    "links",
    "package.json",
    "src",
];

/// A live G1 mount started with `mount_args`, or `None` after printing why
/// this environment skips it.
///
/// # Errors
///
/// Returns the reason when the mount is broken, or absent while
/// `WARP_DRIVE_REQUIRE_FUSE` is set.
fn mounted(mount_args: &[&str]) -> Result<Option<MountGuard>, String> {
    match support::mount_or_decide("g1", mount_args) {
        Ok(guard) => {
            println!("mounted G1 through FUSE with arguments {mount_args:?}");
            Ok(Some(guard))
        }
        Err(MountOutcome::Skip(reason)) => {
            println!(
                "skipping: {reason} (set WARP_DRIVE_REQUIRE_FUSE=1 to make this a hard failure)"
            );
            Ok(None)
        }
        Err(MountOutcome::Fail(reason)) => Err(reason),
    }
}

/// A mount with the write path on.
fn writable() -> Result<Option<MountGuard>, String> {
    mounted(&["--writable"])
}

/// The errno that refused a call.
///
/// # Errors
///
/// Returns an error when the call succeeded, which is the failure every test
/// here exists to catch, or when it failed without an errno.
fn refused_with<T>(result: io::Result<T>) -> Result<i32, String> {
    match result {
        Ok(_) => Err("the call succeeded, and it must be refused".to_owned()),
        Err(error) => error
            .raw_os_error()
            .ok_or_else(|| format!("the call failed without an errno: {error}")),
    }
}

/// As [`refused_with`], for a call made through `rustix`.
fn refused_with_rustix(result: rustix::io::Result<()>) -> Result<i32, String> {
    match result {
        Ok(()) => Err("the call succeeded, and it must be refused".to_owned()),
        Err(errno) => Ok(errno.raw_os_error()),
    }
}

/// Close `file` and say what `close()` returned.
///
/// The reply to `flush` is what `close()` returns, and dropping a `File`
/// discards it. A test of that reply has to close this way.
fn close(file: File) -> Result<(), String> {
    nix::unistd::close(file).map_err(|errno| format!("close() failed: {errno}"))
}

/// What both kinds of mount owe a clean handle: `fsync()` and `close()`
/// succeed, on a file and on a directory, and the adapter counts each call.
///
/// `fsync` and `fsyncdir` are counted exactly. `flush` is counted at least
/// once, for the one file closed here: the kernel sends one for every close
/// of every copy of a descriptor, and a process that another test thread
/// spawns holds a copy of this one until it reaches `exec`. See
/// `a_spawned_process_sends_a_flush_for_a_file_its_parent_still_holds_open`.
/// A directory's `close()` sends no `flush`.
fn assert_sync_and_close_succeed_and_are_counted(guard: &MountGuard) -> Result<(), String> {
    let file = File::open(guard.path().join("README.md"))
        .map_err(|e| format!("failed to open README.md: {e}"))?;
    let synced = file.sync_all();
    let closed = close(file);
    let directory =
        File::open(guard.path().join("src")).map_err(|e| format!("failed to open src: {e}"))?;
    let directory_synced = directory.sync_all();
    let directory_closed = close(directory);

    assert!(synced.is_ok(), "fsync of a clean handle: {synced:?}");
    assert_eq!(closed, Ok(()), "close of a clean handle");
    assert!(
        directory_synced.is_ok(),
        "fsync of a directory: {directory_synced:?}"
    );
    assert_eq!(directory_closed, Ok(()), "close of a directory");
    let snapshot = stats(guard)?;
    assert_eq!(count(&snapshot, "fsync_count")?, 1);
    assert_eq!(count(&snapshot, "fsyncdir_count")?, 1);
    let flushes = count(&snapshot, "flush_count")?;
    assert!(flushes >= 1, "flush_count is {flushes} after one close()");
    Ok(())
}

/// One fresh read of `/.warp/stats`.
///
/// Reading it opens and closes it, which the mount counts as an `open` and a
/// `flush`. The `flush` comes after the snapshot is taken, so a snapshot
/// never counts its own. A test that asserts on either reads the file once
/// and takes every counter from that one snapshot.
fn stats(guard: &MountGuard) -> Result<String, String> {
    let path = guard.path().join(".warp/stats");
    fs::read_to_string(&path).map_err(|e| format!("failed to read {}: {e}", path.display()))
}

/// The value of counter `key` in a snapshot [`stats`] returned.
fn count(snapshot: &str, key: &str) -> Result<u64, String> {
    let marker = format!("\"{key}\":");
    let (_, rest) = snapshot
        .split_once(&marker)
        .ok_or_else(|| format!("no {key} in {snapshot}"))?;
    let digits: String = rest
        .trim_start()
        .chars()
        .take_while(char::is_ascii_digit)
        .collect();
    digits
        .parse()
        .map_err(|e| format!("{key} is not a number in {snapshot}: {e}"))
}

/// The value of counter `key` now.
fn counted(guard: &MountGuard, key: &str) -> Result<u64, String> {
    count(&stats(guard)?, key)
}

/// The names in `dir`, sorted.
fn names(dir: &Path) -> Result<Vec<String>, String> {
    let entries =
        fs::read_dir(dir).map_err(|e| format!("failed to list {}: {e}", dir.display()))?;
    let mut names = Vec::new();
    for entry in entries {
        let entry = entry.map_err(|e| format!("failed to list {}: {e}", dir.display()))?;
        names.push(entry.file_name().to_string_lossy().into_owned());
    }
    names.sort();
    Ok(names)
}

/// Assert the mount holds what the fixture defines: the root lists the
/// fixture's names and every content file reads the fixture's bytes.
fn assert_nothing_changed(guard: &MountGuard) -> Result<(), String> {
    assert_eq!(names(guard.path())?, ROOT_NAMES);
    let fixture = FixtureTree::new();
    for file in fixture.content_files() {
        let relative = String::from_utf8_lossy(&file.path)
            .trim_start_matches('/')
            .to_owned();
        let path = guard.path().join(&relative);
        let bytes =
            fs::read(&path).map_err(|e| format!("failed to read {}: {e}", path.display()))?;
        assert_eq!(bytes, file.bytes, "bytes of {relative}");
    }
    Ok(())
}

/// The permission bits, owner and group of `path`, not following a symlink.
fn mode_and_owner(path: &Path) -> Result<(u32, u32, u32), String> {
    let metadata = fs::symlink_metadata(path)
        .map_err(|e| format!("failed to stat {}: {e}", path.display()))?;
    Ok((metadata.mode() & 0o7777, metadata.uid(), metadata.gid()))
}

// ── Namespace changes ───────────────────────────────────────────────────

#[test]
fn create_is_refused_as_unsupported() -> Result<(), String> {
    let Some(guard) = writable()? else {
        return Ok(());
    };
    let path = guard.path().join("new.txt");

    let created = OpenOptions::new().write(true).create_new(true).open(&path);

    assert_eq!(refused_with(created)?, UNSUPPORTED);
    assert_eq!(counted(&guard, "create_count")?, 1);
    assert_nothing_changed(&guard)
}

/// `mknod` makes a FIFO and, with no file type, a regular file. Both arrive
/// as the one FUSE call.
#[test]
fn mknod_is_refused_as_unsupported() -> Result<(), String> {
    let Some(guard) = writable()? else {
        return Ok(());
    };
    let mode = Mode::from_raw_mode(0o644);

    let fifo = rustix::fs::mknodat(CWD, guard.path().join("fifo"), FileType::Fifo, mode, 0);
    let regular = rustix::fs::mknodat(
        CWD,
        guard.path().join("node.txt"),
        FileType::RegularFile,
        mode,
        0,
    );

    assert_eq!(refused_with_rustix(fifo)?, UNSUPPORTED);
    assert_eq!(refused_with_rustix(regular)?, UNSUPPORTED);
    assert_eq!(counted(&guard, "mknod_count")?, 2);
    assert_nothing_changed(&guard)
}

#[test]
fn mkdir_is_refused_as_unsupported() -> Result<(), String> {
    let Some(guard) = writable()? else {
        return Ok(());
    };

    let made = fs::create_dir(guard.path().join("newdir"));
    let nested = fs::create_dir(guard.path().join("src/newdir"));

    assert_eq!(refused_with(made)?, UNSUPPORTED);
    assert_eq!(refused_with(nested)?, UNSUPPORTED);
    assert_eq!(counted(&guard, "mkdir_count")?, 2);
    assert_eq!(names(&guard.path().join("src"))?, ["lib.ts", "main.ts"]);
    assert_nothing_changed(&guard)
}

/// The refused `unlink` is counted: `/.warp/stats` shows no `unlink` before
/// it and exactly one after.
#[test]
fn unlink_is_refused_as_unsupported_and_counted_in_stats() -> Result<(), String> {
    let Some(guard) = writable()? else {
        return Ok(());
    };
    assert_eq!(counted(&guard, "unlink_count")?, 0);

    let removed = fs::remove_file(guard.path().join("README.md"));

    assert_eq!(refused_with(removed)?, UNSUPPORTED);
    assert_eq!(counted(&guard, "unlink_count")?, 1);
    assert_nothing_changed(&guard)
}

#[test]
fn rmdir_is_refused_as_unsupported() -> Result<(), String> {
    let Some(guard) = writable()? else {
        return Ok(());
    };

    let removed = fs::remove_dir(guard.path().join("empty"));

    assert_eq!(refused_with(removed)?, UNSUPPORTED);
    assert_eq!(counted(&guard, "rmdir_count")?, 1);
    assert_nothing_changed(&guard)
}

/// A rename to a new name, onto an existing file, and into another
/// directory are each refused, and the file a rename would have replaced
/// keeps its bytes.
#[test]
fn rename_is_refused_as_unsupported_onto_a_new_name_or_an_existing_file() -> Result<(), String> {
    let Some(guard) = writable()? else {
        return Ok(());
    };
    let readme = guard.path().join("README.md");

    let onto_new_name = fs::rename(&readme, guard.path().join("MOVED.md"));
    let onto_existing_file = fs::rename(&readme, guard.path().join("package.json"));
    let into_a_directory = fs::rename(&readme, guard.path().join("src/README.md"));

    assert_eq!(refused_with(onto_new_name)?, UNSUPPORTED);
    assert_eq!(refused_with(onto_existing_file)?, UNSUPPORTED);
    assert_eq!(refused_with(into_a_directory)?, UNSUPPORTED);
    assert_eq!(counted(&guard, "rename_count")?, 3);
    assert_eq!(names(&guard.path().join("src"))?, ["lib.ts", "main.ts"]);
    assert_nothing_changed(&guard)
}

#[test]
fn symlink_is_refused_as_unsupported() -> Result<(), String> {
    let Some(guard) = writable()? else {
        return Ok(());
    };

    let linked = std::os::unix::fs::symlink("README.md", guard.path().join("alias"));

    assert_eq!(refused_with(linked)?, UNSUPPORTED);
    assert_eq!(counted(&guard, "symlink_count")?, 1);
    assert_nothing_changed(&guard)
}

#[test]
fn link_is_refused_as_unsupported() -> Result<(), String> {
    let Some(guard) = writable()? else {
        return Ok(());
    };

    let linked = fs::hard_link(
        guard.path().join("README.md"),
        guard.path().join("HARDLINK.md"),
    );

    assert_eq!(refused_with(linked)?, UNSUPPORTED);
    assert_eq!(counted(&guard, "link_count")?, 1);
    assert_nothing_changed(&guard)
}

// ── Metadata and extended attributes ────────────────────────────────────

/// `chmod` and a change of modification time both arrive as `setattr`, and
/// neither changes what `stat` reports.
#[test]
fn setattr_is_refused_as_unsupported_for_a_mode_and_for_a_time() -> Result<(), String> {
    let Some(guard) = writable()? else {
        return Ok(());
    };
    let readme = guard.path().join("README.md");
    let before = fs::metadata(&readme).map_err(|e| format!("failed to stat README.md: {e}"))?;

    let chmod = fs::set_permissions(&readme, fs::Permissions::from_mode(0o600));
    let touch = File::open(&readme)
        .map_err(|e| format!("failed to open README.md: {e}"))?
        .set_modified(SystemTime::now());

    assert_eq!(refused_with(chmod)?, UNSUPPORTED);
    assert_eq!(refused_with(touch)?, UNSUPPORTED);
    assert_eq!(counted(&guard, "setattr_count")?, 2);
    let after = fs::metadata(&readme).map_err(|e| format!("failed to stat README.md: {e}"))?;
    assert_eq!(after.mode(), before.mode());
    assert_eq!(after.mtime(), before.mtime());
    assert_eq!(after.len(), before.len());
    assert_nothing_changed(&guard)
}

#[test]
fn setxattr_and_removexattr_are_refused_as_unsupported() -> Result<(), String> {
    let Some(guard) = writable()? else {
        return Ok(());
    };
    let readme = guard.path().join("README.md");

    let set = rustix::fs::setxattr(&readme, "user.warp", b"1", XattrFlags::empty());
    let removed = rustix::fs::removexattr(&readme, "user.warp");

    assert_eq!(refused_with_rustix(set)?, UNSUPPORTED);
    assert_eq!(refused_with_rustix(removed)?, UNSUPPORTED);
    let snapshot = stats(&guard)?;
    assert_eq!(count(&snapshot, "setxattr_count")?, 1);
    assert_eq!(count(&snapshot, "removexattr_count")?, 1);
    assert_nothing_changed(&guard)
}

// ── Opening, flushing and synchronizing ─────────────────────────────────

/// An open for writing is refused however it is asked for, and a refused
/// open with `O_TRUNC` truncates nothing: no `setattr` follows it.
#[test]
fn open_for_writing_is_refused_as_a_read_only_file_system() -> Result<(), String> {
    let Some(guard) = writable()? else {
        return Ok(());
    };
    let readme = guard.path().join("README.md");
    let opens_before = counted(&guard, "open_count")?;

    let write_only = OpenOptions::new().write(true).open(&readme);
    let read_write = OpenOptions::new().read(true).write(true).open(&readme);
    let append = OpenOptions::new().append(true).open(&readme);
    let truncate = OpenOptions::new().write(true).truncate(true).open(&readme);

    assert_eq!(refused_with(write_only)?, libc::EROFS);
    assert_eq!(refused_with(read_write)?, libc::EROFS);
    assert_eq!(refused_with(append)?, libc::EROFS);
    assert_eq!(refused_with(truncate)?, libc::EROFS);
    let snapshot = stats(&guard)?;
    assert!(count(&snapshot, "open_count")? >= opens_before + 4);
    assert_eq!(count(&snapshot, "setattr_count")?, 0);
    assert_eq!(count(&snapshot, "write_count")?, 0);
    assert_nothing_changed(&guard)
}

/// Edge: Linux truncates on `O_RDONLY | O_TRUNC` when the caller may write
/// the file. The open itself is read-only, so the adapter grants it, and the
/// kernel then asks for the truncation with a `setattr`. That is refused, so
/// the `open()` fails and the file keeps its bytes.
#[test]
fn a_read_only_open_with_o_trunc_truncates_nothing() -> Result<(), String> {
    let Some(guard) = writable()? else {
        return Ok(());
    };

    let opened = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_TRUNC)
        .open(guard.path().join("README.md"));

    assert_eq!(refused_with(opened)?, UNSUPPORTED);
    assert_eq!(counted(&guard, "setattr_count")?, 1);
    assert_nothing_changed(&guard)
}

/// Every handle is clean, so `fsync()` and `close()` have nothing to submit
/// and succeed. The adapter sees and counts each one.
#[test]
fn fsync_flush_and_fsyncdir_succeed_on_a_clean_handle_and_are_counted() -> Result<(), String> {
    let Some(guard) = writable()? else {
        return Ok(());
    };

    assert_sync_and_close_succeed_and_are_counted(&guard)
}

// ── Edges ───────────────────────────────────────────────────────────────

/// Edge: a `flush` is not the opener saying it is done.
///
/// The kernel sends `flush` for every close of every copy of a descriptor. A
/// spawned process gets a copy of each descriptor its parent holds and
/// closes it on reaching `exec`. So a `flush` arrives for a file the test
/// has not closed, and one `open()` is followed by more than one `flush`.
/// The write path has to stay correct when that happens to a handle that is
/// still being written.
#[test]
fn a_spawned_process_sends_a_flush_for_a_file_its_parent_still_holds_open() -> Result<(), String> {
    let Some(guard) = writable()? else {
        return Ok(());
    };
    let this_test_binary =
        std::env::current_exe().map_err(|e| format!("no path to this test binary: {e}"))?;
    let file = File::open(guard.path().join("README.md"))
        .map_err(|e| format!("failed to open README.md: {e}"))?;

    // Listing the tests runs none of them. The child only has to be spawned
    // and to exit.
    let spawned = Command::new(this_test_binary)
        .arg("--list")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
    let while_open = counted(&guard, "flush_count")?;
    let closed = close(file);
    let after_close = counted(&guard, "flush_count")?;

    assert!(
        spawned.as_ref().is_ok_and(ExitStatus::success),
        "the child did not run: {spawned:?}"
    );
    // The test has closed nothing on this mount, and a `flush` is counted.
    assert!(
        while_open >= 1,
        "flush_count is {while_open} while the file is still open"
    );
    assert_eq!(closed, Ok(()), "close of a clean handle");
    // Two more: one for the read of `/.warp/stats` above, one for this close.
    assert!(
        after_close >= while_open + 2,
        "flush_count went from {while_open} to {after_close}"
    );
    Ok(())
}

/// Edge: closing a duplicate of a descriptor sends a `flush` too, and the
/// original goes on working. A shell that runs `command > file` opens the
/// file, duplicates the descriptor onto standard output and closes the
/// original before the command writes a byte.
#[test]
fn closing_a_duplicate_descriptor_sends_a_flush_while_the_original_stays_open() -> Result<(), String>
{
    let Some(guard) = writable()? else {
        return Ok(());
    };
    let mut file = File::open(guard.path().join("README.md"))
        .map_err(|e| format!("failed to open README.md: {e}"))?;
    let duplicate = file
        .try_clone()
        .map_err(|e| format!("failed to duplicate the descriptor: {e}"))?;

    let duplicate_closed = close(duplicate);
    let while_open = counted(&guard, "flush_count")?;
    let mut first_byte = [0_u8; 1];
    let read_after = file.read(&mut first_byte);
    let closed = close(file);

    assert_eq!(duplicate_closed, Ok(()), "close of the duplicate");
    assert!(
        while_open >= 1,
        "flush_count is {while_open} after the duplicate was closed"
    );
    assert!(
        matches!(read_after, Ok(1)),
        "the original stopped reading after its duplicate was closed: {read_after:?}"
    );
    assert_eq!(closed, Ok(()), "close of the original");
    Ok(())
}

/// The diagnostics under `/.warp/` get the same answers as any other file,
/// and `/.warp/stats` goes on serving afterwards.
#[test]
fn operations_on_the_diagnostic_files_are_refused_like_any_other() -> Result<(), String> {
    let Some(guard) = writable()? else {
        return Ok(());
    };
    let warp = guard.path().join(".warp");

    let removed = fs::remove_file(warp.join("stats"));
    let renamed = fs::rename(warp.join("runtime"), warp.join("moved"));
    let chmod = fs::set_permissions(warp.join("coordinate"), fs::Permissions::from_mode(0o644));
    let created = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(warp.join("new"));

    assert_eq!(refused_with(removed)?, UNSUPPORTED);
    assert_eq!(refused_with(renamed)?, UNSUPPORTED);
    assert_eq!(refused_with(chmod)?, UNSUPPORTED);
    assert_eq!(refused_with(created)?, UNSUPPORTED);
    let snapshot = stats(&guard)?;
    assert_eq!(count(&snapshot, "unlink_count")?, 1);
    assert_eq!(count(&snapshot, "rename_count")?, 1);
    assert_eq!(count(&snapshot, "setattr_count")?, 1);
    assert_eq!(count(&snapshot, "create_count")?, 1);
    assert_eq!(names(&warp)?, ["coordinate", "intents", "runtime", "stats"]);
    assert_eq!(names(&warp.join("intents"))?, ["last"]);
    assert_nothing_changed(&guard)
}

/// A diagnostic file carries no write bit. The kernel refuses an ordinary
/// user's open for writing with `EACCES` before the adapter sees it. Root
/// passes that check, and the adapter refuses root with `EROFS`.
#[test]
fn opening_a_diagnostic_file_for_writing_is_refused_for_an_ordinary_user_and_for_root()
-> Result<(), String> {
    let Some(guard) = writable()? else {
        return Ok(());
    };
    let expected = if rustix::process::geteuid().is_root() {
        libc::EROFS
    } else {
        libc::EACCES
    };

    for name in ["stats", "runtime", "coordinate", "intents/last"] {
        let opened = OpenOptions::new()
            .write(true)
            .open(guard.path().join(".warp").join(name));
        assert_eq!(refused_with(opened)?, expected, "/.warp/{name}");
    }
    assert_nothing_changed(&guard)
}

/// Every mount has the receipt file. One that saves nothing never proposes,
/// and the file says that nothing was proposed.
#[test]
fn a_mount_that_saves_nothing_has_an_empty_receipt() -> Result<(), String> {
    let Some(guard) = writable()? else {
        return Ok(());
    };

    let receipt = fs::read_to_string(guard.path().join(".warp/intents/last"));

    assert_eq!(
        receipt.map_err(|e| e.to_string())?,
        "{\"schema_version\":1,\"disposition\":\"None\",\
         \"because\":\"nothing has been proposed on this mount\"}\n"
    );
    assert_nothing_changed(&guard)
}

/// A writable mount belongs to the user who mounted it. Content files and
/// directories carry the owner's write bit, and diagnostics do not.
#[test]
fn a_writable_mount_is_owned_by_its_user_and_marks_what_they_may_try_to_change()
-> Result<(), String> {
    let Some(guard) = writable()? else {
        return Ok(());
    };
    let uid = rustix::process::geteuid().as_raw();
    let gid = rustix::process::getegid().as_raw();

    for (path, mode) in [
        ("", 0o755),
        ("README.md", 0o644),
        ("package.json", 0o644),
        ("src", 0o755),
        ("src/main.ts", 0o644),
        ("empty", 0o755),
        ("links/readme", 0o777),
        (".warp", 0o755),
        (".warp/stats", 0o444),
        (".warp/runtime", 0o444),
        (".warp/coordinate", 0o444),
    ] {
        assert_eq!(
            mode_and_owner(&guard.path().join(path))?,
            (mode, uid, gid),
            "/{path}"
        );
    }
    Ok(())
}

/// A mount started without `--writable` is what it was: owned by root, with
/// no write bit on a file or a directory.
#[test]
fn a_read_only_mount_is_owned_by_root_and_carries_no_write_bit() -> Result<(), String> {
    let Some(guard) = mounted(&[])? else {
        return Ok(());
    };

    for (path, mode) in [
        ("", 0o555),
        ("README.md", 0o444),
        ("src", 0o555),
        ("src/main.ts", 0o444),
        ("links/readme", 0o777),
        (".warp/stats", 0o444),
    ] {
        assert_eq!(
            mode_and_owner(&guard.path().join(path))?,
            (mode, 0, 0),
            "/{path}"
        );
    }
    Ok(())
}

/// On a read-only mount the kernel answers every mutation with `EROFS`
/// itself. The adapter never sees one, so every counter stays at zero.
#[test]
fn a_read_only_mount_answers_erofs_before_the_adapter_sees_the_call() -> Result<(), String> {
    let Some(guard) = mounted(&[])? else {
        return Ok(());
    };
    let root = guard.path();
    let readme = root.join("README.md");
    let mode = Mode::from_raw_mode(0o644);

    let refusals = [
        (
            "create",
            refused_with(
                OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .open(root.join("new.txt")),
            )?,
        ),
        (
            "mknod",
            refused_with_rustix(rustix::fs::mknodat(
                CWD,
                root.join("fifo"),
                FileType::Fifo,
                mode,
                0,
            ))?,
        ),
        ("mkdir", refused_with(fs::create_dir(root.join("newdir")))?),
        ("unlink", refused_with(fs::remove_file(&readme))?),
        ("rmdir", refused_with(fs::remove_dir(root.join("empty")))?),
        (
            "rename",
            refused_with(fs::rename(&readme, root.join("package.json")))?,
        ),
        (
            "symlink",
            refused_with(std::os::unix::fs::symlink("README.md", root.join("alias")))?,
        ),
        (
            "link",
            refused_with(fs::hard_link(&readme, root.join("HARDLINK.md")))?,
        ),
        (
            "setattr",
            refused_with(fs::set_permissions(
                &readme,
                fs::Permissions::from_mode(0o600),
            ))?,
        ),
        (
            "setxattr",
            refused_with_rustix(rustix::fs::setxattr(
                &readme,
                "user.warp",
                b"1",
                XattrFlags::empty(),
            ))?,
        ),
        (
            "removexattr",
            refused_with_rustix(rustix::fs::removexattr(&readme, "user.warp"))?,
        ),
        (
            "open for writing",
            refused_with(OpenOptions::new().write(true).open(&readme))?,
        ),
    ];

    for (operation, errno) in refusals {
        assert_eq!(errno, libc::EROFS, "{operation}");
    }
    let snapshot = stats(&guard)?;
    for key in [
        "create_count",
        "mknod_count",
        "mkdir_count",
        "unlink_count",
        "rmdir_count",
        "rename_count",
        "symlink_count",
        "link_count",
        "setattr_count",
        "setxattr_count",
        "removexattr_count",
        "write_count",
    ] {
        assert_eq!(count(&snapshot, key)?, 0, "{key}");
    }
    assert_nothing_changed(&guard)
}

/// `flush`, `fsync` and `fsyncdir` are not mutations, so a read-only mount
/// delivers them too. They succeed there as they do on a writable one.
#[test]
fn a_read_only_mount_still_delivers_and_counts_flush_and_fsync() -> Result<(), String> {
    let Some(guard) = mounted(&[])? else {
        return Ok(());
    };

    assert_sync_and_close_succeed_and_are_counted(&guard)
}
