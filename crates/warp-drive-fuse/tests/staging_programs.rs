// SPDX-License-Identifier: Apache-2.0
// © James Ross Ω FLYING•ROBOTS <https://github.com/flyingrobots>

//! What programs meet on a mount started with the experimental staging
//! capability, where the kernel knows one file by a different node for each
//! open.
//!
//! `staging.rs` asserts that one open's unsaved change stays its own. This
//! file asserts what keeping it so does to the things a program expects of
//! one file: one inode number, locks that exclude, descriptors that can be
//! duplicated, inherited and reopened, and a mount that does not grow. It
//! runs `cp`, Git, Vim and `flock` and looks at what they report.
//!
//! Nothing is saved on these mounts, so a program that writes is told `EIO`.
//! Some programs also need calls the mount refuses for reasons that have
//! nothing to do with nodes, such as creating a file. Each such test says
//! which of the two it shows.
//!
//! Linux only. It requires a real FUSE mount, and skips or fails without one
//! exactly as `mount_smoke.rs` does. A program that is not installed is
//! treated the same way.

#![cfg(target_os = "linux")]
#![allow(
    clippy::print_stdout,
    reason = "printing what a program reported, or why a test skipped, so a skip is never mistaken for a pass"
)]

mod support;

use std::env;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Seek, SeekFrom, Write};
use std::os::fd::AsRawFd;
use std::os::unix::fs::{FileExt, MetadataExt};
use std::path::PathBuf;
use std::process::{Command, Output, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use nix::fcntl::{FcntlArg, fcntl};
use rustix::fs::{AtFlags, FlockOperation, StatxFlags, fcntl_lock, flock};
use support::{MountGuard, MountOutcome};
use warp_drive_core::FixtureTree;

/// The arguments that start a mount with the staging capability.
const STAGING: [&str; 2] = ["--writable", "--experimental-staging-saves-nothing"];

/// The content file most tests use.
const README: &str = "README.md";

/// More nodes than a mount with nothing open is ever seen to keep, and far
/// fewer than the lookups the tests make.
const FEW_NODES: u64 = 40;

/// A mount with the staging capability, or `None` after printing why this
/// environment skips it.
fn staging() -> Result<Option<MountGuard>, String> {
    match support::mount_or_decide("g1", &STAGING) {
        Ok(guard) => Ok(Some(guard)),
        Err(MountOutcome::Skip(reason)) => {
            println!("skipping: {reason}");
            Ok(None)
        }
        Err(MountOutcome::Fail(reason)) => Err(reason),
    }
}

/// Where `name` is under the mount.
fn path_of(guard: &MountGuard, name: &str) -> PathBuf {
    guard.path().join(name)
}

/// The bytes the fixture defines for the content file `name`, which are its
/// saved bytes for a whole test.
fn saved(name: &str) -> Result<Vec<u8>, String> {
    let path = format!("/{name}");
    FixtureTree::new()
        .content_files()
        .into_iter()
        .find(|file| file.path == path.as_bytes())
        .map(|file| file.bytes.to_vec())
        .ok_or_else(|| format!("the fixture has no content file {path}"))
}

/// Open `path` for reading and writing.
fn open_to_write(path: &PathBuf) -> Result<File, String> {
    OpenOptions::new()
        .read(true)
        .write(true)
        .open(path)
        .map_err(|e| format!("open of {} for writing failed: {e}", path.display()))
}

/// The path that names an open descriptor of this process.
fn descriptor_path(file: &File) -> PathBuf {
    PathBuf::from(format!("/proc/self/fd/{}", file.as_raw_fd()))
}

/// The first `length` bytes `file` reads, by one `read()` that leaves its
/// position alone.
fn first_bytes(file: &File, length: usize) -> Result<Vec<u8>, String> {
    let mut bytes = vec![0; length];
    let read = file
        .read_at(&mut bytes, 0)
        .map_err(|e| format!("read failed: {e}"))?;
    bytes.truncate(read);
    Ok(bytes)
}

/// Run `command` to its end and print what it said. `None` means the program
/// is not installed and this environment may skip it.
fn run(command: &mut Command) -> Result<Option<Output>, String> {
    let program = command.get_program().to_string_lossy().into_owned();
    match command.stdin(Stdio::null()).output() {
        Ok(output) => {
            println!(
                "{program}: {}\n  out: {}\n  err: {}",
                output.status,
                String::from_utf8_lossy(&output.stdout).trim_end(),
                String::from_utf8_lossy(&output.stderr).trim_end()
            );
            Ok(Some(output))
        }
        Err(error)
            if error.kind() == io::ErrorKind::NotFound
                && env::var_os("WARP_DRIVE_REQUIRE_FUSE").is_none() =>
        {
            println!("skipping: {program} is not installed");
            Ok(None)
        }
        Err(error) => Err(format!("{program} did not start: {error}")),
    }
}

/// A new directory outside the mount, for what a program keeps beside the
/// file it works on. It is left for the system to clear with its temporary
/// files.
fn outside_the_mount(name: &str) -> Result<PathBuf, String> {
    static SEQUENCE: AtomicU64 = AtomicU64::new(0);
    let sequence = SEQUENCE.fetch_add(1, Ordering::Relaxed);
    let directory = env::temp_dir().join(format!(
        "warp-drive-outside-{}-{sequence}-{name}",
        std::process::id()
    ));
    fs::create_dir_all(&directory)
        .map_err(|e| format!("could not create {}: {e}", directory.display()))?;
    Ok(directory)
}

/// The value of counter `key` in `/.warp/stats` now.
fn counted(guard: &MountGuard, key: &str) -> Result<u64, String> {
    let snapshot = fs::read_to_string(guard.path().join(".warp/stats"))
        .map_err(|e| format!("reading the stats failed: {e}"))?;
    let (_, rest) = snapshot
        .split_once(&format!("\"{key}\":"))
        .ok_or_else(|| format!("no {key} in {snapshot}"))?;
    rest.trim_start()
        .chars()
        .take_while(char::is_ascii_digit)
        .collect::<String>()
        .parse()
        .map_err(|e| format!("{key} is not a number in {snapshot}: {e}"))
}

// ── Identity ────────────────────────────────────────────────────────────

/// Every way of asking gives one file one inode number, although the kernel
/// has a node for each open, and another file has another number.
#[test]
fn every_open_and_every_stat_of_one_file_report_one_inode_number() -> Result<(), String> {
    let Some(guard) = staging()? else {
        return Ok(());
    };
    let path = path_of(&guard, README);
    let number = |file: &File| file.metadata().map(|m| m.ino()).map_err(|e| e.to_string());
    let of_path = || {
        fs::metadata(&path)
            .map(|m| m.ino())
            .map_err(|e| e.to_string())
    };

    let first = open_to_write(&path)?;
    let second = open_to_write(&path)?;
    first.set_len(3).map_err(|e| format!("ftruncate: {e}"))?;
    let numbers = [number(&first)?, number(&second)?, of_path()?, of_path()?];
    let other = fs::metadata(path_of(&guard, "package.json")).map_err(|e| e.to_string())?;

    println!(
        "INODE NUMBERS: {numbers:?}, and another file {}",
        other.ino()
    );
    assert_eq!(numbers, [numbers[0]; 4]);
    assert_ne!(other.ino(), numbers[0]);
    Ok(())
}

/// `cp` compares inode numbers to see that its source is its target. It says
/// so and writes nothing.
#[test]
fn cp_sees_that_a_file_is_being_copied_onto_itself() -> Result<(), String> {
    let Some(guard) = staging()? else {
        return Ok(());
    };
    let path = path_of(&guard, README);

    let Some(copy) = run(Command::new("cp").arg(&path).arg(&path))? else {
        return Ok(());
    };

    assert!(!copy.status.success());
    assert!(String::from_utf8_lossy(&copy.stderr).contains("are the same file"));
    assert_eq!(counted(&guard, "write_count")?, 0);
    Ok(())
}

/// `cp` also compares the file it looked up with the one it opened, and
/// skips a file that seems to have been replaced in between. It copies a file
/// out of the mount whole. A copy onto a file of the mount is written and
/// then reported as failed, because nothing is saved.
#[test]
fn cp_copies_a_file_out_and_reports_that_a_copy_in_was_not_saved() -> Result<(), String> {
    let Some(guard) = staging()? else {
        return Ok(());
    };
    let outside = outside_the_mount("cp")?;
    let copied = outside.join("copy");

    let Some(out) = run(Command::new("cp").arg(path_of(&guard, README)).arg(&copied))? else {
        return Ok(());
    };
    let arrived = fs::read(&copied).map_err(|e| format!("the copy is not there: {e}"))?;
    let Some(back) = run(Command::new("cp")
        .arg(&copied)
        .arg(path_of(&guard, "package.json")))?
    else {
        return Ok(());
    };

    assert!(out.status.success());
    assert_eq!(arrived, saved(README)?);
    assert!(!back.status.success());
    assert!(String::from_utf8_lossy(&back.stderr).contains("failed to close"));
    assert_eq!(
        fs::read(path_of(&guard, "package.json")).ok(),
        Some(saved("package.json")?)
    );
    Ok(())
}

/// Git keeps the inode number of each file it added, and takes a different
/// one as a sign that the file changed. `diff-files` reports that sign
/// without reading the file, so it shows a phantom change where `status`
/// would hide one. Neither reports any, also while another open holds an
/// unsaved change. The repository itself is outside the mount, because a
/// file cannot be created on it.
#[test]
fn git_reports_no_change_to_files_nobody_saved() -> Result<(), String> {
    let Some(guard) = staging()? else {
        return Ok(());
    };
    let outside = outside_the_mount("git")?;
    let git = |arguments: &[&str]| {
        run(Command::new("git")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("HOME", &outside)
            .current_dir(guard.path())
            .arg("--git-dir")
            .arg(outside.join("repository"))
            .arg("--work-tree")
            .arg(guard.path())
            .args([
                "-c",
                "user.name=test",
                "-c",
                "user.email=test@example.invalid",
            ])
            .args(arguments))
    };
    for arguments in [
        &["init", "-q"][..],
        &["add", README, "package.json", "src"],
        &["commit", "-q", "-m", "fixture"],
    ] {
        let Some(done) = git(arguments)? else {
            return Ok(());
        };
        assert!(done.status.success(), "git {arguments:?}");
    }

    let writer = open_to_write(&path_of(&guard, README))?;
    for staged in [false, true] {
        if staged {
            writer
                .write_all_at(b"an unsaved change", 0)
                .and_then(|()| writer.set_len(17))
                .map_err(|e| format!("staging failed: {e}"))?;
        }
        for arguments in [
            &["diff-files", "--name-only"][..],
            &["diff", "--stat"],
            &["status", "--porcelain", "--untracked-files=no"],
        ] {
            let Some(asked) = git(arguments)? else {
                return Ok(());
            };
            assert!(asked.status.success(), "git {arguments:?}");
            assert!(
                asked.stdout.is_empty(),
                "git {arguments:?}, staged: {staged}"
            );
        }
    }
    Ok(())
}

// ── An editor ───────────────────────────────────────────────────────────

/// Vim, reading no configuration, run on `README` with `commands`.
fn vim(guard: &MountGuard, commands: &[&str]) -> Result<Option<Output>, String> {
    let mut command = Command::new("vim");
    command.args(["-n", "-V1", "-es", "-u", "NONE", "-i", "NONE", "-N"]);
    for one in commands {
        command.args(["-c", one]);
    }
    run(command.arg(path_of(guard, README)))
}

/// Vim checks after writing that the file is still the one it opened. It
/// finds that it is, and then learns from `close()` that its save failed,
/// says so and exits with an error. The file is unchanged. That is so
/// whether or not Vim is set to make a backup first.
#[test]
fn vim_is_told_that_its_save_failed_and_not_that_the_file_was_replaced() -> Result<(), String> {
    for backup in ["set writebackup", "set nobackup nowritebackup"] {
        let Some(guard) = staging()? else {
            return Ok(());
        };

        let Some(edited) = vim(&guard, &[backup, "%s/WARP/WOOP/", "w", "q!"])? else {
            return Ok(());
        };

        let said = String::from_utf8_lossy(&edited.stderr);
        assert!(!edited.status.success(), "{backup}");
        assert!(
            said.contains("Close failed") || said.contains("Fsync failed"),
            "{backup}: {said}"
        );
        assert!(
            !said.contains("File changed while writing"),
            "{backup}: {said}"
        );
        assert_eq!(fs::read(path_of(&guard, README)).ok(), Some(saved(README)?));
    }
    Ok(())
}

/// Whether Vim, with `path` open in a buffer, finds the file changed after
/// `change` ran. `None` without Vim.
///
/// Vim says when it has read the file and waits to be told that the change
/// was made, so the change always falls between its two looks at the file.
fn vim_notices<T>(
    path: &PathBuf,
    change: impl FnOnce() -> Result<T, String>,
) -> Result<Option<bool>, String> {
    let beside = outside_the_mount("vim")?;
    let (ready, go) = (beside.join("ready"), beside.join("go"));
    let commands = [
        "let seen = 0".to_owned(),
        "autocmd FileChangedShell * let seen = 1".to_owned(),
        format!("call writefile([], '{}')", ready.display()),
        format!(
            "while !filereadable('{}') | sleep 10m | endwhile",
            go.display()
        ),
        "checktime".to_owned(),
        "if seen | cquit | endif".to_owned(),
        "q!".to_owned(),
    ];
    let mut command = Command::new("vim");
    command.args(["-n", "-es", "-u", "NONE", "-i", "NONE", "-N"]);
    for one in &commands {
        command.args(["-c", one]);
    }
    command.arg(path);
    thread::scope(|scope| {
        let asked = scope.spawn(move || run(&mut command));
        let deadline = Instant::now() + Duration::from_secs(10);
        while !ready.exists() && !asked.is_finished() && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(5));
        }
        // Vim is let go either way, so that the scope can end.
        let changed = if ready.exists() {
            change()
        } else {
            Err("Vim did not say within ten seconds that it had read the file".to_owned())
        };
        fs::write(&go, b"").map_err(|e| format!("go: {e}"))?;
        let finished = asked.join().map_err(|_| "the Vim thread panicked")??;
        let Some(finished) = finished else {
            return Ok(None);
        };
        drop(changed?);
        Ok(Some(!finished.status.success()))
    })
}

