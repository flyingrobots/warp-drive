// SPDX-License-Identifier: Apache-2.0
// © James Ross Ω FLYING•ROBOTS <https://github.com/flyingrobots>

//! A small filesystem for `speculation_scope.rs`, which asks what the kernel
//! does for three ways of scoping an unsaved change. It is not WARP DRIVE.
//!
//! It is an ordinary tree in memory, complete enough for Git and Vim, with
//! one kernel node for each file. It asks the kernel for nothing special, so
//! the kernel keeps locks, pages and attributes itself. The tree starts with
//! two directories that stand for two workspaces and hold a file of the same
//! name, and with a file that stands for committed content beside one that
//! stands for a transaction.
//!
//! `ScopeOptions` changes what each experiment needs changed.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::ffi::{OsStr, OsString};
use std::fs::{self, File, OpenOptions};
use std::io;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime};

use fuser::{
    BackgroundSession, BsdFileFlags, Config, Errno, FileAttr, FileHandle, FileType, FopenFlags,
    Generation, INodeNo, InitFlags, KernelConfig, LockOwner, MountOption, Notifier, OpenFlags,
    RenameFlags, ReplyAttr, ReplyCreate, ReplyData, ReplyDirectory, ReplyEmpty, ReplyEntry,
    ReplyOpen, ReplyWrite, Request, TimeOrNow, WriteFlags,
};

/// The file each workspace starts with.
pub(crate) const README: &str = "README.md";

/// The bytes every file starts with.
pub(crate) const SAVED: &[u8] = b"saved saved saved\n";

/// The file that stands for committed content.
pub(crate) const CANONICAL: &str = "canonical";

/// The file that stands for a transaction's private content.
pub(crate) const TRANSACTION: &str = "transaction";

/// How long a publication inside `fsync` goes on asking for the canonical
/// file.
pub(crate) const PATIENCE: Duration = Duration::from_secs(2);

/// How long the kernel may keep names and attributes, unless a node is made
/// for each lookup. It never asks again during a test.
const KEPT: Duration = Duration::from_secs(600);

/// The flag the kernel adds to an open that is for running the file
/// (`__FMODE_EXEC`).
const FOR_EXECUTION: i32 = 0x20;

/// The root directory.
const ROOT: u64 = 1;

/// The directory through which the server opens a node by its number. Only
/// the server is told that it exists.
const BY_NUMBER: u64 = 2;

/// The name of that directory.
const BY_NUMBER_NAME: &str = ".by-number";

/// The first node number given out for a lookup and not for a file.
const FIRST_ALIAS: u64 = 1 << 40;

/// A user and group ID that is neither root nor the user who runs the tests.
const SOMEBODY_ELSE: u32 = 54_321;

/// Which opens the server holds a descriptor beside.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Guard {
    /// None. This is what every mount does today.
    Nothing,
    /// Every open except one that is for running the file.
    Opens,
    /// Every open.
    OpensAndRuns,
}

/// How one mount is configured.
#[derive(Debug, Clone, Copy)]
pub(crate) struct ScopeOptions {
    /// Which opens the server guards. It opens the node for writing itself,
    /// through the mount, before it answers, and closes that when the open it
    /// guards is released.
    pub(crate) guard: Guard,
    /// Tell the server's own thread that every file may be written by its
    /// owner, so that it can guard one that may not.
    pub(crate) guard_sees_write_permission: bool,
    /// Give every lookup of a file a node of its own, as the staging mount
    /// does.
    pub(crate) node_for_each_lookup: bool,
    /// Report every regular file as somebody else's, and writable by anyone.
    pub(crate) files_are_foreign: bool,
    /// Report every directory so too.
    pub(crate) directories_are_foreign: bool,
}

impl ScopeOptions {
    /// One node for each file, and nothing else.
    pub(crate) const fn plain() -> Self {
        Self {
            guard: Guard::Nothing,
            guard_sees_write_permission: false,
            node_for_each_lookup: false,
            files_are_foreign: false,
            directories_are_foreign: false,
        }
    }
}

/// What a node holds.
#[derive(Debug)]
enum Content {
    /// Names and the nodes they name.
    Directory(BTreeMap<OsString, u64>),
    /// Bytes.
    File(Vec<u8>),
    /// The target of a symbolic link.
    Link(Vec<u8>),
}

