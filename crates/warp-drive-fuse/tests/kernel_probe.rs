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
//! the kernel gave it. Options change that for some tests: one answers a
//! read that names no lock owner with the saved bytes on any handle, and
//! others change which length a handle is told or how many nodes the file
//! has. `ProbeOptions` says what each does.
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
use std::io::{self, BufRead, BufReader, Seek, SeekFrom, Write};
use std::os::fd::AsRawFd;
use std::os::unix::fs::{FileExt, MetadataExt};
use std::os::unix::process::ExitStatusExt;
use std::path::PathBuf;
use std::process::{Command, Stdio};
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

/// Which length the probe answers with when the kernel asks on behalf of a
/// handle that has a length of its own.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Lengths {
    /// The handle's own length, always. This is what the staging mount does.
    Own,
    /// The saved length, always.
    Saved,
    /// The saved length to the truncation itself, and the handle's own to a
    /// `getattr` that names it.
    SavedToTruncation,
    /// The handle's own length when it is longer than the saved one, and the
    /// saved length otherwise.
    NeverShorter,
}

/// How one probe mount is configured.
#[derive(Clone, Copy)]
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
    /// The bytes the file holds.
    saved: &'static [u8],
    /// Which length a handle that has its own is answered with.
    lengths: Lengths,
    /// Take a truncation that names no handle to be of the thread's newest
    /// open, if that thread has looked nothing up since it.
    o_trunc_by_thread: bool,
    /// Answer every lookup of the file with a node never given out before,
    /// so that two opens by path share none of the kernel's state for a file.
    node_for_each_lookup: bool,
    /// While a node has more than one open, never answer for it with less
    /// than the saved length, and refuse with `ESTALE` an open with
    /// `O_TRUNC` of a node that is open already.
    guard_shared_nodes: bool,
}

