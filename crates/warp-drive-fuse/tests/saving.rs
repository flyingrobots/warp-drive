// SPDX-License-Identifier: Apache-2.0
// © James Ross Ω FLYING•ROBOTS <https://github.com/flyingrobots>

//! What a mount started with `--experimental-in-memory-writes` does with a
//! save, asserted through a real FUSE mount.
//!
//! `fsync()` or `close()` of a handle that staged a change proposes it on the basis the
//! handle read at `open()`. The first of two writers is admitted and the
//! second is told `ESTALE`. A test reads each errno from its system call.
//!
//! What stands in for a save that loses its answer, which a mounted process
//! cannot be made to do, is in `src/staging_save_tests.rs`. How a mount
//! keeps an unsaved change to itself is in `staging.rs`, on the mount that
//! saves nothing. The tests under "What a save leaves alone" hold a mount
//! that does save to the same rules.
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
use std::io::{self, Seek};
use std::ops::Deref;
use std::os::fd::AsRawFd;
use std::os::unix::fs::{FileExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::process::{self, Command};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use echo_file_aperture::FileContentDigest;
use support::{MountGuard, MountOutcome};
use vmap::MapMut;
use warp_drive_core::FixtureTree;

/// The argument that starts a mount that saves in memory.
const IN_MEMORY_WRITES: &str = "--experimental-in-memory-writes";

/// The content file most tests write to.
const README: &str = "README.md";

/// Another content file.
const PACKAGE: &str = "package.json";

/// How long a test waits for something that happens after a call returned: a
/// shell that reaches a point, or a mount that hears of a closed file.
const PATIENCE: Duration = Duration::from_secs(5);

/// Held by the one test of this binary that has a mount.
static ALONE: Mutex<()> = Mutex::new(());

/// A live mount that saves in memory, and the promise that no other test of
/// this binary has one.
///
/// Starting any process, a mount's or a shell's, copies every descriptor
/// this test process holds and closes the copies a moment later. On a mount
/// that saves at `close()`, that saves whatever another test had staged. Run
/// side by side, three runs in ten of these tests failed for it.
struct Saving {
    /// The mount. It is taken down before the next test may start one.
    mount: MountGuard,
    _alone: MutexGuard<'static, ()>,
}

impl Deref for Saving {
    type Target = MountGuard;

    fn deref(&self) -> &MountGuard {
        &self.mount
    }
}

/// A live mount that saves in memory, or `None` after printing why this
/// environment skips it.
///
/// # Errors
///
/// Returns the reason when the mount is broken, or absent while
/// `WARP_DRIVE_REQUIRE_FUSE` is set.
fn saving() -> Result<Option<Saving>, String> {
    let alone = ALONE.lock().unwrap_or_else(PoisonError::into_inner);
    match support::mount_or_decide("g1", &[IN_MEMORY_WRITES]) {
        Ok(guard) => {
            println!("mounted G1 through FUSE with {IN_MEMORY_WRITES}");
            Ok(Some(Saving {
                mount: guard,
                _alone: alone,
            }))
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

/// The bytes the fixture defines for the content file `name`, which is what
/// it holds before a test saves to it.
fn original(name: &str) -> Result<Vec<u8>, String> {
    let path = format!("/{name}");
    FixtureTree::new()
        .content_files()
        .into_iter()
        .find(|file| file.path == path.as_bytes())
        .map(|file| file.bytes.to_vec())
        .ok_or_else(|| format!("the fixture has no content file {path}"))
}

/// Where `name` is under the mount.
fn path_of(guard: &MountGuard, name: &str) -> PathBuf {
    guard.path().join(name)
}

/// Open `path` for reading and writing with the extra flag `bits`.
fn open_with(path: &Path, bits: i32) -> Result<File, String> {
    OpenOptions::new()
        .read(true)
        .write(true)
        .custom_flags(bits)
        .open(path)
        .map_err(|e| format!("open of {} for writing: {e}", path.display()))
}

/// Open `name` for reading and writing.
fn writer_of(guard: &MountGuard, name: &str) -> Result<File, String> {
    open_with(&path_of(guard, name), 0)
}

/// Open `name` for reading.
fn reader_of(guard: &MountGuard, name: &str) -> Result<File, String> {
    File::open(path_of(guard, name)).map_err(|e| format!("open of {name} for reading: {e}"))
}

/// What a new open of `name` reads, which is what the file holds.
fn contents(guard: &MountGuard, name: &str) -> Result<Vec<u8>, String> {
    fs::read(path_of(guard, name)).map_err(|e| format!("read of {name}: {e}"))
}

/// Everything `file` reads from its start.
fn read_all(file: &File) -> Result<Vec<u8>, String> {
    let mut bytes = Vec::new();
    let mut chunk = [0_u8; 4096];
    loop {
        let offset = u64::try_from(bytes.len()).map_err(|e| e.to_string())?;
        let read = file
            .read_at(&mut chunk, offset)
            .map_err(|e| format!("read at {offset}: {e}"))?;
        if read == 0 {
            return Ok(bytes);
        }
        bytes.extend_from_slice(&chunk[..read]);
    }
}

/// Make `bytes` the whole of what `file` holds, without saving it.
fn stage(file: &File, bytes: &[u8]) -> Result<(), String> {
    file.set_len(0).map_err(|e| format!("ftruncate: {e}"))?;
    file.write_all_at(bytes, 0)
        .map_err(|e| format!("write: {e}"))
}

/// `fsync()` that must succeed.
fn save(file: &File) -> Result<(), String> {
    file.sync_all().map_err(|e| format!("fsync: {e}"))
}

/// The errno `call` failed with, or `None` when it succeeded.
fn errno<T>(call: io::Result<T>) -> Option<i32> {
    call.err()
        .map(|error| error.raw_os_error().unwrap_or_default())
}

/// Close `file` and give the errno `close()` failed with, or `None`.
fn close(file: File) -> Option<i32> {
    nix::unistd::close(file).err().map(|errno| errno as i32)
}

/// The length `fstat` reports for `file`.
fn length_of(file: &File) -> Result<u64, String> {
    file.metadata()
        .map(|metadata| metadata.len())
        .map_err(|e| format!("fstat: {e}"))
}

/// What `/.warp/stats` counts of proposals: how many were sent, and how many
/// were committed, unchanged, obstructed as stale, obstructed for another
/// reason, and undecided.
fn proposals(guard: &MountGuard) -> Result<[u64; 6], String> {
    let stats = fs::read_to_string(guard.path().join(".warp/stats"))
        .map_err(|e| format!("read of the stats: {e}"))?;
    let count = |key: &str| {
        let (_, rest) = stats
            .split_once(&format!("\"{key}\":"))
            .ok_or_else(|| format!("no {key} in {stats}"))?;
        rest.trim_start()
            .split(|c: char| !c.is_ascii_digit())
            .next()
            .unwrap_or_default()
            .parse::<u64>()
            .map_err(|e| format!("{key} in {stats}: {e}"))
    };
    Ok([
        count("proposal_count")?,
        count("proposal_committed_count")?,
        count("proposal_unchanged_count")?,
        count("proposal_obstructed_stale_count")?,
        count("proposal_obstructed_other_count")?,
        count("proposal_undecided_count")?,
    ])
}

/// A private mapping of all `file` holds, which reads nothing until it is
/// used.
fn map_privately(file: &File) -> Result<MapMut, String> {
    MapMut::with_options()
        .copy()
        .map(file)
        .map_err(|error| format!("private mapping: {error:?}"))
}

// ── One save, and two writers ───────────────────────────────────────────

/// Golden: a writer saves, and every later open reads what it saved.
#[test]
fn a_save_on_a_valid_basis_is_admitted_and_the_next_open_reads_it() -> Result<(), String> {
    let Some(guard) = saving()? else {
        return Ok(());
    };
    let writer = writer_of(&guard, README)?;
    stage(&writer, b"the first save\n")?;
    assert_eq!(contents(&guard, README)?, original(README)?);

    assert_eq!(errno(writer.sync_all()), None);

    assert_eq!(contents(&guard, README)?, b"the first save\n");
    let length = fs::metadata(path_of(&guard, README)).map_err(|e| e.to_string())?;
    assert_eq!(length.len(), 15);
    assert_eq!(read_all(&writer)?, b"the first save\n");
    assert_eq!(length_of(&writer)?, 15);
    assert_eq!(proposals(&guard)?, [1, 1, 0, 0, 0, 0]);
    assert_eq!(close(writer), None, "a saved handle closes cleanly");
    Ok(())
}

/// Golden: two writers, one file, one admitted future. The second writer's
/// handle is finished, and the same writer saves after it opens the file
/// again.
#[test]
fn a_save_on_a_stale_basis_is_obstructed_and_the_file_is_unchanged() -> Result<(), String> {
    let Some(guard) = saving()? else {
        return Ok(());
    };
    let first = writer_of(&guard, README)?;
    let second = writer_of(&guard, README)?;
    stage(&first, b"the first writer's\n")?;
    stage(&second, b"the second writer's\n")?;

    save(&first)?;
    assert_eq!(errno(second.sync_all()), Some(libc::ESTALE));

    assert_eq!(contents(&guard, README)?, b"the first writer's\n");
    let after_the_refusal = proposals(&guard)?;
    assert_eq!(after_the_refusal, [2, 1, 0, 1, 0, 0]);
    assert_eq!(errno(second.write_at(b"x", 0)), Some(libc::ESTALE));
    assert_eq!(errno(second.set_len(0)), Some(libc::ESTALE));
    assert_eq!(errno(second.sync_all()), Some(libc::ESTALE));
    assert_eq!(read_all(&second)?, b"the second writer's\n");
    assert_eq!(close(second), Some(libc::ESTALE));
    assert_eq!(proposals(&guard)?, after_the_refusal);

    let again = writer_of(&guard, README)?;
    assert_eq!(read_all(&again)?, b"the first writer's\n");
    stage(&again, b"the second writer's\n")?;
    save(&again)?;
    assert_eq!(contents(&guard, README)?, b"the second writer's\n");
    Ok(())
}

/// Two handles that read the same bytes and stage the same bytes are two
/// saves. The second is not told the first one's success.
#[test]
fn two_writers_of_the_same_bytes_get_two_decisions() -> Result<(), String> {
    let Some(guard) = saving()? else {
        return Ok(());
    };
    let (first, second) = (writer_of(&guard, README)?, writer_of(&guard, README)?);
    stage(&first, b"the same\n")?;
    stage(&second, b"the same\n")?;

    save(&first)?;

    assert_eq!(errno(second.sync_all()), Some(libc::ESTALE));
    assert_eq!(proposals(&guard)?, [2, 1, 0, 1, 0, 0]);
    Ok(())
}

/// A writer whose basis is stale is refused although it stages exactly what
/// the file holds now. Success would tell it that it had read this file.
#[test]
fn a_stale_writer_that_stages_the_current_bytes_is_refused() -> Result<(), String> {
    let Some(guard) = saving()? else {
        return Ok(());
    };
    let (first, second) = (writer_of(&guard, README)?, writer_of(&guard, README)?);
    stage(&first, b"changed\n")?;
    save(&first)?;
    stage(&second, &contents(&guard, README)?)?;

    assert_eq!(errno(second.sync_all()), Some(libc::ESTALE));
    Ok(())
}

/// A valid writer that stages the bytes the file holds is told it saved, and
/// a competing writer that read the same bytes is not made stale by it.
#[test]
fn a_save_that_changes_nothing_succeeds_and_makes_nobody_stale() -> Result<(), String> {
    let Some(guard) = saving()? else {
        return Ok(());
    };
    let (first, second) = (writer_of(&guard, README)?, writer_of(&guard, README)?);
    stage(&first, &original(README)?)?;
    stage(&second, b"changed\n")?;

    save(&first)?;
    save(&second)?;

    assert_eq!(contents(&guard, README)?, b"changed\n");
    assert_eq!(proposals(&guard)?, [2, 1, 1, 0, 0, 0]);
    Ok(())
}

/// A save to one file leaves a handle on another able to save.
#[test]
fn a_save_to_one_file_leaves_a_writer_of_another_able_to_save() -> Result<(), String> {
    let Some(guard) = saving()? else {
        return Ok(());
    };
    let (readme, package) = (writer_of(&guard, README)?, writer_of(&guard, PACKAGE)?);
    stage(&readme, b"readme\n")?;
    stage(&package, b"{}\n")?;

    save(&readme)?;
    save(&package)?;

    assert_eq!(contents(&guard, README)?, b"readme\n");
    assert_eq!(contents(&guard, PACKAGE)?, b"{}\n");
    Ok(())
}

/// A handle that saved goes on from what it saved. Once someone else has
/// saved since, it is as stale as any other.
#[test]
fn a_writer_saves_again_until_someone_else_saves() -> Result<(), String> {
    let Some(guard) = saving()? else {
        return Ok(());
    };
    let writer = writer_of(&guard, README)?;
    for text in [b"one\n".as_slice(), b"and two\n", b"3\n"] {
        stage(&writer, text)?;
        save(&writer)?;
        assert_eq!(contents(&guard, README)?, text);
    }
    let other = writer_of(&guard, README)?;
    stage(&other, b"other\n")?;
    save(&other)?;

    stage(&writer, b"four\n")?;

    assert_eq!(errno(writer.sync_all()), Some(libc::ESTALE));
    assert_eq!(contents(&guard, README)?, b"other\n");
    Ok(())
}

// ── What stages, and what does not ──────────────────────────────────────

/// An emptied file is a change, however it was emptied and with no
/// `write()`.
#[test]
fn a_file_truncated_and_synchronized_is_saved_empty() -> Result<(), String> {
    let Some(guard) = saving()? else {
        return Ok(());
    };
    let by_open = OpenOptions::new()
        .write(true)
        .truncate(true)
        .open(path_of(&guard, README))
        .map_err(|e| format!("open with O_TRUNC: {e}"))?;
    assert_eq!(contents(&guard, README)?, original(README)?);
    save(&by_open)?;
    assert_eq!(contents(&guard, README)?, b"");

    let by_ftruncate = writer_of(&guard, PACKAGE)?;
    by_ftruncate.set_len(0).map_err(|e| e.to_string())?;
    assert_eq!(contents(&guard, PACKAGE)?, original(PACKAGE)?);
    save(&by_ftruncate)?;
    assert_eq!(contents(&guard, PACKAGE)?, b"");
    Ok(())
}

/// Opening, synchronizing and closing proposes nothing, for a reader and for
/// a writer that wrote nothing.
#[test]
fn a_handle_that_staged_nothing_proposes_nothing() -> Result<(), String> {
    let Some(guard) = saving()? else {
        return Ok(());
    };
    for file in [reader_of(&guard, README)?, writer_of(&guard, README)?] {
        save(&file)?;
        assert_eq!(close(file), None);
    }
    assert_eq!(proposals(&guard)?, [0; 6]);
    Ok(())
}

/// A `write()` on a descriptor opened with `O_SYNC` or `O_DSYNC` is saved
/// when it returns success, and returns the refusal when it is refused.
#[test]
fn a_synchronous_write_is_saved_before_it_returns_or_fails() -> Result<(), String> {
    let Some(guard) = saving()? else {
        return Ok(());
    };
    for flag in [libc::O_SYNC, libc::O_DSYNC] {
        let path = path_of(&guard, README);
        let (writer, late) = (open_with(&path, flag)?, open_with(&path, flag)?);
        let before = contents(&guard, README)?;
        let sent = proposals(&guard)?[0];

        assert_eq!(errno(writer.write_at(b"SYNC", 0)), None);
        let mut after = before;
        after[..4].copy_from_slice(b"SYNC");
        assert_eq!(contents(&guard, README)?, after);

        assert_eq!(errno(late.write_at(b"LATE", 0)), Some(libc::ESTALE));
        assert_eq!(contents(&guard, README)?, after);
        assert_eq!(proposals(&guard)?[0], sent + 2);

        // Put the file back for the next flag.
        writer
            .write_at(&original(README)?[..4], 0)
            .map_err(|e| format!("write: {e}"))?;
    }
    Ok(())
}

// ── Closing ─────────────────────────────────────────────────────────────

/// Golden: a program that writes and closes and never synchronizes has
/// saved.
#[test]
fn a_close_saves_what_was_never_synchronized() -> Result<(), String> {
    let Some(guard) = saving()? else {
        return Ok(());
    };
    let writer = writer_of(&guard, README)?;
    stage(&writer, b"closed\n")?;

    assert_eq!(close(writer), None);

    assert_eq!(contents(&guard, README)?, b"closed\n");
    assert_eq!(proposals(&guard)?, [1, 1, 0, 0, 0, 0]);
    Ok(())
}

/// Golden: `close()` tells a stale writer that its bytes were not saved.
#[test]
fn a_close_on_a_stale_basis_is_refused_and_the_file_is_unchanged() -> Result<(), String> {
    let Some(guard) = saving()? else {
        return Ok(());
    };
    let (first, second) = (writer_of(&guard, README)?, writer_of(&guard, README)?);
    stage(&first, b"first\n")?;
    stage(&second, b"second\n")?;

    assert_eq!(close(first), None);
    assert_eq!(close(second), Some(libc::ESTALE));

    assert_eq!(contents(&guard, README)?, b"first\n");
    assert_eq!(proposals(&guard)?, [2, 1, 0, 1, 0, 0]);
    Ok(())
}

/// One staged state is one save, however many copies of the descriptor are
/// closed after it and whether or not it was synchronized first.
#[test]
fn closing_every_copy_of_a_descriptor_saves_once() -> Result<(), String> {
    let Some(guard) = saving()? else {
        return Ok(());
    };
    for (sent, synchronized) in [(1, false), (2, true)] {
        let writer = writer_of(&guard, README)?;
        let mut copies = Vec::new();
        for _ in 0..3 {
            copies.push(writer.try_clone().map_err(|e| format!("dup: {e}"))?);
        }
        stage(&writer, format!("save {sent}\n").as_bytes())?;
        if synchronized {
            save(&writer)?;
        }

        for copy in copies.into_iter().chain([writer]) {
            assert_eq!(close(copy), None);
        }

        assert_eq!(proposals(&guard)?, [sent, sent, 0, 0, 0, 0]);
    }
    Ok(())
}

/// Every close of a refused writer's descriptor says so, and none of them
/// asks again.
#[test]
fn closing_every_copy_of_a_refused_writer_is_refused_and_asks_once() -> Result<(), String> {
    let Some(guard) = saving()? else {
        return Ok(());
    };
    let (first, second) = (writer_of(&guard, README)?, writer_of(&guard, README)?);
    let copy = second.try_clone().map_err(|e| format!("dup: {e}"))?;
    stage(&first, b"first\n")?;
    stage(&second, b"second\n")?;
    save(&first)?;
    assert_eq!(errno(second.sync_all()), Some(libc::ESTALE));

    assert_eq!(close(copy), Some(libc::ESTALE));
    assert_eq!(close(second), Some(libc::ESTALE));

    assert_eq!(proposals(&guard)?, [2, 1, 0, 1, 0, 0]);
    Ok(())
}

/// Closing one copy while the writer goes on writing saves the half that was
/// written. The writer's next save follows it and is not obstructed by it.
#[test]
fn an_early_close_of_a_copy_saves_the_half_and_the_rest_follows() -> Result<(), String> {
    let Some(guard) = saving()? else {
        return Ok(());
    };
    let writer = writer_of(&guard, README)?;
    let copy = writer.try_clone().map_err(|e| format!("dup: {e}"))?;
    stage(&writer, b"half, ")?;

    assert_eq!(close(copy), None);

    assert_eq!(contents(&guard, README)?, b"half, ");
    assert_eq!(&map_privately(&writer)?[..], b"half, ");
    writer
        .write_all_at(b"and the rest\n", 6)
        .map_err(|e| format!("write: {e}"))?;
    assert_eq!(close(writer), None);
    assert_eq!(contents(&guard, README)?, b"half, and the rest\n");
    assert_eq!(proposals(&guard)?, [2, 2, 0, 0, 0, 0]);
    Ok(())
}

/// A child that is spawned between two writes closes its copy, which saves
/// the half that was written.
#[test]
fn a_child_spawned_between_two_writes_saves_the_half_and_the_rest_follows() -> Result<(), String> {
    let Some(guard) = saving()? else {
        return Ok(());
    };
    let writer = writer_of(&guard, README)?;
    stage(&writer, b"before the child, ")?;
    // A Rust `File` is closed in a child when it executes a program, so one
    // is inherited on purpose here.
    let inherited = writer.try_clone().map_err(|e| format!("dup: {e}"))?;
    let child = Command::new("true")
        .stdin(inherited)
        .status()
        .map_err(|e| format!("spawn: {e}"))?;
    assert!(child.success());
    writer
        .write_all_at(b"and after it\n", 18)
        .map_err(|e| format!("write: {e}"))?;

    assert_eq!(close(writer), None);

    assert_eq!(
        contents(&guard, README)?,
        b"before the child, and after it\n"
    );
    assert_eq!(proposals(&guard)?, [2, 2, 0, 0, 0, 0]);
    Ok(())
}

// ── Closing, by real shells ─────────────────────────────────────────────

/// What a shell's redirection came to.
#[derive(Debug, PartialEq, Eq)]
struct Redirected {
    /// The shell's exit status.
    status: Option<i32>,
    /// What the file held afterwards.
    file: Vec<u8>,
    /// What was proposed, as [`proposals`] counts it.
    proposals: [u64; 6],
}

/// Run `script` in `shell`, with `$FILE` a file of a new mount and `$FIFO` a
/// pipe the script reads. With `rival`, another writer saves those bytes to
/// the file after the shell's first proposal and before it reads the pipe.
/// `None` when the shell is not installed or there is no mount.
fn redirect(shell: &str, script: &str, rival: Option<&[u8]>) -> Result<Option<Redirected>, String> {
    let Some(guard) = saving()? else {
        return Ok(None);
    };
    static SEQUENCE: AtomicU64 = AtomicU64::new(0);
    let sequence = SEQUENCE.fetch_add(1, Ordering::Relaxed);
    let fifo = env::temp_dir().join(format!("warp-drive-fifo-{}-{sequence}", std::process::id()));
    let made = Command::new("mkfifo")
        .arg(&fifo)
        .status()
        .map_err(|e| format!("mkfifo: {e}"))?;
    assert!(made.success());
    let spawned = Command::new(shell)
        .args(["-c", script])
        .env("FILE", path_of(&guard, README))
        .env("FIFO", &fifo)
        .spawn();
    let mut child = match spawned {
        Ok(child) => child,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            println!("skipping: {shell} is not installed");
            return Ok(None);
        }
        Err(error) => return Err(format!("{shell}: {error}")),
    };

    let deadline = Instant::now() + PATIENCE;
    while proposals(&guard)?[0] == 0 {
        if Instant::now() > deadline {
            let _ = child.kill();
            let _ = child.wait();
            return Err(format!("{shell} proposed nothing before it read the pipe"));
        }
        thread::sleep(Duration::from_millis(5));
    }
    if let Some(bytes) = rival {
        let writer = writer_of(&guard, README)?;
        stage(&writer, bytes)?;
        save(&writer)?;
    }
    fs::write(&fifo, b"text\n").map_err(|e| format!("write of the pipe: {e}"))?;
    let status = child.wait().map_err(|e| format!("wait: {e}"))?;
    fs::remove_file(&fifo).map_err(|e| format!("removing the pipe: {e}"))?;
    Ok(Some(Redirected {
        status: status.code(),
        file: contents(&guard, README)?,
        proposals: proposals(&guard)?,
    }))
}

/// A builtin's `> FILE`, as the owner asked to have it probed.
const BUILTIN: &str = r#"{ read -r line < "$FIFO"; echo "$line"; } > "$FILE""#;

/// An external command's `> FILE`.
const EXTERNAL: &str = r#"cat "$FIFO" > "$FILE""#;

/// A shell's `>` makes two saves: the empty file, when the shell closes the
/// descriptor it opened, and then the content.
#[test]
fn a_shell_redirection_saves_the_empty_file_and_then_the_content() -> Result<(), String> {
    for shell in ["bash", "dash"] {
        for script in [BUILTIN, EXTERNAL] {
            let Some(found) = redirect(shell, script, None)? else {
                continue;
            };
            let expected = Redirected {
                status: Some(0),
                file: b"text\n".to_vec(),
                proposals: [2, 2, 0, 0, 0, 0],
            };
            assert_eq!(found, expected, "{shell}: {script}");
        }
    }
    Ok(())
}

/// Known limitation. When another writer saves after the shell's first
/// close, the shell's content is refused. A builtin's exit status is still
/// zero, because the shell closes the file inside `dup2()` and is told
/// nothing. An external command's status is its own affair: GNU `cat` checks
/// what closing its output returned and fails, and the `cat` of uutils, which
/// Ubuntu 26.04 installs, does not check. The file keeps the other writer's
/// bytes every time.
#[test]
fn a_shell_redirection_can_succeed_although_its_content_was_refused() -> Result<(), String> {
    // Starting `cat` closes copies of other tests' descriptors too.
    let alone = ALONE.lock().unwrap_or_else(PoisonError::into_inner);
    let version = Command::new("cat")
        .arg("--version")
        .output()
        .map_err(|e| format!("cat --version: {e}"))?;
    drop(alone);
    let version = String::from_utf8_lossy(&version.stdout).into_owned();
    let external = i32::from(version.contains("GNU coreutils"));
    println!("cat is {:?}", version.lines().next());
    for shell in ["bash", "dash"] {
        for (script, status) in [(BUILTIN, 0), (EXTERNAL, external)] {
            let Some(found) = redirect(shell, script, Some(b"the rival's\n"))? else {
                continue;
            };
            let expected = Redirected {
                status: Some(status),
                file: b"the rival's\n".to_vec(),
                proposals: [3, 2, 0, 1, 0, 0],
            };
            assert_eq!(found, expected, "{shell}: {script}");
        }
    }
    Ok(())
}

// ── The receipt ─────────────────────────────────────────────────────────

/// What `/.warp/intents/last` holds now.
fn receipt(guard: &MountGuard) -> Result<String, String> {
    fs::read_to_string(guard.path().join(".warp/intents/last"))
        .map_err(|e| format!("read of the receipt: {e}"))
}

/// The value of the string member `key` of `receipt`, or an error when it
/// is not a string.
fn text(receipt: &str, key: &str) -> Result<String, String> {
    receipt
        .split_once(&format!("\"{key}\":\""))
        .and_then(|(_, rest)| rest.split_once('"'))
        .map(|(value, _)| value.to_owned())
        .ok_or_else(|| format!("no string {key} in {receipt}"))
}

/// The digest Echo's contract gives `bytes`.
fn digest(bytes: &[u8]) -> String {
    FileContentDigest::for_bytes(bytes).to_string()
}

/// Golden: the receipt of an admitted save. The bases chain from one save to
/// the next, and nothing a runtime would have to supply is made up.
#[test]
fn a_committed_save_is_receipted_with_what_the_aperture_answered() -> Result<(), String> {
    let Some(guard) = saving()? else {
        return Ok(());
    };
    let writer = writer_of(&guard, README)?;
    stage(&writer, b"one\n")?;
    save(&writer)?;
    let first = receipt(&guard)?;
    stage(&writer, b"two\n")?;
    save(&writer)?;
    let second = receipt(&guard)?;

    for (receipt, bytes, number) in [(&first, b"one\n", 1), (&second, b"two\n", 2)] {
        assert_eq!(text(receipt, "disposition")?, "Committed");
        assert!(receipt.contains("\"obstruction\":null,"), "{receipt}");
        assert_eq!(text(receipt, "answers")?, "first submission");
        // The aperture, the first session opened in it, and the number.
        let operation = text(receipt, "operation_id")?;
        let (aperture, in_aperture) = operation.split_once('/').unwrap_or_default();
        assert_eq!(aperture.len(), 32, "{operation}");
        assert!(aperture.bytes().all(|digit| digit.is_ascii_hexdigit()));
        assert_eq!(in_aperture, format!("0/{number}"));
        assert_eq!(text(receipt, "site_id")?.len(), 64);
        assert_eq!(text(receipt, "input_digest")?, digest(bytes));
        assert_eq!(text(receipt, "result_digest")?, digest(bytes));
        for evidence in [
            "reference",
            "submission",
            "commit",
            "state_root_before",
            "state_root_after",
            "tick",
        ] {
            let absent = format!("\"{evidence}\":{{\"unavailable\":\"NoRuntime\",\"because\":\"");
            assert!(receipt.contains(&absent), "{evidence} in {receipt}");
        }
        let observed = "\"observed_at\":{\"clock\":\"host\",\"unix_ms\":";
        assert!(receipt.contains(observed), "{receipt}");
        assert!(receipt.contains("\"failure\":null,\"retry_answer\":null,\"record\":null}"));
    }
    assert_eq!(text(&first, "site_id")?, text(&second, "site_id")?);
    assert_ne!(
        text(&first, "operation_id")?,
        text(&second, "operation_id")?
    );
    assert_ne!(
        text(&first, "previous_basis")?,
        text(&first, "updated_basis")?
    );
    assert_eq!(
        text(&second, "previous_basis")?,
        text(&first, "updated_basis")?
    );
    assert_eq!(
        text(&second, "prior_revision")?,
        text(&first, "settled_revision")?
    );
    Ok(())
}

/// Golden: the other half of G4a. Two writers read one basis. The second is
/// refused, and its receipt names the obstruction and not the errno.
#[test]
fn a_refused_save_is_receipted_with_the_obstruction() -> Result<(), String> {
    let Some(guard) = saving()? else {
        return Ok(());
    };
    let first = writer_of(&guard, README)?;
    let second = writer_of(&guard, README)?;
    stage(&first, b"admitted\n")?;
    stage(&second, b"refused\n")?;
    save(&first)?;
    let admitted = receipt(&guard)?;
    assert_eq!(errno(second.sync_all()), Some(libc::ESTALE));
    let refused = receipt(&guard)?;

    assert_eq!(text(&admitted, "disposition")?, "Committed");
    assert_eq!(text(&refused, "disposition")?, "Obstructed");
    assert_eq!(text(&refused, "obstruction")?, "StaleBasis");
    assert_eq!(
        text(&refused, "previous_basis")?,
        text(&admitted, "previous_basis")?
    );
    assert_ne!(
        text(&refused, "operation_id")?,
        text(&admitted, "operation_id")?
    );
    assert_eq!(text(&refused, "input_digest")?, digest(b"refused\n"));
    for evidence in ["settled_revision", "result_digest", "updated_basis"] {
        let absent = format!("\"{evidence}\":{{\"unavailable\":\"Refused\",\"because\":\"");
        assert!(refused.contains(&absent), "{evidence} in {refused}");
    }

    // The refused handle stays refused, and asks for nothing more.
    assert_eq!(close(second), Some(libc::ESTALE));
    assert_eq!(receipt(&guard)?, refused);
    Ok(())
}

/// Edge: a handle that staged nothing leaves the receipt byte for byte as it
/// was, before the first proposal and after one.
#[test]
fn a_clean_handle_leaves_the_receipt_as_it_was() -> Result<(), String> {
    let Some(guard) = saving()? else {
        return Ok(());
    };
    let before = receipt(&guard)?;
    assert_eq!(text(&before, "disposition")?, "None");
    let clean = |was: &str| {
        let writer = writer_of(&guard, README)?;
        save(&writer)?;
        assert_eq!(close(writer), None);
        assert_eq!(receipt(&guard)?, was);
        Ok::<(), String>(())
    };
    clean(&before)?;

    let writer = writer_of(&guard, README)?;
    stage(&writer, b"changed\n")?;
    save(&writer)?;
    let after = receipt(&guard)?;
    assert_ne!(after, before);
    clean(&after)
}

/// Edge: one open of the receipt reads what is there now, each time it reads
/// from the start, and `stat` gives the length of what is there now. The
/// kernel keeps neither.
#[test]
fn an_open_receipt_is_read_afresh_after_a_save() -> Result<(), String> {
    let Some(guard) = saving()? else {
        return Ok(());
    };
    let path = guard.path().join(".warp/intents/last");
    let open = File::open(&path).map_err(|e| format!("open of the receipt: {e}"))?;
    let length = || {
        fs::metadata(&path)
            .map(|m| m.len())
            .map_err(|e| e.to_string())
    };
    let before = read_all(&open)?;
    assert_eq!(length()?, u64::try_from(before.len()).unwrap_or(0));

    let writer = writer_of(&guard, README)?;
    stage(&writer, b"changed\n")?;
    save(&writer)?;

    let after = read_all(&open)?;
    let after_text = String::from_utf8_lossy(&after).into_owned();
    assert_eq!(text(&after_text, "disposition")?, "Committed");
    assert_eq!(after_text, receipt(&guard)?);
    assert_ne!(after.len(), before.len());
    assert_eq!(length()?, u64::try_from(after.len()).unwrap_or(0));
    Ok(())
}

// ── What a save leaves alone ────────────────────────────────────────────

/// An open made before a save keeps the reading it took: its bytes, its
/// length, and the pages of a mapping it had not touched. The save makes the
/// file shorter, so a mapping that followed it would end this process.
#[test]
fn an_open_made_before_a_save_keeps_what_it_read() -> Result<(), String> {
    let Some(guard) = saving()? else {
        return Ok(());
    };
    let was = original(README)?;
    let reader = reader_of(&guard, README)?;
    let mapping = map_privately(&reader)?;
    let writer = writer_of(&guard, README)?;
    writer.set_len(0).map_err(|e| format!("ftruncate: {e}"))?;

    save(&writer)?;

    assert_eq!(contents(&guard, README)?, b"");
    assert_eq!(read_all(&reader)?, was);
    assert_eq!(length_of(&reader)?, was.len() as u64);
    assert_eq!(&mapping[..], was);
    assert_eq!(read_all(&reader)?, was);
    Ok(())
}

/// The same for a second writer. Its mapping shows what it read and not what
/// was saved since, so it can still see what its refused change was made to.
#[test]
fn a_stale_writer_still_reads_what_it_staged_and_maps_what_it_read() -> Result<(), String> {
    let Some(guard) = saving()? else {
        return Ok(());
    };
    let was = original(README)?;
    let (first, second) = (writer_of(&guard, README)?, writer_of(&guard, README)?);
    second
        .write_all_at(b"SECOND", 0)
        .map_err(|e| format!("write: {e}"))?;
    stage(&first, b"first\n")?;
    save(&first)?;
    assert_eq!(errno(second.sync_all()), Some(libc::ESTALE));

    assert_eq!(&map_privately(&second)?[..], was);
    let mut staged = was;
    staged[..6].copy_from_slice(b"SECOND");
    assert_eq!(read_all(&second)?, staged);
    Ok(())
}

/// A path to a descriptor under `/proc` opens the same kernel node again,
/// and a node has one page cache. While nothing was saved the second open
/// reads what the first does. After a save it is refused, because it would
/// be given old bytes as if they were current.
#[test]
fn reopening_a_descriptor_after_a_save_is_refused_as_stale() -> Result<(), String> {
    let Some(guard) = saving()? else {
        return Ok(());
    };
    let reader = reader_of(&guard, README)?;
    let again = PathBuf::from(format!("/proc/self/fd/{}", reader.as_raw_fd()));
    let was = original(README)?;
    assert_eq!(fs::read(&again).ok().as_ref(), Some(&was));

    let writer = writer_of(&guard, README)?;
    stage(&writer, b"saved\n")?;
    save(&writer)?;

    assert_eq!(errno(File::open(&again)), Some(libc::ESTALE));
    assert_eq!(read_all(&reader)?, was);
    assert_eq!(contents(&guard, README)?, b"saved\n");
    Ok(())
}

/// Two opens of one node, and a save through one of them. The other still
/// reads and maps what it was shown, although the kernel has one length and
/// one page cache for both.
#[test]
fn a_save_through_a_shared_node_leaves_its_other_open_alone() -> Result<(), String> {
    let Some(guard) = saving()? else {
        return Ok(());
    };
    let was = original(README)?;
    let writer = writer_of(&guard, README)?;
    let reader = File::open(format!("/proc/self/fd/{}", writer.as_raw_fd()))
        .map_err(|e| format!("reopen: {e}"))?;
    let mapping = map_privately(&reader)?;
    writer
        .write_all_at(b"SHARED", 0)
        .map_err(|e| format!("write: {e}"))?;

    save(&writer)?;

    assert_eq!(&mapping[..], was);
    assert_eq!(read_all(&reader)?, was);
    let mut saved = was;
    saved[..6].copy_from_slice(b"SHARED");
    assert_eq!(contents(&guard, README)?, saved);
    assert_eq!(read_all(&writer)?, saved);
    Ok(())
}

/// A save moves the writer's own open on. A mapping made through it
/// afterwards, and a second open of the same node, both show what was saved.
#[test]
fn a_writer_maps_and_reopens_what_it_saved() -> Result<(), String> {
    let Some(guard) = saving()? else {
        return Ok(());
    };
    let writer = writer_of(&guard, README)?;
    stage(&writer, b"saved\n")?;
    save(&writer)?;

    assert_eq!(&map_privately(&writer)?[..], b"saved\n");
    let again = format!("/proc/self/fd/{}", writer.as_raw_fd());
    assert_eq!(fs::read(again).ok().as_deref(), Some(b"saved\n".as_slice()));
    Ok(())
}

/// What `copy_file_range` copies from the start of `file`.
fn copied_from(mut file: &File) -> Result<Vec<u8>, String> {
    static SEQUENCE: AtomicU64 = AtomicU64::new(0);
    let sequence = SEQUENCE.fetch_add(1, Ordering::Relaxed);
    let path = env::temp_dir().join(format!("warp-drive-copy-{}-{sequence}", process::id()));
    file.rewind().map_err(|e| format!("lseek: {e}"))?;
    let mut copy = File::create_new(&path).map_err(|e| format!("create: {e}"))?;
    io::copy(&mut file, &mut copy).map_err(|e| format!("copy: {e}"))?;
    let bytes = fs::read(&path).map_err(|e| format!("read of the copy: {e}"))?;
    fs::remove_file(&path).map_err(|e| format!("removing the copy: {e}"))?;
    Ok(bytes)
}

/// A save through a node that another open shares cannot move the node on.
/// Once the other open is closed, the writer's mappings and copies show
/// what it saved, whether that is as long as before, longer or shorter.
#[test]
fn a_writer_catches_up_when_the_other_open_of_its_node_is_closed() -> Result<(), String> {
    let was = original(README)?;
    for saved in [vec![b's'; was.len()], vec![b'l'; 8192], b"short".to_vec()] {
        let Some(guard) = saving()? else {
            return Ok(());
        };
        let writer = writer_of(&guard, README)?;
        let other = File::open(format!("/proc/self/fd/{}", writer.as_raw_fd()))
            .map_err(|e| format!("reopen: {e}"))?;
        assert_eq!(&map_privately(&other)?[..], was);
        stage(&writer, &saved)?;
        save(&writer)?;
        assert_eq!(read_all(&other)?, was);

        assert_eq!(close(other), None);

        // Only the first byte, which every version has. A mapping made before
        // the mount has heard of the close can be shorter than it looks.
        let deadline = Instant::now() + PATIENCE;
        while map_privately(&writer)?[0] != saved[0] && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(length_of(&writer)?, u64::try_from(saved.len()).unwrap_or(0));
        assert_eq!(&map_privately(&writer)?[..], saved);
        assert_eq!(copied_from(&writer)?, saved);
    }
    Ok(())
}

/// Known limitation. A copy is made from the kernel's page cache. A page
/// that a copy read while a change was staged stays there through the save,
/// so the same handle copies the older bytes again, with no error, until it
/// maps the file. Its `read()` and every other open have the saved bytes.
#[test]
fn a_page_copied_while_staged_is_copied_again_after_the_save() -> Result<(), String> {
    let Some(guard) = saving()? else {
        return Ok(());
    };
    let was = original(README)?;
    let saved = vec![b's'; was.len()];
    let writer = writer_of(&guard, README)?;
    stage(&writer, &saved)?;
    assert_eq!(copied_from(&writer)?, was);

    save(&writer)?;

    assert_eq!(copied_from(&writer)?, was);
    assert_eq!(read_all(&writer)?, saved);
    assert_eq!(copied_from(&reader_of(&guard, README)?)?, saved);
    assert_eq!(&map_privately(&writer)?[..], saved);
    assert_eq!(copied_from(&writer)?, saved);
    Ok(())
}

/// A mapping of staged content longer than the saved file is filled from the
/// saved file, which leaves the kernel with too short a length for the node.
/// A later open of the same node has the whole length all the same, because
/// the kernel asks for it before it opens.
#[test]
fn a_node_a_mapping_left_short_is_reopened_with_its_whole_length() -> Result<(), String> {
    let Some(guard) = saving()? else {
        return Ok(());
    };
    let was = original(README)?;
    let writer = writer_of(&guard, README)?;
    let longer = vec![b'l'; 8192];
    writer
        .write_all_at(&longer, 0)
        .map_err(|e| format!("write: {e}"))?;
    assert_eq!(map_privately(&writer)?[..4], was[..4]);
    save(&writer)?;
    let again = format!("/proc/self/fd/{}", writer.as_raw_fd());

    let reopened = File::open(&again).map_err(|e| format!("reopen: {e}"))?;
    assert_eq!(&map_privately(&reopened)?[..], longer);
    Ok(())
}

/// A name that was looked up before a save made the file longer, and is
/// opened after it without being looked up again, has the whole length.
#[cfg(target_os = "linux")]
#[test]
fn a_name_looked_up_before_a_longer_save_is_opened_with_its_whole_length() -> Result<(), String> {
    let Some(guard) = saving()? else {
        return Ok(());
    };
    let looked_up = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_PATH)
        .open(path_of(&guard, README))
        .map_err(|e| format!("open for its path: {e}"))?;
    let writer = writer_of(&guard, README)?;
    let longer = vec![b'l'; 8192];
    stage(&writer, &longer)?;
    save(&writer)?;

    let opened = File::open(format!("/proc/self/fd/{}", looked_up.as_raw_fd()))
        .map_err(|e| format!("open of the name: {e}"))?;

    assert_eq!(&map_privately(&opened)?[..], longer);
    Ok(())
}

/// A synchronous write saves, so it moves the writer's own open on as
/// `fsync()` does.
#[test]
fn a_writer_maps_what_a_synchronous_write_saved() -> Result<(), String> {
    for flag in [libc::O_SYNC, libc::O_DSYNC] {
        let Some(guard) = saving()? else {
            return Ok(());
        };
        let writer = open_with(&path_of(&guard, README), flag)?;
        let mut saved = original(README)?;
        saved[..6].copy_from_slice(b"SYNCED");
        writer
            .write_all_at(b"SYNCED", 0)
            .map_err(|e| format!("write: {e}"))?;

        assert_eq!(&map_privately(&writer)?[..], saved);
    }
    Ok(())
}

/// Nobody who opened the file before or after sees a refused change.
#[test]
fn a_refused_change_is_never_read_by_anyone_else() -> Result<(), String> {
    let Some(guard) = saving()? else {
        return Ok(());
    };
    let before = reader_of(&guard, README)?;
    let (first, second) = (writer_of(&guard, README)?, writer_of(&guard, README)?);
    stage(&first, b"admitted\n")?;
    stage(&second, b"obstructed\n")?;
    save(&first)?;
    assert_eq!(errno(second.sync_all()), Some(libc::ESTALE));

    assert_eq!(read_all(&before)?, original(README)?);
    assert_eq!(read_all(&first)?, b"admitted\n");
    assert_eq!(contents(&guard, README)?, b"admitted\n");
    Ok(())
}

// ── Known limitations ───────────────────────────────────────────────────
//
// These say what a program can get wrong on this mount. They are records and
// not promises. The topic lists them.

/// A save does not change a file's modification time, because the mount
/// keeps none. A program that compares times, or a time and a length, misses
/// a save that keeps the length.
#[test]
fn a_save_does_not_change_the_modification_time() -> Result<(), String> {
    let Some(guard) = saving()? else {
        return Ok(());
    };
    let modified = || {
        fs::metadata(path_of(&guard, README))
            .and_then(|metadata| metadata.modified())
            .map_err(|e| format!("stat: {e}"))
    };
    let before = modified()?;
    let writer = writer_of(&guard, README)?;
    writer
        .write_all_at(b"X", 0)
        .map_err(|e| format!("write: {e}"))?;
    save(&writer)?;

    assert_eq!(modified()?, before);
    Ok(())
}

/// A mapping a writer made before its save keeps the page it had read, and a
/// mapping made afterwards shows what was saved.
#[test]
fn a_mapping_a_writer_read_before_its_save_stays_old_until_it_maps_again() -> Result<(), String> {
    let Some(guard) = saving()? else {
        return Ok(());
    };
    let was = original(README)?;
    let writer = writer_of(&guard, README)?;
    writer
        .write_all_at(b"MAPPED", 0)
        .map_err(|e| format!("write: {e}"))?;
    let before = map_privately(&writer)?;
    assert_eq!(&before[..], was);

    save(&writer)?;

    assert_eq!(&before[..], was);
    let mut saved = was;
    saved[..6].copy_from_slice(b"MAPPED");
    assert_eq!(read_all(&writer)?, saved);
    assert_eq!(&map_privately(&writer)?[..], saved);
    Ok(())
}

/// The kernel grants a lease on this mount and an open elsewhere does not
/// break it. On this mount that matters more than on the one that saves
/// nothing, because the file under the lease can change.
#[test]
fn a_file_lease_excludes_nobody_although_the_file_can_change() -> Result<(), String> {
    let Some(guard) = saving()? else {
        return Ok(());
    };
    let program = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/programs/file_lease.py");
    let probe = match Command::new("python3")
        .arg(program)
        .arg(path_of(&guard, README))
        .output()
    {
        Ok(probe) => probe,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            println!("skipping: python3 is not installed");
            return Ok(());
        }
        Err(error) => return Err(format!("the lease probe: {error}")),
    };

    assert!(probe.status.success(), "{probe:?}");
    assert_eq!(
        String::from_utf8_lossy(&probe.stdout),
        "write lease: granted\n\
         competing open: granted\n\
         holder told: no\n\
         read lease beside a writer: granted\n"
    );
    Ok(())
}
