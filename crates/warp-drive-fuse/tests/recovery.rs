// SPDX-License-Identifier: Apache-2.0
// © James Ross Ω FLYING•ROBOTS <https://github.com/flyingrobots>

//! What a mount started with `--experimental-in-memory-writes` keeps of a
//! save it refused, asserted through a real FUSE mount.
//!
//! A refused save is a directory under `/.warp/intents/` with the bytes the
//! writer read, the bytes it proposed and the receipt. It is there before
//! the call that was refused returns, and for as long as the mount is up.
//!
//! An answer that is lost, and a change that is never submitted, cannot be
//! made to happen in a mounted process. `src/staging_save_tests.rs` has
//! those.
//!
//! Requires a real FUSE mount, and skips or fails without one exactly as
//! `mount_smoke.rs` does.

#![allow(
    clippy::print_stdout,
    reason = "printing that a test mounted for real, or why it skipped, so a skip is never mistaken for a pass"
)]

mod support;

use std::collections::BTreeSet;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read};
use std::os::unix::fs::{FileExt, OpenOptionsExt};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::{Barrier, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use echo_file_aperture::FileContentDigest;
use support::{MountGuard, MountOutcome};
use warp_drive_core::{FixtureTree, RECOVERY_SLOTS};

const README: &str = "README.md";
const PACKAGE: &str = "package.json";

/// How long a test waits for something another process does.
const PATIENCE: Duration = Duration::from_secs(5);

/// Held by the one test of this binary that has a mount. Starting a process
/// closes copies of every descriptor this one holds, which saves what
/// another test staged. `saving.rs` says more.
static ALONE: Mutex<()> = Mutex::new(());

/// A live mount, and the promise that no other test here has one.
struct Saving {
    mount: MountGuard,
    _alone: MutexGuard<'static, ()>,
}

impl Saving {
    /// Where `name` is under the mount.
    fn path(&self, name: &str) -> PathBuf {
        self.mount.path().join(name)
    }

    /// Where `name` is under `/.warp/intents/`.
    fn kept(&self, name: &str) -> PathBuf {
        self.path(".warp/intents").join(name)
    }

    /// The bytes of `name` under `/.warp/intents/`.
    fn read_kept(&self, name: &str) -> Result<Vec<u8>, String> {
        fs::read(self.kept(name)).map_err(|e| format!("read of {name}: {e}"))
    }

    /// The text of `name` under `/.warp/intents/`.
    fn text(&self, name: &str) -> Result<String, String> {
        String::from_utf8(self.read_kept(name)?).map_err(|e| e.to_string())
    }

    /// Open `name` for reading and writing.
    fn writer(&self, name: &str) -> Result<File, String> {
        self.open(name, 0)
            .map_err(|e| format!("open of {name}: {e}"))
    }

    /// Open `name` for reading and writing with the extra flag `bits`.
    fn open(&self, name: &str, bits: i32) -> io::Result<File> {
        OpenOptions::new()
            .read(true)
            .write(true)
            .custom_flags(bits)
            .open(self.path(name))
    }

    /// Save `bytes` as the whole of `name`, through an open of its own.
    fn commit(&self, name: &str, bytes: &[u8]) -> Result<(), String> {
        let writer = self.writer(name)?;
        stage(&writer, bytes)?;
        writer.sync_all().map_err(|e| format!("fsync: {e}"))
    }

    /// The names listed in the directory `name` under `/.warp/intents/`.
    fn listed(&self, name: &str) -> Result<BTreeSet<String>, String> {
        fs::read_dir(self.kept(name))
            .map_err(|e| format!("list of {name}: {e}"))?
            .map(|entry| {
                entry
                    .map(|entry| entry.file_name().to_string_lossy().into_owned())
                    .map_err(|e| e.to_string())
            })
            .collect()
    }

    /// The number `/.warp/stats` gives for `key`.
    fn stat(&self, key: &str) -> Result<u64, String> {
        let stats = fs::read_to_string(self.path(".warp/stats")).map_err(|e| e.to_string())?;
        stats
            .split_once(&format!("\"{key}\":"))
            .and_then(|(_, rest)| rest.trim_start().split([',', '}']).next()?.parse().ok())
            .ok_or_else(|| format!("no {key} in {stats}"))
    }

    /// How many records there are, and how many reservations.
    fn used(&self) -> Result<(u64, u64), String> {
        Ok((
            self.stat("recovery_record_count")?,
            self.stat("recovery_reserved_count")?,
        ))
    }

    /// Wait until [`Self::used`] gives `expected`. The kernel sends a
    /// release after `close()` has returned.
    fn wait_until_used(&self, expected: (u64, u64)) -> Result<(), String> {
        let deadline = Instant::now() + PATIENCE;
        loop {
            let used = self.used()?;
            if used == expected {
                return Ok(());
            }
            if Instant::now() > deadline {
                return Err(format!("{used:?} and not {expected:?}"));
            }
            thread::sleep(Duration::from_millis(5));
        }
    }
}

/// A live mount that saves in memory, or `None` after printing why this
/// environment skips it.
fn saving() -> Result<Option<Saving>, String> {
    let alone = ALONE.lock().unwrap_or_else(PoisonError::into_inner);
    match support::mount_or_decide("g1", &["--experimental-in-memory-writes"]) {
        Ok(mount) => {
            println!("mounted G1 through FUSE");
            Ok(Some(Saving {
                mount,
                _alone: alone,
            }))
        }
        Err(MountOutcome::Skip(reason)) => {
            println!("skipping: {reason}");
            Ok(None)
        }
        Err(MountOutcome::Fail(reason)) => Err(reason),
    }
}

/// What the fixture holds for `name`.
fn original(name: &str) -> Vec<u8> {
    FixtureTree::new()
        .content_files()
        .into_iter()
        .find(|file| file.path == format!("/{name}").as_bytes())
        .map(|file| file.bytes.to_vec())
        .unwrap_or_default()
}

/// Make `bytes` the whole of what `file` holds, without saving it.
fn stage(file: &File, bytes: &[u8]) -> Result<(), String> {
    file.set_len(0)
        .and_then(|()| file.write_all_at(bytes, 0))
        .map_err(|e| format!("staging: {e}"))
}

/// The errno `call` failed with, or `None` when it succeeded.
fn errno<T>(call: io::Result<T>) -> Option<i32> {
    call.err()
        .map(|error| error.raw_os_error().unwrap_or_default())
}

/// The string member `key` of `json`.
fn member(json: &str, key: &str) -> Result<String, String> {
    json.split_once(&format!("\"{key}\":\""))
        .and_then(|(_, rest)| rest.split_once('"'))
        .map(|(value, _)| value.to_owned())
        .ok_or_else(|| format!("no string {key} in {json}"))
}

/// The digest Echo's contract gives `bytes`.
fn digest(bytes: &[u8]) -> String {
    FileContentDigest::for_bytes(bytes).to_string()
}

/// `names` as a listing gives them.
fn names(names: &[&str]) -> BTreeSet<String> {
    names.iter().map(|name| (*name).to_owned()).collect()
}

/// Golden: a save on a stale basis is refused, and what the writer read and
/// what it proposed are both there after its handle is closed.
#[test]
fn a_refused_save_is_readable_after_its_handle_is_closed() -> Result<(), String> {
    let Some(mount) = saving()? else {
        return Ok(());
    };
    assert_eq!(mount.listed("")?, names(&["last", "index"]));
    let missing = fs::metadata(mount.kept("000"));
    assert_eq!(errno(missing), Some(libc::ENOENT));
    let writer = mount.writer(README)?;
    let basis = {
        mount.commit(README, b"the first writer's\n")?;
        member(&mount.text("last")?, "previous_basis")?
    };
    stage(&writer, b"the second writer's\n")?;
    assert_eq!(errno(writer.sync_all()), Some(libc::ESTALE));
    assert_eq!(mount.used()?, (1, 0), "kept before fsync returned");
    drop(writer);

    assert_eq!(mount.listed("")?, names(&["last", "index", "000"]));
    assert_eq!(
        mount.listed("000")?,
        names(&["original", "proposed", "receipt"])
    );
    assert_eq!(mount.read_kept("000/original")?, original(README));
    assert_eq!(mount.read_kept("000/proposed")?, b"the second writer's\n");
    let length = fs::metadata(mount.kept("000/proposed")).map_err(|e| e.to_string())?;
    assert_eq!(length.len(), 20);

    let (receipt, last) = (mount.text("000/receipt")?, mount.text("last")?);
    assert_eq!(member(&receipt, "disposition")?, "Obstructed");
    assert_eq!(member(&receipt, "obstruction")?, "StaleBasis");
    assert_eq!(member(&receipt, "previous_basis")?, basis);
    assert_eq!(member(&receipt, "path")?, "/README.md");
    assert_eq!(member(&receipt, "submitted_by")?, "fsync");
    assert_eq!(member(&last, "record")?, "/.warp/intents/000");
    assert_eq!(mount.wait_until_used((1, 0)), Ok(()));
    Ok(())
}

/// The three files of a slot and the index are about one operation. A
/// descriptor opened on a record goes on reading it while others are made.
#[test]
fn a_slot_names_one_operation_and_never_changes() -> Result<(), String> {
    let Some(mount) = saving()? else {
        return Ok(());
    };
    let refuse = |name: &str, bytes: &[u8]| {
        let writer = mount.writer(name)?;
        mount.commit(name, &[b"before ", bytes].concat())?;
        stage(&writer, bytes)?;
        assert_eq!(errno(writer.sync_all()), Some(libc::ESTALE));
        member(&mount.text("last")?, "operation_id")
    };
    let first = refuse(README, b"one\n")?;
    let mut held = File::open(mount.kept("000/proposed")).map_err(|e| e.to_string())?;
    let read_before = original(PACKAGE);
    let second = refuse(PACKAGE, b"two\n")?;
    assert_ne!(first, second);

    for (slot, operation, original, proposed) in [
        ("000", &first, original(README), b"one\n"),
        ("001", &second, read_before, b"two\n"),
    ] {
        let receipt = mount.text(&format!("{slot}/receipt"))?;
        assert_eq!(&member(&receipt, "operation_id")?, operation);
        assert_eq!(member(&receipt, "input_digest")?, digest(proposed));
        assert_eq!(member(&receipt, "original_digest")?, digest(&original));
        assert_eq!(mount.read_kept(&format!("{slot}/original"))?, original);
        assert_eq!(mount.read_kept(&format!("{slot}/proposed"))?, proposed);
        let entry = format!("{{\"slot\":\"{slot}\",\"operation_id\":\"{operation}\"");
        assert!(mount.text("index")?.contains(&entry));
    }
    let mut read = Vec::new();
    held.read_to_end(&mut read).map_err(|e| e.to_string())?;
    assert_eq!(read, b"one\n");
    Ok(())
}

/// The owner's probe, taken to its end. A shell's early `close()` saves an
/// empty file, another writer saves, and the shell's content is refused when
/// it is closed. The shell may exit with success. The record is there.
#[test]
fn what_a_shell_lost_without_a_word_is_in_the_record() -> Result<(), String> {
    for shell in ["bash", "dash"] {
        let Some(mount) = saving()? else {
            return Ok(());
        };
        let fifo = std::env::temp_dir().join(format!(
            "warp-drive-recovery-fifo-{}-{shell}",
            std::process::id()
        ));
        let made = Command::new("mkfifo").arg(&fifo).status();
        assert!(made.is_ok_and(|status| status.success()));
        let mut child = Command::new(shell)
            .args([
                "-c",
                r#"{ read -r line < "$FIFO"; echo "$line"; } > "$FILE""#,
            ])
            .env("FILE", mount.path(README))
            .env("FIFO", &fifo)
            .spawn()
            .map_err(|e| format!("{shell}: {e}"))?;
        let deadline = Instant::now() + PATIENCE;
        while mount.stat("proposal_count")? == 0 && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(5));
        }
        let truncated = member(&mount.text("last")?, "updated_basis")?;
        mount.commit(README, b"the rival's\n")?;
        fs::write(&fifo, b"what the shell wrote\n").map_err(|e| e.to_string())?;
        let status = child.wait().map_err(|e| e.to_string())?;
        fs::remove_file(&fifo).map_err(|e| e.to_string())?;

        assert_eq!(status.code(), Some(0), "{shell} heard of no failure");
        assert_eq!(mount.wait_until_used((1, 0)), Ok(()));
        assert_eq!(mount.read_kept("000/original")?, b"");
        assert_eq!(mount.read_kept("000/proposed")?, b"what the shell wrote\n");
        let receipt = mount.text("000/receipt")?;
        assert_eq!(member(&receipt, "previous_basis")?, truncated);
        assert_eq!(member(&receipt, "obstruction")?, "StaleBasis");
        assert_eq!(member(&receipt, "submitted_by")?, "flush");
    }
    Ok(())
}

