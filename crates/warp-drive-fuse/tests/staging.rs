// SPDX-License-Identifier: Apache-2.0
// © James Ross Ω FLYING•ROBOTS <https://github.com/flyingrobots>

//! What a mount started with the experimental staging capability does with a
//! write, asserted through a real FUSE mount.
//!
//! The capability is `--experimental-staging-saves-nothing`, beside
//! `--writable`. With it an `open()` for writing is granted, and writes and
//! truncations are staged in memory on a write session that belongs to that
//! `open()`. Nothing is ever saved: `fsync()` and `close()` on a handle that
//! staged a change fail with `EIO`, and every other open goes on reading the
//! file's saved bytes. `docs/topics/fuse-method-surface/README.md` holds the
//! table of replies.
//!
//! A mount started with `--writable` alone is not changed by any of this, and
//! the first tests here hold it to that.
//!
//! The helpers at the top repeat a few from `write_refusals.rs`. That file is
//! the suite of the refusal task, and the staging task's acceptance says it
//! passes unmodified, so nothing was moved out of it.
//!
//! Requires a real FUSE mount, and skips or fails without one exactly as
//! `mount_smoke.rs` does.

#![allow(
    clippy::print_stdout,
    reason = "printing that a test mounted for real, or why it skipped, so a skip is never mistaken for a pass"
)]

mod support;

use std::env;
use std::fs::{self, File, OpenOptions};
use std::io::{self, BufRead, BufReader, Read, Seek, SeekFrom, Write};
use std::os::unix::fs::{FileExt, OpenOptionsExt};
use std::os::unix::process::ExitStatusExt;
use std::path::PathBuf;
use std::process::{Command, Stdio};

use support::{MountGuard, MountOutcome};
use vmap::{Map, MapMut};
use warp_drive_core::FixtureTree;

/// The arguments that start a mount with the staging capability.
const STAGING: [&str; 2] = ["--writable", "--experimental-staging-saves-nothing"];

/// The most bytes one write session holds, as the topic documents it.
const SESSION_BYTE_LIMIT: u64 = 16 * 1024 * 1024;

/// "Operation not supported": the errno of every operation the mount does
/// not support. On Linux `ENOTSUP` and `EOPNOTSUPP` are one number.
const UNSUPPORTED: i32 = libc::ENOTSUP;

/// The content file most tests write to.
const README: &str = "README.md";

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

/// A mount with the staging capability.
fn staging() -> Result<Option<MountGuard>, String> {
    mounted(&STAGING)
}

/// The errno that refused a call.
///
/// # Errors
///
/// Returns an error when the call succeeded, or failed without an errno.
fn refused_with<T>(result: io::Result<T>) -> Result<i32, String> {
    match result {
        Ok(_) => Err("the call succeeded, and it must be refused".to_owned()),
        Err(error) => error
            .raw_os_error()
            .ok_or_else(|| format!("the call failed without an errno: {error}")),
    }
}

/// Close `file` and give the errno `close()` failed with, or `None` when it
/// succeeded.
///
/// The reply to `flush` is what `close()` returns, and dropping a `File`
/// discards it.
fn close(file: File) -> Option<i32> {
    nix::unistd::close(file).err().map(|errno| errno as i32)
}

/// The errno a mapping attempt failed with, or `None` if it made a mapping.
fn mapping_refusal<T>(attempt: vmap::Result<T>) -> Option<i32> {
    attempt.err().and_then(|error| error.raw_os_error())
}

/// One fresh read of `/.warp/stats`.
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

/// The bytes the fixture defines for the content file `name`. Nothing saves
/// on these mounts, so they are the file's saved bytes for a whole test.
fn saved(name: &str) -> Result<Vec<u8>, String> {
    let path = format!("/{name}");
    FixtureTree::new()
        .content_files()
        .into_iter()
        .find(|file| file.path == path.as_bytes())
        .map(|file| file.bytes.to_vec())
        .ok_or_else(|| format!("the fixture has no content file {path}"))
}

/// `length` as a `u64`.
fn as_u64(length: usize) -> Result<u64, String> {
    u64::try_from(length).map_err(|e| format!("{length} does not fit a u64: {e}"))
}

/// Where `name` is under the mount.
fn path_of(guard: &MountGuard, name: &str) -> PathBuf {
    guard.path().join(name)
}

/// Open `name` for reading.
fn open_to_read(guard: &MountGuard, name: &str) -> Result<File, String> {
    File::open(path_of(guard, name)).map_err(|e| format!("open of {name} for reading failed: {e}"))
}

/// Open `name` for reading and writing.
fn open_to_write(guard: &MountGuard, name: &str) -> Result<File, String> {
    OpenOptions::new()
        .read(true)
        .write(true)
        .open(path_of(guard, name))
        .map_err(|e| format!("open of {name} for writing failed: {e}"))
}

/// Everything `file` reads from its start, by `read()` calls that leave the
/// file's position alone.
fn read_all(file: &File) -> Result<Vec<u8>, String> {
    let mut bytes = Vec::new();
    let mut chunk = [0_u8; 4096];
    loop {
        let offset = as_u64(bytes.len())?;
        let read = file
            .read_at(&mut chunk, offset)
            .map_err(|e| format!("read at {offset} failed: {e}"))?;
        if read == 0 {
            return Ok(bytes);
        }
        bytes.extend_from_slice(&chunk[..read]);
    }
}

/// Write all of `bytes` through `file` at `offset`.
fn write_at(file: &File, bytes: &[u8], offset: u64) -> Result<(), String> {
    file.write_all_at(bytes, offset)
        .map_err(|e| format!("write at {offset} failed: {e}"))
}

/// The length `fstat` reports for `file`.
///
/// For a handle that staged a change this is the kernel's doing and not a
/// way to learn what the handle holds: see [`end_of`].
fn length_of(file: &File) -> Result<u64, String> {
    file.metadata()
        .map(|metadata| metadata.len())
        .map_err(|e| format!("fstat failed: {e}"))
}