/// Vim watches for changes made outside it. An unsaved truncation in another
/// open is not one, and Vim does not find it. It does find a change to an
/// ordinary file made at the same moment, so it was looking.
#[test]
fn vim_does_not_take_another_opens_unsaved_change_for_an_outside_one() -> Result<(), String> {
    let Some(guard) = staging()? else {
        return Ok(());
    };
    let ordinary = outside_the_mount("ordinary")?.join("file");
    fs::write(&ordinary, b"before\n").map_err(|e| format!("write: {e}"))?;

    let outside = vim_notices(&ordinary, || {
        fs::write(&ordinary, b"after, and longer\n").map_err(|e| format!("write: {e}"))
    })?;
    let staged = vim_notices(&path_of(&guard, README), || {
        let writer = open_to_write(&path_of(&guard, README))?;
        writer.set_len(3).map_err(|e| format!("ftruncate: {e}"))?;
        Ok(writer)
    })?;

    println!("VIM noticed: ordinary {outside:?}, staged {staged:?}");
    if outside.is_some() {
        assert_eq!((outside, staged), (Some(true), Some(false)));
    }
    Ok(())
}

// ── Locks ───────────────────────────────────────────────────────────────

/// Try `attempt` until it gives `wanted`, for at most five seconds, and
/// return what it gave last.
///
/// For what follows from closing an open. An open lasts until its last
/// descriptor is closed, and a process another test is starting holds a copy
/// of every descriptor of this one until it runs its program. So a lock can
/// outlive the `close()` here by a moment. It does on any Linux filesystem:
/// measured on 2026-12-22, a lock on tmpfs outlived its close the same way
/// while other threads started processes. With none starting, no lock on the
/// mount or on tmpfs outlived any of 2000 closes.
fn once_closed<T: PartialEq>(wanted: &T, attempt: impl Fn() -> T) -> T {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let got = attempt();
        if got == *wanted || Instant::now() >= deadline {
            return got;
        }
        thread::sleep(Duration::from_millis(5));
    }
}