impl std::fmt::Debug for ProbeOptions {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ProbeOptions")
            .field("atomic_o_trunc", &self.atomic_o_trunc)
            .field("writer_direct_io", &self.writer_direct_io)
            .field("reader_direct_io", &self.reader_direct_io)
            .field("attr_ttl", &self.attr_ttl)
            .field(
                "saved_bytes_for_ownerless_reads",
                &self.saved_bytes_for_ownerless_reads,
            )
            .field("saved_length", &self.saved.len())
            .field("lengths", &self.lengths)
            .field("o_trunc_by_thread", &self.o_trunc_by_thread)
            .field("node_for_each_lookup", &self.node_for_each_lookup)
            .field("guard_shared_nodes", &self.guard_shared_nodes)
            .finish()
    }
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
            saved: SAVED,
            lengths: Lengths::Own,
            o_trunc_by_thread: false,
            node_for_each_lookup: false,
            guard_shared_nodes: false,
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
            saved: SAVED,
            lengths: Lengths::Own,
            o_trunc_by_thread: false,
            node_for_each_lookup: false,
            guard_shared_nodes: false,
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
    /// How many nodes it has given out beyond the first.
    nodes: u64,
    /// The handle each node's first open for writing was given.
    node_writers: HashMap<u64, u64>,
    /// How many handles each node has open.
    node_opens: HashMap<u64, u64>,
    /// The handle of each thread's newest open, until the thread looks
    /// something up.
    just_opened: HashMap<u32, u64>,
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

    /// The attributes of the file as node `ino`, as `handle` is to see them:
    /// the length of its private copy if it has one and the options let it be
    /// told, and the saved length otherwise.
    ///
    /// With a node for each lookup, a question that names no handle is about
    /// the one open that node was given to, so it is answered for that open.
    fn file_attr(
        &self,
        state: &ProbeState,
        ino: u64,
        handle: Option<u64>,
        for_a_truncation: bool,
    ) -> FileAttr {
        let saved = self.options.saved.len();
        let handle = handle.or_else(|| {
            self.options
                .node_for_each_lookup
                .then(|| state.node_writers.get(&ino).copied())
                .flatten()
        });
        let own = handle
            .and_then(|handle| state.copies.get(&handle))
            .map_or(saved, Vec::len);
        let shared = self.options.guard_shared_nodes
            && state.node_opens.get(&ino).is_some_and(|opens| *opens > 1);
        let told = match self.options.lengths {
            _ if shared => own.max(saved),
            Lengths::Own => own,
            Lengths::Saved => saved,
            Lengths::SavedToTruncation if for_a_truncation => saved,
            Lengths::SavedToTruncation => own,
            Lengths::NeverShorter => own.max(saved),
        };
        self.attr(ino, FileType::RegularFile, told as u64)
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

    fn lookup(&self, req: &Request, parent: INodeNo, name: &OsStr, reply: ReplyEntry) {
        if parent.0 == ROOT_INO && name == OsStr::new(FILE_NAME) {
            let mut state = self.state();
            state.just_opened.remove(&req.pid());
            let ino = if self.options.node_for_each_lookup {
                state.nodes += 1;
                FILE_INO + state.nodes
            } else {
                FILE_INO
            };
            reply.entry(
                &self.options.attr_ttl,
                &self.file_attr(&state, ino, None, false),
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
            FILE_INO.. => {
                let handle = fh.map(|fh| fh.0);
                let mut state = self.state();
                state.seen.push(Seen::Getattr { handle });
                reply.attr(
                    &self.options.attr_ttl,
                    &self.file_attr(&state, ino.0, handle, false),
                );
            }
            _ => reply.error(Errno::ENOENT),
        }
    }

    fn open(&self, req: &Request, ino: INodeNo, flags: OpenFlags, reply: ReplyOpen) {
        if ino.0 < FILE_INO {
            reply.error(Errno::EISDIR);
            return;
        }
        let for_writing = flags.acc_mode() != OpenAccMode::O_RDONLY;
        let o_trunc = flags.0 & libc::O_TRUNC != 0;
        let mut state = self.state();
        if self.options.guard_shared_nodes && o_trunc && state.node_opens.contains_key(&ino.0) {
            reply.error(Errno::ESTALE);
            return;
        }
        *state.node_opens.entry(ino.0).or_default() += 1;
        state.opened += 1;
        let handle = state.opened;
        if for_writing {
            let copy = if o_trunc {
                Vec::new()
            } else {
                self.options.saved.to_vec()
            };
            state.copies.insert(handle, copy);
            state.node_writers.entry(ino.0).or_insert(handle);
        }
        state.just_opened.insert(req.pid(), handle);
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
        let bytes = own.map_or(self.options.saved, Vec::as_slice);
        reply.data(slice(bytes, offset, size));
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
        req: &Request,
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
        if ino.0 < FILE_INO {
            reply.error(Errno::EPERM);
            return;
        }
        let named = fh.map(|fh| fh.0);
        let mut state = self.state();
        let handle = named.or_else(|| {
            self.options
                .o_trunc_by_thread
                .then(|| state.just_opened.get(&req.pid()).copied())
                .flatten()
        });
        if let Some(size) = size {
            state.seen.push(Seen::SetSize {
                size,
                handle: named,
            });
            // A size with no handle changes nothing, unless the options say
            // whose it is: the probe cannot tell whose copy it was meant for.
            // The call still succeeds, so the system call that caused it does.
            if let (Some(copy), Ok(len)) = (
                handle.and_then(|handle| state.copies.get_mut(&handle)),
                usize::try_from(size),
            ) {
                copy.resize(len, 0);
            }
        }
        reply.attr(
            &self.options.attr_ttl,
            &self.file_attr(&state, ino.0, handle, size.is_some()),
        );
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
        ino: INodeNo,
        fh: FileHandle,
        _flags: OpenFlags,
        _lock_owner: Option<LockOwner>,
        _flush: bool,
        reply: ReplyEmpty,
    ) {
        let mut state = self.state();
        state.copies.remove(&fh.0);
        if let Some(opens) = state.node_opens.get_mut(&ino.0) {
            *opens -= 1;
            if *opens == 0 {
                state.node_opens.remove(&ino.0);
            }
        }
        reply.ok();
    }
}

/// A mounted probe. Dropping it unmounts.
struct Probe {
    mount_point: PathBuf,
    state: Arc<Mutex<ProbeState>>,
    /// The bytes its file holds.
    saved: &'static [u8],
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
            saved: options.saved,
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

// ── Whether a handle's length can be kept from everyone else ────────────

/// A file longer than a page, on any page size up to 64 KiB: three times
/// that many bytes.
static LONG: [u8; 3 * 65_536] = [b'L'; 3 * 65_536];

/// The environment variable that tells the second process which file to map.
const MAPPED_FILE: &str = "WARP_DRIVE_PROBE_MAPPED_FILE";

/// What the second process prints before each summary of what it read.
const HELD: &str = "SECOND PROCESS HELD ";

/// The name of the test that is the second process.
const SECOND_PROCESS: &str = "the_second_process_maps_the_probes_file_and_reads_it_twice";

/// How many bytes the second process reports from the start of its mapping
/// and how many from its end, or all of them if it has fewer. It is no more
/// than the smallest page, so a long file's start is within its first page.
const EDGE: usize = 4096;

/// The first `EDGE` bytes of `bytes`, or all of them.
fn first_bytes(bytes: &[u8]) -> &[u8] {
    &bytes[..bytes.len().min(EDGE)]
}

/// The last `EDGE` bytes of `bytes`, or all of them.
fn last_bytes(bytes: &[u8]) -> &[u8] {
    &bytes[bytes.len().saturating_sub(EDGE)..]
}

/// Not a test of its own. It is the second process of the tests below, which
/// start this test binary again to run it with the file to map in
/// `MAPPED_FILE`. It maps the file privately and reports the mapping's first
/// bytes and then its last ones, waits for a line on its input, and reports
/// both again. Started any other way it does nothing.
///
/// It is a process of its own because reading a mapping past the end of its
/// file ends the process that reads it.
#[test]
#[ignore = "the second process of the isolation tests, which start it themselves"]
fn the_second_process_maps_the_probes_file_and_reads_it_twice() -> Result<(), String> {
    let Some(path) = std::env::var_os(MAPPED_FILE) else {
        return Ok(());
    };
    let file = File::open(path).map_err(|error| format!("open failed: {error}"))?;
    let mapping = map_privately(&file)?;
    let report = || {
        println!("{HELD}{}", first_bytes(&mapping).escape_ascii());
        println!("{HELD}{}", last_bytes(&mapping).escape_ascii());
    };
    report();
    let mut word = String::new();
    io::stdin()
        .read_line(&mut word)
        .map_err(|error| format!("no word from the first process: {error}"))?;
    report();
    Ok(())
}

/// What became of a process that had the file mapped while another open
/// staged a change nobody saved.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Bystander {
    /// It read the saved bytes again at both ends of its mapping, and ended
    /// normally.
    KeptTheFile,
    /// It read the start of its mapping again, and reading the end of it
    /// ended it with `SIGBUS`.
    LostTheEnd,
    /// Reading the start of its mapping ended it with `SIGBUS`.
    LostTheFile,
}

/// Start a second process that maps the probe's file and reads it, make
/// `change` in this one, and report what became of the second process when
/// it read its mapping again. Whatever `change` returns is held open until
/// then.
fn bystander_of<T>(
    options: ProbeOptions,
    change: impl FnOnce(&Probe) -> Result<T, String>,
) -> Result<Option<Bystander>, String> {
    let Some(probe) = Probe::mount(options)? else {
        return Ok(None);
    };
    bystander_that_maps(&probe, &probe.file(), || change(&probe)).map(Some)
}

/// The same on a mounted probe, with a second process that opens the file
/// as `mapped`.
fn bystander_that_maps<T>(
    probe: &Probe,
    mapped: &std::path::Path,
    change: impl FnOnce() -> Result<T, String>,
) -> Result<Bystander, String> {
    let saved = probe.saved;
    let this_binary =
        std::env::current_exe().map_err(|error| format!("no path to this binary: {error}"))?;
    let mut child = Command::new(this_binary)
        .args(["--exact", SECOND_PROCESS, "--ignored", "--nocapture"])
        .env(MAPPED_FILE, mapped)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|error| format!("the second process did not start: {error}"))?;
    let output = child.stdout.take().ok_or("the second process is silent")?;
    let mut held = BufReader::new(output).lines().filter_map(|line| {
        let line = line.ok()?;
        line.split_once(HELD).map(|(_, rest)| rest.to_owned())
    });
    let start = first_bytes(saved).escape_ascii().to_string();
    let end = last_bytes(saved).escape_ascii().to_string();
    let first = [held.next(), held.next()];
    if first != [Some(start.clone()), Some(end.clone())] {
        return Err(format!("the second process first read {first:?}"));
    }

    let kept_open = change()?;
    let mut input = child.stdin.take().ok_or("the second process is deaf")?;
    input
        .write_all(b"read again\n")
        .map_err(|error| format!("the second process was not told to go on: {error}"))?;
    drop(input);
    let again = [held.next(), held.next()];
    let status = child
        .wait()
        .map_err(|error| format!("the second process could not be waited for: {error}"))?;
    drop(kept_open);
    println!("BYSTANDER: ended with {status}");

    let bus_error = status.signal() == Some(libc::SIGBUS);
    match again {
        [Some(a), Some(b)] if a == start && b == end && status.success() => {
            Ok(Bystander::KeptTheFile)
        }
        [Some(a), None] if a == start && bus_error => Ok(Bystander::LostTheEnd),
        [None, None] if bus_error => Ok(Bystander::LostTheFile),
        other => Err(format!(
            "the second process read {other:?} and ended with {status}"
        )),
    }
}

