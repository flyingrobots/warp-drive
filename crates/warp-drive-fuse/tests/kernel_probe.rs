// SPDX-License-Identifier: Apache-2.0
// © James Ross Ω FLYING•ROBOTS <https://github.com/flyingrobots>

//! What the Linux kernel sends a FUSE filesystem for a truncation and for an
//! append, and what one open of a file is shown of another open's writes,
//! through `read()` and through a mapping.
//!
//! These are measurements of the kernel, not tests of WARP DRIVE. The write
//! path stages a handle's writes and truncations in memory before anything
//! is saved, and four facts decide how it can: whether a truncation names
//! the handle it came from, whether bytes written through one open can be
//! read through another, where the kernel says an append starts, and what a
//! mapping of the file is shown. None is WARP DRIVE's to choose.
//!
//! The tests assert what was observed. They do not say why the kernel does
//! it, and four guesses about that made while writing them were wrong.
//!
//! Each test mounts the probe filesystem below in this process, makes
//! ordinary system calls against it, and asserts what the kernel did. The
//! probe keeps one file whose saved bytes never change. An open for writing
//! gets a private copy of them, and a write or a truncation that names that
//! handle changes only the copy. A read or a `getattr` that names a handle
//! with a copy is answered from the copy, and every other one from the saved
//! bytes. So whatever a second open is shown that is not the saved bytes,
//! the kernel gave it. One option changes that for one test: it answers a
//! read that names no lock owner with the saved bytes on any handle, which
//! is the rule the design proposes for keeping staged bytes out of mappings.
//!
//! The findings are recorded in
//! `docs/topics/fuse-method-surface/README.md`. A test that fails here means
//! a kernel does something else, and that record no longer holds.
//!
//! Requires a real FUSE mount, and skips or fails without one exactly as
//! `mount_smoke.rs` does.

#![allow(
    clippy::print_stdout,
    reason = "printing what was measured, or why a test skipped, so a skip is never mistaken for a pass"
)]

#[path = "support/environment.rs"]
mod environment;

use std::collections::HashMap;
use std::ffi::OsStr;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Seek, SeekFrom, Write};
use std::os::unix::fs::FileExt;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, SystemTime};

use environment::MountOutcome;
use fuser::{
    BackgroundSession, BsdFileFlags, Config, Errno, FileAttr, FileHandle, FileType, FopenFlags,
    Generation, INodeNo, InitFlags, KernelConfig, LockOwner, MountOption, OpenAccMode, OpenFlags,
    ReplyAttr, ReplyData, ReplyEmpty, ReplyEntry, ReplyOpen, ReplyWrite, Request, TimeOrNow,
    WriteFlags,
};
use vmap::{Map, MapMut};

/// The inode of the probe's root directory.
const ROOT_INO: u64 = 1;

/// The inode of the probe's one file.
const FILE_INO: u64 = 2;

/// The name of the probe's one file.
const FILE_NAME: &str = "file";

/// The bytes the probe's file holds. Nothing the probe is sent changes them.
const SAVED: &[u8] = b"saved saved saved\n";

/// One write the writing open makes.
#[derive(Debug, Clone, Copy)]
struct Change {
    /// Where the write starts.
    offset: u64,
    /// What it writes.
    bytes: &'static [u8],
}

/// A write over the start of the file, which leaves its length as it was.
const OVERWRITE: Change = Change {
    offset: 0,
    bytes: b"STAGED",
};

/// A write after the file's saved end, which makes it longer.
const EXTEND: Change = Change {
    offset: SAVED.len() as u64,
    bytes: b"and more\n",
};

/// An attribute lifetime long enough that the kernel never asks again
/// during a test.
const KEPT: Duration = Duration::from_secs(600);

/// Counts the probes this test process has mounted, so each gets its own
/// mount point.
static PROBE_SEQUENCE: AtomicU64 = AtomicU64::new(0);

/// How one probe mount is configured.
#[derive(Debug, Clone, Copy)]
struct ProbeOptions {
    /// Ask the kernel to deliver `O_TRUNC` with the `open` itself.
    atomic_o_trunc: bool,
    /// Reply to an open for writing with `FOPEN_DIRECT_IO`.
    writer_direct_io: bool,
    /// Reply to a read-only open with `FOPEN_DIRECT_IO`.
    reader_direct_io: bool,
    /// How long the kernel may keep the attributes it is given.
    attr_ttl: Duration,
    /// Answer a read that names no lock owner with the saved bytes, whatever
    /// handle it names.
    saved_bytes_for_ownerless_reads: bool,
}

impl ProbeOptions {
    /// What a filesystem gets when it asks for nothing: the page cache on
    /// every open, and no atomic `O_TRUNC`.
    const fn cached() -> Self {
        Self {
            atomic_o_trunc: false,
            writer_direct_io: false,
            reader_direct_io: false,
            attr_ttl: KEPT,
            saved_bytes_for_ownerless_reads: false,
        }
    }

    /// Direct I/O on every open and no kept attributes, so every `read()`
    /// and every `stat` reaches the filesystem.
    const fn uncached() -> Self {
        Self {
            atomic_o_trunc: false,
            writer_direct_io: true,
            reader_direct_io: true,
            attr_ttl: Duration::ZERO,
            saved_bytes_for_ownerless_reads: false,
        }
    }
}