/// Two opens of one file cannot both hold an exclusive `flock()`, although
/// each has a node of its own. The second gets it when the first is closed.
#[test]
fn an_exclusive_flock_excludes_another_open_until_it_is_closed() -> Result<(), String> {
    let Some(guard) = staging()? else {
        return Ok(());
    };
    let path = path_of(&guard, README);
    let (first, second) = (open_to_write(&path)?, open_to_write(&path)?);
    let other_file = open_to_write(&path_of(&guard, "package.json"))?;
    let exclusive = FlockOperation::NonBlockingLockExclusive;

    assert_eq!(flock(&first, exclusive), Ok(()));
    assert_eq!(flock(&second, exclusive), Err(rustix::io::Errno::AGAIN));
    assert_eq!(
        flock(&second, FlockOperation::NonBlockingLockShared),
        Err(rustix::io::Errno::AGAIN)
    );
    assert_eq!(flock(&other_file, exclusive), Ok(()));
    drop(first);

    assert_eq!(once_closed(&Ok(()), || flock(&second, exclusive)), Ok(()));
    Ok(())
}

/// The same between processes, with the `flock` program.
#[test]
fn the_flock_program_keeps_a_second_process_out() -> Result<(), String> {
    let Some(guard) = staging()? else {
        return Ok(());
    };
    let path = path_of(&guard, README);
    let holder = open_to_write(&path)?;
    let try_lock = || run(Command::new("flock").arg("-n").arg(&path).arg("true"));

    flock(&holder, FlockOperation::LockExclusive).map_err(|e| format!("flock: {e}"))?;
    let Some(beside) = try_lock()? else {
        return Ok(());
    };
    flock(&holder, FlockOperation::Unlock).map_err(|e| format!("unlock: {e}"))?;
    let Some(after) = try_lock()? else {
        return Ok(());
    };

    assert_eq!(beside.status.code(), Some(1));
    assert!(after.status.success());
    Ok(())
}