/// Room is reserved by the first change and given back by the save. A
/// change that is never saved holds it until the handle is gone.
#[test]
fn a_save_gives_back_the_room_its_change_reserved() -> Result<(), String> {
    let Some(mount) = saving()? else {
        return Ok(());
    };
    let writer = mount.writer(README)?;
    assert_eq!(mount.used()?, (0, 0));
    assert!(writer.write_at(b"changed", 0).is_ok());
    assert_eq!(mount.used()?, (0, 1));
    assert!(mount.stat("recovery_bytes")? > 16 * 1024 * 1024);
    assert_eq!(errno(writer.sync_all()), None);
    assert_eq!(mount.used()?, (0, 0));
    assert_eq!(mount.stat("recovery_bytes")?, 0);
    let emptied = mount
        .open(README, libc::O_TRUNC)
        .map_err(|e| e.to_string())?;
    assert_eq!(mount.used()?, (0, 1));
    drop(emptied);
    mount.wait_until_used((0, 0))
}

/// Fill every slot but one with refused saves.
fn fill_all_but_one(mount: &Saving) -> Result<(), String> {
    let stale: Vec<File> = (1..RECOVERY_SLOTS)
        .map(|_| mount.writer(README))
        .collect::<Result<_, _>>()?;
    mount.commit(README, b"admitted\n")?;
    for writer in stale {
        assert!(writer.write_at(b"refused", 0).is_ok());
        assert_eq!(errno(writer.sync_all()), Some(libc::ESTALE));
    }
    Ok(())
}