/// One call the probe was sent about its file.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Seen {
    /// An `open`.
    Open {
        /// The handle the probe gave it.
        handle: u64,
        /// Whether it asked to write.
        for_writing: bool,
        /// Whether its flags carried `O_TRUNC`.
        o_trunc: bool,
        /// Whether its flags carried `O_APPEND`.
        o_append: bool,
    },
    /// A `setattr` that sets the size.
    SetSize {
        /// The size asked for.
        size: u64,
        /// The handle the call named, if it named one.
        handle: Option<u64>,
    },
    /// A `getattr`.
    Getattr {
        /// The handle the call named, if it named one.
        handle: Option<u64>,
    },
    /// A `read`.
    Read {
        /// The handle the call named.
        handle: u64,
        /// Whether the call named a lock owner.
        named_owner: bool,
    },
    /// A `write`.
    Write {
        /// The handle the call named.
        handle: u64,
        /// Where the kernel said the write starts.
        offset: u64,
        /// Whether the write's flags carried `O_APPEND`.
        o_append: bool,
    },
}

/// What the probe holds while it is mounted.
#[derive(Debug, Default)]
struct ProbeState {
    /// How many opens it has answered. The latest is the newest handle.
    opened: u64,
    /// The private copy of each handle that is open for writing.
    copies: HashMap<u64, Vec<u8>>,
    /// Every call about the file, in the order it arrived.
    seen: Vec<Seen>,
}

/// The probe filesystem: a root directory holding one file.
struct ProbeFs {
    options: ProbeOptions,
    state: Arc<Mutex<ProbeState>>,
    uid: u32,
    gid: u32,
}

impl ProbeFs {
    /// The probe's state. A poisoned lock is taken anyway: the state is
    /// plain data, and a test that panicked has already failed.
    fn state(&self) -> MutexGuard<'_, ProbeState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The attributes of a node of `kind` and `size`, owned by the user who
    /// mounted the probe.
    fn attr(&self, ino: u64, kind: FileType, size: u64) -> FileAttr {
        let is_directory = kind == FileType::Directory;
        FileAttr {
            ino: INodeNo(ino),
            size,
            blocks: 0,
            atime: SystemTime::UNIX_EPOCH,
            mtime: SystemTime::UNIX_EPOCH,
            ctime: SystemTime::UNIX_EPOCH,
            crtime: SystemTime::UNIX_EPOCH,
            kind,
            perm: if is_directory { 0o755 } else { 0o644 },
            nlink: if is_directory { 2 } else { 1 },
            uid: self.uid,
            gid: self.gid,
            rdev: 0,
            blksize: 4096,
            flags: 0,
        }
    }

    /// The file's attributes as `handle` is to see them: the length of its
    /// private copy if it has one, and the saved length otherwise.
    fn file_attr(&self, state: &ProbeState, handle: Option<u64>) -> FileAttr {
        let bytes = handle
            .and_then(|handle| state.copies.get(&handle))
            .map_or(SAVED, Vec::as_slice);
        self.attr(FILE_INO, FileType::RegularFile, bytes.len() as u64)
    }
}

/// The part of `bytes` a read of `size` bytes at `offset` returns.
fn slice(bytes: &[u8], offset: u64, size: u32) -> &[u8] {
    let start = usize::try_from(offset)
        .unwrap_or(usize::MAX)
        .min(bytes.len());
    let end = start
        .saturating_add(usize::try_from(size).unwrap_or(usize::MAX))
        .min(bytes.len());
    &bytes[start..end]
}

impl fuser::Filesystem for ProbeFs {
    fn init(&mut self, _req: &Request, config: &mut KernelConfig) -> io::Result<()> {
        if self.options.atomic_o_trunc {
            config
                .add_capabilities(InitFlags::FUSE_ATOMIC_O_TRUNC)
                .map_err(|missing| {
                    io::Error::other(format!("the kernel does not offer {missing:?}"))
                })?;
        }
        Ok(())
    }

    fn lookup(&self, _req: &Request, parent: INodeNo, name: &OsStr, reply: ReplyEntry) {
        if parent.0 == ROOT_INO && name == OsStr::new(FILE_NAME) {
            let state = self.state();
            reply.entry(
                &self.options.attr_ttl,
                &self.file_attr(&state, None),
                Generation(0),
            );
        } else {
            reply.error(Errno::ENOENT);
        }
    }

    fn getattr(&self, _req: &Request, ino: INodeNo, fh: Option<FileHandle>, reply: ReplyAttr) {
        match ino.0 {
            ROOT_INO => reply.attr(
                &self.options.attr_ttl,
                &self.attr(ROOT_INO, FileType::Directory, 0),
            ),
            FILE_INO => {
                let handle = fh.map(|fh| fh.0);
                let mut state = self.state();
                state.seen.push(Seen::Getattr { handle });
                reply.attr(&self.options.attr_ttl, &self.file_attr(&state, handle));
            }
            _ => reply.error(Errno::ENOENT),
        }
    }

    fn open(&self, _req: &Request, ino: INodeNo, flags: OpenFlags, reply: ReplyOpen) {
        if ino.0 != FILE_INO {
            reply.error(Errno::EISDIR);
            return;
        }
        let for_writing = flags.acc_mode() != OpenAccMode::O_RDONLY;
        let o_trunc = flags.0 & libc::O_TRUNC != 0;
        let mut state = self.state();
        state.opened += 1;
        let handle = state.opened;
        if for_writing {
            let copy = if o_trunc { Vec::new() } else { SAVED.to_vec() };
            state.copies.insert(handle, copy);
        }
        state.seen.push(Seen::Open {
            handle,
            for_writing,
            o_trunc,
            o_append: flags.0 & libc::O_APPEND != 0,
        });
        let direct_io = if for_writing {
            self.options.writer_direct_io
        } else {
            self.options.reader_direct_io
        };
        let reply_flags = if direct_io {
            FopenFlags::FOPEN_DIRECT_IO
        } else {
            FopenFlags::empty()
        };
        reply.opened(FileHandle(handle), reply_flags);
    }