/// Where a seek to the end of `file` lands: the length the mount holds for
/// its handle.
///
/// A seek to the end reaches the mount as a `getattr` that names the handle,
/// on both kernels the probe ran on, so the mount answers it for that
/// handle. `fstat` named its handle on Linux 7.2.12 and named none on Linux
/// 7.0.0-1024-azure, where the mount cannot tell it from a `stat` of the
/// path. `kernel_probe.rs` asserts that the seek names its handle, and that
/// `fstat` reports the handle's own length exactly when it named the handle.
/// Which kernel did which it only prints. Every test here reads and writes
/// at an offset, unless it says otherwise, so moving the position changes
/// nothing it does.
fn end_of(mut file: &File) -> Result<u64, String> {
    file.seek(SeekFrom::End(0))
        .map_err(|e| format!("seek to the end failed: {e}"))
}

/// `base` with `bytes` written over it at `offset`, as a write session
/// holds it: a gap past the end is zero bytes.
fn written_over(base: &[u8], bytes: &[u8], offset: usize) -> Vec<u8> {
    let mut held = base.to_vec();
    let end = offset + bytes.len();
    if held.len() < end {
        held.resize(end, 0);
    }
    held[offset..end].copy_from_slice(bytes);
    held
}

/// A private mapping of `file`, which reads nothing until it is used.
fn map_privately(file: &File) -> Result<MapMut, String> {
    MapMut::with_options()
        .copy()
        .map(file)
        .map_err(|error| format!("private mapping failed: {error:?}"))
}

// ── A mount without the capability ──────────────────────────────────────

/// `--writable` alone still refuses every open for writing, as it did before
/// staging existed. The capability is what grants one.
#[test]
fn a_mount_with_writable_alone_still_refuses_an_open_for_writing() -> Result<(), String> {
    let Some(guard) = mounted(&["--writable"])? else {
        return Ok(());
    };
    let readme = path_of(&guard, README);

    let write_only = OpenOptions::new().write(true).open(&readme);
    let read_write = OpenOptions::new().read(true).write(true).open(&readme);
    let truncate = OpenOptions::new().write(true).truncate(true).open(&readme);

    assert_eq!(refused_with(write_only)?, libc::EROFS);
    assert_eq!(refused_with(read_write)?, libc::EROFS);
    assert_eq!(refused_with(truncate)?, libc::EROFS);
    assert_eq!(counted(&guard, "write_count")?, 0);
    assert_eq!(fs::read(&readme).ok(), Some(saved(README)?));
    Ok(())
}

/// Only the capability changes how a file is opened. On a read-only mount
/// and on a `--writable` one, a content file can still be mapped shared, and
/// the mapping holds the file's bytes.
#[test]
fn a_mount_without_the_capability_still_maps_a_file_shared() -> Result<(), String> {
    for mount_args in [&[][..], &["--writable"][..]] {
        let Some(guard) = mounted(mount_args)? else {
            return Ok(());
        };
        let file = open_to_read(&guard, README)?;

        let mapping = Map::with_options()
            .map(&file)
            .map_err(|error| format!("shared mapping with {mount_args:?} failed: {error:?}"))?;

        assert_eq!(mapping.to_vec(), saved(README)?, "with {mount_args:?}");
    }
    Ok(())
}

/// The capability is a second flag beside `--writable` and does nothing for
/// a read-only mount, which the kernel keeps read-only.
#[test]
fn a_read_only_mount_refuses_an_open_for_writing() -> Result<(), String> {
    let Some(guard) = mounted(&[])? else {
        return Ok(());
    };

    let opened = OpenOptions::new().write(true).open(path_of(&guard, README));

    assert_eq!(refused_with(opened)?, libc::EROFS);
    Ok(())
}

// ── Opening ─────────────────────────────────────────────────────────────

/// An open for writing is granted for an existing content file, however it
/// is asked for, and a handle that staged nothing closes cleanly.
#[test]
fn an_open_for_writing_is_granted_for_a_content_file() -> Result<(), String> {
    let Some(guard) = staging()? else {
        return Ok(());
    };

    for name in [README, "src/main.ts"] {
        let path = path_of(&guard, name);
        let write_only = OpenOptions::new().write(true).open(&path);
        let read_write = OpenOptions::new().read(true).write(true).open(&path);
        let append = OpenOptions::new().append(true).open(&path);

        for (opened, how) in [
            (write_only, "write only"),
            (read_write, "read and write"),
            (append, "append"),
        ] {
            let file = opened.map_err(|e| format!("open of {name}, {how}, failed: {e}"))?;
            assert_eq!(close(file), None, "close of {name} opened {how}");
        }
    }
    assert_eq!(counted(&guard, "write_count")?, 0);
    Ok(())
}

/// A directory is refused by the kernel with `EISDIR`. A diagnostic file is
/// refused with `EACCES`: by the kernel for an ordinary user, because the
/// file carries no write bit, and by the mount for root, who passes that
/// check.
#[test]
fn an_open_for_writing_is_refused_for_a_directory_and_for_a_diagnostic_file() -> Result<(), String>
{
    let Some(guard) = staging()? else {
        return Ok(());
    };

    let directory = OpenOptions::new().write(true).open(path_of(&guard, "src"));
    assert_eq!(refused_with(directory)?, libc::EISDIR);
    for name in ["stats", "runtime", "coordinate"] {
        let opened = OpenOptions::new()
            .write(true)
            .open(guard.path().join(".warp").join(name));
        assert_eq!(refused_with(opened)?, libc::EACCES, "/.warp/{name}");
    }
    Ok(())
}

/// Linux truncates on `O_RDONLY | O_TRUNC` when the caller may write the
/// file. A read-only open has no write session to stage that on, so the
/// mount refuses the open and nothing is truncated.
#[test]
fn a_read_only_open_with_o_trunc_is_refused_and_truncates_nothing() -> Result<(), String> {
    let Some(guard) = staging()? else {
        return Ok(());
    };

    let opened = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_TRUNC)
        .open(path_of(&guard, README));

    assert_eq!(refused_with(opened)?, UNSUPPORTED);
    assert_eq!(fs::read(path_of(&guard, README)).ok(), Some(saved(README)?));
    Ok(())
}

// ── Whose bytes an open reads ───────────────────────────────────────────