/// One node of the tree.
#[derive(Debug)]
struct Node {
    content: Content,
    mode: u32,
    links: u32,
    modified: SystemTime,
}

impl Node {
    fn new(content: Content, mode: u32) -> Self {
        let links = if matches!(content, Content::Directory(_)) {
            2
        } else {
            1
        };
        Self {
            content,
            mode: mode & 0o7777,
            links,
            modified: SystemTime::now(),
        }
    }
}

/// Everything the filesystem holds while it is mounted.
#[derive(Debug)]
struct State {
    nodes: HashMap<u64, Node>,
    next_node: u64,
    /// The file behind each node number that was given out for a lookup.
    aliases: HashMap<u64, u64>,
    next_handle: u64,
    /// The handles the server gave its own guards.
    guards: HashSet<u64>,
    /// How many requests have arrived.
    requests: u64,
}

impl State {
    fn new() -> Self {
        let mut state = Self {
            nodes: HashMap::new(),
            next_node: BY_NUMBER + 1,
            aliases: HashMap::new(),
            next_handle: 1,
            guards: HashSet::new(),
            requests: 0,
        };
        let root = Node::new(Content::Directory(BTreeMap::new()), 0o755);
        state.nodes.insert(ROOT, root);
        for name in ["a", "b"] {
            let workspace = Content::Directory(BTreeMap::new());
            if let Ok(node) = state.add(ROOT, OsStr::new(name), Node::new(workspace, 0o755)) {
                let file = Node::new(Content::File(SAVED.to_vec()), 0o644);
                let _ = state.add(node, OsStr::new(README), file);
            }
        }
        for name in [CANONICAL, TRANSACTION] {
            let file = Node::new(Content::File(SAVED.to_vec()), 0o644);
            let _ = state.add(ROOT, OsStr::new(name), file);
        }
        state
    }

    /// The file or directory a node number stands for.
    fn real(&self, number: u64) -> u64 {
        self.aliases.get(&number).copied().unwrap_or(number)
    }

    fn node(&self, number: u64) -> Result<&Node, Errno> {
        self.nodes.get(&self.real(number)).ok_or(Errno::ENOENT)
    }

    fn node_mut(&mut self, number: u64) -> Result<&mut Node, Errno> {
        let real = self.real(number);
        self.nodes.get_mut(&real).ok_or(Errno::ENOENT)
    }

    fn names(&self, directory: u64) -> Result<&BTreeMap<OsString, u64>, Errno> {
        match &self.node(directory)?.content {
            Content::Directory(names) => Ok(names),
            _ => Err(Errno::ENOTDIR),
        }
    }

    fn names_mut(&mut self, directory: u64) -> Result<&mut BTreeMap<OsString, u64>, Errno> {
        let node = self.node_mut(directory)?;
        node.modified = SystemTime::now();
        match &mut node.content {
            Content::Directory(names) => Ok(names),
            _ => Err(Errno::ENOTDIR),
        }
    }

    fn bytes(&self, number: u64) -> Result<&[u8], Errno> {
        match &self.node(number)?.content {
            Content::File(bytes) | Content::Link(bytes) => Ok(bytes),
            Content::Directory(_) => Err(Errno::EISDIR),
        }
    }

    /// The bytes of a file that is about to change.
    fn bytes_mut(&mut self, number: u64) -> Result<&mut Vec<u8>, Errno> {
        let node = self.node_mut(number)?;
        node.modified = SystemTime::now();
        match &mut node.content {
            Content::File(bytes) => Ok(bytes),
            _ => Err(Errno::EISDIR),
        }
    }

    fn child(&self, directory: u64, name: &OsStr) -> Result<u64, Errno> {
        self.names(directory)?
            .get(name)
            .copied()
            .ok_or(Errno::ENOENT)
    }

    /// Put a new node under a name that is free.
    fn add(&mut self, directory: u64, name: &OsStr, node: Node) -> Result<u64, Errno> {
        if self.names(directory)?.contains_key(name) {
            return Err(Errno::EEXIST);
        }
        let number = self.next_node;
        self.next_node += 1;
        self.nodes.insert(number, node);
        self.names_mut(directory)?.insert(name.to_owned(), number);
        Ok(number)
    }