    fn read(
        &self,
        _req: &Request,
        _ino: INodeNo,
        fh: FileHandle,
        offset: u64,
        size: u32,
        _flags: OpenFlags,
        lock_owner: Option<LockOwner>,
        reply: ReplyData,
    ) {
        let mut state = self.state();
        state.seen.push(Seen::Read {
            handle: fh.0,
            named_owner: lock_owner.is_some(),
        });
        let own = if self.options.saved_bytes_for_ownerless_reads && lock_owner.is_none() {
            None
        } else {
            state.copies.get(&fh.0)
        };
        reply.data(slice(own.map_or(SAVED, Vec::as_slice), offset, size));
    }

    fn write(
        &self,
        _req: &Request,
        _ino: INodeNo,
        fh: FileHandle,
        offset: u64,
        data: &[u8],
        _write_flags: WriteFlags,
        flags: OpenFlags,
        _lock_owner: Option<LockOwner>,
        reply: ReplyWrite,
    ) {
        let mut state = self.state();
        state.seen.push(Seen::Write {
            handle: fh.0,
            offset,
            o_append: flags.0 & libc::O_APPEND != 0,
        });
        let (Some(copy), Ok(start), Ok(written)) = (
            state.copies.get_mut(&fh.0),
            usize::try_from(offset),
            u32::try_from(data.len()),
        ) else {
            reply.error(Errno::EBADF);
            return;
        };
        let end = start + data.len();
        if copy.len() < end {
            copy.resize(end, 0);
        }
        copy[start..end].copy_from_slice(data);
        reply.written(written);
    }

    fn setattr(
        &self,
        _req: &Request,
        ino: INodeNo,
        _mode: Option<u32>,
        _uid: Option<u32>,
        _gid: Option<u32>,
        size: Option<u64>,
        _atime: Option<TimeOrNow>,
        _mtime: Option<TimeOrNow>,
        _ctime: Option<SystemTime>,
        fh: Option<FileHandle>,
        _crtime: Option<SystemTime>,
        _chgtime: Option<SystemTime>,
        _bkuptime: Option<SystemTime>,
        _flags: Option<BsdFileFlags>,
        reply: ReplyAttr,
    ) {
        if ino.0 != FILE_INO {
            reply.error(Errno::EPERM);
            return;
        }
        let handle = fh.map(|fh| fh.0);
        let mut state = self.state();
        if let Some(size) = size {
            state.seen.push(Seen::SetSize { size, handle });
            // A size with no handle changes nothing: the probe cannot tell
            // whose copy it was meant for. The call still succeeds, so the
            // system call that caused it does.
            if let (Some(copy), Ok(len)) = (
                handle.and_then(|handle| state.copies.get_mut(&handle)),
                usize::try_from(size),
            ) {
                copy.resize(len, 0);
            }
        }
        reply.attr(&self.options.attr_ttl, &self.file_attr(&state, handle));
    }

    fn flush(
        &self,
        _req: &Request,
        _ino: INodeNo,
        _fh: FileHandle,
        _lock_owner: LockOwner,
        reply: ReplyEmpty,
    ) {
        reply.ok();
    }

    fn release(
        &self,
        _req: &Request,
        _ino: INodeNo,
        fh: FileHandle,
        _flags: OpenFlags,
        _lock_owner: Option<LockOwner>,
        _flush: bool,
        reply: ReplyEmpty,
    ) {
        self.state().copies.remove(&fh.0);
        reply.ok();
    }
}

/// A mounted probe. Dropping it unmounts.
struct Probe {
    mount_point: PathBuf,
    state: Arc<Mutex<ProbeState>>,
    /// Held for its `Drop`, which unmounts.
    _session: BackgroundSession,
}

impl Probe {
    /// Mount a probe configured as `options` says, or return `None` after
    /// printing why this environment skips it.
    ///
    /// # Errors
    ///
    /// Returns a message if FUSE is required and missing, or if the mount
    /// fails.
    fn mount(options: ProbeOptions) -> Result<Option<Self>, String> {
        if let Err(reason) = environment::fuse_device() {
            return match environment::outcome_without_fuse(reason) {
                MountOutcome::Skip(reason) => {
                    println!("SKIP: {reason}");
                    Ok(None)
                }
                MountOutcome::Fail(reason) => Err(reason),
            };
        }

        let sequence = PROBE_SEQUENCE.fetch_add(1, Ordering::Relaxed);
        let mount_point = std::env::temp_dir().join(format!(
            "warp-drive-probe-{}-{sequence}",
            std::process::id()
        ));
        fs::create_dir_all(&mount_point).map_err(|error| {
            format!(
                "failed to create mount point {}: {error}",
                mount_point.display()
            )
        })?;

        let state = Arc::new(Mutex::new(ProbeState::default()));
        let filesystem = ProbeFs {
            options,
            state: Arc::clone(&state),
            uid: rustix::process::geteuid().as_raw(),
            gid: rustix::process::getegid().as_raw(),
        };
        let mut config = Config::default();
        config.mount_options = vec![
            MountOption::RW,
            MountOption::FSName("warp-drive-probe".to_owned()),
            MountOption::DefaultPermissions,
        ];
        let session = fuser::spawn_mount2(filesystem, &mount_point, &config).map_err(|error| {
            format!(
                "failed to mount the probe at {}: {error}",
                mount_point.display()
            )
        })?;
        println!(
            "MOUNTED: probe at {} on kernel {} ({options:?})",
            mount_point.display(),
            kernel_release()
        );
        Ok(Some(Self {
            mount_point,
            state,
            _session: session,
        }))
    }