/// Golden: a handle reads back what it wrote, while a handle opened before
/// the write and one opened after it both read the saved bytes. The first
/// reader reads the file before the write as well, which is the order that
/// showed a reader unsaved bytes on a mount that used the page cache.
#[test]
fn a_handle_reads_back_what_it_wrote_and_every_other_open_reads_the_saved_bytes()
-> Result<(), String> {
    let Some(guard) = staging()? else {
        return Ok(());
    };
    let saved = saved(README)?;
    let opened_before = open_to_read(&guard, README)?;
    assert_eq!(read_all(&opened_before)?, saved);
    let writer = open_to_write(&guard, README)?;

    write_at(&writer, b"STAGED", 0)?;

    assert_eq!(read_all(&writer)?, written_over(&saved, b"STAGED", 0));
    assert_eq!(read_all(&opened_before)?, saved);
    assert_eq!(read_all(&open_to_read(&guard, README)?)?, saved);
    assert_eq!(read_all(&writer)?, written_over(&saved, b"STAGED", 0));
    assert_eq!(counted(&guard, "write_count")?, 1);
    Ok(())
}

/// Two opens of one file each stage different bytes. Each reads back its
/// own, neither reads the other's, and a third open reads the saved bytes.
#[test]
fn two_opens_each_read_back_their_own_bytes_and_neither_reads_the_others() -> Result<(), String> {
    let Some(guard) = staging()? else {
        return Ok(());
    };
    let saved = saved(README)?;
    let first = open_to_write(&guard, README)?;
    let second = open_to_write(&guard, README)?;

    write_at(&first, b"FIRST", 0)?;
    write_at(&second, b"SECOND", 2)?;

    assert_eq!(read_all(&first)?, written_over(&saved, b"FIRST", 0));
    assert_eq!(read_all(&second)?, written_over(&saved, b"SECOND", 2));
    assert_eq!(read_all(&open_to_read(&guard, README)?)?, saved);
    assert_eq!(read_all(&first)?, written_over(&saved, b"FIRST", 0));
    Ok(())
}

/// A handle that wrote past the saved end finds its own end with a seek to
/// the end, after a `stat` of the path was told the saved length. A second
/// handle that staged a different length finds its own. An open that staged
/// nothing is told the saved length, by `fstat` and by a seek to the end.
///
/// What `fstat` tells a staged handle is the kernel's doing. The mount
/// answers a `getattr` for the handle it names. Linux 7.2.12 names the
/// handle for `fstat`, and the handle is told its own length. Linux
/// 7.0.0-1024-azure names none, so the mount cannot tell that `fstat` from a
/// `stat` of the path, and the handle is told the saved length. The kernel
/// probe asserts that the length follows from whether the handle was named,
/// and prints which happened. Here `fstat` of a staged handle is one of
/// those two lengths, and never the length another open staged.
#[test]
fn a_staged_handle_finds_its_own_end_and_every_other_open_the_saved_length() -> Result<(), String> {
    let Some(guard) = staging()? else {
        return Ok(());
    };
    let saved_length = as_u64(saved(README)?.len())?;
    let reader = open_to_read(&guard, README)?;
    let writer = open_to_write(&guard, README)?;
    let other_writer = open_to_write(&guard, README)?;

    write_at(&writer, b"and more\n", saved_length)?;
    write_at(&other_writer, b"and a good deal more\n", saved_length)?;
    let own_length = saved_length + 9;
    let other_length = saved_length + 21;
    let path_length = fs::metadata(path_of(&guard, README)).map(|metadata| metadata.len());

    assert_eq!(path_length.ok(), Some(saved_length));
    assert_eq!(end_of(&writer)?, own_length);
    assert_eq!(end_of(&other_writer)?, other_length);
    assert_eq!(end_of(&reader)?, saved_length);
    assert_eq!(length_of(&reader)?, saved_length);
    assert_eq!(end_of(&writer)?, own_length);

    let told_by_fstat = length_of(&writer)?;
    println!(
        "FSTAT of a staged handle that holds {own_length} bytes of a file saved with \
         {saved_length}: {told_by_fstat}"
    );
    assert!(
        told_by_fstat == own_length || told_by_fstat == saved_length,
        "fstat told a staged handle {told_by_fstat}: not the {own_length} it holds, not the \
         {saved_length} saved, and another open holds {other_length}"
    );
    Ok(())
}

/// Two appends are both held, in order, with a `stat` of the path between
/// them that is told the saved length. The mount places each append at the
/// end of what the session holds, whatever offset the kernel sent.
#[test]
fn two_appends_with_a_stat_of_the_path_between_are_both_held_in_order() -> Result<(), String> {
    let Some(guard) = staging()? else {
        return Ok(());
    };
    let saved = saved(README)?;
    let path = path_of(&guard, README);
    let mut file = OpenOptions::new()
        .read(true)
        .append(true)
        .open(&path)
        .map_err(|e| format!("open for appending failed: {e}"))?;

    file.write_all(b"one\n")
        .map_err(|e| format!("first append failed: {e}"))?;
    let between = fs::metadata(&path).map(|metadata| metadata.len());
    file.write_all(b"two\n")
        .map_err(|e| format!("second append failed: {e}"))?;

    assert_eq!(between.ok(), Some(as_u64(saved.len())?));
    assert_eq!(read_all(&file)?, [&saved[..], b"one\ntwo\n"].concat());
    Ok(())
}