    /// Take a name away. Its node stays, for whoever has it open.
    fn remove(&mut self, directory: u64, name: &OsStr) -> Result<(), Errno> {
        let number = self.child(directory, name)?;
        if self
            .names(number)
            .is_ok_and(|names| !names.is_empty() && number != directory)
        {
            return Err(Errno::ENOTEMPTY);
        }
        self.names_mut(directory)?.remove(name);
        let node = self.node_mut(number)?;
        node.links = node.links.saturating_sub(1);
        Ok(())
    }

    /// The node at `path`, given from the root without a leading slash.
    fn at(&self, path: &str) -> Result<u64, Errno> {
        path.split('/')
            .try_fold(ROOT, |directory, name| self.child(directory, name.as_ref()))
    }

    fn new_handle(&mut self) -> u64 {
        let handle = self.next_handle;
        self.next_handle += 1;
        handle
    }
}

/// What the thread that guards opens is asked to do.
enum Work {
    /// Guard the node, then answer the open.
    Open {
        node: u64,
        handle: u64,
        reply: ReplyOpen,
    },
    /// Guard the node, then answer the call that made and opened it.
    Create {
        attr: Box<FileAttr>,
        handle: u64,
        reply: ReplyCreate,
    },
    /// Stop guarding what this handle opened.
    Release { handle: u64 },
    /// Close every guard and end.
    Stop,
}

/// The filesystem.
struct ScopeFs {
    options: ScopeOptions,
    state: Arc<Mutex<State>>,
    mount_point: PathBuf,
    uid: u32,
    gid: u32,
    /// The thread that guards opens, as the kernel names it.
    guard_thread: u32,
    work: Sender<Work>,
}

/// Lock `state`. A poisoned lock is taken anyway: a test that panicked has
/// already failed.
fn lock(state: &Mutex<State>) -> MutexGuard<'_, State> {
    state.lock().unwrap_or_else(PoisonError::into_inner)
}

impl ScopeFs {
    fn state(&self) -> MutexGuard<'_, State> {
        let mut state = lock(&self.state);
        state.requests += 1;
        state
    }

    /// Whether a request comes from the thread that guards opens.
    fn is_guard(&self, request: &Request) -> bool {
        request.pid() == self.guard_thread
    }

    /// How long the kernel may keep what it is told.
    fn lifetime(&self, request: &Request) -> Duration {
        if self.options.node_for_each_lookup
            || (self.options.guard_sees_write_permission && self.is_guard(request))
        {
            Duration::ZERO
        } else {
            KEPT
        }
    }

    /// The attributes of a node as `request` is to be told them.
    fn attr(&self, request: &Request, state: &State, number: u64) -> Result<FileAttr, Errno> {
        let real = state.real(number);
        let node = state.node(real)?;
        let (kind, size, foreign) = match &node.content {
            Content::Directory(_) => {
                let foreign = self.options.directories_are_foreign && real != ROOT;
                (FileType::Directory, 0, foreign)
            }
            Content::File(bytes) => (
                FileType::RegularFile,
                bytes.len(),
                self.options.files_are_foreign,
            ),
            Content::Link(target) => (FileType::Symlink, target.len(), false),
        };
        let mut mode = node.mode;
        if foreign {
            mode |= if kind == FileType::Directory {
                0o777
            } else {
                0o666
            };
        }
        if self.options.guard_sees_write_permission && self.is_guard(request) {
            mode |= 0o600;
        }
        let (uid, gid) = if foreign {
            (SOMEBODY_ELSE, SOMEBODY_ELSE)
        } else {
            (self.uid, self.gid)
        };
        Ok(FileAttr {
            ino: INodeNo(real),
            size: size as u64,
            blocks: (size as u64).div_ceil(512),
            atime: node.modified,
            mtime: node.modified,
            ctime: node.modified,
            crtime: node.modified,
            kind,
            perm: u16::try_from(mode).unwrap_or(0),
            nlink: node.links,
            uid,
            gid,
            rdev: 0,
            blksize: 4096,
            flags: 0,
        })
    }

    /// The attributes that name a node to the kernel. The kernel takes its
    /// node number from them.
    fn entry(&self, request: &Request, state: &mut State, real: u64) -> Result<FileAttr, Errno> {
        let mut attr = self.attr(request, state, real)?;
        if self.options.node_for_each_lookup && attr.kind == FileType::RegularFile {
            let alias = FIRST_ALIAS + state.aliases.len() as u64;
            state.aliases.insert(alias, real);
            attr.ino = INodeNo(alias);
        }
        Ok(attr)
    }

    fn reply_entry(&self, request: &Request, found: Result<FileAttr, Errno>, reply: ReplyEntry) {
        match found {
            Ok(attr) => reply.entry(&self.lifetime(request), &attr, Generation(0)),
            Err(error) => reply.error(error),
        }
    }

    /// What a lookup finds.
    fn found(&self, request: &Request, parent: u64, name: &OsStr) -> Result<FileAttr, Errno> {
        let mut state = self.state();
        if self.is_guard(request) {
            if parent == ROOT && name == BY_NUMBER_NAME {
                let mut attr = self.attr(request, &state, ROOT)?;
                attr.ino = INodeNo(BY_NUMBER);
                return Ok(attr);
            }
            if parent == BY_NUMBER {
                let number = name.to_str().and_then(|name| name.parse().ok());
                let number = number.ok_or(Errno::ENOENT)?;
                let mut attr = self.attr(request, &state, number)?;
                attr.ino = INodeNo(number);
                return Ok(attr);
            }
        }
        let real = state.child(parent, name)?;
        self.entry(request, &mut state, real)
    }

    /// Make a node and answer the call that asked for it.
    fn make(&self, request: &Request, parent: u64, name: &OsStr, node: Node, reply: ReplyEntry) {
        let mut state = self.state();
        let made = state
            .add(parent, name, node)
            .and_then(|real| self.entry(request, &mut state, real));
        drop(state);
        self.reply_entry(request, made, reply);
    }

    /// Whether an open with these flags is to be guarded.
    fn guards(&self, request: &Request, flags: i32) -> bool {
        !self.is_guard(request)
            && match self.options.guard {
                Guard::Nothing => false,
                Guard::Opens => flags & FOR_EXECUTION == 0,
                Guard::OpensAndRuns => true,
            }
    }

    /// Change what a `setattr` asks for.
    fn change(
        state: &mut State,
        number: u64,
        mode: Option<u32>,
        size: Option<u64>,
        modified: Option<TimeOrNow>,
    ) -> Result<(), Errno> {
        if let Some(size) = size {
            let size = usize::try_from(size).map_err(|_| Errno::EFBIG)?;
            state.bytes_mut(number)?.resize(size, 0);
        }
        let node = state.node_mut(number)?;
        if let Some(mode) = mode {
            node.mode = mode & 0o7777;
        }
        match modified {
            Some(TimeOrNow::SpecificTime(time)) => node.modified = time,
            Some(TimeOrNow::Now) => node.modified = SystemTime::now(),
            None => {}
        }
        Ok(())
    }
}