    /// The path of the probe's file.
    fn file(&self) -> PathBuf {
        self.mount_point.join(FILE_NAME)
    }

    /// Every call about the file that the probe has been sent so far.
    fn seen(&self) -> Vec<Seen> {
        self.state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .seen
            .clone()
    }

    /// The handle of the newest open.
    fn newest_handle(&self) -> u64 {
        self.state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .opened
    }
}

impl Drop for Probe {
    fn drop(&mut self) {
        // The session is a field, so it is dropped after this runs, and its
        // unmount is lazy. The directory is removed on a later run if it is
        // still a mount point now.
        let _ = fs::remove_dir(&self.mount_point);
    }
}

/// Everything `file` holds, read from its start with `pread` calls that
/// each ask for more than the file can hold.
fn read_all(file: &File) -> Result<Vec<u8>, String> {
    read_by(file, 64)
}

/// Everything `file` holds, read from its start with `pread` calls that
/// each ask for `step` bytes.
fn read_by(file: &File, step: usize) -> Result<Vec<u8>, String> {
    let mut bytes = Vec::new();
    let mut buffer = vec![0_u8; step];
    loop {
        let count = file
            .read_at(&mut buffer, bytes.len() as u64)
            .map_err(|error| format!("read failed: {error}"))?;
        if count == 0 {
            return Ok(bytes);
        }
        bytes.extend_from_slice(&buffer[..count]);
    }
}

/// The kernel release this process is running on.
fn kernel_release() -> String {
    fs::read_to_string("/proc/sys/kernel/osrelease").map_or_else(
        |_| "unknown".to_owned(),
        |release| release.trim().to_owned(),
    )
}

/// The size `stat` on an open file reports.
fn size_of(file: &File) -> Result<u64, String> {
    file.metadata()
        .map(|metadata| metadata.len())
        .map_err(|error| format!("fstat failed: {error}"))
}

/// What the writing open's private copy holds once it has made `change`.
fn staged(change: Change) -> Vec<u8> {
    let mut bytes = SAVED.to_vec();
    let start = usize::try_from(change.offset).unwrap_or(usize::MAX);
    let end = start.saturating_add(change.bytes.len());
    if bytes.len() < end {
        bytes.resize(end, 0);
    }
    bytes[start..end].copy_from_slice(change.bytes);
    bytes
}

/// `bytes` as text, for printing a measurement.
fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

/// What each open of the file was shown after one of them wrote.
struct Shown {
    /// What an open made before the write read afterwards.
    earlier_reader: Vec<u8>,
    /// What an open made after the write read.
    later_reader: Vec<u8>,
    /// What the writing open read back.
    writer: Vec<u8>,
    /// The size `stat` on the path reported after the write.
    path_size: u64,
    /// The size `fstat` on the earlier reader reported after the write.
    earlier_reader_size: u64,
    /// The size `fstat` on the writing open reported after the write.
    writer_size: u64,
    /// Where `lseek(SEEK_END)` on the writing open landed.
    writer_end: u64,
}

/// Open the file for reading, then for writing, make `change` through the
/// second open, and report what every open is then shown.
///
/// The reader reads the whole file before the write and again after the
/// writer's open, so its pages are in the page cache when the write happens
/// if the kernel is caching them at all.
fn write_beside_readers(probe: &Probe, change: Change) -> Result<Shown, String> {
    let path = probe.file();
    let earlier = File::open(&path).map_err(|error| format!("open for reading failed: {error}"))?;
    assert_eq!(
        read_all(&earlier)?,
        SAVED,
        "the file starts as it was saved"
    );

    let mut writer = OpenOptions::new()
        .read(true)
        .write(true)
        .open(&path)
        .map_err(|error| format!("open for writing failed: {error}"))?;
    assert_eq!(
        read_all(&earlier)?,
        SAVED,
        "an open for writing changes nothing by itself"
    );

    writer
        .write_all_at(change.bytes, change.offset)
        .map_err(|error| format!("write failed: {error}"))?;

    let earlier_reader = read_all(&earlier)?;
    let later =
        File::open(&path).map_err(|error| format!("second open for reading failed: {error}"))?;
    let later_reader = read_all(&later)?;
    let shown = Shown {
        earlier_reader,
        later_reader,
        writer: read_all(&writer)?,
        path_size: fs::metadata(&path)
            .map(|metadata| metadata.len())
            .map_err(|error| format!("stat failed: {error}"))?,
        earlier_reader_size: size_of(&earlier)?,
        writer_size: size_of(&writer)?,
        writer_end: writer
            .seek(SeekFrom::End(0))
            .map_err(|error| format!("lseek failed: {error}"))?,
    };
    println!(
        "SHOWN after {:?} at {}: earlier reader {:?}, later reader {:?}, writer {:?}; sizes: path \
         {}, earlier reader {}, writer {}, writer's end {}",
        text(change.bytes),
        change.offset,
        text(&shown.earlier_reader),
        text(&shown.later_reader),
        text(&shown.writer),
        shown.path_size,
        shown.earlier_reader_size,
        shown.writer_size,
        shown.writer_end,
    );
    println!("SEEN: {:?}", probe.seen());
    Ok(shown)
}