/// After those two appends the descriptor's own position is where they end,
/// and a `read()` from there finds the end of the file. The kernel moves a
/// descriptor by the offset it sent plus the bytes written, so this shows it
/// sent the second append to the end of the first. The `stat` told the
/// kernel the saved length, but of another node.
///
/// When a file had one node for every open, the position was four bytes short
/// and that read returned the second append. `kernel_probe.rs` still shows it.
#[test]
fn after_an_append_that_followed_a_stat_the_descriptors_position_is_its_end() -> Result<(), String>
{
    let Some(guard) = staging()? else {
        return Ok(());
    };
    let saved_end = as_u64(saved(README)?.len())?;
    let path = path_of(&guard, README);
    let mut file = OpenOptions::new()
        .read(true)
        .append(true)
        .open(&path)
        .map_err(|e| format!("open for appending failed: {e}"))?;
    file.write_all(b"one\n")
        .map_err(|e| format!("first append failed: {e}"))?;
    fs::metadata(&path).map_err(|e| format!("stat of the path failed: {e}"))?;
    file.write_all(b"two\n")
        .map_err(|e| format!("second append failed: {e}"))?;

    let position = file
        .stream_position()
        .map_err(|e| format!("asking for the position failed: {e}"))?;
    let mut from_there = Vec::new();
    file.read_to_end(&mut from_there)
        .map_err(|e| format!("reading from the position failed: {e}"))?;

    println!(
        "APPEND POSITION after two appends with a stat between: {position}, with the saved end \
         at {saved_end}; a read from there returned {:?}",
        from_there.escape_ascii().to_string()
    );
    assert_eq!(position, saved_end + 8);
    assert_eq!(from_there, b"");
    assert_eq!(end_of(&file)?, saved_end + 8);
    Ok(())
}

/// A descriptor opened with `O_SYNC` or `O_DSYNC` asks every `write()` to be
/// saved before it returns. Nothing is saved on this mount, so such a write
/// is refused with `EIO` and stages nothing: the handle goes on reading the
/// saved bytes, and it syncs and closes without error. Success would have
/// told the writer its bytes were saved.
#[test]
fn a_write_on_a_descriptor_opened_for_synchronous_writes_is_refused_and_stages_nothing()
-> Result<(), String> {
    let Some(guard) = staging()? else {
        return Ok(());
    };
    let saved = saved(README)?;

    for (name, synchronous) in [("O_SYNC", libc::O_SYNC), ("O_DSYNC", libc::O_DSYNC)] {
        let writer = OpenOptions::new()
            .read(true)
            .write(true)
            .custom_flags(synchronous)
            .open(path_of(&guard, README))
            .map_err(|e| format!("open with {name} failed: {e}"))?;

        let written = writer.write_at(b"STAGED", 0);

        println!("SYNCHRONOUS write on a descriptor opened with {name} returned {written:?}");
        assert_eq!(refused_with(written)?, libc::EIO);
        assert_eq!(read_all(&writer)?, saved);
        writer
            .sync_all()
            .map_err(|e| format!("fsync of a handle that staged nothing failed: {e}"))?;
        assert_eq!(close(writer), None);
    }
    Ok(())
}

/// An append goes to the end of what the session holds and not to the saved
/// end, here after the session was cut shorter than the saved file.
#[test]
fn an_append_lands_at_the_end_of_what_the_session_holds() -> Result<(), String> {
    let Some(guard) = staging()? else {
        return Ok(());
    };
    let saved = saved(README)?;
    let path = path_of(&guard, README);
    let mut file = OpenOptions::new()
        .read(true)
        .append(true)
        .open(&path)
        .map_err(|e| format!("open for appending failed: {e}"))?;

    file.set_len(3)
        .map_err(|e| format!("ftruncate failed: {e}"))?;
    let between = fs::metadata(&path).map(|metadata| metadata.len());
    file.write_all(b"xyz")
        .map_err(|e| format!("append failed: {e}"))?;

    assert_eq!(between.ok(), Some(as_u64(saved.len())?));
    assert_eq!(read_all(&file)?, [&saved[..3], b"xyz"].concat());
    Ok(())
}

// ── Mappings ────────────────────────────────────────────────────────────

/// No mapping holds a staged byte. A second open maps the file privately,
/// the writing open then reads through a private mapping of its own, and
/// both mappings hold the saved bytes. That order showed the second open
/// unsaved bytes on a filesystem that answered every read from the handle
/// it named. The writing open still reads back what it staged with `read()`.
#[test]
fn a_private_mapping_of_any_open_holds_the_saved_bytes() -> Result<(), String> {
    let Some(guard) = staging()? else {
        return Ok(());
    };
    let saved = saved(README)?;
    let reader = open_to_read(&guard, README)?;
    let writer = open_to_write(&guard, README)?;
    write_at(&writer, b"STAGED", 0)?;

    let reader_mapping = map_privately(&reader)?;
    let writer_mapping = map_privately(&writer)?;
    let writer_mapped = writer_mapping.to_vec();
    let reader_mapped = reader_mapping.to_vec();
    let reader_mapped_afterwards = map_privately(&reader)?.to_vec();

    assert_eq!(writer_mapped, saved);
    assert_eq!(reader_mapped, saved);
    assert_eq!(reader_mapped_afterwards, saved);
    assert_eq!(read_all(&writer)?, written_over(&saved, b"STAGED", 0));
    Ok(())
}

/// The environment variable that tells the second process which file to map.
const MAPPED_FILE: &str = "WARP_DRIVE_TEST_MAPPED_FILE";

/// What the second process prints before what its mapping held at first.
const MAPPED: &str = "SECOND PROCESS MAPPED ";

/// What the second process prints before what its mapping held afterwards.
const READ_AGAIN: &str = "SECOND PROCESS READ AGAIN ";

/// The name of the test that is the second process.
const SECOND_PROCESS: &str = "the_second_process_maps_a_file_and_reads_it_twice";

/// Not a test of its own. It is the second process of the tests below,
/// which start this test binary again to run it, with the file to map in
/// `MAPPED_FILE`. It maps the file privately, reads the mapping and prints
/// it, waits for a line on its input, and reads and prints the mapping
/// again. Started any other way it does nothing.
///
/// It is a process of its own because reading a mapping past the end of its
/// file ends the process that reads it.
#[test]
#[ignore = "the second process of the mapping tests, which start it themselves"]
fn the_second_process_maps_a_file_and_reads_it_twice() -> Result<(), String> {
    let Some(path) = env::var_os(MAPPED_FILE) else {
        return Ok(());
    };
    let file = File::open(path).map_err(|e| format!("open for reading failed: {e}"))?;
    let mapping = map_privately(&file)?;
    println!("{MAPPED}{}", mapping.escape_ascii());
    let mut word = String::new();
    io::stdin()
        .read_line(&mut word)
        .map_err(|e| format!("no word from the first process: {e}"))?;
    println!("{READ_AGAIN}{}", mapping.escape_ascii());
    Ok(())
}