/// The part of `bytes` a read of `size` bytes at `offset` returns.
fn slice(bytes: &[u8], offset: u64, size: u32) -> &[u8] {
    let start = usize::try_from(offset)
        .unwrap_or(usize::MAX)
        .min(bytes.len());
    let end = start.saturating_add(size as usize).min(bytes.len());
    &bytes[start..end]
}

/// Answer a call that has nothing to return.
fn done(outcome: Result<(), Errno>, reply: ReplyEmpty) {
    match outcome {
        Ok(()) => reply.ok(),
        Err(error) => reply.error(error),
    }
}

impl fuser::Filesystem for ScopeFs {
    fn init(&mut self, _req: &Request, config: &mut KernelConfig) -> io::Result<()> {
        config
            .add_capabilities(InitFlags::FUSE_ATOMIC_O_TRUNC)
            .map_err(|missing| io::Error::other(format!("the kernel does not offer {missing:?}")))
    }

    fn lookup(&self, req: &Request, parent: INodeNo, name: &OsStr, reply: ReplyEntry) {
        self.reply_entry(req, self.found(req, parent.0, name), reply);
    }

    fn getattr(&self, req: &Request, ino: INodeNo, _fh: Option<FileHandle>, reply: ReplyAttr) {
        let number = if ino.0 == BY_NUMBER { ROOT } else { ino.0 };
        let attr = self.attr(req, &self.state(), number);
        match attr {
            Ok(attr) => reply.attr(&self.lifetime(req), &attr),
            Err(error) => reply.error(error),
        }
    }