/// Mount a probe configured as `options` says and make each of the two
/// changes beside readers, on a fresh mount each time. `None` means this
/// environment skipped.
fn shown_for_each_change(options: ProbeOptions) -> Result<Option<(Shown, Shown)>, String> {
    let Some(probe) = Probe::mount(options)? else {
        return Ok(None);
    };
    let overwritten = write_beside_readers(&probe, OVERWRITE)?;
    drop(probe);
    let Some(probe) = Probe::mount(options)? else {
        return Ok(None);
    };
    let extended = write_beside_readers(&probe, EXTEND)?;
    Ok(Some((overwritten, extended)))
}

/// What a reader gets from reads of four bytes each, after another open has
/// written past the file's saved end and then asked for its own length.
/// `None` means this environment skipped.
///
/// The reader reads the whole file between the write and the writer's
/// question, so its pages are cached again if the kernel is caching them. A
/// read that asks for more than the file holds makes the kernel ask for the
/// file's length first. Reads of four bytes do not, until the last one.
fn small_reads_after_the_writer_asked_its_length(
    options: ProbeOptions,
) -> Result<Option<Vec<u8>>, String> {
    let Some(probe) = Probe::mount(options)? else {
        return Ok(None);
    };
    let path = probe.file();
    let reader = File::open(&path).map_err(|error| format!("open for reading failed: {error}"))?;
    assert_eq!(read_all(&reader)?, SAVED, "the file starts as it was saved");
    let mut writer = OpenOptions::new()
        .read(true)
        .write(true)
        .open(&path)
        .map_err(|error| format!("open for writing failed: {error}"))?;

    writer
        .write_all_at(EXTEND.bytes, EXTEND.offset)
        .map_err(|error| format!("write failed: {error}"))?;
    assert_eq!(
        read_all(&reader)?,
        SAVED,
        "a read that reaches the end is shown the saved bytes"
    );
    let writer_end = writer
        .seek(SeekFrom::End(0))
        .map_err(|error| format!("lseek failed: {error}"))?;

    let read = read_by(&reader, 4)?;
    println!(
        "SMALL READS after the writer found its end at {writer_end}: {:?} ({} bytes)",
        text(&read),
        read.len()
    );
    println!("SEEN: {:?}", probe.seen());
    Ok(Some(read))
}

/// The writes the probe was sent for two appends through one `O_APPEND`
/// open, with a `stat` of the path between them or without one. `None`
/// means this environment skipped.
fn two_appends(stat_between: bool) -> Result<Option<Vec<Seen>>, String> {
    let Some(probe) = Probe::mount(ProbeOptions::uncached())? else {
        return Ok(None);
    };
    let path = probe.file();
    let mut file = OpenOptions::new()
        .append(true)
        .open(&path)
        .map_err(|error| format!("open for appending failed: {error}"))?;

    file.write_all(b"one\n")
        .map_err(|error| format!("first append failed: {error}"))?;
    if stat_between {
        let size = fs::metadata(&path)
            .map(|metadata| metadata.len())
            .map_err(|error| format!("stat failed: {error}"))?;
        println!("STAT BETWEEN: size {size}");
    }
    file.write_all(b"two\n")
        .map_err(|error| format!("second append failed: {error}"))?;

    let seen = probe.seen();
    println!("SEEN: {seen:?}");
    Ok(Some(
        seen.into_iter()
            .filter(|call| matches!(call, Seen::Open { .. } | Seen::Write { .. }))
            .collect(),
    ))
}

/// The size-setting calls in `seen`.
fn set_sizes(seen: &[Seen]) -> Vec<&Seen> {
    seen.iter()
        .filter(|call| matches!(call, Seen::SetSize { .. }))
        .collect()
}

// ── How a truncation arrives ────────────────────────────────────────────

/// Without atomic `O_TRUNC`, the kernel strips the flag from the `open` and
/// sends the truncation afterwards as a `setattr` that names no handle. A
/// filesystem that keeps state for each handle cannot tell whose truncation
/// it is.
#[test]
fn an_open_with_o_trunc_arrives_as_a_plain_open_and_a_setattr_that_names_no_handle()
-> Result<(), String> {
    let Some(probe) = Probe::mount(ProbeOptions::cached())? else {
        return Ok(());
    };

    let _file = OpenOptions::new()
        .write(true)
        .truncate(true)
        .open(probe.file())
        .map_err(|error| format!("open with O_TRUNC failed: {error}"))?;

    let seen = probe.seen();
    println!("SEEN: {seen:?}");
    let handle = probe.newest_handle();
    assert!(seen.contains(&Seen::Open {
        handle,
        for_writing: true,
        o_trunc: false,
        o_append: false
    }));
    assert_eq!(
        set_sizes(&seen),
        [&Seen::SetSize {
            size: 0,
            handle: None
        }]
    );
    Ok(())
}

/// With atomic `O_TRUNC`, the `open` carries the flag and no `setattr`
/// follows it. The truncation then belongs to the handle that open makes.
#[test]
fn with_atomic_o_trunc_the_open_carries_the_truncation_and_no_setattr_follows() -> Result<(), String>
{
    let options = ProbeOptions {
        atomic_o_trunc: true,
        ..ProbeOptions::cached()
    };
    let Some(probe) = Probe::mount(options)? else {
        return Ok(());
    };

    let _file = OpenOptions::new()
        .write(true)
        .truncate(true)
        .open(probe.file())
        .map_err(|error| format!("open with O_TRUNC failed: {error}"))?;

    let seen = probe.seen();
    println!("SEEN: {seen:?}");
    let handle = probe.newest_handle();
    assert!(seen.contains(&Seen::Open {
        handle,
        for_writing: true,
        o_trunc: true,
        o_append: false
    }));
    assert!(set_sizes(&seen).is_empty());
    Ok(())
}