/// What became of a second process that had the file mapped while the first
/// staged a change.
#[derive(Debug, PartialEq, Eq)]
struct SecondProcess {
    /// What its mapping held before the change, as it printed it.
    first: String,
    /// What its mapping held after the change, if it lived to print it.
    again: Option<String>,
    /// The signal that ended it, if one did.
    signal: Option<i32>,
}

/// `bytes` as the second process prints them.
fn printed(bytes: &[u8]) -> String {
    bytes.escape_ascii().to_string()
}

/// What follows `marker` on the first line of `lines` that has it, or `None`
/// if the lines ended first.
fn said_after(
    lines: &mut impl Iterator<Item = io::Result<String>>,
    marker: &str,
) -> Result<Option<String>, String> {
    for line in lines {
        let line = line.map_err(|e| format!("reading the second process failed: {e}"))?;
        if let Some((_, rest)) = line.split_once(marker) {
            return Ok(Some(rest.to_owned()));
        }
    }
    Ok(None)
}

/// Start a second process that maps `README` privately and reads its
/// mapping, stage `change` through an open of this process, and report what
/// the second process read when it read its mapping again.
fn second_process_beside(
    guard: &MountGuard,
    change: impl FnOnce(&File) -> Result<(), String>,
) -> Result<SecondProcess, String> {
    second_process_mapping(guard, |_| path_of(guard, README), change)
}

/// [`second_process_beside`], with the second process opening the path that
/// `opens` gives for this process's open of `README`.
fn second_process_mapping(
    guard: &MountGuard,
    opens: impl FnOnce(&File) -> PathBuf,
    change: impl FnOnce(&File) -> Result<(), String>,
) -> Result<SecondProcess, String> {
    let writer = open_to_write(guard, README)?;
    let this_binary = env::current_exe().map_err(|e| format!("no path to this binary: {e}"))?;
    let mut child = Command::new(this_binary)
        .args(["--exact", SECOND_PROCESS, "--ignored", "--nocapture"])
        .env(MAPPED_FILE, opens(&writer))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("the second process did not start: {e}"))?;
    let output = child
        .stdout
        .take()
        .ok_or("the second process has no output")?;
    let mut lines = BufReader::new(output).lines();
    let first = said_after(&mut lines, MAPPED)?.ok_or("the second process mapped nothing")?;

    change(&writer)?;

    let mut input = child
        .stdin
        .take()
        .ok_or("the second process has no input")?;
    input
        .write_all(b"read again\n")
        .map_err(|e| format!("the second process could not be told to read again: {e}"))?;
    drop(input);
    let again = said_after(&mut lines, READ_AGAIN)?;
    let status = child
        .wait()
        .map_err(|e| format!("the second process could not be waited for: {e}"))?;
    let second = SecondProcess {
        first,
        again,
        signal: status.signal(),
    };
    println!("SECOND PROCESS: {second:?}");
    Ok(second)
}

/// The two-process arrangement itself changes nothing: while the first
/// process stages a write, a second process that has the file mapped reads
/// the saved bytes before and after, and ends normally.
#[test]
fn a_staged_write_leaves_another_process_its_mapping_of_the_saved_bytes() -> Result<(), String> {
    let Some(guard) = staging()? else {
        return Ok(());
    };
    let saved = saved(README)?;

    let second = second_process_beside(&guard, |writer| write_at(writer, b"STAGED", 0))?;

    assert_eq!(second, left_the_saved_bytes(&saved));
    Ok(())
}

/// Stage a truncation of `README` to nothing through `writer`.
fn truncate_to_nothing(writer: &File) -> Result<(), String> {
    writer
        .set_len(0)
        .map_err(|e| format!("ftruncate to nothing failed: {e}"))
}

/// A second process that read `saved` through its mapping both times and
/// ended normally.
fn left_the_saved_bytes(saved: &[u8]) -> SecondProcess {
    SecondProcess {
        first: printed(saved),
        again: Some(printed(saved)),
        signal: None,
    }
}

/// A staged truncation does not reach another process's mapping. One open
/// stages a truncation to nothing, with `ftruncate()` or by opening with
/// `O_TRUNC`, and a second process still reads every saved byte through its
/// private mapping of the file and ends normally.
///
/// When a file had one node for every open, both ended the second process
/// with `SIGBUS`. `kernel_probe.rs` keeps that measurement. This is the
/// regression test for it.
#[test]
fn a_staged_truncation_to_nothing_leaves_another_process_its_mapping() -> Result<(), String> {
    let Some(guard) = staging()? else {
        return Ok(());
    };
    let saved = saved(README)?;

    let beside_ftruncate = second_process_beside(&guard, truncate_to_nothing)?;
    let beside_o_trunc = second_process_beside(&guard, |_| {
        OpenOptions::new()
            .write(true)
            .truncate(true)
            .open(path_of(&guard, README))
            .map(drop)
            .map_err(|e| format!("open with O_TRUNC failed: {e}"))
    })?;

    assert_eq!(beside_ftruncate, left_the_saved_bytes(&saved));
    assert_eq!(beside_o_trunc, left_the_saved_bytes(&saved));
    Ok(())
}

/// A `stat` of the path after the same staged truncation changes nothing for
/// the second process. When a file had one node for every open, that `stat`
/// is what gave it its mapping back.
#[test]
fn a_stat_of_the_path_after_a_staged_truncation_leaves_another_process_its_mapping()
-> Result<(), String> {
    let Some(guard) = staging()? else {
        return Ok(());
    };
    let saved = saved(README)?;

    let second = second_process_beside(&guard, |writer| {
        truncate_to_nothing(writer)?;
        fs::metadata(path_of(&guard, README))
            .map(drop)
            .map_err(|e| format!("stat of the path failed: {e}"))
    })?;

    assert_eq!(second, left_the_saved_bytes(&saved));
    Ok(())
}