/// A lock belongs to the open and not to a descriptor of it. A duplicate can
/// ask for the lock the original holds, and it is held until both are
/// closed.
#[test]
fn a_duplicate_shares_its_originals_lock() -> Result<(), String> {
    let Some(guard) = staging()? else {
        return Ok(());
    };
    let path = path_of(&guard, README);
    let (original, other) = (open_to_write(&path)?, open_to_write(&path)?);
    let duplicate = original.try_clone().map_err(|e| format!("dup: {e}"))?;
    let exclusive = FlockOperation::NonBlockingLockExclusive;

    assert_eq!(flock(&original, exclusive), Ok(()));
    assert_eq!(flock(&duplicate, exclusive), Ok(()));
    drop(original);
    assert_eq!(flock(&other, exclusive), Err(rustix::io::Errno::AGAIN));
    drop(duplicate);
    assert_eq!(once_closed(&Ok(()), || flock(&other, exclusive)), Ok(()));
    Ok(())
}

/// A lock that is free is given to a caller willing to wait. One that is
/// held is refused with `ENOLCK`: the mount cannot let a caller wait, because
/// nothing could then interrupt the wait. It never says the lock was given.
#[test]
fn a_caller_that_would_have_to_wait_for_a_lock_is_refused() -> Result<(), String> {
    let Some(guard) = staging()? else {
        return Ok(());
    };
    let path = path_of(&guard, README);
    let (first, second) = (open_to_write(&path)?, open_to_write(&path)?);

    assert_eq!(flock(&first, FlockOperation::LockExclusive), Ok(()));
    assert_eq!(
        flock(&second, FlockOperation::LockExclusive),
        Err(rustix::io::Errno::NOLCK)
    );
    assert_eq!(
        flock(&first, FlockOperation::NonBlockingLockExclusive),
        Ok(()),
        "the holder still holds it"
    );
    Ok(())
}