/// Open the probe's file for reading and writing.
fn open_to_write(probe: &Probe) -> Result<File, String> {
    OpenOptions::new()
        .read(true)
        .write(true)
        .open(probe.file())
        .map_err(|error| format!("open for writing failed: {error}"))
}

/// Open the probe's file for writing with `O_TRUNC`.
fn open_truncated(probe: &Probe) -> Result<File, String> {
    OpenOptions::new()
        .read(true)
        .write(true)
        .truncate(true)
        .open(probe.file())
        .map_err(|error| format!("open with O_TRUNC failed: {error}"))
}

/// Open the probe's file and truncate it to `size` through that open.
fn truncated_to(probe: &Probe, size: u64) -> Result<File, String> {
    let writer = open_to_write(probe)?;
    writer
        .set_len(size)
        .map_err(|error| format!("ftruncate failed: {error}"))?;
    Ok(writer)
}

/// Where a seek to the end of `file` lands.
fn end_of(mut file: &File) -> Result<u64, String> {
    file.seek(SeekFrom::End(0))
        .map_err(|error| format!("lseek failed: {error}"))
}

/// The length a `stat` of the probe's file by path reports to another
/// process.
fn stat_the_path(probe: &Probe) -> Result<u64, String> {
    let output = Command::new("stat")
        .arg("--format=%s")
        .arg(probe.file())
        .output()
        .map_err(|error| format!("stat did not start: {error}"))?;
    if !output.status.success() {
        return Err(format!(
            "stat failed: {}",
            String::from_utf8_lossy(&output.stderr)
        ));
    }
    String::from_utf8_lossy(&output.stdout)
        .trim()
        .parse()
        .map_err(|error| format!("stat reported no length: {error}"))
}