/// The same for a second process that opened the writer's own descriptor
/// through `/proc/PID/fd/N`. That looks no name up, so the two opens share a
/// node and the kernel keeps one length for both. The mount tells it none
/// shorter than the saved one while the node is shared.
#[cfg(target_os = "linux")]
#[test]
fn a_staged_truncation_leaves_a_process_that_reopened_the_descriptor_its_mapping()
-> Result<(), String> {
    use std::os::fd::AsRawFd;

    let Some(guard) = staging()? else {
        return Ok(());
    };
    let saved = saved(README)?;

    let second = second_process_mapping(
        &guard,
        |writer| {
            PathBuf::from(format!(
                "/proc/{}/fd/{}",
                std::process::id(),
                writer.as_raw_fd()
            ))
        },
        truncate_to_nothing,
    )?;

    assert_eq!(second, left_the_saved_bytes(&saved));
    Ok(())
}

/// A staged truncation that leaves the mapped page inside the file does not
/// show in another process's mapping. The file is shorter than a page, and
/// after one open stages a truncation to ten bytes a second process still
/// reads every saved byte through its mapping. Before this ran, the page was
/// expected to come back zeroed past the tenth byte, and it did not.
///
/// Every fixture file fits in one page, so nothing here shows what a mapping
/// of a longer file holds in a page that lies wholly past a staged length.
#[test]
fn a_staged_truncation_inside_a_mapped_page_leaves_another_process_the_saved_bytes()
-> Result<(), String> {
    let Some(guard) = staging()? else {
        return Ok(());
    };
    let saved = saved(README)?;

    let second = second_process_beside(&guard, |writer| {
        writer
            .set_len(10)
            .map_err(|e| format!("ftruncate to a shorter length failed: {e}"))
    })?;

    assert_eq!(second, left_the_saved_bytes(&saved));
    Ok(())
}

/// The kernel refuses a shared mapping of any open on a mount with the
/// capability, because every open there uses direct I/O: a writable mapping
/// of a write handle, and a read-only one of a second open.
#[test]
fn a_shared_mapping_is_refused_as_no_such_device() -> Result<(), String> {
    let Some(guard) = staging()? else {
        return Ok(());
    };
    let reader = open_to_read(&guard, README)?;
    let writer = open_to_write(&guard, README)?;

    assert_eq!(
        mapping_refusal(MapMut::with_options().map(&writer)),
        Some(libc::ENODEV)
    );
    assert_eq!(
        mapping_refusal(Map::with_options().map(&reader)),
        Some(libc::ENODEV)
    );
    Ok(())
}

// ── Duplicated descriptors ──────────────────────────────────────────────

/// A descriptor duplicated from a write handle shares its session: it
/// writes, and the original reads those bytes. Closing the duplicate fails
/// with `EIO`, as every `close()` of a staged handle does, and leaves the
/// original able to read and to write what the session holds.
#[test]
fn a_duplicated_descriptor_shares_the_session_of_its_original() -> Result<(), String> {
    let Some(guard) = staging()? else {
        return Ok(());
    };
    let saved = saved(README)?;
    let original = open_to_write(&guard, README)?;
    let duplicate = original
        .try_clone()
        .map_err(|e| format!("duplicating the descriptor failed: {e}"))?;

    write_at(&duplicate, b"STAGED", 0)?;
    let held = written_over(&saved, b"STAGED", 0);
    assert_eq!(read_all(&original)?, held);
    assert_eq!(close(duplicate), Some(libc::EIO));

    assert_eq!(read_all(&original)?, held);
    write_at(&original, b"more", 8)?;
    assert_eq!(read_all(&original)?, written_over(&held, b"more", 8));
    Ok(())
}

// ── Synchronizing and closing ───────────────────────────────────────────

/// Nothing is saved, so `fsync()` of a staged handle fails with `EIO`. The
/// failure discards nothing: the handle reads the bytes it staged and can
/// stage more. A new open reads the saved bytes.
#[test]
fn fsync_of_a_staged_handle_fails_and_keeps_what_it_staged() -> Result<(), String> {
    let Some(guard) = staging()? else {
        return Ok(());
    };
    let saved = saved(README)?;
    let writer = open_to_write(&guard, README)?;
    write_at(&writer, b"STAGED", 0)?;
    let held = written_over(&saved, b"STAGED", 0);

    let synced = writer.sync_all();
    let synced_data = writer.sync_data();

    assert_eq!(refused_with(synced)?, libc::EIO);
    assert_eq!(refused_with(synced_data)?, libc::EIO);
    assert_eq!(read_all(&writer)?, held);
    write_at(&writer, b"more", 8)?;
    assert_eq!(read_all(&writer)?, written_over(&held, b"more", 8));
    assert_eq!(read_all(&open_to_read(&guard, README)?)?, saved);
    assert!(counted(&guard, "fsync_count")? >= 2);
    Ok(())
}

/// `close()` of a handle that wrote fails with `EIO`, and the file is
/// unchanged: a new open reads the saved bytes, and so does a handle that
/// was open the whole time.
#[test]
fn closing_a_handle_that_wrote_fails_and_saves_nothing() -> Result<(), String> {
    let Some(guard) = staging()? else {
        return Ok(());
    };
    let saved = saved(README)?;
    let open_throughout = open_to_read(&guard, README)?;
    let writer = open_to_write(&guard, README)?;
    write_at(&writer, b"STAGED", 0)?;

    let closed = close(writer);

    assert_eq!(closed, Some(libc::EIO));
    assert_eq!(read_all(&open_to_read(&guard, README)?)?, saved);
    assert_eq!(read_all(&open_throughout)?, saved);
    assert_eq!(read_all(&open_to_write(&guard, README)?)?, saved);
    assert_eq!(fs::read(path_of(&guard, README)).ok(), Some(saved));
    Ok(())
}

/// A handle that staged nothing is clean: `fsync()` and `close()` succeed.
/// A write of no bytes stages nothing.
#[test]
fn a_handle_that_staged_nothing_syncs_and_closes_cleanly() -> Result<(), String> {
    let Some(guard) = staging()? else {
        return Ok(());
    };
    let writer = open_to_write(&guard, README)?;

    let wrote_nothing = writer.write_at(b"", 0);
    let synced = writer.sync_all();
    let read = read_all(&writer)?;
    let closed = close(writer);

    assert_eq!(wrote_nothing.ok(), Some(0));
    assert!(synced.is_ok(), "fsync of a clean write handle: {synced:?}");
    assert_eq!(read, saved(README)?);
    assert_eq!(closed, None);
    Ok(())
}