/// `ftruncate` arrives as a `setattr` that names its handle.
#[test]
fn ftruncate_arrives_as_a_setattr_that_names_its_handle() -> Result<(), String> {
    let Some(probe) = Probe::mount(ProbeOptions::cached())? else {
        return Ok(());
    };
    let file = OpenOptions::new()
        .write(true)
        .open(probe.file())
        .map_err(|error| format!("open for writing failed: {error}"))?;
    let handle = probe.newest_handle();

    file.set_len(5)
        .map_err(|error| format!("ftruncate failed: {error}"))?;

    let seen = probe.seen();
    println!("SEEN: {seen:?}");
    assert_eq!(
        set_sizes(&seen),
        [&Seen::SetSize {
            size: 5,
            handle: Some(handle)
        }]
    );
    Ok(())
}

// ── What one open is shown of another's writes ──────────────────────────

/// With the page cache on every open, a reader that had read the file reads
/// bytes another open wrote and nobody saved. The probe answers every read
/// on that reader's handle with the saved bytes, so the written bytes did
/// not come from the probe.
#[test]
fn with_the_page_cache_a_reader_is_shown_bytes_that_were_never_saved() -> Result<(), String> {
    let Some((overwritten, _extended)) = shown_for_each_change(ProbeOptions::cached())? else {
        return Ok(());
    };

    assert_eq!(overwritten.earlier_reader, staged(OVERWRITE));
    Ok(())
}

/// With the page cache on every open, the writing open does not read back
/// what it wrote once a later open has read the file. It reads the saved
/// bytes, and its end is the saved length. The probe would have answered a
/// read on the writer's handle with what the writer wrote.
#[test]
fn with_the_page_cache_a_writer_is_not_shown_its_own_bytes() -> Result<(), String> {
    let Some((overwritten, extended)) = shown_for_each_change(ProbeOptions::cached())? else {
        return Ok(());
    };

    assert_eq!(overwritten.writer, SAVED);
    assert_eq!(extended.writer, SAVED);
    assert_eq!(extended.writer_end, SAVED.len() as u64);
    Ok(())
}

/// Direct I/O on the writing open alone keeps each open's bytes apart. But
/// while the kernel keeps the file's attributes, the writing open's end is
/// the saved length once a reader has read the file, although the writer
/// has written past it.
#[test]
fn with_direct_io_on_the_writer_alone_kept_attributes_hide_the_writers_own_length()
-> Result<(), String> {
    let options = ProbeOptions {
        writer_direct_io: true,
        ..ProbeOptions::cached()
    };
    let Some((overwritten, extended)) = shown_for_each_change(options)? else {
        return Ok(());
    };

    for (shown, change) in [(&overwritten, OVERWRITE), (&extended, EXTEND)] {
        assert_eq!(shown.writer, staged(change));
        assert_eq!(shown.earlier_reader, SAVED);
        assert_eq!(shown.later_reader, SAVED);
    }
    assert_eq!(extended.writer_end, SAVED.len() as u64);
    Ok(())
}

/// With no kept attributes, every open reads what the filesystem holds for
/// its own handle, `stat` on the path reports the saved length, and the
/// writing open's end is its own. That holds with direct I/O on the writing
/// open alone, and with direct I/O on every open.
#[test]
fn with_no_kept_attributes_and_direct_io_on_the_writer_each_open_reads_its_own_bytes()
-> Result<(), String> {
    let writer_alone = ProbeOptions {
        writer_direct_io: true,
        attr_ttl: Duration::ZERO,
        ..ProbeOptions::cached()
    };
    for options in [writer_alone, ProbeOptions::uncached()] {
        let Some((overwritten, extended)) = shown_for_each_change(options)? else {
            return Ok(());
        };

        for (shown, change) in [(overwritten, OVERWRITE), (extended, EXTEND)] {
            assert_eq!(shown.writer, staged(change));
            assert_eq!(shown.earlier_reader, SAVED);
            assert_eq!(shown.later_reader, SAVED);
            assert_eq!(shown.path_size, SAVED.len() as u64);
            assert_eq!(shown.earlier_reader_size, SAVED.len() as u64);
            assert_eq!(shown.writer_end, staged(change).len() as u64);
        }
    }
    Ok(())
}

/// With direct I/O on the writing open, a reader's small reads stop at the
/// saved end even after the writer has written past it and asked for its
/// own length. That holds whether the reader's own open uses the page cache
/// or not, and whether the kernel keeps attributes or not. This looked for a
/// reader being shown the writer's length as zero bytes, and did not find
/// one.
#[test]
fn with_direct_io_on_the_writer_small_reads_by_a_reader_stop_at_the_saved_end() -> Result<(), String>
{
    let writer_alone = ProbeOptions {
        writer_direct_io: true,
        ..ProbeOptions::cached()
    };
    let writer_alone_no_kept_attributes = ProbeOptions {
        attr_ttl: Duration::ZERO,
        ..writer_alone
    };
    for options in [
        writer_alone,
        writer_alone_no_kept_attributes,
        ProbeOptions::uncached(),
    ] {
        let Some(read) = small_reads_after_the_writer_asked_its_length(options)? else {
            return Ok(());
        };
        assert_eq!(read, SAVED);
    }
    Ok(())
}

// ── How a question about a length arrives ───────────────────────────────

/// The handles the `getattr` calls in `seen` named, from call `from` up to
/// call `to`.
fn handles_asked_about(seen: &[Seen], from: usize, to: usize) -> Vec<Option<u64>> {
    seen.iter()
        .take(to)
        .skip(from)
        .filter_map(|call| match call {
            Seen::Getattr { handle } => Some(*handle),
            _ => None,
        })
        .collect()
}