/// A process gives up its `fcntl()` locks on a file when it closes any
/// descriptor of the file, here one from another open with another node.
///
/// Before that the lock keeps out a `flock()` of the same process. On an
/// ordinary Linux filesystem the two kinds ignore each other. `fuser` does
/// not say which kind a request is, so the mount makes them exclude.
#[test]
fn an_fcntl_lock_excludes_a_flock_and_ends_when_the_process_closes_the_file() -> Result<(), String>
{
    let Some(guard) = staging()? else {
        return Ok(());
    };
    let path = path_of(&guard, README);
    let (holder, asking) = (open_to_write(&path)?, open_to_write(&path)?);
    let another = open_to_write(&path)?;
    let exclusive = FlockOperation::NonBlockingLockExclusive;

    assert_eq!(fcntl_lock(&holder, exclusive), Ok(()));
    assert_eq!(flock(&asking, exclusive), Err(rustix::io::Errno::AGAIN));
    drop(another);

    assert_eq!(flock(&asking, exclusive), Ok(()));
    Ok(())
}

/// A lock of an open file description covers the bytes it names, is
/// reported to a caller that asks, and ends with its open.
#[test]
fn a_range_lock_of_an_open_excludes_only_its_range_and_ends_with_the_open() -> Result<(), String> {
    let Some(guard) = staging()? else {
        return Ok(());
    };
    let path = path_of(&guard, README);
    let (holder, asking) = (open_to_write(&path)?, open_to_write(&path)?);
    let range = |start, length| libc::flock {
        l_type: libc::F_WRLCK as libc::c_short,
        l_whence: libc::SEEK_SET as libc::c_short,
        l_start: start,
        l_len: length,
        l_pid: 0,
    };
    let take = |file: &File, start, length| {
        fcntl(file, FcntlArg::F_OFD_SETLK(&range(start, length))).map(drop)
    };

    assert_eq!(take(&holder, 10, 10), Ok(()));
    assert_eq!(take(&asking, 0, 10), Ok(()));
    assert_eq!(take(&asking, 19, 1), Err(nix::errno::Errno::EAGAIN));
    let mut asked = range(0, 100);
    fcntl(&asking, FcntlArg::F_OFD_GETLK(&mut asked)).map_err(|e| format!("getlk: {e}"))?;
    assert_eq!((asked.l_start, asked.l_len), (10, 10));
    drop(holder);

    assert_eq!(once_closed(&Ok(()), || take(&asking, 0, 100)), Ok(()));
    Ok(())
}