/// Past the bound a change is refused, by each call that can make one, and
/// nothing is staged or lost. Nothing in the mount frees a slot.
#[test]
fn a_change_past_the_bound_is_refused_with_enospc_and_stages_nothing() -> Result<(), String> {
    let Some(mount) = saving()? else {
        return Ok(());
    };
    fill_all_but_one(&mount)?;
    let last_one = mount.writer(PACKAGE)?;
    let refused = mount.writer(README)?;
    assert!(last_one.write_at(b"room", 0).is_ok());
    let full = (
        u64::try_from(RECOVERY_SLOTS - 1).map_err(|e| e.to_string())?,
        1,
    );
    assert_eq!(mount.used()?, full);

    assert_eq!(errno(refused.write_at(b"x", 0)), Some(libc::ENOSPC));
    assert_eq!(errno(refused.set_len(0)), Some(libc::ENOSPC));
    let truncating = mount.open(README, libc::O_TRUNC);
    assert_eq!(errno(truncating), Some(libc::ENOSPC));
    let mut held = Vec::new();
    (&refused)
        .read_to_end(&mut held)
        .map_err(|e| e.to_string())?;
    assert_eq!(held, b"admitted\n");
    assert_eq!(errno(refused.sync_all()), None, "nothing was staged");
    assert_eq!(
        fs::read(mount.path(README)).map_err(|e| e.to_string())?,
        b"admitted\n"
    );
    assert_eq!(mount.used()?, full);

    let unlinked = fs::remove_file(mount.kept("000/proposed"));
    assert!(unlinked.is_err());
    assert!(fs::remove_dir_all(mount.kept("000")).is_err());
    assert_eq!(mount.used()?, full);

    // A save gives its room back, and the refused writer can go on.
    assert_eq!(errno(last_one.sync_all()), None);
    assert!(refused.write_at(b"x", 0).is_ok());
    Ok(())
}