/// What one way of answering for lengths gives every surface that shows one.
/// The appends were measured on a probe mount of their own, each bystander
/// on one, and the other fields on one between them.
#[derive(Debug, PartialEq, Eq)]
struct Isolation {
    /// Whether, after a truncation to nothing, `read()` through the
    /// truncating open returns nothing and through another the saved bytes.
    each_reads_its_own: bool,
    /// Where a seek to the end lands for a handle truncated to nothing.
    end_when_truncated: u64,
    /// Where it lands for a handle that wrote nine bytes past the end.
    end_when_extended: u64,
    /// Where it lands for the truncated handle once another open has asked
    /// for the length of the path.
    end_after_a_stat: u64,
    /// What a `stat` of the path reports while a handle is truncated.
    path_when_truncated: u64,
    /// Where the second of two appends of four bytes arrives, and where the
    /// descriptor is afterwards.
    appends: (u64, u64),
    /// The same with a `stat` of the path between the two.
    appends_around_a_stat: (u64, u64),
    /// A process with the file mapped, after an `ftruncate()` to nothing.
    beside_ftruncate: Bystander,
    /// The same, when the truncating handle then seeks to its end.
    beside_ftruncate_and_a_seek: Bystander,
    /// The same, after an `open()` with `O_TRUNC`.
    beside_o_trunc: Bystander,
}

/// Where the second of two four-byte appends arrives, and where the
/// descriptor is afterwards.
fn second_append_and_position(probe: &Probe, stat_between: bool) -> Result<(u64, u64), String> {
    let mut file = OpenOptions::new()
        .append(true)
        .open(probe.file())
        .map_err(|error| format!("open for appending failed: {error}"))?;
    for (index, bytes) in [b"one\n", b"two\n"].into_iter().enumerate() {
        if index == 1 && stat_between {
            stat_the_path(probe)?;
        }
        file.write_all(bytes)
            .map_err(|error| format!("append failed: {error}"))?;
    }
    let arrived = probe
        .seen()
        .iter()
        .rev()
        .find_map(|call| match call {
            Seen::Write { offset, .. } => Some(*offset),
            _ => None,
        })
        .ok_or("no write arrived")?;
    file.stream_position()
        .map(|position| (arrived, position))
        .map_err(|error| format!("lseek failed: {error}"))
}

/// Measure every surface under `options`. `None` means this environment
/// skipped.
fn isolation(options: ProbeOptions) -> Result<Option<Isolation>, String> {
    let Some(probe) = Probe::mount(options)? else {
        return Ok(None);
    };
    let reader =
        File::open(probe.file()).map_err(|error| format!("open for reading failed: {error}"))?;
    let truncated = truncated_to(&probe, 0)?;
    let path_when_truncated = stat_the_path(&probe)?;
    let each_reads_its_own =
        read_all(&truncated)?.is_empty() && read_all(&reader)? == options.saved;
    let end_when_truncated = end_of(&truncated)?;
    stat_the_path(&probe)?;
    let end_after_a_stat = end_of(&truncated)?;
    let extended = open_to_write(&probe)?;
    extended
        .write_all_at(EXTEND.bytes, options.saved.len() as u64)
        .map_err(|error| format!("write failed: {error}"))?;
    let end_when_extended = end_of(&extended)?;

    let Some(probe) = Probe::mount(options)? else {
        return Ok(None);
    };
    let appends = second_append_and_position(&probe, false)?;
    let appends_around_a_stat = second_append_and_position(&probe, true)?;

    let (Some(beside_ftruncate), Some(beside_ftruncate_and_a_seek), Some(beside_o_trunc)) = (
        bystander_of(options, |probe| truncated_to(probe, 0))?,
        bystander_of(options, |probe| {
            let writer = truncated_to(probe, 0)?;
            end_of(&writer)?;
            Ok(writer)
        })?,
        bystander_of(options, open_truncated)?,
    ) else {
        return Ok(None);
    };
    let measured = Isolation {
        each_reads_its_own,
        end_when_truncated,
        end_when_extended,
        end_after_a_stat,
        path_when_truncated,
        appends,
        appends_around_a_stat,
        beside_ftruncate,
        beside_ftruncate_and_a_seek,
        beside_o_trunc,
    };
    println!("ISOLATION on kernel {}: {measured:?}", kernel_release());
    Ok(Some(measured))
}

/// The staging mount's own rules, with `lengths` in place of its rule for
/// lengths.
const fn staging_rules(lengths: Lengths) -> ProbeOptions {
    ProbeOptions {
        atomic_o_trunc: true,
        saved_bytes_for_ownerless_reads: true,
        lengths,
        ..ProbeOptions::uncached()
    }
}