    fn setattr(
        &self,
        req: &Request,
        ino: INodeNo,
        mode: Option<u32>,
        _uid: Option<u32>,
        _gid: Option<u32>,
        size: Option<u64>,
        _atime: Option<TimeOrNow>,
        mtime: Option<TimeOrNow>,
        _ctime: Option<SystemTime>,
        _fh: Option<FileHandle>,
        _crtime: Option<SystemTime>,
        _chgtime: Option<SystemTime>,
        _bkuptime: Option<SystemTime>,
        _flags: Option<BsdFileFlags>,
        reply: ReplyAttr,
    ) {
        let mut state = self.state();
        let changed = Self::change(&mut state, ino.0, mode, size, mtime)
            .and_then(|()| self.attr(req, &state, ino.0));
        match changed {
            Ok(attr) => reply.attr(&self.lifetime(req), &attr),
            Err(error) => reply.error(error),
        }
    }

    fn readlink(&self, _req: &Request, ino: INodeNo, reply: ReplyData) {
        match self.state().bytes(ino.0) {
            Ok(target) => reply.data(target),
            Err(error) => reply.error(error),
        }
    }

    fn mkdir(
        &self,
        req: &Request,
        parent: INodeNo,
        name: &OsStr,
        mode: u32,
        _umask: u32,
        reply: ReplyEntry,
    ) {
        let node = Node::new(Content::Directory(BTreeMap::new()), mode);
        self.make(req, parent.0, name, node, reply);
    }

    fn symlink(
        &self,
        req: &Request,
        parent: INodeNo,
        link_name: &OsStr,
        target: &Path,
        reply: ReplyEntry,
    ) {
        let node = Node::new(Content::Link(target.as_os_str().as_bytes().to_vec()), 0o777);
        self.make(req, parent.0, link_name, node, reply);
    }

    fn link(
        &self,
        req: &Request,
        ino: INodeNo,
        newparent: INodeNo,
        newname: &OsStr,
        reply: ReplyEntry,
    ) {
        let mut state = self.state();
        let real = state.real(ino.0);
        let linked = if state.child(newparent.0, newname).is_ok() {
            Err(Errno::EEXIST)
        } else {
            state
                .names_mut(newparent.0)
                .map(|names| names.insert(newname.to_owned(), real))
                .and_then(|_| state.node_mut(real).map(|node| node.links += 1))
                .and_then(|()| self.entry(req, &mut state, real))
        };
        drop(state);
        self.reply_entry(req, linked, reply);
    }

    fn unlink(&self, _req: &Request, parent: INodeNo, name: &OsStr, reply: ReplyEmpty) {
        done(self.state().remove(parent.0, name), reply);
    }

    fn rmdir(&self, _req: &Request, parent: INodeNo, name: &OsStr, reply: ReplyEmpty) {
        done(self.state().remove(parent.0, name), reply);
    }

    fn rename(
        &self,
        _req: &Request,
        parent: INodeNo,
        name: &OsStr,
        newparent: INodeNo,
        newname: &OsStr,
        flags: RenameFlags,
        reply: ReplyEmpty,
    ) {
        let mut state = self.state();
        let renamed = (|| {
            let moved = state.child(parent.0, name)?;
            if let Ok(replaced) = state.child(newparent.0, newname) {
                if !flags.is_empty() {
                    return Err(Errno::EEXIST);
                }
                if replaced == moved {
                    return Ok(());
                }
                state.remove(newparent.0, newname)?;
            }
            state.names_mut(parent.0)?.remove(name);
            state
                .names_mut(newparent.0)?
                .insert(newname.to_owned(), moved);
            Ok(())
        })();
        done(renamed, reply);
    }

    fn open(&self, req: &Request, ino: INodeNo, flags: OpenFlags, reply: ReplyOpen) {
        let mut state = self.state();
        let handle = state.new_handle();
        if self.is_guard(req) {
            state.guards.insert(handle);
            // With this flag its `close()` sends no `flush`.
            reply.opened(FileHandle(handle), FopenFlags::FOPEN_NOFLUSH);
            return;
        }
        if flags.0 & libc::O_TRUNC != 0
            && let Err(error) = state.bytes_mut(ino.0).map(Vec::clear)
        {
            reply.error(error);
            return;
        }
        drop(state);
        if self.guards(req, flags.0) {
            // If the thread has ended, the reply is dropped, which answers
            // the open with an error.
            let _ = self.work.send(Work::Open {
                node: ino.0,
                handle,
                reply,
            });
        } else {
            reply.opened(FileHandle(handle), FopenFlags::empty());
        }
    }