// ── Truncation ──────────────────────────────────────────────────────────

/// A handle opened with `O_TRUNC` is staged from the start and holds no
/// bytes, so its `fsync()` fails with `EIO` although it never wrote. The
/// truncation arrives with the `open` and not as a `setattr`. A second
/// handle reads the saved bytes.
#[test]
fn a_handle_opened_with_o_trunc_is_staged_and_holds_no_bytes() -> Result<(), String> {
    let Some(guard) = staging()? else {
        return Ok(());
    };
    let saved = saved(README)?;
    let path = path_of(&guard, README);

    let truncated = OpenOptions::new()
        .read(true)
        .write(true)
        .truncate(true)
        .open(&path)
        .map_err(|e| format!("open with O_TRUNC failed: {e}"))?;

    assert_eq!(read_all(&truncated)?, b"");
    assert_eq!(end_of(&truncated)?, 0);
    assert_eq!(refused_with(truncated.sync_all())?, libc::EIO);
    assert_eq!(read_all(&open_to_read(&guard, README)?)?, saved);
    assert_eq!(
        fs::metadata(&path).map(|metadata| metadata.len()).ok(),
        Some(as_u64(saved.len())?)
    );
    assert_eq!(counted(&guard, "setattr_count")?, 0);
    assert_eq!(close(truncated), Some(libc::EIO));
    Ok(())
}

/// `ftruncate()` stages a new length on its handle: to nothing, to a longer
/// length filled with zero bytes, and to a shorter one. It stages the handle
/// even when it writes no byte.
#[test]
fn ftruncate_stages_a_shorter_and_a_longer_length() -> Result<(), String> {
    let Some(guard) = staging()? else {
        return Ok(());
    };
    let saved = saved(README)?;
    let writer = open_to_write(&guard, README)?;

    writer
        .set_len(0)
        .map_err(|e| format!("ftruncate to nothing failed: {e}"))?;
    assert_eq!(read_all(&writer)?, b"");
    assert_eq!(end_of(&writer)?, 0);

    writer
        .set_len(8)
        .map_err(|e| format!("ftruncate to a longer length failed: {e}"))?;
    assert_eq!(read_all(&writer)?, [0_u8; 8]);

    write_at(&writer, b"abcdef", 0)?;
    writer
        .set_len(2)
        .map_err(|e| format!("ftruncate to a shorter length failed: {e}"))?;
    assert_eq!(read_all(&writer)?, b"ab");
    assert_eq!(end_of(&writer)?, 2);

    assert_eq!(refused_with(writer.sync_all())?, libc::EIO);
    assert_eq!(read_all(&open_to_read(&guard, README)?)?, saved);
    assert!(counted(&guard, "setattr_count")? >= 3);
    Ok(())
}

/// A truncation by path names no handle, so there is no session to stage it
/// on. It is refused, and it changes neither the file nor what a write
/// handle that is open at the time holds.
#[test]
fn a_truncation_by_path_is_refused_and_changes_nothing() -> Result<(), String> {
    let Some(guard) = staging()? else {
        return Ok(());
    };
    let saved = saved(README)?;
    let path = path_of(&guard, README);
    let writer = open_to_write(&guard, README)?;
    write_at(&writer, b"STAGED", 0)?;

    let truncated = nix::unistd::truncate(&path, 0);

    assert_eq!(truncated.err().map(|errno| errno as i32), Some(UNSUPPORTED));
    assert_eq!(read_all(&writer)?, written_over(&saved, b"STAGED", 0));
    assert_eq!(read_all(&open_to_read(&guard, README)?)?, saved);
    Ok(())
}

// ── Offsets and the limit ───────────────────────────────────────────────

/// A write at an offset past the end of what the session holds fills the gap
/// with zero bytes.
#[test]
fn a_write_past_the_end_fills_the_gap_with_zero_bytes() -> Result<(), String> {
    let Some(guard) = staging()? else {
        return Ok(());
    };
    let saved = saved(README)?;
    let writer = open_to_write(&guard, README)?;
    let offset = saved.len() + 5;

    write_at(&writer, b"far", as_u64(offset)?)?;

    let held = read_all(&writer)?;
    assert_eq!(held, written_over(&saved, b"far", offset));
    assert_eq!(&held[saved.len()..offset], [0_u8; 5]);
    Ok(())
}

/// A session holds at most the documented number of bytes. A write that
/// would pass it is refused with `EFBIG`, and the handle then reads exactly
/// what it held before.
#[test]
fn a_write_past_the_limit_is_refused_and_changes_nothing() -> Result<(), String> {
    let Some(guard) = staging()? else {
        return Ok(());
    };
    let saved = saved(README)?;
    let writer = open_to_write(&guard, README)?;
    write_at(&writer, b"STAGED", 0)?;
    let held = written_over(&saved, b"STAGED", 0);

    let past = writer.write_at(b"x", SESSION_BYTE_LIMIT);
    let across = writer.write_at(b"xy", SESSION_BYTE_LIMIT - 1);

    assert_eq!(refused_with(past)?, libc::EFBIG);
    assert_eq!(refused_with(across)?, libc::EFBIG);
    assert_eq!(read_all(&writer)?, held);
    assert_eq!(end_of(&writer)?, as_u64(held.len())?);
    Ok(())
}

/// Edge: a write that ends exactly at the limit is staged, and one byte more
/// is refused.
#[test]
fn a_write_that_ends_exactly_at_the_limit_is_staged() -> Result<(), String> {
    let Some(guard) = staging()? else {
        return Ok(());
    };
    let writer = open_to_write(&guard, README)?;

    write_at(&writer, b"x", SESSION_BYTE_LIMIT - 1)?;
    let one_more = writer.write_at(b"y", SESSION_BYTE_LIMIT);

    assert_eq!(end_of(&writer)?, SESSION_BYTE_LIMIT);
    let mut last = [0_u8; 2];
    let read = writer
        .read_at(&mut last, SESSION_BYTE_LIMIT - 2)
        .map_err(|e| format!("read at the end failed: {e}"))?;
    assert_eq!((read, last), (2, [0, b'x']));
    assert_eq!(refused_with(one_more)?, libc::EFBIG);
    assert_eq!(end_of(&writer)?, SESSION_BYTE_LIMIT);
    Ok(())
}