/// Nothing is wrong for anyone but the handles and processes the fields
/// name: what the kernel would show if each open had the file to itself.
const EVERY_GUARANTEE: Isolation = Isolation {
    each_reads_its_own: true,
    end_when_truncated: 0,
    end_when_extended: SAVED_END + 9,
    end_after_a_stat: 0,
    path_when_truncated: SAVED_END,
    appends: (SAVED_END + 4, SAVED_END + 8),
    appends_around_a_stat: (SAVED_END + 4, SAVED_END + 8),
    beside_ftruncate: Bystander::KeptTheFile,
    beside_ftruncate_and_a_seek: Bystander::KeptTheFile,
    beside_o_trunc: Bystander::KeptTheFile,
};

/// Answering every question for a handle with the handle's own length, as
/// the staging mount does, gives the handle the right end and ends a process
/// that maps the file, however the truncation was made.
#[test]
fn a_handles_own_length_ends_a_process_that_maps_the_file() -> Result<(), String> {
    let Some(measured) = isolation(staging_rules(Lengths::Own))? else {
        return Ok(());
    };
    assert_eq!(
        measured,
        Isolation {
            appends_around_a_stat: (SAVED_END, SAVED_END + 4),
            beside_ftruncate: Bystander::LostTheFile,
            beside_ftruncate_and_a_seek: Bystander::LostTheFile,
            beside_o_trunc: Bystander::LostTheFile,
            ..EVERY_GUARANTEE
        }
    );
    Ok(())
}

/// Answering the truncation itself with the saved length only delays the
/// harm. The process is ended as soon as the truncated handle asks for its
/// own end and is told it.
#[test]
fn hiding_the_truncation_alone_ends_the_process_at_the_handles_next_seek() -> Result<(), String> {
    let Some(measured) = isolation(staging_rules(Lengths::SavedToTruncation))? else {
        return Ok(());
    };
    assert_eq!(
        measured,
        Isolation {
            appends_around_a_stat: (SAVED_END, SAVED_END + 4),
            beside_ftruncate_and_a_seek: Bystander::LostTheFile,
            beside_o_trunc: Bystander::LostTheFile,
            ..EVERY_GUARANTEE
        }
    );
    Ok(())
}

/// The same is true of `fstat` where the kernel names the handle for it. The
/// process is ended exactly when `fstat` told the handle its own length, so
/// on a kernel that names no handle it lives and `fstat` is wrong.
#[test]
fn an_fstat_that_reports_a_truncated_handles_own_length_ends_the_process() -> Result<(), String> {
    let mut told = None;
    let Some(bystander) = bystander_of(staging_rules(Lengths::SavedToTruncation), |probe| {
        let writer = truncated_to(probe, 0)?;
        told = Some(size_of(&writer)?);
        Ok(writer)
    })?
    else {
        return Ok(());
    };
    println!("FSTAT on kernel {}: told {told:?}", kernel_release());
    let expected = match told {
        Some(0) => Bystander::LostTheFile,
        Some(SAVED_END) => Bystander::KeptTheFile,
        other => return Err(format!("fstat reported {other:?}")),
    };
    assert_eq!(bystander, expected);
    Ok(())
}

/// Never answering with less than the saved length keeps the process
/// through an `ftruncate()` and everything the handle asks afterwards. A
/// truncated handle's end is then the saved end. No reply reaches an
/// `open()` that carries `O_TRUNC`: the kernel cuts the file short itself.
#[test]
fn never_answering_a_shorter_length_keeps_the_process_except_from_atomic_o_trunc()
-> Result<(), String> {
    let Some(measured) = isolation(staging_rules(Lengths::NeverShorter))? else {
        return Ok(());
    };
    assert_eq!(
        measured,
        Isolation {
            end_when_truncated: SAVED_END,
            end_after_a_stat: SAVED_END,
            appends_around_a_stat: (SAVED_END, SAVED_END + 4),
            beside_o_trunc: Bystander::LostTheFile,
            ..EVERY_GUARANTEE
        }
    );
    Ok(())
}

/// Answering with the saved length always protects nobody that never
/// answering with a shorter one does not, and loses an extended handle its
/// end as well.
#[test]
fn always_answering_the_saved_length_costs_an_extended_handle_its_end_too() -> Result<(), String> {
    let Some(measured) = isolation(staging_rules(Lengths::Saved))? else {
        return Ok(());
    };
    assert_eq!(
        measured,
        Isolation {
            end_when_truncated: SAVED_END,
            end_when_extended: SAVED_END,
            end_after_a_stat: SAVED_END,
            appends_around_a_stat: (SAVED_END, SAVED_END + 4),
            beside_o_trunc: Bystander::LostTheFile,
            ..EVERY_GUARANTEE
        }
    );
    Ok(())
}

/// Never shorter, with atomic `O_TRUNC` declined and the truncation that
/// then follows the open matched to it by thread.
const fn never_shorter_and_o_trunc_by_thread() -> ProbeOptions {
    ProbeOptions {
        atomic_o_trunc: false,
        o_trunc_by_thread: true,
        ..staging_rules(Lengths::NeverShorter)
    }
}