/// A lock of an open file description ends with that open, also when another
/// open shares its node. The kernel names no owner when such an open goes
/// away, so the mount ends what was taken through the open's own handle.
#[test]
fn a_range_lock_ends_with_its_open_though_another_open_shares_the_node() -> Result<(), String> {
    let Some(guard) = staging()? else {
        return Ok(());
    };
    let holder = File::open(path_of(&guard, README)).map_err(|e| format!("open: {e}"))?;
    let beside = open_to_write(&descriptor_path(&holder))?;
    let other = open_to_write(&path_of(&guard, README))?;
    let take = |file: &File, kind: libc::c_int, start| {
        let range = libc::flock {
            l_type: kind as libc::c_short,
            l_whence: libc::SEEK_SET as libc::c_short,
            l_start: start,
            l_len: 10,
            l_pid: 0,
        };
        fcntl(file, FcntlArg::F_OFD_SETLK(&range)).map(drop)
    };

    assert_eq!(take(&holder, libc::F_RDLCK, 0), Ok(()));
    assert_eq!(take(&beside, libc::F_WRLCK, 50), Ok(()));
    assert_eq!(
        take(&other, libc::F_WRLCK, 0),
        Err(nix::errno::Errno::EAGAIN)
    );
    drop(holder);

    assert_eq!(
        once_closed(&Ok(()), || take(&other, libc::F_WRLCK, 0)),
        Ok(())
    );
    assert_eq!(
        take(&other, libc::F_WRLCK, 50),
        Err(nix::errno::Errno::EAGAIN),
        "the open that is left keeps its own lock"
    );
    Ok(())
}

// ── Leases ──────────────────────────────────────────────────────────────

/// What `programs/file_lease.py` finds on the filesystem that holds `path`,
/// one line for each thing. `None` without Python.
fn leases_on(path: &PathBuf) -> Result<Option<Vec<String>>, String> {
    let script = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/programs/file_lease.py");
    let Some(probe) = run(Command::new("python3").arg(script).arg(path))? else {
        return Ok(None);
    };
    if !probe.status.success() {
        return Err(format!("the lease probe failed: {}", probe.status));
    }
    let found = String::from_utf8_lossy(&probe.stdout);
    Ok(Some(found.lines().map(str::to_owned).collect()))
}

/// A known limitation and not a promise. The kernel grants a lease
/// (`F_SETLEASE`) on a node without asking the mount, and an open through
/// another node does not break it. So on this mount a lease excludes nobody.
///
/// On an ordinary file the same probe finds that a competing open is held off,
/// that the holder is told, and that a read lease is refused beside a writer.
///
/// The owner accepted this on 2026-12-22 for the experimental staging
/// capability only. It is one of the things #68 decides for a mount that
/// saves. If this test fails because the mount now does what the ordinary
/// file does, the limitation is gone and its records should go too.
#[test]
fn a_file_lease_is_granted_and_excludes_nobody_unlike_on_an_ordinary_file() -> Result<(), String> {
    let Some(guard) = staging()? else {
        return Ok(());
    };
    let ordinary = outside_the_mount("lease")?.join("file");
    fs::write(&ordinary, b"x").map_err(|e| format!("write: {e}"))?;

    let Some(control) = leases_on(&ordinary)? else {
        return Ok(());
    };
    let mounted = leases_on(&path_of(&guard, README))?;

    assert_eq!(
        control,
        [
            "write lease: granted",
            "competing open: EAGAIN",
            "holder told: yes",
            "read lease beside a writer: EAGAIN",
        ]
    );
    assert_eq!(
        mounted.unwrap_or_default(),
        [
            "write lease: granted",
            "competing open: granted",
            "holder told: no",
            "read lease beside a writer: granted",
        ]
    );
    Ok(())
}

// ── Descriptors that are inherited or reopened ──────────────────────────

/// A child writes through a descriptor it inherited. It is the same open, so
/// the bytes are staged on the parent's session and nobody else reads them.
#[test]
fn a_child_stages_on_the_session_of_the_descriptor_it_inherited() -> Result<(), String> {
    let Some(guard) = staging()? else {
        return Ok(());
    };
    let path = path_of(&guard, README);
    let writer = open_to_write(&path)?;
    let inherited = writer.try_clone().map_err(|e| format!("dup: {e}"))?;

    let status = Command::new("sh")
        .args(["-c", "printf CHILD"])
        .stdout(Stdio::from(inherited))
        .status()
        .map_err(|e| format!("sh did not start: {e}"))?;

    println!("CHILD: {status}");
    assert_eq!(first_bytes(&writer, 5)?, b"CHILD");
    assert_eq!(fs::read(&path).ok(), Some(saved(README)?));
    Ok(())
}