/// Several writers stage at once with room for one record. One is taken.
/// It is then refused, and it has its record.
#[test]
fn one_of_several_racing_writers_gets_the_last_room() -> Result<(), String> {
    const RACERS: usize = 8;
    let Some(mount) = saving()? else {
        return Ok(());
    };
    fill_all_but_one(&mount)?;
    let racers: Vec<File> = (0..RACERS)
        .map(|_| mount.writer(PACKAGE))
        .collect::<Result<_, _>>()?;
    let start = Barrier::new(RACERS);
    let answers: Vec<Option<i32>> = thread::scope(|scope| {
        let threads: Vec<_> = racers
            .iter()
            .map(|racer| {
                scope.spawn(|| {
                    start.wait();
                    errno(racer.write_at(b"raced", 0))
                })
            })
            .collect();
        threads
            .into_iter()
            .filter_map(|thread| thread.join().ok())
            .collect()
    });

    let taken: Vec<_> = racers
        .iter()
        .zip(&answers)
        .filter(|(_, answer)| answer.is_none())
        .map(|(racer, _)| racer)
        .collect();
    assert_eq!(taken.len(), 1, "{answers:?}");
    let full = answers.iter().filter(|a| **a == Some(libc::ENOSPC)).count();
    assert_eq!(full, RACERS - 1, "{answers:?}");
    assert_eq!(errno(taken[0].sync_all()), None);
    Ok(())
}