/// Without atomic `O_TRUNC` the kernel sends the truncation of such an open
/// as a call of its own, and the reply to that one is heeded. So the process
/// survives every truncation. What is left wrong is the truncated handle's
/// end and the position of a descriptor that appends.
#[test]
fn with_atomic_o_trunc_declined_the_process_survives_every_truncation() -> Result<(), String> {
    let Some(measured) = isolation(never_shorter_and_o_trunc_by_thread())? else {
        return Ok(());
    };
    assert_eq!(
        measured,
        Isolation {
            end_when_truncated: SAVED_END,
            end_after_a_stat: SAVED_END,
            appends_around_a_stat: (SAVED_END, SAVED_END + 4),
            ..EVERY_GUARANTEE
        }
    );
    Ok(())
}

/// The truncation of an open with `O_TRUNC` names no handle, and neither
/// does a truncation by path. When names are not kept, a thread that
/// truncates by the file's own path looks the name up first, and a thread
/// that opens looks nothing up between its open and its truncation. So the
/// probe does not take the first for the second.
#[test]
fn a_truncation_with_no_handle_can_be_matched_to_its_open_by_thread() -> Result<(), String> {
    let Some(probe) = Probe::mount(never_shorter_and_o_trunc_by_thread())? else {
        return Ok(());
    };
    let truncated = open_truncated(&probe)?;
    let plain = open_to_write(&probe)?;
    nix::unistd::truncate(&probe.file(), 0)
        .map_err(|error| format!("truncate by path failed: {error}"))?;

    let seen = probe.seen();
    assert_eq!(
        set_sizes(&seen),
        [&Seen::SetSize {
            size: 0,
            handle: None
        }; 2]
    );
    assert_eq!(read_all(&truncated)?, b"");
    assert_eq!(read_all(&plain)?, SAVED);
    Ok(())
}

/// A node for each lookup, with every length a handle's own.
const fn a_node_for_each_open() -> ProbeOptions {
    ProbeOptions {
        node_for_each_lookup: true,
        ..staging_rules(Lengths::Own)
    }
}

/// When every lookup of the name is answered with a new node, each open by
/// path has the kernel's state for a file to itself, and every guarantee
/// holds at once.
#[test]
fn a_node_for_each_open_keeps_every_guarantee_at_once() -> Result<(), String> {
    for options in [a_node_for_each_open(), a_node_for_each_open_guarded()] {
        let Some(measured) = isolation(options)? else {
            return Ok(());
        };
        assert_eq!(measured, EVERY_GUARANTEE);
    }
    Ok(())
}

/// `fstat` is right there too, whether or not the kernel names the handle:
/// the node it asks about was given to one open.
#[test]
fn with_a_node_for_each_open_fstat_reports_the_handles_own_length() -> Result<(), String> {
    let Some(probe) = Probe::mount(a_node_for_each_open())? else {
        return Ok(());
    };
    let truncated = truncated_to(&probe, 0)?;
    let extended = open_to_write(&probe)?;
    extended
        .write_all_at(EXTEND.bytes, EXTEND.offset)
        .map_err(|error| format!("write failed: {error}"))?;
    let reader =
        File::open(probe.file()).map_err(|error| format!("open for reading failed: {error}"))?;

    assert_eq!(size_of(&truncated)?, 0);
    assert_eq!(size_of(&extended)?, SAVED_END + 9);
    assert_eq!(size_of(&reader)?, SAVED_END);
    Ok(())
}

/// The inode number `metadata` of an open file reports.
fn inode_of(file: &File) -> Result<u64, String> {
    file.metadata()
        .map(|metadata| metadata.ino())
        .map_err(|error| format!("fstat failed: {error}"))
}

/// Whether two opens of the probe's file by path can both hold an exclusive
/// `flock` on it. The kernel keeps those locks for this filesystem.
fn two_opens_both_lock(probe: &Probe) -> Result<bool, String> {
    let (first, second) = (open_to_write(probe)?, open_to_write(probe)?);
    first
        .try_lock()
        .map_err(|error| format!("the first lock failed: {error}"))?;
    match second.try_lock() {
        Ok(()) => Ok(true),
        Err(fs::TryLockError::WouldBlock) => Ok(false),
        Err(error) => Err(format!("the second lock failed: {error}")),
    }
}

/// What a node for each open costs. Two opens of one path report two inode
/// numbers, so a program that asks whether they are one file is told no.
/// And an advisory lock one takes is not seen by the other. With one node
/// both are as on any filesystem.
#[test]
fn a_node_for_each_open_splits_the_files_identity_and_its_locks() -> Result<(), String> {
    let (Some(split), Some(whole)) = (
        Probe::mount(a_node_for_each_open())?,
        Probe::mount(staging_rules(Lengths::Own))?,
    ) else {
        return Ok(());
    };
    for (probe, is_split) in [(&split, true), (&whole, false)] {
        let (first, second) = (open_to_write(probe)?, open_to_write(probe)?);
        assert_eq!(inode_of(&first)? != inode_of(&second)?, is_split);
        let by_path = fs::metadata(probe.file())
            .map_err(|error| format!("stat failed: {error}"))?
            .ino();
        assert_eq!(
            by_path != inode_of(&first)? && by_path != inode_of(&second)?,
            is_split
        );
        assert_eq!(two_opens_both_lock(probe)?, is_split);
    }
    Ok(())
}