/// Opening `/proc/self/fd/N` is a new open of the same node. It starts from
/// the saved bytes and has a session of its own, in both directions.
#[test]
fn a_descriptor_reopened_through_proc_has_a_session_of_its_own() -> Result<(), String> {
    let Some(guard) = staging()? else {
        return Ok(());
    };
    let saved = saved(README)?;
    let writer = open_to_write(&path_of(&guard, README))?;
    writer
        .write_all_at(b"FIRST", 0)
        .map_err(|e| format!("write: {e}"))?;

    let reopened = open_to_write(&descriptor_path(&writer))?;
    let at_first = first_bytes(&reopened, saved.len())?;
    reopened
        .write_all_at(b"AGAIN", 0)
        .map_err(|e| format!("write: {e}"))?;

    assert_eq!(at_first, saved);
    assert_eq!(first_bytes(&reopened, 5)?, b"AGAIN");
    assert_eq!(first_bytes(&writer, 5)?, b"FIRST");
    Ok(())
}

/// What a node with two opens costs. The kernel keeps one length for it, and
/// the mount never lets that be shorter than the saved one. So a truncated
/// open reads nothing, and is told that its end is the saved end. An open
/// that would truncate is refused, which is what `> /dev/stdout` meets when
/// standard output is a file of the mount.
#[test]
fn a_node_opened_twice_reports_the_saved_end_and_refuses_o_trunc() -> Result<(), String> {
    let Some(guard) = staging()? else {
        return Ok(());
    };
    let saved = saved(README)?;
    let mut writer = open_to_write(&path_of(&guard, README))?;
    let own_path = descriptor_path(&writer);
    let reopened = File::open(&own_path).map_err(|e| format!("reopen: {e}"))?;

    writer.set_len(0).map_err(|e| format!("ftruncate: {e}"))?;
    let end = writer.seek(SeekFrom::End(0)).map_err(|e| e.to_string())?;
    let truncating = OpenOptions::new()
        .write(true)
        .truncate(true)
        .open(&own_path);

    assert_eq!(first_bytes(&writer, 10)?, b"");
    assert_eq!(end, saved.len() as u64);
    assert_eq!(first_bytes(&reopened, saved.len())?, saved);
    assert_eq!(
        truncating.err().and_then(|e| e.raw_os_error()),
        Some(libc::ESTALE)
    );
    drop(reopened);
    let end = once_closed(&Ok(0), || {
        (&writer).seek(SeekFrom::End(0)).map_err(|e| e.to_string())
    })?;
    assert_eq!(end, 0, "the writer is told its own end once it is alone");
    Ok(())
}

/// A descriptor whose open staged a shorter file cannot be opened again
/// through `/proc`. The kernel holds the short length for the node, and a
/// process that mapped the file through it would be ended when it read past
/// that length. Once the kernel has been told a length that is not short,
/// the node can be opened again. An open by path is never refused.
#[test]
fn a_descriptor_that_staged_a_shorter_file_cannot_be_reopened() -> Result<(), String> {
    let Some(guard) = staging()? else {
        return Ok(());
    };
    let path = path_of(&guard, README);
    let saved = saved(README)?;
    let by_ftruncate = open_to_write(&path)?;
    by_ftruncate
        .set_len(0)
        .map_err(|e| format!("ftruncate: {e}"))?;
    let by_open = OpenOptions::new()
        .write(true)
        .truncate(true)
        .open(&path)
        .map_err(|e| format!("open with O_TRUNC: {e}"))?;

    for writer in [&by_ftruncate, &by_open] {
        let reopened = File::open(descriptor_path(writer)).map(drop);
        assert_eq!(
            reopened.err().and_then(|e| e.raw_os_error()),
            Some(libc::ESTALE)
        );
        assert_eq!(fs::read(&path).ok(), Some(saved.clone()));
    }

    let longer = saved.len() as u64 + 1;
    by_ftruncate
        .set_len(longer)
        .map_err(|e| format!("ftruncate: {e}"))?;
    let reopened =
        File::open(descriptor_path(&by_ftruncate)).map_err(|e| format!("reopen: {e}"))?;
    assert_eq!(first_bytes(&reopened, saved.len())?, saved);
    Ok(())
}