/// `lseek(SEEK_END)` reaches a filesystem as a `getattr` that names its
/// handle. `fstat` reaches it as a `getattr` too, and whether that one names
/// the handle depends on the kernel: Linux 7.2.12 named it, and Linux
/// 7.0.0-1024-azure named none. So a filesystem that keeps a length for each
/// handle can give a seek to the end the handle's own length on both, and can
/// give it to `fstat` only where the kernel says whose `fstat` it is.
///
/// This passes on either kernel. It asserts that the seek names the handle
/// and lands at the handle's own end, and that `fstat` reports the handle's
/// own length exactly when its `getattr` named the handle, and the saved
/// length when it named none.
#[test]
fn a_seek_to_the_end_names_its_handle_and_fstat_names_it_only_on_some_kernels() -> Result<(), String>
{
    let Some(probe) = Probe::mount(ProbeOptions::uncached())? else {
        return Ok(());
    };
    let mut writer = OpenOptions::new()
        .read(true)
        .write(true)
        .open(probe.file())
        .map_err(|error| format!("open for writing failed: {error}"))?;
    writer
        .write_all_at(EXTEND.bytes, EXTEND.offset)
        .map_err(|error| format!("write failed: {error}"))?;
    let handle = probe.newest_handle();
    let own_length = staged(EXTEND).len() as u64;

    let before_fstat = probe.seen().len();
    let fstat_size = size_of(&writer)?;
    let before_seek = probe.seen().len();
    let end = writer
        .seek(SeekFrom::End(0))
        .map_err(|error| format!("lseek failed: {error}"))?;
    let seen = probe.seen();
    let asked_by_fstat = handles_asked_about(&seen, before_fstat, before_seek);
    let asked_by_seek = handles_asked_about(&seen, before_seek, seen.len());
    println!(
        "LENGTH on kernel {}: fstat asked about {asked_by_fstat:?} and reported {fstat_size}; a \
         seek to the end asked about {asked_by_seek:?} and landed at {end}",
        kernel_release()
    );

    assert!(!asked_by_seek.is_empty(), "a seek to the end asks");
    assert!(asked_by_seek.iter().all(|asked| *asked == Some(handle)));
    assert_eq!(end, own_length);

    assert!(!asked_by_fstat.is_empty(), "fstat asks");
    let fstat_named_its_handle = asked_by_fstat.iter().all(|asked| *asked == Some(handle));
    let fstat_named_none = asked_by_fstat.iter().all(Option::is_none);
    assert!(
        fstat_named_its_handle || fstat_named_none,
        "fstat asked about {asked_by_fstat:?}, which is neither its own handle {handle} every \
         time nor no handle every time"
    );
    let told = if fstat_named_its_handle {
        own_length
    } else {
        SAVED_END
    };
    assert_eq!(fstat_size, told);
    Ok(())
}

// ── Where an append arrives ─────────────────────────────────────────────

/// The file's saved length, where a first append starts.
const SAVED_END: u64 = SAVED.len() as u64;

/// The `open` and the two writes of two four-byte appends through handle 1,
/// with the second write starting at `second`.
fn appends_with_the_second_at(second: u64) -> [Seen; 3] {
    [
        Seen::Open {
            handle: 1,
            for_writing: true,
            o_trunc: false,
            o_append: true,
        },
        Seen::Write {
            handle: 1,
            offset: SAVED_END,
            o_append: true,
        },
        Seen::Write {
            handle: 1,
            offset: second,
            o_append: true,
        },
    ]
}

/// An `O_APPEND` open and each of its writes carry the flag, and the kernel
/// chooses where each write starts. Left alone, the second append starts
/// where the first ended.
#[test]
fn an_append_carries_o_append_and_starts_where_the_kernel_puts_it() -> Result<(), String> {
    let Some(calls) = two_appends(false)? else {
        return Ok(());
    };

    assert_eq!(calls, appends_with_the_second_at(SAVED_END + 4));
    Ok(())
}

/// When the filesystem answers a `stat` of the path with the saved length
/// between two appends, the kernel starts the second append at that length,
/// which is where the first one started. A filesystem that keeps bytes for
/// each handle and reports the saved length to everyone else cannot use the
/// offset of an appending write. It has to append to that handle's own
/// bytes.
#[test]
fn after_a_stat_of_the_path_a_second_append_arrives_where_the_first_did() -> Result<(), String> {
    let Some(calls) = two_appends(true)? else {
        return Ok(());
    };

    assert_eq!(calls, appends_with_the_second_at(SAVED_END));
    Ok(())
}

// ── What a mapping is shown ─────────────────────────────────────────────

/// A private mapping of `file`, which reads nothing until it is used.
fn map_privately(file: &File) -> Result<MapMut, String> {
    MapMut::with_options()
        .copy()
        .map(file)
        .map_err(|error| format!("private mapping failed: {error:?}"))
}

/// What two opens were shown through private mappings after one of them
/// wrote.
struct Mapped {
    /// What the writing open's mapping held.
    writer: Vec<u8>,
    /// What a reader's mapping held, when the reader made it before the
    /// writer read through its own and used it afterwards.
    reader_mapped_before: Vec<u8>,
    /// What a mapping the reader made after that held.
    reader_mapped_after: Vec<u8>,
    /// What the writing open read back with `read()`.
    writer_read: Vec<u8>,
}