    fn create(
        &self,
        req: &Request,
        parent: INodeNo,
        name: &OsStr,
        mode: u32,
        _umask: u32,
        flags: i32,
        reply: ReplyCreate,
    ) {
        let mut state = self.state();
        let made = state
            .add(parent.0, name, Node::new(Content::File(Vec::new()), mode))
            .and_then(|real| self.entry(req, &mut state, real));
        let handle = state.new_handle();
        drop(state);
        match made {
            Ok(attr) if self.guards(req, flags) => {
                let attr = Box::new(attr);
                let _ = self.work.send(Work::Create {
                    attr,
                    handle,
                    reply,
                });
            }
            Ok(attr) => reply.created(
                &self.lifetime(req),
                &attr,
                Generation(0),
                FileHandle(handle),
                FopenFlags::empty(),
            ),
            Err(error) => reply.error(error),
        }
    }

    fn read(
        &self,
        _req: &Request,
        ino: INodeNo,
        _fh: FileHandle,
        offset: u64,
        size: u32,
        _flags: OpenFlags,
        _lock_owner: Option<LockOwner>,
        reply: ReplyData,
    ) {
        match self.state().bytes(ino.0) {
            Ok(bytes) => reply.data(slice(bytes, offset, size)),
            Err(error) => reply.error(error),
        }
    }

    fn write(
        &self,
        _req: &Request,
        ino: INodeNo,
        _fh: FileHandle,
        offset: u64,
        data: &[u8],
        _write_flags: WriteFlags,
        _flags: OpenFlags,
        _lock_owner: Option<LockOwner>,
        reply: ReplyWrite,
    ) {
        let mut state = self.state();
        let written = state.bytes_mut(ino.0).and_then(|bytes| {
            let start = usize::try_from(offset).map_err(|_| Errno::EFBIG)?;
            let end = start + data.len();
            if bytes.len() < end {
                bytes.resize(end, 0);
            }
            bytes[start..end].copy_from_slice(data);
            u32::try_from(data.len()).map_err(|_| Errno::EFBIG)
        });
        match written {
            Ok(written) => reply.written(written),
            Err(error) => reply.error(error),
        }
    }

    fn flush(
        &self,
        _req: &Request,
        _ino: INodeNo,
        _fh: FileHandle,
        _lock_owner: LockOwner,
        reply: ReplyEmpty,
    ) {
        drop(self.state());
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
        let was_guard = self.state().guards.remove(&fh.0);
        if !was_guard {
            let _ = self.work.send(Work::Release { handle: fh.0 });
        }
        reply.ok();
    }

    /// Syncing the transaction publishes it. The canonical file is opened
    /// for writing through the mount first, as `publish` says, by a thread
    /// that is not serving the kernel. Every other `fsync` succeeds.
    fn fsync(
        &self,
        _req: &Request,
        ino: INodeNo,
        _fh: FileHandle,
        _datasync: bool,
        reply: ReplyEmpty,
    ) {
        let is_transaction = {
            let state = self.state();
            state.at(TRANSACTION).ok() == Some(state.real(ino.0))
        };
        if !is_transaction {
            reply.ok();
            return;
        }
        let canonical = self.mount_point.join(CANONICAL);
        let state = Arc::clone(&self.state);
        thread::spawn(move || done(publish(&canonical, &state, || Ok(())), reply));
    }

    fn readdir(
        &self,
        _req: &Request,
        ino: INodeNo,
        _fh: FileHandle,
        offset: u64,
        mut reply: ReplyDirectory,
    ) {
        let state = self.state();
        let Ok(names) = state.names(ino.0) else {
            reply.error(Errno::ENOTDIR);
            return;
        };
        let own = [(OsString::from("."), ino.0), (OsString::from(".."), ROOT)];
        let listed = names.iter().map(|(name, number)| (name.clone(), *number));
        let skipped = usize::try_from(offset).unwrap_or(usize::MAX);
        for (index, (name, number)) in own.into_iter().chain(listed).enumerate().skip(skipped) {
            let kind = match state.node(number).map(|node| &node.content) {
                Ok(Content::File(_)) => FileType::RegularFile,
                Ok(Content::Link(_)) => FileType::Symlink,
                _ => FileType::Directory,
            };
            if reply.add(INodeNo(number), index as u64 + 1, kind, name) {
                break;
            }
        }
        reply.ok();
    }
}