/// An open that looks no name up gets no node of its own. Opening
/// `/proc/self/fd/N` opens the node that descriptor has, so the two share
/// the kernel's state again.
#[test]
fn reopening_a_descriptor_through_proc_shares_its_node() -> Result<(), String> {
    let Some(probe) = Probe::mount(a_node_for_each_open())? else {
        return Ok(());
    };
    let writer = open_to_write(&probe)?;
    let reopened = File::open(format!("/proc/self/fd/{}", writer.as_raw_fd()))
        .map_err(|error| format!("reopening the descriptor failed: {error}"))?;

    assert_eq!(inode_of(&reopened)?, inode_of(&writer)?);
    Ok(())
}

/// In a file longer than a page, a truncation to a length inside the first
/// page leaves a mapping that page and takes the later ones. Never answering
/// with a shorter length keeps them all.
#[test]
fn a_truncation_inside_the_first_page_takes_the_later_pages_from_a_mapping() -> Result<(), String> {
    let long = |lengths| ProbeOptions {
        saved: &LONG,
        ..staging_rules(lengths)
    };
    let to_ten_bytes = |probe: &Probe| truncated_to(probe, 10);
    let (Some(own), Some(never_shorter)) = (
        bystander_of(long(Lengths::Own), to_ten_bytes)?,
        bystander_of(long(Lengths::NeverShorter), to_ten_bytes)?,
    ) else {
        return Ok(());
    };

    assert_eq!(own, Bystander::LostTheEnd);
    assert_eq!(never_shorter, Bystander::KeptTheFile);
    Ok(())
}

/// What `fstat` tells a truncated handle under each way of answering. It is
/// what the filesystem replies, so where the handle's own length may be told
/// it is told exactly when the kernel named the handle.
#[test]
fn fstat_tells_a_truncated_handle_what_the_reply_allows() -> Result<(), String> {
    for lengths in [
        Lengths::Own,
        Lengths::SavedToTruncation,
        Lengths::NeverShorter,
        Lengths::Saved,
    ] {
        let Some(probe) = Probe::mount(staging_rules(lengths))? else {
            return Ok(());
        };
        let writer = truncated_to(&probe, 0)?;
        let before = probe.seen().len();
        let told = size_of(&writer)?;
        let seen = probe.seen();
        let named = handles_asked_about(&seen, before, seen.len()) == [Some(probe.newest_handle())];
        println!("FSTAT under {lengths:?}: named {named}, told {told}");

        let may_be_told = matches!(lengths, Lengths::Own | Lengths::SavedToTruncation);
        let expected = if may_be_told && named { 0 } else { SAVED_END };
        assert_eq!(told, expected, "under {lengths:?}");
    }
    Ok(())
}

/// A node for each lookup, with a node that two opens share guarded.
const fn a_node_for_each_open_guarded() -> ProbeOptions {
    ProbeOptions {
        guard_shared_nodes: true,
        ..a_node_for_each_open()
    }
}

/// The path that opens the node `file` has, for this process and for others
/// of the same user, without looking the file's name up.
fn node_path_of(file: &File) -> PathBuf {
    PathBuf::from(format!(
        "/proc/{}/fd/{}",
        std::process::id(),
        file.as_raw_fd()
    ))
}

/// What becomes of a process that maps a file through a node another open
/// has too, when that open truncates to nothing, and when a third open of
/// the node asks for `O_TRUNC`. The third open's error comes with it.
fn beside_a_shared_node(
    options: ProbeOptions,
) -> Result<Option<(Bystander, Bystander, Option<i32>)>, String> {
    let (Some(first), Some(second)) = (Probe::mount(options)?, Probe::mount(options)?) else {
        return Ok(None);
    };
    let writer = open_to_write(&first)?;
    let beside_ftruncate = bystander_that_maps(&first, &node_path_of(&writer), || {
        writer
            .set_len(0)
            .map_err(|error| format!("ftruncate failed: {error}"))
    })?;

    let holder = open_to_write(&second)?;
    let mut refused_with = None;
    let beside_o_trunc = bystander_that_maps(&second, &node_path_of(&holder), || {
        let opened = OpenOptions::new()
            .write(true)
            .truncate(true)
            .open(node_path_of(&holder));
        refused_with = opened.as_ref().err().and_then(io::Error::raw_os_error);
        Ok(opened)
    })?;
    Ok(Some((beside_ftruncate, beside_o_trunc, refused_with)))
}