/// Open the file for reading and for writing, overwrite its start through
/// the second open, and report what private mappings of the two are shown.
/// `None` means this environment skipped.
///
/// The reader maps first and uses its mapping only after the writer has
/// read through its own.
fn private_mappings_beside_a_writer(options: ProbeOptions) -> Result<Option<Mapped>, String> {
    let Some(probe) = Probe::mount(options)? else {
        return Ok(None);
    };
    let path = probe.file();
    let reader = File::open(&path).map_err(|error| format!("open for reading failed: {error}"))?;
    let writer = OpenOptions::new()
        .read(true)
        .write(true)
        .open(&path)
        .map_err(|error| format!("open for writing failed: {error}"))?;
    writer
        .write_all_at(OVERWRITE.bytes, OVERWRITE.offset)
        .map_err(|error| format!("write failed: {error}"))?;

    let reader_map = map_privately(&reader)?;
    let writer_map = map_privately(&writer)?;
    let mapped = Mapped {
        writer: writer_map.to_vec(),
        reader_mapped_before: reader_map.to_vec(),
        reader_mapped_after: map_privately(&reader)?.to_vec(),
        writer_read: read_all(&writer)?,
    };
    println!(
        "MAPPED: writer {:?}, reader mapped before {:?}, reader mapped after {:?}; the writer \
         read {:?}",
        text(&mapped.writer),
        text(&mapped.reader_mapped_before),
        text(&mapped.reader_mapped_after),
        text(&mapped.writer_read),
    );
    println!("SEEN: {:?}", probe.seen());
    Ok(Some(mapped))
}

/// The errno a mapping attempt failed with, or `None` if it made a mapping.
fn refusal<T>(attempt: vmap::Result<T>) -> Option<i32> {
    attempt.err().and_then(|error| error.raw_os_error())
}

/// The kernel refuses a shared mapping of a file opened with direct I/O with
/// `ENODEV`, for a read-only mapping of a reader's open as well as for a
/// writable mapping of a writer's.
#[test]
fn a_shared_mapping_of_a_direct_io_open_is_refused_as_no_such_device() -> Result<(), String> {
    let Some(probe) = Probe::mount(ProbeOptions::uncached())? else {
        return Ok(());
    };
    let path = probe.file();
    let reader = File::open(&path).map_err(|error| format!("open for reading failed: {error}"))?;
    let writer = OpenOptions::new()
        .read(true)
        .write(true)
        .open(&path)
        .map_err(|error| format!("open for writing failed: {error}"))?;

    assert_eq!(
        refusal(Map::with_options().map(&reader)),
        Some(libc::ENODEV)
    );
    assert_eq!(
        refusal(MapMut::with_options().map(&writer)),
        Some(libc::ENODEV)
    );
    Ok(())
}

/// A `read()` on an open with direct I/O arrives naming a lock owner. A read
/// the kernel makes to fill its page cache, here for a private mapping of
/// the same open, names none.
#[test]
fn a_read_call_names_a_lock_owner_and_a_read_for_the_page_cache_names_none() -> Result<(), String> {
    let Some(probe) = Probe::mount(ProbeOptions::uncached())? else {
        return Ok(());
    };
    let file =
        File::open(probe.file()).map_err(|error| format!("open for reading failed: {error}"))?;

    assert_eq!(read_all(&file)?, SAVED);
    let read_calls = owners_of_reads(&probe.seen());
    assert_eq!(map_privately(&file)?.to_vec(), SAVED);
    let all = owners_of_reads(&probe.seen());

    println!("READS: {all:?}");
    assert!(!read_calls.is_empty() && read_calls.iter().all(|named| *named));
    let for_the_cache = &all[read_calls.len()..];
    assert!(!for_the_cache.is_empty() && for_the_cache.iter().all(|named| !*named));
    Ok(())
}

/// Whether each read in `seen` named a lock owner, in order.
fn owners_of_reads(seen: &[Seen]) -> Vec<bool> {
    seen.iter()
        .filter_map(|call| match call {
            Seen::Read { named_owner, .. } => Some(*named_owner),
            _ => None,
        })
        .collect()
}

/// Direct I/O on every open does not keep unsaved bytes out of a private
/// mapping. A reader that mapped the file before the writer read through a
/// mapping of its own was shown what the writer wrote and nobody saved. A
/// mapping the reader made afterwards held the saved bytes.
#[test]
fn a_private_mapping_is_shown_bytes_another_open_wrote_and_nobody_saved() -> Result<(), String> {
    let Some(mapped) = private_mappings_beside_a_writer(ProbeOptions::uncached())? else {
        return Ok(());
    };

    assert_eq!(mapped.writer, staged(OVERWRITE));
    assert_eq!(mapped.reader_mapped_before, staged(OVERWRITE));
    assert_eq!(mapped.reader_mapped_after, SAVED);
    Ok(())
}

/// When the filesystem answers every read that names no lock owner with the
/// saved bytes, no mapping holds anything else: not the reader's, and not
/// the writer's own. The writer still reads back what it wrote with
/// `read()`.
#[test]
fn saved_bytes_for_ownerless_reads_keep_unsaved_bytes_out_of_every_mapping() -> Result<(), String> {
    let options = ProbeOptions {
        saved_bytes_for_ownerless_reads: true,
        ..ProbeOptions::uncached()
    };
    let Some(mapped) = private_mappings_beside_a_writer(options)? else {
        return Ok(());
    };

    assert_eq!(mapped.writer, SAVED);
    assert_eq!(mapped.reader_mapped_before, SAVED);
    assert_eq!(mapped.reader_mapped_after, SAVED);
    assert_eq!(mapped.writer_read, staged(OVERWRITE));
    Ok(())
}