/// Put the transaction's bytes in the canonical file, once an open of that
/// file for writing is granted. It asks without waiting, which tells whoever
/// holds a lease, and asks again until `PATIENCE` runs out. If the name has
/// another node by then, nothing was asked of whoever holds a lease on that
/// one, so it changes nothing and says `ESTALE`.
///
/// `once_open` runs between that open and the change, for a test of what may
/// happen there.
fn publish(
    canonical: &Path,
    state: &Mutex<State>,
    once_open: impl FnOnce() -> Result<(), Errno>,
) -> Result<(), Errno> {
    let deadline = Instant::now() + PATIENCE;
    let writer = loop {
        match open_without_waiting(canonical) {
            Ok(writer) => break writer,
            Err(error) if error.kind() != io::ErrorKind::WouldBlock => return Err(Errno::EIO),
            Err(_) if Instant::now() > deadline => return Err(Errno::EBUSY),
            Err(_) => thread::sleep(Duration::from_millis(20)),
        }
    };
    once_open()?;
    // Asked before the state is locked, because the answer may have to come
    // from this filesystem.
    let opened = writer.metadata().map_err(|_| Errno::EIO)?.ino();
    {
        let mut state = lock(state);
        let node = state.at(CANONICAL)?;
        if state.real(opened) != node {
            return Err(Errno::ESTALE);
        }
        let bytes = state.at(TRANSACTION).and_then(|node| {
            let bytes = state.bytes(node)?;
            Ok(bytes.to_vec())
        })?;
        *state.bytes_mut(node)? = bytes;
    }
    drop(writer);
    Ok(())
}

/// Open a file for reading and writing, and be refused instead of waiting
/// for a lease to end.
pub(crate) fn open_without_waiting(path: &Path) -> io::Result<File> {
    OpenOptions::new()
        .read(true)
        .write(true)
        .custom_flags(libc::O_NONBLOCK)
        .open(path)
}

/// The body of the thread that guards opens. It is not the thread that serves
/// the kernel, which has to answer the opens made here.
fn guard_opens(directory: &Path, work: &Receiver<Work>, lifetime: Duration) {
    let mut held: HashMap<u64, File> = HashMap::new();
    let open = |node: u64| {
        open_without_waiting(&directory.join(node.to_string()))
            .map_err(|error| Errno::from_i32(error.raw_os_error().unwrap_or(libc::EIO)))
    };
    while let Ok(next) = work.recv() {
        match next {
            Work::Open {
                node,
                handle,
                reply,
            } => match open(node) {
                Ok(file) => {
                    held.insert(handle, file);
                    reply.opened(FileHandle(handle), FopenFlags::empty());
                }
                Err(error) => reply.error(error),
            },
            Work::Create {
                attr,
                handle,
                reply,
            } => match open(attr.ino.0) {
                Ok(file) => {
                    held.insert(handle, file);
                    reply.created(
                        &lifetime,
                        &attr,
                        Generation(0),
                        FileHandle(handle),
                        FopenFlags::empty(),
                    );
                }
                Err(error) => reply.error(error),
            },
            Work::Release { handle } => drop(held.remove(&handle)),
            Work::Stop => break,
        }
    }
}

/// This thread's ID, as the kernel puts it in a request.
fn this_thread() -> io::Result<u32> {
    let link = fs::read_link("/proc/thread-self")?;
    link.file_name()
        .and_then(OsStr::to_str)
        .and_then(|id| id.parse().ok())
        .ok_or_else(|| io::Error::other(format!("no thread ID in {}", link.display())))
}

/// A mounted filesystem. Dropping it closes the guards and then unmounts.
pub(crate) struct Scope {
    mount_point: PathBuf,
    state: Arc<Mutex<State>>,
    work: Sender<Work>,
    guard_thread: Option<JoinHandle<()>>,
    /// Held for its `Drop`, which unmounts, and for its notifier.
    session: BackgroundSession,
}

impl Scope {
    /// Mount at a new directory.
    ///
    /// # Errors
    ///
    /// Returns a message if the mount fails.
    pub(crate) fn mount(options: ScopeOptions) -> Result<Self, String> {
        static SEQUENCE: AtomicU64 = AtomicU64::new(0);
        let sequence = SEQUENCE.fetch_add(1, Ordering::Relaxed);
        let mount_point = std::env::temp_dir().join(format!(
            "warp-drive-scope-{}-{sequence}",
            std::process::id()
        ));
        fs::create_dir_all(&mount_point).map_err(|error| format!("mount point: {error}"))?;
        Self::mount_at(mount_point, options).map_err(|error| format!("mount failed: {error}"))
    }