/// The limit is applied to each write request, and the kernel splits a large
/// `write()` into several. One `write()` of two mebibytes that starts one
/// mebibyte below the limit is therefore a short write and not a refusal.
/// The requests that end at or below the limit are staged, the call returns
/// how many bytes those were, and the handle is staged although the call
/// crossed the limit. The mount is never told where a system call ends, so
/// it cannot refuse the whole call.
#[test]
fn a_large_write_across_the_limit_is_a_short_write_that_stays_staged() -> Result<(), String> {
    const MEBIBYTE: u64 = 1024 * 1024;
    let Some(guard) = staging()? else {
        return Ok(());
    };
    let writer = open_to_write(&guard, README)?;
    let start = SESSION_BYTE_LIMIT - MEBIBYTE;
    let two_mebibytes = vec![b'x'; 2 * 1024 * 1024];

    let written = writer.write_at(&two_mebibytes, start);

    println!("LARGE WRITE of 2 MiB starting 1 MiB below the limit returned {written:?}");
    let written = as_u64(written.map_err(|e| format!("the large write failed: {e}"))?)?;
    assert!(0 < written && written <= MEBIBYTE);
    assert_eq!(end_of(&writer)?, start + written);
    let mut around_the_start = [b'?'; 2];
    let read = writer
        .read_at(&mut around_the_start, start - 1)
        .map_err(|e| format!("read at the start of the write failed: {e}"))?;
    assert_eq!((read, around_the_start), (2, [0, b'x']));
    assert_eq!(refused_with(writer.sync_all())?, libc::EIO);
    Ok(())
}

/// An `ftruncate()` to a length past the limit is refused with `EFBIG`, and
/// the handle then reads exactly the bytes it had staged. One to the limit
/// itself is staged.
#[test]
fn an_ftruncate_past_the_limit_is_refused_and_changes_nothing() -> Result<(), String> {
    let Some(guard) = staging()? else {
        return Ok(());
    };
    let saved = saved(README)?;
    let writer = open_to_write(&guard, README)?;
    write_at(&writer, b"STAGED", 0)?;
    let held = written_over(&saved, b"STAGED", 0);

    let past = writer.set_len(SESSION_BYTE_LIMIT + 1);

    assert_eq!(refused_with(past)?, libc::EFBIG);
    assert_eq!(read_all(&writer)?, held);
    assert_eq!(end_of(&writer)?, as_u64(held.len())?);
    writer
        .set_len(SESSION_BYTE_LIMIT)
        .map_err(|e| format!("ftruncate to the limit failed: {e}"))?;
    assert_eq!(end_of(&writer)?, SESSION_BYTE_LIMIT);
    Ok(())
}

// ── Calls that stay refused on a write handle ───────────────────────────

/// `fallocate` needs a descriptor open for writing, which no mount granted
/// before this one. The mount refuses it as unsupported, counts it, and the
/// session holds what it held.
#[cfg(target_os = "linux")]
#[test]
fn fallocate_on_a_write_handle_is_refused_as_unsupported_and_counted() -> Result<(), String> {
    let Some(guard) = staging()? else {
        return Ok(());
    };
    let saved = saved(README)?;
    let writer = open_to_write(&guard, README)?;

    let reserved = rustix::fs::fallocate(&writer, rustix::fs::FallocateFlags::empty(), 0, 4096);

    assert_eq!(
        reserved.err().map(rustix::io::Errno::raw_os_error),
        Some(UNSUPPORTED)
    );
    assert_eq!(counted(&guard, "fallocate_count")?, 1);
    assert_eq!(read_all(&writer)?, saved);
    assert_eq!(close(writer), None);
    Ok(())
}

/// `copy_file_range` between two files of the mount reaches the mount, which
/// refuses it as unsupported and counts it. The kernel answers that refusal
/// by copying with ordinary reads and writes, so the system call succeeds.
/// The bytes arrive as a `write` and are staged on the target's session like
/// any other, and nothing is saved.
///
/// The source here is a handle that staged bytes of its own, and the copy
/// does not carry them. It carries the source file's saved bytes, which is
/// what the mount serves a read that names no lock owner. So a staged handle
/// is copied from as the file was saved, while a `read()` of the same handle
/// returns what it staged. This test pins what was seen and does not show
/// which reads the kernel's copy made.
#[cfg(target_os = "linux")]
#[test]
fn copy_file_range_is_refused_by_the_mount_and_the_kernel_then_copies_the_saved_bytes()
-> Result<(), String> {
    let Some(guard) = staging()? else {
        return Ok(());
    };
    let saved_target = saved(README)?;
    let saved_source = saved("package.json")?;
    let source = open_to_write(&guard, "package.json")?;
    write_at(&source, b"STAGED", 0)?;
    let target = open_to_write(&guard, README)?;

    let copied = rustix::fs::copy_file_range(&source, None, &target, None, 16);

    let target_held = read_all(&target)?;
    println!(
        "COPY: copy_file_range returned {copied:?}; the target then held {:?}",
        String::from_utf8_lossy(&target_held)
    );
    let snapshot = stats(&guard)?;
    assert_eq!(count(&snapshot, "copy_file_range_count")?, 1);
    assert_eq!(count(&snapshot, "write_count")?, 2);
    assert_eq!(copied.ok(), Some(16));
    assert_eq!(
        target_held,
        written_over(&saved_target, &saved_source[..16], 0)
    );
    assert_eq!(
        read_all(&source)?,
        written_over(&saved_source, b"STAGED", 0)
    );
    assert_eq!(refused_with(target.sync_all())?, libc::EIO);
    assert_eq!(read_all(&open_to_read(&guard, README)?)?, saved_target);
    Ok(())
}