/// Every accepted change that is then refused has its record, up to the
/// last slot.
#[test]
fn every_accepted_change_has_its_record_up_to_the_last_slot() -> Result<(), String> {
    let Some(mount) = saving()? else {
        return Ok(());
    };
    fill_all_but_one(&mount)?;
    let writer = mount.writer(PACKAGE)?;
    // The save that makes the writer stale needs the last room too, and
    // gives it back.
    mount.commit(PACKAGE, b"admitted\n")?;
    assert!(writer.write_at(b"refused", 0).is_ok());
    assert_eq!(errno(writer.sync_all()), Some(libc::ESTALE));

    let slots = u64::try_from(RECOVERY_SLOTS).map_err(|e| e.to_string())?;
    assert_eq!(mount.used()?, (slots, 0));
    assert_eq!(mount.listed("")?.len(), RECOVERY_SLOTS + 2);
    let last = format!("{:03}/proposed", RECOVERY_SLOTS - 1);
    assert!(mount.read_kept(&last)?.starts_with(b"refused"));
    Ok(())
}

/// A directory handle that was open before a record was made lists it when
/// it is read from the start again. The kernel keeps no listing.
#[test]
fn a_new_record_appears_in_a_listing_and_by_name() -> Result<(), String> {
    let Some(mount) = saving()? else {
        return Ok(());
    };
    for slot in 0..3 {
        let name = format!("{slot:03}");
        assert!(!mount.listed("")?.contains(&name));
        assert_eq!(
            errno(File::open(mount.kept(&name).join("receipt"))),
            Some(libc::ENOENT)
        );
        let writer = mount.writer(README)?;
        mount.commit(README, format!("admitted {slot}\n").as_bytes())?;
        assert!(writer.write_at(b"refused", 0).is_ok());
        assert_eq!(errno(writer.sync_all()), Some(libc::ESTALE));
        assert!(mount.listed("")?.contains(&name));
        assert!(File::open(mount.kept(&name).join("receipt")).is_ok());
    }
    Ok(())
}