    /// Mount at a directory that exists.
    pub(crate) fn mount_at(mount_point: PathBuf, options: ScopeOptions) -> io::Result<Self> {
        let state = Arc::new(Mutex::new(State::new()));
        let (work, asked) = mpsc::channel();
        let (say_id, id) = mpsc::channel();
        let directory = mount_point.join(BY_NUMBER_NAME);
        let lifetime = if options.node_for_each_lookup {
            Duration::ZERO
        } else {
            KEPT
        };
        let guard_thread = thread::spawn(move || {
            if say_id.send(this_thread()).is_ok() {
                guard_opens(&directory, &asked, lifetime);
            }
        });
        let filesystem = ScopeFs {
            options,
            state: Arc::clone(&state),
            mount_point: mount_point.clone(),
            uid: rustix::process::geteuid().as_raw(),
            gid: rustix::process::getegid().as_raw(),
            guard_thread: id.recv().map_err(io::Error::other)??,
            work: work.clone(),
        };
        let mut config = Config::default();
        config.mount_options = vec![
            MountOption::RW,
            MountOption::FSName("warp-drive-scope".to_owned()),
            MountOption::DefaultPermissions,
        ];
        let session = fuser::spawn_mount2(filesystem, &mount_point, &config)?;
        Ok(Self {
            mount_point,
            state,
            work,
            guard_thread: Some(guard_thread),
            session,
        })
    }

    /// Where `name` is under the mount.
    pub(crate) fn path(&self, name: &str) -> PathBuf {
        self.mount_point.join(name)
    }

    /// What tells the kernel to drop or replace something it keeps.
    pub(crate) fn notifier(&self) -> Notifier {
        self.session.notifier()
    }

    /// The node number of `name`.
    pub(crate) fn node(&self, name: &str) -> Result<INodeNo, String> {
        lock(&self.state)
            .at(name)
            .map(INodeNo)
            .map_err(|error| format!("{name}: {error:?}"))
    }

    /// Change the bytes of `name` in the server, and tell the kernel nothing.
    pub(crate) fn change_in_the_server(&self, name: &str, bytes: &[u8]) -> Result<(), String> {
        let node = self.node(name)?;
        lock(&self.state)
            .bytes_mut(node.0)
            .map(|held| *held = bytes.to_vec())
            .map_err(|error| format!("{name}: {error:?}"))
    }

    /// Give the root's `name` a new node with these bytes, and tell the
    /// kernel nothing. The old node keeps its own bytes.
    pub(crate) fn replace_in_the_server(&self, name: &str, bytes: &[u8]) -> Result<(), String> {
        let mut state = lock(&self.state);
        let name = OsStr::new(name);
        state
            .remove(ROOT, name)
            .and_then(|()| {
                let node = Node::new(Content::File(bytes.to_vec()), 0o644);
                state.add(ROOT, name, node)
            })
            .map(drop)
            .map_err(|error| format!("{}: {error:?}", name.display()))
    }

    /// Publish the transaction as its `fsync` does, with the canonical file
    /// replaced by one that holds `bytes` once the publisher has the old one
    /// open. The error is an errno.
    pub(crate) fn publish_across_a_replacement(&self, bytes: &[u8]) -> Result<(), i32> {
        let replace = || {
            self.replace_in_the_server(CANONICAL, bytes)
                .map_err(|_| Errno::EIO)
        };
        publish(&self.path(CANONICAL), &self.state, replace).map_err(Errno::code)
    }

    /// How many descriptors the server holds as guards.
    pub(crate) fn guards(&self) -> usize {
        lock(&self.state).guards.len()
    }

    /// How many requests have arrived since the mount.
    pub(crate) fn requests(&self) -> u64 {
        lock(&self.state).requests
    }
}

impl Drop for Scope {
    fn drop(&mut self) {
        // A guard is a file open on this mount, so it is closed while the
        // mount still answers.
        let _ = self.work.send(Work::Stop);
        if let Some(thread) = self.guard_thread.take() {
            let _ = thread.join();
        }
        let _ = fs::remove_dir(&self.mount_point);
    }
}