/// Of two writers on one node, either can be the one left. It is then told
/// its own length, and an append leaves its descriptor at its end.
#[test]
fn the_writer_left_on_a_node_is_told_its_own_length() -> Result<(), String> {
    let Some(guard) = staging()? else {
        return Ok(());
    };
    let first = open_to_write(&path_of(&guard, README))?;
    let left = OpenOptions::new()
        .append(true)
        .open(descriptor_path(&first))
        .map_err(|e| format!("reopen: {e}"))?;
    drop(first);
    let own = saved(README)?.len() as u64 + 10;
    (&left)
        .write_all(b"0123456789")
        .map_err(|e| format!("append: {e}"))?;

    let told = once_closed(&Ok(own), || {
        fs::metadata(descriptor_path(&left))
            .map(|told| told.len())
            .map_err(|e| e.to_string())
    });
    (&left)
        .write_all(b"X")
        .map_err(|e| format!("append: {e}"))?;

    assert_eq!(told, Ok(own));
    assert_eq!((&left).stream_position().ok(), Some(own + 1));
    Ok(())
}

/// The kernel's own number for a node does show in one place: a `statx` that
/// asks not to synchronize is answered from the reply to the lookup.
#[test]
fn statx_without_synchronizing_shows_the_number_of_the_node() -> Result<(), String> {
    let Some(guard) = staging()? else {
        return Ok(());
    };
    let path = path_of(&guard, README);
    let number = |flags| {
        rustix::fs::statx(rustix::fs::CWD, &path, flags, StatxFlags::BASIC_STATS)
            .map(|told| told.stx_ino)
            .map_err(|e| format!("statx: {e}"))
    };

    let (kept, asked) = (number(AtFlags::STATX_DONT_SYNC)?, number(AtFlags::empty())?);

    println!("STATX: not synchronized {kept}, synchronized {asked}");
    assert!(kept >= 1 << 48);
    assert_eq!(asked, fs::metadata(&path).map_err(|e| e.to_string())?.ino());
    assert!(asked < 1 << 48);
    Ok(())
}

/// Once anything looks the name up again, the kernel shows the path of an
/// open descriptor as deleted. The file is there and the descriptor works.
#[test]
fn the_path_of_an_open_descriptor_reads_as_deleted_after_another_lookup() -> Result<(), String> {
    let Some(guard) = staging()? else {
        return Ok(());
    };
    let path = path_of(&guard, README);
    let file = open_to_write(&path)?;
    fs::metadata(&path).map_err(|e| format!("stat: {e}"))?;

    let shown = fs::read_link(descriptor_path(&file)).map_err(|e| format!("readlink: {e}"))?;

    println!("PATH: {}", shown.display());
    assert!(shown.to_string_lossy().ends_with("README.md (deleted)"));
    assert_eq!(first_bytes(&file, 4096)?, saved(README)?);
    Ok(())
}

// ── How many nodes a mount keeps ────────────────────────────────────────

/// Each lookup makes a node and the kernel forgets the one before it. After
/// thousands of lookups and opens the mount keeps a handful, and nodes that
/// are open are kept until they are closed.
#[test]
fn a_mount_keeps_few_nodes_however_often_a_file_is_opened() -> Result<(), String> {
    const HELD: u64 = 100;
    let Some(guard) = staging()? else {
        return Ok(());
    };
    let path = path_of(&guard, README);
    let nodes = || counted(&guard, "kernel_node_count");
    // A process another test is starting keeps closed files open a moment.
    let settled = || {
        once_closed(&Ok(true), || nodes().map(|count| count <= FEW_NODES))?;
        nodes()
    };

    let at_first = nodes()?;
    for _ in 0..2_000 {
        drop(open_to_write(&path)?);
        fs::metadata(&path).map_err(|e| format!("stat: {e}"))?;
    }
    let lookups = counted(&guard, "lookup_count")?;
    let after_cycles = settled()?;
    let mut open = Vec::new();
    for _ in 0..HELD {
        open.push(open_to_write(&path)?);
    }
    let while_open = nodes()?;
    drop(open);
    let after_close = settled()?;

    println!(
        "NODES: {at_first} at first, {after_cycles} after {lookups} lookups, {while_open} with \
         {HELD} files open, {after_close} after they closed"
    );
    assert!(lookups > 2_000);
    assert!(after_cycles <= FEW_NODES);
    assert!(while_open >= HELD);
    assert!(after_close <= FEW_NODES);
    Ok(())
}