/// A record of a refused save of the most bytes a handle holds is whole.
#[test]
fn a_record_of_sixteen_mebibytes_is_read_back_whole() -> Result<(), String> {
    const LENGTH: usize = 16 * 1024 * 1024;
    let Some(mount) = saving()? else {
        return Ok(());
    };
    let writer = mount.writer(README)?;
    mount.commit(README, b"admitted\n")?;
    let bytes: Vec<u8> = (0..LENGTH).map(|at| (at % 251) as u8).collect();
    stage(&writer, &bytes)?;
    assert_eq!(errno(writer.sync_all()), Some(libc::ESTALE));

    let kept = mount.read_kept("000/proposed")?;
    assert_eq!(kept.len(), LENGTH);
    assert!(kept == bytes, "the record differs from what was proposed");
    Ok(())
}

/// Mount, have one save refused when `refuse` is set,
/// unmount, and give what the process of the mount printed.
fn printed_by_a_mount(refuse: bool) -> Result<Option<String>, String> {
    // Decides whether this environment can mount at all.
    let Some(alone) = saving()? else {
        return Ok(None);
    };
    let directory = std::env::temp_dir().join(format!(
        "warp-drive-recovery-unmount-{}-{refuse}",
        std::process::id()
    ));
    fs::create_dir_all(&directory).map_err(|e| e.to_string())?;
    let child = Command::new("timeout")
        .arg("30")
        .arg(env!("CARGO_BIN_EXE_warp-drive-fuse"))
        .arg("--experimental-in-memory-writes")
        .arg("--mount")
        .arg(&directory)
        .env_remove("RUST_LOG")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| e.to_string())?;
    let file = directory.join(README);
    let deadline = Instant::now() + PATIENCE;
    while !file.exists() && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(5));
    }
    if refuse {
        let open = || OpenOptions::new().read(true).write(true).open(&file);
        let (first, second) = (open(), open());
        let (first, second) = (
            first.map_err(|e| e.to_string())?,
            second.map_err(|e| e.to_string())?,
        );
        stage(&first, b"admitted\n")?;
        stage(&second, b"refused\n")?;
        assert_eq!(errno(first.sync_all()), None);
        assert_eq!(errno(second.sync_all()), Some(libc::ESTALE));
    }
    let unmounted = Command::new("fusermount3")
        .arg("-u")
        .arg(&directory)
        .status();
    assert!(unmounted.is_ok_and(|status| status.success()));
    let output = child.wait_with_output().map_err(|e| e.to_string())?;
    fs::remove_dir(&directory).map_err(|e| e.to_string())?;
    drop(alone);
    assert!(output.status.success(), "{output:?}");
    let printed = [output.stdout, output.stderr].concat();
    Ok(Some(String::from_utf8_lossy(&printed).into_owned()))
}

/// Unmounting destroys the records, and the process says how many without
/// being asked to log anything. With no record it says nothing.
#[test]
fn an_unmount_prints_how_many_records_it_destroyed() -> Result<(), String> {
    let Some(printed) = printed_by_a_mount(true)? else {
        return Ok(());
    };
    assert!(
        printed.contains("the unmount destroyed 1 recovery record(s) and 0 unsaved change(s)"),
        "{printed}"
    );
    assert_eq!(printed_by_a_mount(false)?.as_deref(), Some(""));
    Ok(())
}