/// A process that maps the file through a node another open shares is ended
/// by that open's truncation, as with one node. A mount can keep it by
/// watching for a shared node: it then never answers for that node with a
/// shorter length, and refuses an open of it with `O_TRUNC`.
#[test]
fn a_shared_node_ends_the_process_unless_the_mount_guards_it() -> Result<(), String> {
    let (Some(bare), Some(guarded)) = (
        beside_a_shared_node(a_node_for_each_open())?,
        beside_a_shared_node(a_node_for_each_open_guarded())?,
    ) else {
        return Ok(());
    };
    assert_eq!(bare, (Bystander::LostTheFile, Bystander::LostTheFile, None));
    assert_eq!(
        guarded,
        (
            Bystander::KeptTheFile,
            Bystander::KeptTheFile,
            Some(libc::ESTALE)
        )
    );
    Ok(())
}

/// Opens by path that race with truncating ones, on the guarded mount. All
/// of them are granted, and each reads its own bytes. Whether any two shared
/// a node is printed and not asserted.
#[test]
fn racing_opens_by_path_are_all_granted_and_each_reads_its_own_bytes() -> Result<(), String> {
    let Some(probe) = Probe::mount(a_node_for_each_open_guarded())? else {
        return Ok(());
    };
    let racers = 8;
    let start = std::sync::Barrier::new(racers);
    let mut shared = 0;
    for _ in 0..100 {
        let opened = std::thread::scope(|scope| {
            let threads: Vec<_> = (0..racers)
                .map(|racer| {
                    let (start, probe) = (&start, &probe);
                    scope.spawn(move || {
                        start.wait();
                        if racer % 2 == 0 {
                            open_truncated(probe)
                        } else {
                            open_to_write(probe)
                        }
                    })
                })
                .collect();
            threads
                .into_iter()
                .map(|thread| thread.join().map_err(|_| "a racer panicked".to_owned())?)
                .collect::<Result<Vec<File>, String>>()
        })?;
        let mut inodes = Vec::new();
        for (racer, file) in opened.iter().enumerate() {
            let expected: &[u8] = if racer % 2 == 0 { b"" } else { SAVED };
            assert_eq!(read_all(file)?, expected);
            inodes.push(inode_of(file)?);
        }
        inodes.sort_unstable();
        inodes.dedup();
        shared += racers - inodes.len();
    }
    println!("RACING: {shared} of 800 opens shared a node with another");
    Ok(())
}

/// Matching by thread can pick the wrong handle. A truncation by path
/// through `/proc` looks up no name in this filesystem, so it is taken for
/// the thread's newest open, whichever file it named.
#[test]
fn a_truncation_through_proc_is_matched_to_the_wrong_open() -> Result<(), String> {
    let Some(probe) = Probe::mount(never_shorter_and_o_trunc_by_thread())? else {
        return Ok(());
    };
    let named = open_to_write(&probe)?;
    let newest = open_to_write(&probe)?;
    nix::unistd::truncate(&node_path_of(&named), 0)
        .map_err(|error| format!("truncate through /proc failed: {error}"))?;

    assert_eq!(read_all(&named)?, SAVED);
    assert_eq!(read_all(&newest)?, b"");
    Ok(())
}

/// The path the kernel reports for an open descriptor.
fn reported_path_of(file: &File) -> Result<String, String> {
    fs::read_link(node_path_of(file))
        .map(|path| path.to_string_lossy().into_owned())
        .map_err(|error| format!("readlink failed: {error}"))
}

/// Another cost of a node for each open. Once anyone looks the name up
/// again, the kernel reports an open descriptor's path as deleted, because
/// the name now belongs to another node.
#[test]
fn with_a_node_for_each_open_a_descriptors_path_is_reported_deleted() -> Result<(), String> {
    let (Some(split), Some(whole)) = (
        Probe::mount(a_node_for_each_open())?,
        Probe::mount(staging_rules(Lengths::Own))?,
    ) else {
        return Ok(());
    };
    for (probe, is_split) in [(&split, true), (&whole, false)] {
        let path = probe.file().to_string_lossy().into_owned();
        let reader = File::open(probe.file())
            .map_err(|error| format!("open for reading failed: {error}"))?;
        assert_eq!(reported_path_of(&reader)?, path);
        stat_the_path(probe)?;
        let expected = if is_split {
            format!("{path} (deleted)")
        } else {
            path
        };
        assert_eq!(reported_path_of(&reader)?, expected);
    }
    Ok(())
}

/// What the guard costs a handle whose node is shared: once it is truncated
/// it is told the saved length, by a seek and by `fstat`.
#[test]
fn a_truncated_handle_on_a_guarded_shared_node_is_told_the_saved_end() -> Result<(), String> {
    let Some(probe) = Probe::mount(a_node_for_each_open_guarded())? else {
        return Ok(());
    };
    let writer = open_to_write(&probe)?;
    let _shares_its_node = File::open(node_path_of(&writer))
        .map_err(|error| format!("reopening the descriptor failed: {error}"))?;
    writer
        .set_len(0)
        .map_err(|error| format!("ftruncate failed: {error}"))?;

    assert_eq!(read_all(&writer)?, b"");
    assert_eq!(end_of(&writer)?, SAVED_END);
    assert_eq!(size_of(&writer)?, SAVED_END);
    Ok(())
}
