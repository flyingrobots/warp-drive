// SPDX-License-Identifier: Apache-2.0
// © James Ross Ω FLYING•ROBOTS <https://github.com/flyingrobots>

//! FUSE filesystem adapter — bridges the `fuser` kernel interface to the
//! domain [`FixtureTree`].
//!
//! This module owns the seven read-path syscall implementations required by
//! the G1 acceptance script: LOOKUP, GETATTR, READLINK, OPEN, READ, READDIR,
//! RELEASE (release is handled by `fuser`'s default no-op).
//!
//! As of G3 the adapter also owns live diagnostics: it counts every syscall
//! it handles in a [`MountStats`], and serves `/.warp/stats` from a fresh
//! snapshot of those counters instead of static fixture bytes. This is the
//! narrowest layer that can count the syscalls honestly, and the only piece
//! of interior-mutable state in this crate — the fixture tree itself stays
//! immutable.
//!
//! The tree gives the mount its shape. The bytes and size of a content file
//! come from its projection in Echo's file aperture (see [`ContentSites`]),
//! which the adapter fills from the tree when it is built.
//!
//! The adapter also answers every write-adjacent call. On a read-only mount
//! the kernel refuses a mutation before the adapter sees it. On a writable
//! one (see [`Presentation`]) each call arrives here, is counted, and gets
//! the reply [`write_call_reply`] names. Nothing is written by any of them:
//! `docs/topics/fuse-method-surface/README.md` holds the table.
//!
//! A mount started with the experimental staging capability (see
//! [`FuseAdapter::staging`]) also grants an `open()` for writing and keeps a
//! [`WriteSession`] for it. `write`, a truncation that names its handle,
//! `flush`, `fsync`, `read`, `getattr` and `release` then answer from that
//! session. Nothing is saved there: a staged handle's `flush` and `fsync`
//! return `EIO`, and `release` discards what it held. Every other mount, and
//! every handle with no session, answers as the paragraph above says.
//!
//! A mount started with in-memory writes (see [`FuseAdapter::saving`]) does
//! all of that and saves as well: `fsync` of a staged handle proposes its
//! bytes to the file aperture, on the basis the handle read, and replies
//! with the decision. What is saved lasts as long as the mount.
//!
//! On both, the kernel knows a regular file by a different node number
//! each time it is looked up (see [`Nodes`]), so that one open's unsaved
//! length is not another's. The callbacks turn the number back into the
//! file's inode first, and everything below them works on the file. Advisory
//! locks are kept for the file here (see [`Locks`]), because the kernel would
//! keep them for the node.
//!
//! **Layer:** platform (FUSE glue; depends on `warp-drive-core` and, through
//! [`ContentSites`], on Echo's `echo-file-aperture` contract).

use std::borrow::Cow;
use std::cell::RefCell;
use std::ffi::OsStr;
use std::io;
use std::os::unix::ffi::OsStrExt;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use echo_file_aperture::{
    FileContentIntentReceipt, FileContentProjection, FileContentProposal, FileObstructionReason,
};
use fuser::{
    BsdFileFlags, CopyFileRangeFlags, Errno, FileAttr, FileHandle, FileType, FopenFlags,
    Generation, INodeNo, InitFlags, KernelConfig, LockOwner, OpenAccMode, OpenFlags, RenameFlags,
    ReplyAttr, ReplyCreate, ReplyData, ReplyDirectory, ReplyEmpty, ReplyEntry, ReplyLock,
    ReplyOpen, ReplyStatfs, ReplyWrite, Request, TimeOrNow, WriteFlags,
};
use warp_drive_core::{
    FixtureTree, Ino, KeptProposal, NodeContent, NodeKind, RECOVERY_SLOTS, RecoveryNode,
    RecoveryPart, RecoveryStore, VirtualNode, WARP_LAST_INTENT_INO, WARP_RECOVERY_INDEX_INO,
    WARP_STATS_INO,
};

use crate::locks::{HeldLock, LockKind, Locks};
use crate::nodes::{Nodes, OpenRefusal};
use crate::operations::OperationIds;
use crate::receipt::{Asked, Attempt, LastReceipt, Receipt, Unanswered, host_clock};
use crate::recovering::{ChangeError, Recovery, part_of};
use crate::sites::ContentSites;
use crate::staging::{
    Placement, Propose, SaveError, Sessions, StageError, Unavailable, WriteSession,
};
use crate::stats::{MountStats, WriteCall};

/// Kernel attribute cache TTL for ordinary (non-diagnostic) inodes.
///
/// The fixture tree is static, so a long TTL is safe. 1 s is conventional for
/// read-only FUSE filesystems that want normal `stat` caching.
const ATTR_TTL: Duration = Duration::from_secs(1);

/// Attribute-cache TTL for `/.warp/stats`.
///
/// Governs both `lookup()`'s entry reply and `getattr()`'s attribute reply —
/// `fuser` takes a single TTL argument for each, which serves both caches.
/// Zero forces the kernel to re-fetch attributes for this inode rather than
/// trusting a size that may be stale (paired with constant-width JSON
/// formatting in [`MountStats`], and with `FOPEN_DIRECT_IO` on `open()` for
/// the corresponding content-cache guarantee).
const LIVE_TTL: Duration = Duration::ZERO;

/// Attribute-cache TTL for every regular file on a mount with the staging
/// capability.
///
/// Two opens of one file there can hold different lengths, and the kernel
/// keeps one length for the file. With no lifetime it asks again each time,
/// and `getattr` answers for the handle the call names. `fuser` gives a name
/// and its attributes one lifetime, so the name is looked up each time too.
const STAGING_TTL: Duration = Duration::ZERO;

/// The file handle of every open that has no write session: an open for
/// reading, and every open on a mount without the staging capability.
const NO_SESSION: FileHandle = FileHandle(0);

/// The errno of an operation the mount does not support.
///
/// On Linux `ENOTSUP` and `EOPNOTSUPP` are one number, 95, so this is the
/// `EOPNOTSUPP` the G4a record names and the one that makes the kernel fall
/// back from `copy_file_range` to an ordinary copy. On macOS they are two
/// numbers, and `ENOTSUP` is the one that reads "Operation not supported".
const UNSUPPORTED: Errno = Errno::ENOTSUP;

/// Who a mount says owns its nodes, and which of them carry a write bit.
///
/// The mount passes `default_permissions`, so the kernel checks these bits
/// itself and the adapter never sees a call they stop.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Presentation {
    /// A read-only mount, as G1 defined it: every node owned by root, and no
    /// write bit on a file or a directory.
    ReadOnly,
    /// A writable mount: every node owned by the user who mounted it. A
    /// content file and a directory carry the owner's write bit, so the
    /// kernel hands the adapter the owner's mutating calls. A diagnostic
    /// file is never writable.
    Writable {
        /// The owner's user ID.
        uid: u32,
        /// The owner's group ID.
        gid: u32,
    },
}

impl Presentation {
    /// The permission bits of a node of `kind`. `is_content` says whether a
    /// regular file is a content file or a diagnostic.
    const fn mode(self, kind: NodeKind, is_content: bool) -> u16 {
        match (kind, self) {
            (NodeKind::Symlink, _) => 0o777,
            (NodeKind::Directory, Self::ReadOnly) => 0o555,
            (NodeKind::Directory, Self::Writable { .. }) => 0o755,
            (NodeKind::RegularFile, Self::Writable { .. }) if is_content => 0o644,
            (NodeKind::RegularFile, _) => 0o444,
        }
    }

    /// The user and group that own every node.
    const fn owner(self) -> (u32, u32) {
        match self {
            Self::ReadOnly => (0, 0),
            Self::Writable { uid, gid } => (uid, gid),
        }
    }
}

/// What the adapter replies to a write-adjacent call that no write session
/// answers: success, or the errno that refuses it.
///
/// That is every such call on a mount without the staging capability. On a
/// mount with it, `write`, `flush`, `fsync` and a truncation that names its
/// handle are answered from the handle's session instead, when it has one.
///
/// No call is answered `ENOSYS`. The kernel reads that as "never ask again"
/// and stops sending the call for the life of the mount.
const fn write_call_reply(call: WriteCall) -> Result<(), Errno> {
    match call {
        // The G4a perimeter supports none of these: no namespace change, no
        // metadata change, no space reservation and no extended attribute.
        WriteCall::Create
        | WriteCall::Mknod
        | WriteCall::Mkdir
        | WriteCall::Unlink
        | WriteCall::Rmdir
        | WriteCall::Rename
        | WriteCall::Symlink
        | WriteCall::Link
        | WriteCall::Setattr
        | WriteCall::Fallocate
        | WriteCall::Setxattr
        | WriteCall::Removexattr
        | WriteCall::CopyFileRange => Err(UNSUPPORTED),
        // `open()` refuses every open for writing with `EROFS`, so no handle
        // can carry a write. One that arrived gets the answer the open got.
        WriteCall::Write => Err(Errno::EROFS),
        // Every handle is clean, and a clean handle has nothing to submit.
        WriteCall::Fsync | WriteCall::Fsyncdir | WriteCall::Flush => Ok(()),
    }
}

/// FUSE filesystem adapter over a domain [`FixtureTree`], with live mount
/// diagnostics.
///
/// The tree gives the mount its shape: names, kinds and inodes. A content
/// file's bytes come from its projection in Echo's file aperture, held in
/// [`ContentSites`].
pub(crate) struct FuseAdapter {
    tree: FixtureTree,
    stats: MountStats,
    sites: ContentSites,
    presentation: Presentation,
    /// What a mount started with the staging capability keeps, and `None` on
    /// every other mount.
    staging: Option<Staging>,
    /// The receipt of the most recent proposal. A mount that saves nothing
    /// never has one.
    last: LastReceipt,
}

/// What a mount with the staging capability keeps.
struct Staging {
    /// What each `open()` for writing holds.
    sessions: Sessions,
    /// Which file each node number the kernel was given is for.
    nodes: Nodes,
    /// The advisory locks held on each file.
    locks: Locks,
    /// What a mount that saves keeps, and `None` on one that saves nothing.
    saves: Option<Saves>,
}

/// What a mount that saves keeps.
struct Saves {
    /// The identities of the saves it proposes.
    ids: OperationIds,
    /// The records of the changes it did not save.
    recovery: Recovery,
}

/// The mount's file aperture, with each proposal and what came of it counted
/// in `/.warp/stats` and the latest reported in `/.warp/intents/last`.
struct CountedAperture<'a> {
    sites: &'a ContentSites,
    stats: &'a MountStats,
    last: &'a LastReceipt,
    /// The receipt of what was proposed through this value, if anything was.
    receipt: RefCell<Option<Receipt>>,
}

impl Propose for CountedAperture<'_> {
    fn content_limit(&self) -> Option<u64> {
        self.sites.content_limit()
    }

    fn propose(
        &self,
        attempt: Attempt,
        proposal: FileContentProposal,
    ) -> Result<FileContentIntentReceipt, Unanswered> {
        let asked = Asked::by(&proposal, attempt);
        let answered = self.sites.propose(attempt, proposal);
        self.stats.record_proposal(&answered);
        self.receipt
            .replace(Some(self.last.record(&asked, &answered)));
        answered
    }
}

impl FuseAdapter {
    /// Wrap a [`FixtureTree`] and its [`MountStats`] in the FUSE adapter,
    /// observing the tree's content files into Echo's in-memory aperture.
    ///
    /// # Errors
    ///
    /// Returns an error if a content file cannot be observed, or the
    /// operating system gives no random bytes to name the aperture with.
    pub(crate) fn new(tree: FixtureTree, stats: MountStats) -> io::Result<Self> {
        let sites = ContentSites::observe(&tree)?;
        Ok(Self::with_sites(tree, stats, sites))
    }

    /// Wrap a tree, its stats and content sites that were observed already.
    /// The adapter presents a read-only mount until [`Self::presenting`]
    /// says otherwise.
    const fn with_sites(tree: FixtureTree, stats: MountStats, sites: ContentSites) -> Self {
        Self {
            tree,
            stats,
            sites,
            presentation: Presentation::ReadOnly,
            staging: None,
            last: LastReceipt::new(host_clock),
        }
    }

    /// The same adapter, presenting its nodes as `presentation` says.
    pub(crate) fn presenting(mut self, presentation: Presentation) -> Self {
        self.presentation = presentation;
        self
    }

    /// The same adapter with the experimental staging capability: an
    /// `open()` for writing is granted, and writes and truncations are
    /// staged on a write session for that `open()`. Nothing is saved.
    pub(crate) fn staging(mut self) -> Self {
        self.staging = Some(Staging {
            sessions: Sessions::new(),
            nodes: Nodes::new(),
            locks: Locks::new(),
            saves: None,
        });
        self
    }

    /// The same adapter with in-memory writes: everything [`Self::staging`]
    /// gives it, and `fsync` proposes what a handle staged, as an operation in
    /// a session opened here for this mount alone. What is saved is gone when
    /// the mount is, and the session with it. A change that is not saved is
    /// kept in `store`, and shown under `/.warp/intents/`.
    ///
    /// # Errors
    ///
    /// Returns an error when the tree cannot hold the recovery slots, or the
    /// aperture opens no session.
    pub(crate) fn saving(self, store: impl RecoveryStore + 'static) -> io::Result<Self> {
        let ids = self.sites.operation_ids()?;
        let mut adapter = self.staging();
        adapter.tree = std::mem::take(&mut adapter.tree)
            .with_recovery_slots()
            .map_err(io::Error::other)?;
        if let Some(staging) = &mut adapter.staging {
            staging.saves = Some(Saves {
                ids,
                recovery: Recovery::kept_in(store),
            });
        }
        Ok(adapter)
    }

    /// Count a write-adjacent call and give the reply [`write_call_reply`]
    /// names: success, or the errno that refuses it.
    fn answer(&self, call: WriteCall) -> Result<(), Errno> {
        self.stats.record_write_call(call);
        logged(call, write_call_reply(call))
    }

    /// Count a write-adjacent call and give the errno that refuses it.
    ///
    /// For the calls whose reply is a new entry, new attributes, an opened
    /// file or a byte count. The adapter has none of those to give, so a call
    /// [`write_call_reply`] does not refuse is answered `EIO` here and never
    /// with a success it would have to invent.
    fn refuse(&self, call: WriteCall) -> Errno {
        self.answer(call).err().unwrap_or(Errno::EIO)
    }

    /// Count a write-adjacent call whose reply carries no data, and send its
    /// reply.
    fn answer_empty(&self, call: WriteCall, reply: ReplyEmpty) {
        send_empty(self.answer(call), reply);
    }

    /// The bytes `read()` serves for `ino`, or the errno it replies.
    ///
    /// A content file is served from its projection, so the aperture is the
    /// one source of its bytes. A regular file with no site is a diagnostic
    /// and is served from the tree.
    fn file_bytes(&self, ino: Ino) -> Result<Cow<'_, [u8]>, Errno> {
        if let Some(projection) = self.content(ino)? {
            return Ok(Cow::Owned(projection.bytes));
        }
        match self.tree.get(ino).map(|node| &node.content) {
            Some(NodeContent::Bytes(bytes)) => Ok(Cow::Borrowed(bytes)),
            Some(NodeContent::Children(_) | NodeContent::Link(_)) => Err(Errno::EISDIR),
            None => Err(Errno::ENOENT),
        }
    }

    /// The attributes `lookup()` and `getattr()` reply for an ordinary node,
    /// or the errno they reply.
    ///
    /// A content file's size is its projection's length, so `stat` and
    /// `read` cannot disagree. Every other node reports the tree's size.
    fn attr(&self, node: &VirtualNode) -> Result<FileAttr, Errno> {
        let size = self
            .content(node.ino)?
            .map_or_else(|| node.size(), |projection| projection.byte_len);
        Ok(self.node_attr(node, size))
    }

    /// The attributes of `node` with `size` as its size, owned and permitted
    /// as the mount's [`Presentation`] says.
    ///
    /// The size is passed in because the tree does not always hold it: a
    /// content file's is its projection's length (see [`Self::attr`]), and
    /// the live stats inode's is the length of a fresh snapshot.
    fn node_attr(&self, node: &VirtualNode, size: u64) -> FileAttr {
        let is_content = self.sites.site(node.ino).is_some();
        let (uid, gid) = self.presentation.owner();
        let nlink: u32 = match node.kind {
            NodeKind::Directory => 2,
            NodeKind::RegularFile | NodeKind::Symlink => 1,
        };
        FileAttr {
            ino: INodeNo(node.ino.0),
            size,
            blocks: 0,
            atime: SystemTime::UNIX_EPOCH,
            mtime: SystemTime::UNIX_EPOCH,
            ctime: SystemTime::UNIX_EPOCH,
            crtime: SystemTime::UNIX_EPOCH,
            kind: fuse_kind(node.kind),
            perm: self.presentation.mode(node.kind, is_content),
            nlink,
            uid,
            gid,
            rdev: 0,
            blksize: 4096,
            flags: 0,
        }
    }

    /// The projection of `ino` if it is a content file, and `None` if it is
    /// not one.
    ///
    /// A content file whose projection the aperture cannot give is `EIO`.
    /// The tree is never a second source of a content file's bytes or size.
    fn content(&self, ino: Ino) -> Result<Option<FileContentProjection>, Errno> {
        match self.sites.projection(ino) {
            None => Ok(None),
            Some(Ok(projection)) => Ok(Some(projection)),
            Some(Err(error)) => {
                tracing::error!(ino = ino.0, %error, "content file has no projection");
                Err(Errno::EIO)
            }
        }
    }

    /// The live file `ino` is, with its node, iff `ino` is one's number *and*
    /// the fixture tree actually backs it with a regular-file sentinel.
    ///
    /// Centralizing this check means `lookup()`, `getattr()`, `read()`, and
    /// `open()`'s direct-I/O policy all agree on when live diagnostics apply
    /// — a guessed magic inode number must not succeed if the tree shape
    /// doesn't actually back it.
    fn live_node(&self, ino: Ino) -> Option<(LiveFile, &VirtualNode)> {
        let node = self.tree.get(ino)?;
        Some((LiveFile::of(ino, Some(node.kind))?, node))
    }

    /// The bytes of `live` now.
    fn live_bytes(&self, live: LiveFile) -> LiveBytes {
        match live {
            LiveFile::Stats => LiveBytes::Made(self.snapshot()),
            LiveFile::LastReceipt => LiveBytes::Made(self.last.bytes()),
            LiveFile::RecoveryIndex => LiveBytes::Made(
                self.recovery()
                    .map_or_else(Vec::new, |recovery| recovery.index()),
            ),
            LiveFile::Record { slot, part } => self
                .recovery()
                .and_then(|recovery| recovery.record(slot))
                .map_or_else(
                    || LiveBytes::Made(Vec::new()),
                    |record| LiveBytes::Kept(record, part),
                ),
        }
    }

    /// The recovery records of a mount that saves.
    fn recovery(&self) -> Option<&Recovery> {
        self.saves().map(|saves| &saves.recovery)
    }

    /// Whether `ino` belongs to a recovery slot that holds no record, so
    /// that it is neither listed nor found. A slot once shown stays.
    fn is_hidden(&self, ino: Ino) -> bool {
        RecoveryNode::of(ino).is_some_and(|node| {
            self.recovery()
                .is_none_or(|recovery| node.slot >= recovery.count())
        })
    }

    /// How many nodes the mount shows.
    fn shown_node_count(&self) -> u64 {
        let hidden = self.recovery().map_or(0, |recovery| {
            RECOVERY_SLOTS.saturating_sub(recovery.count()) * (1 + RecoveryPart::ALL.len())
        });
        self.tree
            .node_count()
            .saturating_sub(u64::try_from(hidden).unwrap_or(u64::MAX))
    }
}

/// A file whose bytes the mount makes for each `read()`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LiveFile {
    /// `/.warp/stats`.
    Stats,
    /// `/.warp/intents/last`.
    LastReceipt,
    /// `/.warp/intents/index`.
    RecoveryIndex,
    /// A file of a recovery slot. Its bytes never change once it is shown.
    Record {
        /// The number of the slot.
        slot: usize,
        /// Which of its files.
        part: RecoveryPart,
    },
}

/// The bytes of a [`LiveFile`].
enum LiveBytes {
    /// Made for this read.
    Made(Vec<u8>),
    /// A part of a record, which is shared and not copied.
    Kept(Arc<KeptProposal>, RecoveryPart),
}

impl AsRef<[u8]> for LiveBytes {
    fn as_ref(&self) -> &[u8] {
        match self {
            Self::Made(bytes) => bytes,
            Self::Kept(record, part) => part_of(record, *part),
        }
    }
}

/// What a mount with the staging capability does with a handle's write
/// session.
///
/// No handle has a session on a mount without the capability, so there each
/// of these gives the answer the mount gave before staging existed.
impl FuseAdapter {
    /// How long the kernel may keep the name and the attributes of a node of
    /// `kind`.
    const fn ttl(&self, kind: NodeKind) -> Duration {
        match kind {
            NodeKind::RegularFile if self.staging.is_some() => STAGING_TTL,
            NodeKind::RegularFile | NodeKind::Directory | NodeKind::Symlink => ATTR_TTL,
        }
    }

    /// Apply `apply` to the write session `handle` names on `ino`.
    ///
    /// `None` means there is none: the mount has no staging capability, the
    /// handle names no session, or it names the session of another file.
    ///
    /// # Errors
    ///
    /// Returns `EIO` when the session table cannot be used.
    fn session<R>(
        &self,
        ino: Ino,
        handle: FileHandle,
        apply: impl FnOnce(&mut WriteSession) -> R,
    ) -> Result<Option<R>, Errno> {
        let Some(staging) = &self.staging else {
            return Ok(None);
        };
        let site = self.sites.site(ino);
        staging
            .sessions
            .with(handle.0, |session| {
                (Some(session.site()) == site).then(|| apply(session))
            })
            .map(Option::flatten)
            .map_err(sessions_unavailable)
    }

    /// What `open()` replies for `ino` opened with `flags`: the file handle
    /// and the open flags.
    ///
    /// With the staging capability every open is answered with direct I/O,
    /// and an open for writing of a content file gets a write session on the
    /// projection it reads. The session is clean, or staged and empty when
    /// the open carries `O_TRUNC`.
    ///
    /// # Errors
    ///
    /// Without the capability an open for writing is refused with `EROFS`.
    ///
    /// With it, an open for writing of a regular file that is not a content
    /// file is refused with `EACCES`: it is a diagnostic, and those are never
    /// writable. An open for reading that carries `O_TRUNC` has no session
    /// to stage the truncation on and is refused as unsupported. An open for
    /// writing without `O_TRUNC` of a file saved with more bytes than a
    /// session may hold is refused with `EFBIG`. On a mount that saves, an
    /// open with `O_TRUNC` is refused with `ENOSPC` when there is no room for
    /// a recovery record of it. `EIO` means the file has no projection or the
    /// session table cannot be used.
    fn open_file(&self, ino: Ino, flags: OpenFlags) -> Result<(FileHandle, FopenFlags), Errno> {
        let reading = self.content(ino)?.map(Arc::new);
        self.open_reading(ino, flags, reading.as_ref())
    }

    /// [`Self::open_file`] for an open that has taken `reading`, or that
    /// opens a file with no projection.
    ///
    /// # Errors
    ///
    /// As [`Self::open_file`].
    fn open_reading(
        &self,
        ino: Ino,
        flags: OpenFlags,
        reading: Option<&Arc<FileContentProjection>>,
    ) -> Result<(FileHandle, FopenFlags), Errno> {
        let for_writing = flags.acc_mode() != OpenAccMode::O_RDONLY;
        let Some(Staging { sessions, .. }) = &self.staging else {
            if for_writing {
                return Err(Errno::EROFS);
            }
            let is_live = self.live_node(ino).is_some();
            return Ok((NO_SESSION, open_reply_flags(is_live)));
        };
        let truncating = truncates(flags);
        if !for_writing {
            return if truncating {
                Err(UNSUPPORTED)
            } else {
                Ok((NO_SESSION, FopenFlags::FOPEN_DIRECT_IO))
            };
        }
        let Some(reading) = reading else {
            return Err(Errno::EACCES);
        };
        let session = if truncating {
            let mut session = WriteSession::truncated(Arc::clone(reading));
            if let Some(recovery) = self.recovery() {
                recovery.opened_staged(&mut session).map_err(not_changed)?;
            }
            session
        } else {
            WriteSession::clean(Arc::clone(reading)).map_err(not_staged)?
        };
        let handle = sessions.open(session).map_err(sessions_unavailable)?;
        Ok((FileHandle(handle), FopenFlags::FOPEN_DIRECT_IO))
    }

    /// The length the write session of `handle` holds for `ino`, or `None`
    /// when no session answers for it.
    ///
    /// # Errors
    ///
    /// Returns `EIO` when the session table cannot be used.
    fn held_length(&self, ino: Ino, handle: Option<FileHandle>) -> Result<Option<u64>, Errno> {
        handle.map_or(Ok(None), |handle| {
            self.session(ino, handle, |session| session.byte_len())
        })
    }

    /// The bytes a `read()` of `handle` is served from its write session, or
    /// `None` when the read is served the file's saved bytes.
    ///
    /// A session answers only a read that names a lock owner, which is what
    /// a `read()` call on an open with direct I/O does. A read that names
    /// none is one the kernel makes to fill its page cache, for a private
    /// mapping. It is served the saved bytes whatever handle it names, so the
    /// page cache never holds a staged byte.
    ///
    /// # Errors
    ///
    /// Returns `EIO` when the session table cannot be used.
    fn staged_read(
        &self,
        ino: Ino,
        handle: FileHandle,
        offset: u64,
        size: u32,
        names_owner: bool,
    ) -> Result<Option<Vec<u8>>, Errno> {
        if !names_owner {
            return Ok(None);
        }
        self.session(ino, handle, |session| {
            slice_bytes(session.bytes(), offset, size).to_vec()
        })
    }

    /// Count a `write` and stage it on the session of `handle`, giving the
    /// number of bytes staged.
    ///
    /// A write on an `O_APPEND` open goes to the end of what the session
    /// holds, whatever `offset` the kernel sent. The kernel takes that offset
    /// from the length it last heard for the file, which is not the
    /// session's.
    ///
    /// # Errors
    ///
    /// Returns `EFBIG` when the write would pass the session's limit, `ESTALE`
    /// when the session is finished, `EIO` when the outcome of its last save
    /// is not known and `ENOSPC` when there is no room for a recovery record
    /// of the change, and stages nothing. A handle with no session is
    /// refused as [`write_call_reply`] says, which is every handle on a mount
    /// without the staging capability.
    ///
    /// A write of any bytes on an open made with `O_SYNC` or `O_DSYNC` asks
    /// to be saved before it returns. A mount that saves nothing refuses it
    /// with `EIO` and stages nothing, because success would say that it was
    /// saved. A mount that saves stages it, proposes everything the handle
    /// has staged, and returns what `fsync` would. When that is an error the
    /// write stays staged on a session that can still be saved: the kernel
    /// sends a large `write()` as several requests, each a save of its own.
    fn stage_write(
        &self,
        ino: Ino,
        handle: FileHandle,
        offset: u64,
        data: &[u8],
        flags: OpenFlags,
    ) -> Result<u32, Errno> {
        self.stats.record_write_call(WriteCall::Write);
        let written = u32::try_from(data.len()).map_err(|_| Errno::EFBIG)?;
        let placement = if flags.0 & libc::O_APPEND == 0 {
            Placement::At(offset)
        } else {
            Placement::End
        };
        let must_be_saved = synchronizes(flags) && !data.is_empty();
        let staged = self.session(ino, handle, |session| {
            if must_be_saved && self.saves().is_none() {
                return Err(Errno::EIO);
            }
            self.change(session, |session| session.write(placement, data))?;
            if must_be_saved {
                self.save(session, ino, WriteCall::Write)
                    .map_err(not_saved)?;
            }
            Ok(())
        })?;
        staged.map_or_else(
            || Err(refusal(WriteCall::Write)),
            |staged| staged.map(|()| written),
        )
    }

    /// Count a `setattr` and, when it is a truncation that names the handle
    /// of a write session, stage it and give the file's attributes with the
    /// length the session then holds.
    ///
    /// `changes_more` says the call also names a mode or an owner. Times are
    /// not kept by any mount, so a time the kernel sends with a truncation is
    /// ignored.
    ///
    /// # Errors
    ///
    /// Returns `EFBIG` for a length past the session's limit, `ESTALE` for a
    /// finished session, `EIO` for one whose last save has no known outcome
    /// and `ENOSPC` when there is no room for a recovery record of the
    /// change, and stages nothing. Every other `setattr` is refused as [`write_call_reply`]
    /// says: one that names no size, one that changes more than the size,
    /// and a truncation with no session to stage it on. `truncate()` on a
    /// path sends the last of those, because it names no handle.
    fn stage_truncation(
        &self,
        ino: Ino,
        handle: Option<FileHandle>,
        size: Option<u64>,
        changes_more: bool,
    ) -> Result<FileAttr, Errno> {
        self.stats.record_write_call(WriteCall::Setattr);
        let unsupported = refusal(WriteCall::Setattr);
        let (Some(node), Some(handle), Some(size), false) =
            (self.tree.get(ino), handle, size, changes_more)
        else {
            return Err(unsupported);
        };
        let staged = self.session(ino, handle, |session| {
            self.change(session, |session| session.truncate(size))
                .map(|()| session.byte_len())
        })?;
        staged.map_or(Err(unsupported), |length| Ok(self.node_attr(node, length?)))
    }

    /// Apply `change` to `session`. A mount that saves reserves room for the
    /// change's recovery record first.
    ///
    /// # Errors
    ///
    /// Returns the errno of a change that was not taken.
    fn change(
        &self,
        session: &mut WriteSession,
        change: impl FnOnce(&mut WriteSession) -> Result<(), StageError>,
    ) -> Result<(), Errno> {
        match self.recovery() {
            Some(recovery) => recovery.change(session, change).map_err(not_changed),
            None => change(session).map_err(not_staged),
        }
    }

    /// Save what `session` holds of `ino`, for `call`. A proposal that is
    /// refused is kept as a recovery record before this returns.
    ///
    /// # Errors
    ///
    /// As [`WriteSession::save`]. A mount that saves nothing gives the answer
    /// of [`WriteSession::saved`].
    fn save(&self, session: &mut WriteSession, ino: Ino, call: WriteCall) -> Result<(), SaveError> {
        let Some(Saves { ids, recovery }) = self.saves() else {
            return session.saved();
        };
        let aperture = self.counted_aperture();
        let saved = session.save(ids, &aperture);
        if let Some(receipt) = aperture.receipt.take() {
            let operation = receipt.operation();
            let kept = recovery.answered(session, &self.path_of(ino), call, ids, receipt);
            if let Some(slot) = kept {
                self.last.kept(operation, slot);
            }
        }
        saved
    }

    /// The path of the content file `ino` from the mount root. It is empty
    /// for an inode that is not a content file.
    fn path_of(&self, ino: Ino) -> Vec<u8> {
        self.tree
            .content_files()
            .into_iter()
            .find(|file| file.ino == ino)
            .map(|file| file.path)
            .unwrap_or_default()
    }

    /// Count a `flush` or an `fsync` of `handle` and give its reply.
    ///
    /// A clean session and a handle with no session have nothing to submit,
    /// and succeed as [`write_call_reply`] says.
    ///
    /// On a mount that saves, either call proposes a staged session and
    /// returns the decision. The kernel sends a `flush` for every close of
    /// every copy of a descriptor, so one can arrive while the writer is still
    /// writing. It saves what is staged then, and what the writer stages next
    /// is another save. A session with nothing new staged proposes nothing.
    ///
    /// # Errors
    ///
    /// Returns `EIO` for a session that holds a change with no decision, and
    /// so for every staged session of a mount that saves nothing. Returns
    /// `ESTALE` for a finished session, and what [`obstruction_errno`] names
    /// for one that was obstructed for another reason. Returns `EFBIG` for a
    /// change longer than the aperture holds in one file, and `ENOSPC` when
    /// a save that got no decision is too many saves back for the mount to
    /// propose another. Returns `EIO` too when the session table cannot be
    /// used. The session keeps what it holds whatever the reply.
    fn sync(&self, call: WriteCall, ino: Ino, handle: FileHandle) -> Result<(), Errno> {
        self.stats.record_write_call(call);
        let saved = self.session(ino, handle, |session| self.save(session, ino, call))?;
        saved.map_or_else(|| write_call_reply(call), |saved| saved.map_err(not_saved))
    }

    /// What a mount that saves keeps, or `None` when it saves nothing.
    fn saves(&self) -> Option<&Saves> {
        self.staging.as_ref()?.saves.as_ref()
    }

    /// The aperture a session is proposed to.
    const fn counted_aperture(&self) -> CountedAperture<'_> {
        CountedAperture {
            sites: &self.sites,
            stats: &self.stats,
            last: &self.last,
            receipt: RefCell::new(None),
        }
    }

    /// Forget the write session of `handle` and give it back, or `None` if
    /// the handle had none.
    ///
    /// A mount that saves keeps a record of what the session held with no
    /// decision. A mount that only stages discards it.
    fn release_session(&self, ino: Ino, handle: FileHandle) -> Option<WriteSession> {
        let staging = self.staging.as_ref()?;
        let mut session = staging
            .sessions
            .close(handle.0)
            .map_err(sessions_unavailable)
            .ok()??;
        if let Some(Saves { ids, recovery }) = &staging.saves
            && let Some((operation, slot)) =
                recovery.released(&mut session, &self.path_of(ino), ids, self.last.now())
        {
            self.last.kept(operation, slot);
        }
        if let Some((operation, retry_answered)) = session.unknown_outcome() {
            tracing::warn!(
                ino = ino.0,
                handle = handle.0,
                %operation,
                ?retry_answered,
                "released a handle whose save has no known outcome"
            );
        } else if staging.saves.is_none() && session.is_staged() {
            tracing::debug!(
                ino = ino.0,
                handle = handle.0,
                basis = %session.basis(),
                bytes = session.byte_len(),
                "release discarded staged bytes that were never saved"
            );
        }
        Some(session)
    }
}

/// What the adapter does with the node number the kernel names a file by.
///
/// On a mount without the staging capability a node number is the file's
/// inode number, and each of these gives the answer the mount gave before.
impl FuseAdapter {
    /// The inode of the file the kernel knows by `number`.
    ///
    /// # Errors
    ///
    /// Returns `EIO` when the node table cannot be used.
    fn file_of(&self, number: INodeNo) -> Result<Ino, Errno> {
        let named = match &self.staging {
            Some(staging) => staging.nodes.file(number.0).map_err(table_unavailable)?,
            None => None,
        };
        Ok(named.unwrap_or(Ino(number.0)))
    }

    /// The attributes `lookup` replies for `node`, given as `attr`. With the
    /// staging capability a regular file gets a node number of its own for
    /// this lookup. Everything else keeps its inode number.
    ///
    /// # Errors
    ///
    /// Returns `EIO` when the node table cannot be used.
    fn looked_up(&self, node: &VirtualNode, attr: FileAttr) -> Result<FileAttr, Errno> {
        match (&self.staging, node.kind) {
            (Some(staging), NodeKind::RegularFile) => {
                let number = staging.nodes.look_up(node.ino).map_err(table_unavailable)?;
                staging
                    .nodes
                    .introduced_as(number, attr.size)
                    .map_err(table_unavailable)?;
                Ok(FileAttr {
                    ino: INodeNo(number),
                    ..attr
                })
            }
            _ => Ok(attr),
        }
    }

    /// `attr`, which describes `node`, as the kernel is told it for
    /// `number`.
    ///
    /// The inode number in it stays the file's own. `fuser` takes a node
    /// number only from the reply to `lookup`, and the kernel shows a program
    /// the inode number of the last attributes it was told. Those of a
    /// `lookup` have no lifetime on this mount, so a `stat` always asks again
    /// and every open of a file reports one inode number.
    ///
    /// The kernel keeps one length for a node. While a node is open more
    /// than once it is never told one shorter than the saved length, because
    /// that would take the file's pages from the other opens' mappings. An
    /// open that truncated such a node is told the saved length and not its
    /// own.
    ///
    /// # Errors
    ///
    /// Returns `EIO` when the node table cannot be used or the file has no
    /// projection.
    fn told_for(
        &self,
        number: INodeNo,
        node: &VirtualNode,
        attr: FileAttr,
    ) -> Result<FileAttr, Errno> {
        let Some(staging) = &self.staging else {
            return Ok(attr);
        };
        let saved = self.shown_length(number, node)?;
        let size = staging
            .nodes
            .tell(number.0, attr.size, saved)
            .map_err(table_unavailable)?;
        Ok(FileAttr { size, ..attr })
    }

    /// The attributes `getattr` replies for `node`, which the kernel named
    /// by `number` and, when it did, by `handle`.
    ///
    /// Some kernels name no handle for an `fstat`. When the node has one
    /// open and that open has a write session, the question can only be about
    /// it, and is answered with the length it holds. A question about a node
    /// that is open and no session answers gets the length of what the node
    /// shows, which another handle's save does not change.
    ///
    /// # Errors
    ///
    /// Returns `EIO` when a table cannot be used or the file has no
    /// projection.
    fn attr_of_node(
        &self,
        number: INodeNo,
        node: &VirtualNode,
        handle: Option<FileHandle>,
    ) -> Result<FileAttr, Errno> {
        let asking = match (&self.staging, handle) {
            (Some(staging), None) => staging
                .nodes
                .sole_writer(number.0)
                .map_err(table_unavailable)?
                .map(FileHandle),
            _ => handle,
        };
        let held = self.held_length(node.ino, asking)?;
        let length = held.map_or_else(|| self.shown_length(number, node), Ok)?;
        self.told_for(number, node, self.node_attr(node, length))
    }

    /// What the open node `number` shows of its file, or `None` when it is
    /// not open, its file has no projection, or the mount has no staging
    /// capability.
    ///
    /// # Errors
    ///
    /// Returns `EIO` when the node table cannot be used.
    fn shown(&self, number: INodeNo) -> Result<Option<Arc<FileContentProjection>>, Errno> {
        self.staging.as_ref().map_or(Ok(None), |staging| {
            staging.nodes.reading(number.0).map_err(table_unavailable)
        })
    }

    /// The length of `node` as the kernel's node `number` shows it, or its
    /// saved length when that node shows nothing of its own.
    ///
    /// # Errors
    ///
    /// Returns `EIO` when the node table cannot be used or the file has no
    /// projection.
    fn shown_length(&self, number: INodeNo, node: &VirtualNode) -> Result<u64, Errno> {
        match self.shown(number)? {
            Some(reading) => Ok(reading.byte_len),
            None => Ok(self.attr(node)?.size),
        }
    }

    /// The part of `ino` that a read of the node `number` is served when no
    /// session answers it: from what the node shows, or from the file as it
    /// is when the node shows nothing of its own.
    ///
    /// A page cache read is always answered here. A node's reading changes
    /// only while it has one open, so no second open sees its cache hold
    /// bytes of two readings. The one open can: a mapping it made before its
    /// save keeps the pages it had read and fills the others from what was
    /// saved.
    ///
    /// # Errors
    ///
    /// Returns `EIO` when the node table cannot be used, and what
    /// [`Self::file_bytes`] returns.
    fn shown_bytes(
        &self,
        number: INodeNo,
        ino: Ino,
        offset: u64,
        size: u32,
    ) -> Result<Vec<u8>, Errno> {
        Ok(match self.shown(number)? {
            Some(reading) => slice_bytes(&reading.bytes, offset, size).to_vec(),
            None => slice_bytes(&self.file_bytes(ino)?, offset, size).to_vec(),
        })
    }

    /// After a save through `handle`, have the node `number` show what the
    /// handle's session read back. A session that is not saved changes
    /// nothing, and neither does a handle with no session.
    ///
    /// # Errors
    ///
    /// Returns `EIO` when a table cannot be used.
    fn show_saved(&self, number: INodeNo, ino: Ino, handle: FileHandle) -> Result<(), Errno> {
        let Some(staging) = &self.staging else {
            return Ok(());
        };
        // Inside the session, so that two saves of one open move the node in
        // the order they were made.
        let shown = self.session(ino, handle, |session| {
            if session.is_staged() {
                return Ok(());
            }
            staging.nodes.saved_through(number.0, session.reading())
        })?;
        shown.unwrap_or(Ok(())).map_err(table_unavailable)
    }

    /// What `open()` replies for the node `number` opened with `flags`, as
    /// [`Self::open_file`] says, with the open counted for the node.
    ///
    /// # Errors
    ///
    /// Returns `ESTALE` for an open with `O_TRUNC` of a node that is open
    /// already. The kernel cuts the file short for every open of the node
    /// when such an open succeeds, whatever it is replied. Returns it too for
    /// any other open of a node whose length the kernel holds shorter than
    /// the saved one, because a mapping made through that open would end the
    /// process that read it. Returns it for an open of a node that is open
    /// already and shows an earlier reading of a file saved since, because
    /// the node has one page cache and the two opens would share it.
    ///
    /// The kernel answers `ESTALE` for a path by looking the name up again,
    /// which gives the open a node of its own. An open of `/proc/PID/fd/N`
    /// looks nothing up, and fails.
    fn open_node(
        &self,
        number: INodeNo,
        flags: OpenFlags,
    ) -> Result<(FileHandle, FopenFlags), Errno> {
        let ino = self.file_of(number)?;
        let Some(staging) = &self.staging else {
            return self.open_file(ino, flags);
        };
        let refused = |refusal| match refusal {
            OpenRefusal::WouldTruncateShared
            | OpenRefusal::CutShort
            | OpenRefusal::ShowsAnother => Errno::ESTALE,
            OpenRefusal::Unavailable => table_unavailable(Unavailable),
        };
        staging
            .nodes
            .open(number.0, truncates(flags))
            .map_err(refused)?;
        let opened = self.content(ino).and_then(|content| {
            let reading = content.map(Arc::new);
            if let Some(reading) = &reading {
                staging
                    .nodes
                    .show(number.0, reading, truncates(flags))
                    .map_err(refused)?;
            }
            self.open_reading(ino, flags, reading.as_ref())
        });
        match opened {
            Ok((NO_SESSION, replied)) => {
                let handle = staging.nodes.name_reader().map_err(table_unavailable)?;
                Ok((FileHandle(handle), replied))
            }
            Ok((handle, replied)) => {
                staging
                    .nodes
                    .writes_through(number.0, handle.0)
                    .map_err(table_unavailable)?;
                Ok((handle, replied))
            }
            Err(errno) => {
                staging
                    .nodes
                    .release(number.0, NO_SESSION.0)
                    .map_err(table_unavailable)?;
                Err(errno)
            }
        }
    }

    /// Forget an open of the node `number`: its write session, its place in
    /// the node's count, and every lock taken through it. A writer that is
    /// now the node's only open has the node show what it last saved.
    ///
    /// The kernel names no owner for an open file description lock when its
    /// open goes away, so its locks are found by its handle. A process that
    /// closed the open has given up its `fcntl()` locks by then, in `flush`.
    ///
    /// # Errors
    ///
    /// Returns `EIO` when a table cannot be used.
    fn release_node(&self, number: INodeNo, handle: FileHandle) -> Result<(), Errno> {
        let ino = self.file_of(number)?;
        drop(self.release_session(ino, handle));
        let Some(staging) = &self.staging else {
            return Ok(());
        };
        staging
            .locks
            .release_through(ino, handle.0)
            .map_err(table_unavailable)?;
        staging
            .nodes
            .release(number.0, handle.0)
            .map_err(table_unavailable)?;
        let left = staging
            .nodes
            .sole_writer(number.0)
            .map_err(table_unavailable)?;
        let caught_up = left.map_or(Ok(None), |writer| {
            self.session(ino, FileHandle(writer), |session| {
                staging.nodes.left_alone(number.0, session.reading())
            })
        })?;
        caught_up.unwrap_or(Ok(())).map_err(table_unavailable)
    }

    /// Take or give up a lock on the file of the node `number`, as a
    /// `setlk` asks.
    ///
    /// # Errors
    ///
    /// Returns `EAGAIN` when another owner's lock excludes this one and the
    /// caller asked not to wait.
    ///
    /// Returns `ENOLCK` when the caller asked to wait. Waiting is not
    /// supported. The kernel cannot be told to give up a wait it has handed
    /// over, because `fuser` refuses its interrupt, so a waiting process
    /// could not be killed until the lock came free. A refusal says plainly
    /// that the caller holds nothing.
    ///
    /// Returns `EINVAL` for a lock type that does not exist, and an
    /// unsupported operation on a mount without the staging capability,
    /// where the kernel keeps locks itself and asks for none.
    fn set_lock(&self, number: INodeNo, asked: AskedLock, waits: bool) -> Result<(), Errno> {
        let ino = self.file_of(number)?;
        let Some(staging) = &self.staging else {
            return Err(UNSUPPORTED);
        };
        let Some(wanted) = asked.wanted()? else {
            return staging
                .locks
                .release(ino, asked.owner, asked.start, asked.end)
                .map_err(table_unavailable);
        };
        match staging.locks.take(ino, wanted).map_err(table_unavailable)? {
            Ok(()) => Ok(()),
            Err(_) if waits => {
                tracing::warn!(
                    ino = ino.0,
                    pid = asked.pid,
                    "refused to wait for a lock another open holds: waiting is not supported"
                );
                Err(Errno::ENOLCK)
            }
            Err(_) => Err(Errno::EAGAIN),
        }
    }

    /// The lock on the file of the node `number` that keeps `asked` from
    /// being taken, as a `getlk` asks.
    ///
    /// # Errors
    ///
    /// As [`Self::set_lock`], for a type that does not exist and for a mount
    /// without the staging capability.
    fn conflicting_lock(
        &self,
        number: INodeNo,
        asked: AskedLock,
    ) -> Result<Option<HeldLock>, Errno> {
        let ino = self.file_of(number)?;
        let Some(staging) = &self.staging else {
            return Err(UNSUPPORTED);
        };
        let Some(wanted) = asked.wanted()? else {
            return Ok(None);
        };
        staging
            .locks
            .conflict(ino, &wanted)
            .map_err(table_unavailable)
    }

    /// The bytes of `/.warp/stats` now. A mount with the staging capability
    /// adds how many nodes the kernel still knows, so that a run can show the
    /// number is bounded.
    fn snapshot(&self) -> Vec<u8> {
        let mut json = self.stats.snapshot_json();
        if let Some(staging) = &self.staging {
            let known = staging.nodes.count().unwrap_or(usize::MAX);
            json.truncate(json.len().saturating_sub("}\n".len()));
            json.extend_from_slice(format!(",\"kernel_node_count\":{known:>20}").as_bytes());
            if let Some(saves) = &staging.saves {
                json.extend_from_slice(self.stats.proposal_members().as_bytes());
                json.extend_from_slice(saves.recovery.stats_members().as_bytes());
            }
            json.extend_from_slice(b"}\n");
        }
        json
    }
}

/// A lock request as the kernel sends it.
#[derive(Debug, Clone, Copy)]
struct AskedLock {
    owner: u64,
    /// The open it was asked through.
    handle: u64,
    pid: u32,
    start: u64,
    end: u64,
    /// `F_RDLCK`, `F_WRLCK` or `F_UNLCK`.
    raw_type: i32,
}

impl AskedLock {
    /// The lock asked for, or `None` when the
    /// request gives one up.
    ///
    /// # Errors
    ///
    /// Returns `EINVAL` for a type that does not exist.
    fn wanted(self) -> Result<Option<HeldLock>, Errno> {
        let kind = if self.raw_type == lock_type(libc::F_UNLCK) {
            return Ok(None);
        } else if self.raw_type == lock_type(libc::F_RDLCK) {
            LockKind::Shared
        } else if self.raw_type == lock_type(libc::F_WRLCK) {
            LockKind::Exclusive
        } else {
            return Err(Errno::EINVAL);
        };
        Ok(Some(HeldLock {
            start: self.start,
            end: self.end,
            kind,
            pid: self.pid,
            owner: self.owner,
            handle: self.handle,
        }))
    }
}

/// A `libc` lock type as FUSE sends it. Its width differs by platform.
fn lock_type(raw: impl Into<i32>) -> i32 {
    raw.into()
}

/// Whether an `open()` with `flags` truncates the file.
const fn truncates(flags: OpenFlags) -> bool {
    flags.0 & libc::O_TRUNC != 0
}

/// Whether a `write()` on a descriptor opened with `flags` asks to be saved
/// before it returns.
const fn synchronizes(flags: OpenFlags) -> bool {
    flags.0 & (libc::O_SYNC | libc::O_DSYNC) != 0
}

/// The errno for a change a session did not take.
fn not_staged(reason: StageError) -> Errno {
    match reason {
        StageError::PastLimit => Errno::EFBIG,
        StageError::Stale => Errno::ESTALE,
        StageError::Undecided => Errno::EIO,
    }
}

/// The errno for a change a mount that saves did not take.
fn not_changed(reason: ChangeError) -> Errno {
    match reason {
        ChangeError::Session(reason) => not_staged(reason),
        ChangeError::NoRoom(bound) => {
            tracing::warn!(
                ?bound,
                "refused a change, because there is no room for its recovery record"
            );
            Errno::ENOSPC
        }
    }
}

/// The errno for a session that is not saved.
fn not_saved(reason: SaveError) -> Errno {
    match reason {
        SaveError::Stale => Errno::ESTALE,
        SaveError::Refused(kind) => obstruction_errno(kind),
        SaveError::TooLarge => Errno::EFBIG,
        SaveError::WindowFull => {
            tracing::warn!(
                "did not propose a save, because an earlier one got no decision and the session of \
                 the mount has no room past it"
            );
            Errno::ENOSPC
        }
        SaveError::Undecided => Errno::EIO,
    }
}

/// The errno of a first submission that was obstructed for `kind`.
///
/// None is `EIO`, which says that the outcome is not known, and only a stale
/// basis is `ESTALE`, which says that the handle is finished. None is an
/// errno that programs take from `fsync` to mean "this file cannot be
/// synchronized" and ignore: `EINVAL`, `EROFS` or `ENOTSUP`. Two kinds share
/// one, so an errno alone does not name the kind.
fn obstruction_errno(kind: FileObstructionReason) -> Errno {
    Errno::from_i32(match kind {
        FileObstructionReason::StaleBasis => libc::ESTALE,
        FileObstructionReason::PolicyDenied => libc::EACCES,
        FileObstructionReason::FootprintConflict => libc::EBUSY,
        FileObstructionReason::UnresolvedSite => libc::ENXIO,
        FileObstructionReason::UnknownBasis | FileObstructionReason::MissingEvidence => {
            libc::ENODATA
        }
    })
}

/// The errno for a node or lock table that cannot be used.
fn table_unavailable(Unavailable: Unavailable) -> Errno {
    tracing::error!("the node or lock table cannot be used");
    Errno::EIO
}

/// The errno that refuses `call` when no write session answers it.
///
/// For the calls whose reply is new attributes or a byte count. A call
/// [`write_call_reply`] does not refuse is answered `EIO` here and never with
/// a success the adapter would have to invent.
const fn refusal(call: WriteCall) -> Errno {
    match write_call_reply(call) {
        Err(errno) => errno,
        Ok(()) => Errno::EIO,
    }
}

/// `reply`, after logging the errno if it refuses `call`.
fn logged<T>(call: WriteCall, reply: Result<T, Errno>) -> Result<T, Errno> {
    if let Err(errno) = &reply {
        tracing::debug!(
            call = call.key(),
            errno = errno.code(),
            "write-adjacent call refused"
        );
    }
    reply
}

/// Send the reply of a call whose reply carries no data.
fn send_empty(result: Result<(), Errno>, reply: ReplyEmpty) {
    match result {
        Ok(()) => reply.ok(),
        Err(errno) => reply.error(errno),
    }
}

/// The errno of a session table that cannot be used.
fn sessions_unavailable(_: Unavailable) -> Errno {
    tracing::error!("the write sessions cannot be used, so no handle is answered from one");
    Errno::EIO
}

/// Pure decision: does `(ino, kind)` identify the live stats inode?
///
/// Split out from `live_node` so the inode/kind decision itself is
/// directly unit-testable, including the "right inode number, wrong node
/// kind" branch, without needing a `FixtureTree`/`FuseAdapter` to exercise
/// it — the same narrowing already applied to `open_reply_flags`.
impl LiveFile {
    fn of(ino: Ino, kind: Option<NodeKind>) -> Option<Self> {
        match (ino, kind) {
            (WARP_STATS_INO, Some(NodeKind::RegularFile)) => Some(Self::Stats),
            (WARP_LAST_INTENT_INO, Some(NodeKind::RegularFile)) => Some(Self::LastReceipt),
            (WARP_RECOVERY_INDEX_INO, Some(NodeKind::RegularFile)) => Some(Self::RecoveryIndex),
            (_, Some(NodeKind::RegularFile)) => {
                let RecoveryNode { slot, part } = RecoveryNode::of(ino)?;
                part.map(|part| Self::Record { slot, part })
            }
            _ => None,
        }
    }
}

/// Map a domain [`NodeKind`] to a fuser [`FileType`].
const fn fuse_kind(kind: NodeKind) -> FileType {
    match kind {
        NodeKind::RegularFile => FileType::RegularFile,
        NodeKind::Directory => FileType::Directory,
        NodeKind::Symlink => FileType::Symlink,
    }
}

/// Open-reply flags for a successfully opened inode.
///
/// The stats inode gets `FOPEN_DIRECT_IO` so the kernel page cache cannot
/// serve a stale `read()` on a repeat read within one open — the mechanism
/// that makes live counters actually live, not merely correctly-sized.
/// Every other inode keeps normal cached I/O.
const fn open_reply_flags(is_live: bool) -> FopenFlags {
    if is_live {
        FopenFlags::FOPEN_DIRECT_IO
    } else {
        FopenFlags::empty()
    }
}

/// Clamp `[offset, offset + size)` against `bytes`, returning the slice FUSE
/// should serve for a `read()` at that offset/size.
fn slice_bytes(bytes: &[u8], offset: u64, size: u32) -> &[u8] {
    let start = usize::try_from(offset)
        .unwrap_or(usize::MAX)
        .min(bytes.len());
    let end = start
        .saturating_add(usize::try_from(size).unwrap_or(usize::MAX))
        .min(bytes.len());
    &bytes[start..end]
}

/// Convert a 0-based entry index to the FUSE `next_offset` for that entry.
///
/// Returning `idx + 1` produces a dense 1-based offset sequence. The kernel
/// passes `next_offset` of the last consumed entry as `offset` in the following
/// `readdir` call, giving us a stable pagination cursor.
///
/// The overflow path is defensive only: real fixture entry counts are tiny, but
/// this saturates if a platform-sized index cannot be represented as `u64`.
fn next_offset(idx: usize) -> u64 {
    u64::try_from(idx.saturating_add(1)).unwrap_or(u64::MAX)
}

impl fuser::Filesystem for FuseAdapter {
    /// Ask the kernel for what the staging capability needs. A mount without
    /// the capability asks for nothing.
    ///
    /// By default the kernel strips `O_TRUNC` from an `open` and afterwards
    /// sends a `setattr` that names no handle, which a mount that keeps bytes
    /// for each handle cannot place. With atomic `O_TRUNC` the `open` carries
    /// the flag.
    ///
    /// By default the kernel keeps `flock()` and `fcntl()` locks itself, for
    /// the node, and two opens of one file have two nodes here. Both kinds
    /// are asked for, so that the mount can keep them for the file.
    ///
    /// A kernel that does not offer all three fails the mount.
    fn init(&mut self, _req: &Request, config: &mut KernelConfig) -> io::Result<()> {
        if self.staging.is_some() {
            config
                .add_capabilities(
                    InitFlags::FUSE_ATOMIC_O_TRUNC
                        | InitFlags::FUSE_FLOCK_LOCKS
                        | InitFlags::FUSE_POSIX_LOCKS,
                )
                .map_err(|missing| {
                    io::Error::other(format!(
                        "the kernel does not offer {missing:?}, which the staging capability needs"
                    ))
                })?;
        }
        Ok(())
    }

    fn lookup(&self, _req: &Request, parent: INodeNo, name: &OsStr, reply: ReplyEntry) {
        self.stats.record_lookup();
        let found = self.tree.lookup(Ino(parent.0), name.as_bytes());
        let Some(node) = found.filter(|node| !self.is_hidden(node.ino)) else {
            tracing::debug!(parent = parent.0, name = ?name, "lookup miss");
            reply.error(Errno::ENOENT);
            return;
        };
        let (ttl, attr) = if let Some((live, live_node)) = self.live_node(node.ino) {
            let size = self.live_bytes(live).as_ref().len() as u64;
            (LIVE_TTL, Ok(self.node_attr(live_node, size)))
        } else {
            (self.ttl(node.kind), self.attr(node))
        };
        match attr.and_then(|attr| self.looked_up(node, attr)) {
            Ok(attr) => reply.entry(&ttl, &attr, Generation(0)),
            Err(errno) => reply.error(errno),
        }
    }

    /// The kernel dropped a node it had looked up. With the staging
    /// capability the mount then drops it too, once no open of it is left.
    fn forget(&self, _req: &Request, ino: INodeNo, nlookup: u64) {
        if let Some(staging) = &self.staging
            && let Err(unavailable) = staging.nodes.forget(ino.0, nlookup)
        {
            table_unavailable(unavailable);
        }
    }

    /// Get a node's attributes.
    ///
    /// A call that names the handle of a write session is told the length
    /// that session holds, and every other call the saved length.
    fn getattr(&self, _req: &Request, ino: INodeNo, fh: Option<FileHandle>, reply: ReplyAttr) {
        self.stats.record_getattr();
        let number = ino;
        let ino = match self.file_of(number) {
            Ok(ino) => ino,
            Err(errno) => {
                reply.error(errno);
                return;
            }
        };
        if let Some((live, live_node)) = self.live_node(ino) {
            let attr = self.node_attr(live_node, self.live_bytes(live).as_ref().len() as u64);
            reply.attr(&LIVE_TTL, &attr);
            return;
        }
        let Some(node) = self.tree.get(ino) else {
            reply.error(Errno::ENOENT);
            return;
        };
        match self.attr_of_node(number, node, fh) {
            Ok(attr) => reply.attr(&self.ttl(node.kind), &attr),
            Err(errno) => reply.error(errno),
        }
    }

    fn readlink(&self, _req: &Request, ino: INodeNo, reply: ReplyData) {
        self.stats.record_readlink();
        let Some(node) = self.tree.get(Ino(ino.0)) else {
            reply.error(Errno::ENOENT);
            return;
        };
        match &node.content {
            NodeContent::Link(target) => reply.data(target),
            _ => reply.error(Errno::EINVAL),
        }
    }

    /// Open a regular file.
    ///
    /// Without the staging capability an open for writing is refused with
    /// `EROFS`. A read-only mount never delivers one, because the kernel
    /// refuses it first with the same errno. A writable mount does, and the
    /// refusal stands until content writes are admitted: no handle is open
    /// for writing, so every handle is clean.
    ///
    /// With the capability an open for writing of a content file is granted
    /// and gets a write session. [`FuseAdapter::open_file`] has the rules,
    /// and [`FuseAdapter::open_node`] the one about a node opened twice.
    fn open(&self, _req: &Request, ino: INodeNo, flags: OpenFlags, reply: ReplyOpen) {
        self.stats.record_open();
        match self.open_node(ino, flags) {
            Ok((handle, reply_flags)) => reply.opened(handle, reply_flags),
            Err(errno) => {
                tracing::debug!(ino = ino.0, errno = errno.code(), "open refused");
                reply.error(errno);
            }
        }
    }

    /// Read from an open file.
    ///
    /// A `read()` call through a handle with a write session is served what
    /// that session holds. Every other read is served the file's saved
    /// bytes. [`FuseAdapter::staged_read`] says which is which.
    fn read(
        &self,
        _req: &Request,
        ino: INodeNo,
        fh: FileHandle,
        offset: u64,
        size: u32,
        _flags: OpenFlags,
        lock_owner: Option<LockOwner>,
        reply: ReplyData,
    ) {
        let number = ino;
        let ino = match self.file_of(number) {
            Ok(ino) => ino,
            Err(errno) => {
                reply.error(errno);
                return;
            }
        };
        if let Some((live, _)) = self.live_node(ino) {
            // Diagnostic self-read: intentionally does not bump read_count —
            // otherwise acceptance could pass by observing the counter
            // instead of proving that ordinary file reads are counted.
            reply.data(slice_bytes(self.live_bytes(live).as_ref(), offset, size));
            return;
        }
        self.stats.record_read();
        match self.staged_read(ino, fh, offset, size, lock_owner.is_some()) {
            Ok(Some(staged)) => {
                reply.data(&staged);
                return;
            }
            Ok(None) => {}
            Err(errno) => {
                reply.error(errno);
                return;
            }
        }
        match self.shown_bytes(number, ino, offset, size) {
            Ok(bytes) => reply.data(&bytes),
            Err(errno) => reply.error(errno),
        }
    }

    fn readdir(
        &self,
        _req: &Request,
        ino: INodeNo,
        _fh: FileHandle,
        offset: u64,
        mut reply: ReplyDirectory,
    ) {
        self.stats.record_readdir();
        let ino = Ino(ino.0);
        let Some(node) = self.tree.get(ino) else {
            reply.error(Errno::ENOENT);
            return;
        };
        let Some(children) = self.tree.readdir_entries(ino) else {
            reply.error(Errno::ENOTDIR);
            return;
        };

        // FUSE offset 0 = start from the beginning. We assign:
        //   . → next_offset 1, .. → next_offset 2, children → 3+.
        let skip = usize::try_from(offset).unwrap_or(usize::MAX);
        let mut idx: usize = 0;

        // . (self)
        if idx >= skip {
            let full = reply.add(
                INodeNo(ino.0),
                next_offset(idx),
                FileType::Directory,
                OsStr::new("."),
            );
            if full {
                reply.ok();
                return;
            }
        }
        idx += 1;

        // .. (parent)
        if idx >= skip {
            let full = reply.add(
                INodeNo(node.parent_ino.0),
                next_offset(idx),
                FileType::Directory,
                OsStr::new(".."),
            );
            if full {
                reply.ok();
                return;
            }
        }
        idx += 1;

        // Named children
        for (child_ino, child_name) in children {
            // A child that is not shown keeps its place, so that a listing
            // under way neither repeats nor skips one when it appears.
            if idx >= skip && !self.is_hidden(child_ino) {
                let kind = self
                    .tree
                    .get(child_ino)
                    .map_or(FileType::RegularFile, |n| fuse_kind(n.kind));
                let full = reply.add(
                    INodeNo(child_ino.0),
                    next_offset(idx),
                    kind,
                    OsStr::from_bytes(child_name),
                );
                if full {
                    reply.ok();
                    return;
                }
            }
            idx += 1;
        }

        reply.ok();
    }

    /// Release an open regular file.
    ///
    /// A handle with a write session gives it up here. A mount that saves
    /// keeps a record of what it held with no decision, and a mount that only
    /// stages discards it.
    /// Every other handle holds no session. Locks taken through one end with it.
    /// The kernel ignores the reply, so it is always success. A failure to
    /// release was logged.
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
        if let Err(errno) = self.release_node(ino, fh) {
            tracing::error!(node = ino.0, errno = errno.code(), "release failed");
        }
        reply.ok();
    }

    /// Say which lock, if any, keeps a lock from being taken. The kernel
    /// asks only a mount with the staging capability.
    fn getlk(
        &self,
        _req: &Request,
        ino: INodeNo,
        fh: FileHandle,
        lock_owner: LockOwner,
        start: u64,
        end: u64,
        typ: i32,
        pid: u32,
        reply: ReplyLock,
    ) {
        let asked = AskedLock {
            owner: lock_owner.0,
            handle: fh.0,
            pid,
            start,
            end,
            raw_type: typ,
        };
        match self.conflicting_lock(ino, asked) {
            Ok(Some(held)) => {
                let raw_type = match held.kind {
                    LockKind::Shared => lock_type(libc::F_RDLCK),
                    LockKind::Exclusive => lock_type(libc::F_WRLCK),
                };
                reply.locked(held.start, held.end, raw_type, held.pid);
            }
            Ok(None) => reply.locked(start, end, lock_type(libc::F_UNLCK), 0),
            Err(errno) => reply.error(errno),
        }
    }

    /// Take, change or give up a lock: `flock()` and `fcntl()` both arrive
    /// here. The kernel asks only a mount with the staging capability.
    /// [`FuseAdapter::set_lock`] has the rules.
    fn setlk(
        &self,
        _req: &Request,
        ino: INodeNo,
        fh: FileHandle,
        lock_owner: LockOwner,
        start: u64,
        end: u64,
        typ: i32,
        pid: u32,
        sleep: bool,
        reply: ReplyEmpty,
    ) {
        let asked = AskedLock {
            owner: lock_owner.0,
            handle: fh.0,
            pid,
            start,
            end,
            raw_type: typ,
        };
        send_empty(self.set_lock(ino, asked, sleep), reply);
    }

    /// Open a directory.
    ///
    /// Explicit, documented override of `fuser`'s default (which also hands
    /// out a stateless handle, silently) — mirrors `open()`'s existing
    /// pattern deliberately: neither validates the inode's existence or
    /// kind here, because the kernel only calls `opendir()` against an
    /// inode it already resolved through a prior `lookup()`, and
    /// `readdir()` already returns `ENOENT`/`ENOTDIR` for a bad inode.
    fn opendir(&self, _req: &Request, _ino: INodeNo, _flags: OpenFlags, reply: ReplyOpen) {
        reply.opened(FileHandle(0), FopenFlags::empty());
    }

    /// Release an open directory.
    ///
    /// Same rationale as `release()`: this mount is stateless, so there is
    /// nothing to release yet.
    fn releasedir(
        &self,
        _req: &Request,
        _ino: INodeNo,
        _fh: FileHandle,
        _flags: OpenFlags,
        reply: ReplyEmpty,
    ) {
        reply.ok();
    }

    /// Get file system statistics.
    ///
    /// Explicit override of `fuser`'s default, which fabricates an
    /// all-zero response regardless of what's actually mounted — the
    /// engineering standard prefers an explicit unsupported operation over
    /// an approximate lie, and reporting zero inodes for a tree that
    /// demonstrably has some is exactly that kind of lie. Reports the real
    /// node count for `files`; `blocks`/`bfree`/`bavail` are genuinely `0`
    /// because this mount has no write path yet, so there truthfully is no
    /// free space to report.
    fn statfs(&self, _req: &Request, _ino: INodeNo, reply: ReplyStatfs) {
        reply.statfs(0, 0, 0, self.shown_node_count(), 0, 4096, 255, 0);
    }

    /// The mount ended. Whatever recovery records it held in memory end
    /// with it, and the log says how many.
    fn destroy(&mut self) {
        if let Some(recovery) = self.recovery() {
            recovery.report_loss();
        }
    }

    // ── Write-adjacent calls ────────────────────────────────────────────
    //
    // Each override below counts its call and sends the reply
    // `write_call_reply` names. None changes anything. On a read-only mount
    // the kernel answers a mutation with `EROFS` and only `flush`, `fsync`
    // and `fsyncdir` arrive.

    /// Create and open a regular file. Not supported.
    fn create(
        &self,
        _req: &Request,
        _parent: INodeNo,
        _name: &OsStr,
        _mode: u32,
        _umask: u32,
        _flags: i32,
        reply: ReplyCreate,
    ) {
        reply.error(self.refuse(WriteCall::Create));
    }

    /// Create a file node. Not supported.
    fn mknod(
        &self,
        _req: &Request,
        _parent: INodeNo,
        _name: &OsStr,
        _mode: u32,
        _umask: u32,
        _rdev: u32,
        reply: ReplyEntry,
    ) {
        reply.error(self.refuse(WriteCall::Mknod));
    }

    /// Create a directory. Not supported.
    fn mkdir(
        &self,
        _req: &Request,
        _parent: INodeNo,
        _name: &OsStr,
        _mode: u32,
        _umask: u32,
        reply: ReplyEntry,
    ) {
        reply.error(self.refuse(WriteCall::Mkdir));
    }

    /// Remove a file. Not supported.
    fn unlink(&self, _req: &Request, _parent: INodeNo, _name: &OsStr, reply: ReplyEmpty) {
        self.answer_empty(WriteCall::Unlink, reply);
    }

    /// Remove a directory. Not supported.
    fn rmdir(&self, _req: &Request, _parent: INodeNo, _name: &OsStr, reply: ReplyEmpty) {
        self.answer_empty(WriteCall::Rmdir, reply);
    }

    /// Create a symbolic link. Not supported.
    fn symlink(
        &self,
        _req: &Request,
        _parent: INodeNo,
        _link_name: &OsStr,
        _target: &Path,
        reply: ReplyEntry,
    ) {
        reply.error(self.refuse(WriteCall::Symlink));
    }

    /// Rename or move an entry, onto an existing one or not. Not supported.
    fn rename(
        &self,
        _req: &Request,
        _parent: INodeNo,
        _name: &OsStr,
        _newparent: INodeNo,
        _newname: &OsStr,
        _flags: RenameFlags,
        reply: ReplyEmpty,
    ) {
        self.answer_empty(WriteCall::Rename, reply);
    }

    /// Create a hard link. Not supported.
    fn link(
        &self,
        _req: &Request,
        _ino: INodeNo,
        _newparent: INodeNo,
        _newname: &OsStr,
        reply: ReplyEntry,
    ) {
        reply.error(self.refuse(WriteCall::Link));
    }

    /// Change a node's mode, owner, size or times: `chmod`, `chown`,
    /// `truncate`, `ftruncate` and `utimens` all arrive here.
    ///
    /// Not supported, with one exception on a mount with the staging
    /// capability: a truncation that names the handle of a write session is
    /// staged on that session. [`FuseAdapter::stage_truncation`] has the
    /// rules.
    fn setattr(
        &self,
        _req: &Request,
        ino: INodeNo,
        mode: Option<u32>,
        uid: Option<u32>,
        gid: Option<u32>,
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
        let changes_more = mode.is_some() || uid.is_some() || gid.is_some();
        let staged = self.file_of(ino).and_then(|file| {
            let attr = self.stage_truncation(file, fh, size, changes_more)?;
            let node = self.tree.get(file).ok_or(Errno::ENOENT)?;
            self.told_for(ino, node, attr)
        });
        match logged(WriteCall::Setattr, staged) {
            Ok(attr) => reply.attr(&STAGING_TTL, &attr),
            Err(errno) => reply.error(errno),
        }
    }

    /// Write bytes to an open file.
    ///
    /// Staged on the handle's write session when it has one. Without one it
    /// is refused with `EROFS`, as the open for writing that would have had
    /// to come first is on a mount without the staging capability.
    fn write(
        &self,
        _req: &Request,
        ino: INodeNo,
        fh: FileHandle,
        offset: u64,
        data: &[u8],
        _write_flags: WriteFlags,
        flags: OpenFlags,
        _lock_owner: Option<LockOwner>,
        reply: ReplyWrite,
    ) {
        let staged = self.file_of(ino).and_then(|file| {
            let written = self.stage_write(file, fh, offset, data, flags)?;
            if synchronizes(flags) {
                self.show_saved(ino, file, fh)?;
            }
            Ok(written)
        });
        match logged(WriteCall::Write, staged) {
            Ok(written) => reply.written(written),
            Err(errno) => reply.error(errno),
        }
    }

    /// One `close()` of a descriptor.
    ///
    /// Succeeds for a clean handle, which has nothing to submit. Refusing it
    /// would fail the `close()` of a file that was only read. `fuser`'s
    /// default answers `ENOSYS`, which the kernel also turns into success,
    /// but it then stops sending `flush` at all. The write path needs every
    /// one of them.
    ///
    /// On a mount that saves, this saves a handle that staged a change, and
    /// `close()` returns the decision. On one that only stages, such a handle
    /// is answered `EIO`. See [`FuseAdapter::sync`].
    ///
    /// Closing any descriptor of a file gives up every `fcntl()` lock the
    /// process holds on it, and this is where the mount hears of it.
    fn flush(
        &self,
        _req: &Request,
        ino: INodeNo,
        fh: FileHandle,
        lock_owner: LockOwner,
        reply: ReplyEmpty,
    ) {
        let synced = self.file_of(ino).and_then(|file| {
            if let Some(staging) = &self.staging {
                staging
                    .locks
                    .release(file, lock_owner.0, 0, u64::MAX)
                    .map_err(table_unavailable)?;
            }
            self.sync(WriteCall::Flush, file, fh)?;
            self.show_saved(ino, file, fh)
        });
        send_empty(logged(WriteCall::Flush, synced), reply);
    }

    /// Synchronize an open file.
    ///
    /// Succeeds for a clean handle, for the reason `flush` does: it holds
    /// nothing the mount accepted and has not stored. On a mount that saves,
    /// this is what saves a handle that staged a change. On one that only
    /// stages, such a handle is answered `EIO`. See [`FuseAdapter::sync`].
    fn fsync(
        &self,
        _req: &Request,
        ino: INodeNo,
        fh: FileHandle,
        _datasync: bool,
        reply: ReplyEmpty,
    ) {
        let synced = self.file_of(ino).and_then(|file| {
            self.sync(WriteCall::Fsync, file, fh)?;
            self.show_saved(ino, file, fh)
        });
        send_empty(logged(WriteCall::Fsync, synced), reply);
    }

    /// Synchronize an open directory.
    ///
    /// Succeeds: no namespace change is ever accepted, so a directory has
    /// nothing unsynchronized.
    fn fsyncdir(
        &self,
        _req: &Request,
        _ino: INodeNo,
        _fh: FileHandle,
        _datasync: bool,
        reply: ReplyEmpty,
    ) {
        self.answer_empty(WriteCall::Fsyncdir, reply);
    }

    /// Set an extended attribute. Not supported.
    fn setxattr(
        &self,
        _req: &Request,
        _ino: INodeNo,
        _name: &OsStr,
        _value: &[u8],
        _flags: i32,
        _position: u32,
        reply: ReplyEmpty,
    ) {
        self.answer_empty(WriteCall::Setxattr, reply);
    }

    /// Remove an extended attribute. Not supported.
    fn removexattr(&self, _req: &Request, _ino: INodeNo, _name: &OsStr, reply: ReplyEmpty) {
        self.answer_empty(WriteCall::Removexattr, reply);
    }

    /// Reserve, or punch a hole in, a file's space. Not supported.
    fn fallocate(
        &self,
        _req: &Request,
        _ino: INodeNo,
        _fh: FileHandle,
        _offset: u64,
        _length: u64,
        _mode: i32,
        reply: ReplyEmpty,
    ) {
        self.answer_empty(WriteCall::Fallocate, reply);
    }

    /// Copy bytes from one open file to another inside the mount.
    ///
    /// Not supported. The kernel answers this errno by copying with ordinary
    /// reads and writes, which reach `read` and `write`.
    fn copy_file_range(
        &self,
        _req: &Request,
        _ino_in: INodeNo,
        _fh_in: FileHandle,
        _offset_in: u64,
        _ino_out: INodeNo,
        _fh_out: FileHandle,
        _offset_out: u64,
        _len: u64,
        _flags: CopyFileRangeFlags,
        reply: ReplyWrite,
    ) {
        reply.error(self.refuse(WriteCall::CopyFileRange));
    }

    /// macOS only: rename the volume. Not supported. No gate runs on macOS,
    /// so this refusal is not counted in `/.warp/stats`.
    #[cfg(target_os = "macos")]
    fn setvolname(&self, _req: &Request, _name: &OsStr, reply: ReplyEmpty) {
        reply.error(UNSUPPORTED);
    }

    /// macOS only: exchange the contents of two files. Not supported, and
    /// not counted, as with `setvolname`.
    #[cfg(target_os = "macos")]
    fn exchange(
        &self,
        _req: &Request,
        _parent: INodeNo,
        _name: &OsStr,
        _newparent: INodeNo,
        _newname: &OsStr,
        _options: u64,
        reply: ReplyEmpty,
    ) {
        reply.error(UNSUPPORTED);
    }
}

#[cfg(test)]
#[path = "adapter_staging_tests.rs"]
mod staging_tests;

#[cfg(test)]
mod tests {
    use super::{
        FuseAdapter, LiveFile, Presentation, open_reply_flags, slice_bytes, write_call_reply,
    };
    use crate::sites::ContentSites;
    use crate::stats::{GateLabel, MountStats, RuntimeLabel, WriteCall};
    use fuser::{Errno, FopenFlags};
    use warp_drive_core::{
        ContentFile, FixtureTree, Ino, NodeContent, NodeKind, WARP_LAST_INTENT_INO, WARP_STATS_INO,
    };

    #[test]
    fn open_reply_flags_grants_direct_io_only_for_live_stats() {
        assert_eq!(open_reply_flags(true), FopenFlags::FOPEN_DIRECT_IO);
        assert_eq!(open_reply_flags(false), FopenFlags::empty());
    }

    #[test]
    fn slice_bytes_clamps_offset_and_size() {
        let bytes = b"0123456789";
        assert_eq!(slice_bytes(bytes, 0, 4), b"0123");
        assert_eq!(slice_bytes(bytes, 8, 10), b"89");
        assert_eq!(slice_bytes(bytes, 20, 5), b"");
        assert_eq!(slice_bytes(bytes, 3, 0), b"");
        assert_eq!(slice_bytes(bytes, 0, u32::MAX), bytes);
    }

    #[test]
    fn a_live_file_needs_both_its_inode_and_the_regular_file_kind() {
        for (ino, live) in [
            (WARP_STATS_INO, LiveFile::Stats),
            (WARP_LAST_INTENT_INO, LiveFile::LastReceipt),
        ] {
            assert_eq!(LiveFile::of(ino, Some(NodeKind::RegularFile)), Some(live));
            assert_eq!(LiveFile::of(ino, Some(NodeKind::Directory)), None);
            assert_eq!(LiveFile::of(ino, Some(NodeKind::Symlink)), None);
            assert_eq!(LiveFile::of(ino, None), None);
        }
        assert_eq!(LiveFile::of(Ino(2), Some(NodeKind::RegularFile)), None);
    }

    fn test_stats() -> MountStats {
        MountStats::new(GateLabel::G1, RuntimeLabel::InMemory, 0, 0)
    }

    /// The adapter over the real fixture, or `None` if its content files
    /// could not be observed. Each test asserts it is `Some` first, so a
    /// failure reads as an assertion and not as a banned `unwrap`.
    fn test_adapter() -> Option<FuseAdapter> {
        FuseAdapter::new(FixtureTree::new(), test_stats()).ok()
    }

    /// The size `stat` would report for `node`, or the errno it would reply.
    fn size_of(adapter: &FuseAdapter, node: &warp_drive_core::VirtualNode) -> Result<u64, i32> {
        adapter
            .attr(node)
            .map(|attr| attr.size)
            .map_err(|errno| errno.code())
    }

    /// The bytes `read()` would serve for `ino`, or the errno it would reply.
    fn served(adapter: &FuseAdapter, ino: Ino) -> Result<Vec<u8>, i32> {
        adapter
            .file_bytes(ino)
            .map(std::borrow::Cow::into_owned)
            .map_err(|errno| errno.code())
    }

    #[test]
    fn live_node_is_none_for_any_other_ino() {
        let adapter = test_adapter();
        assert!(adapter.is_some());
        let Some(adapter) = adapter else { return };
        assert!(adapter.live_node(Ino(2)).is_none());
        assert!(adapter.live_node(Ino(999)).is_none());
    }

    #[test]
    fn live_node_is_some_for_both_live_files_in_the_real_fixture() {
        let adapter = test_adapter();
        assert!(adapter.is_some());
        let Some(adapter) = adapter else { return };
        for (ino, live) in [
            (WARP_STATS_INO, LiveFile::Stats),
            (WARP_LAST_INTENT_INO, LiveFile::LastReceipt),
        ] {
            let found = adapter.live_node(ino).map(|(live, node)| (live, node.kind));
            assert_eq!(found, Some((live, NodeKind::RegularFile)));
        }
    }

    /// Golden: every content file reads the bytes the fixture defines.
    #[test]
    fn every_content_file_reads_the_bytes_the_fixture_defines() {
        let fixture = FixtureTree::new();
        let adapter = test_adapter();
        assert!(adapter.is_some());
        let Some(adapter) = adapter else { return };

        let files = fixture.content_files();

        assert_eq!(files.len(), 4);
        for file in files {
            assert_eq!(served(&adapter, file.ino), Ok(file.bytes.to_vec()));
        }
    }

    /// A content file's bytes come from its projection. Here the aperture
    /// holds different bytes from the tree for `/README.md`, and the read
    /// serves the aperture's.
    #[test]
    fn a_content_file_is_read_from_its_projection_not_from_the_tree() {
        let sites = ContentSites::observe_files(&[ContentFile {
            ino: Ino(2),
            path: b"/README.md".to_vec(),
            bytes: b"held by the aperture",
        }])
        .ok();
        assert!(sites.is_some());
        let Some(sites) = sites else { return };
        let adapter = FuseAdapter::with_sites(FixtureTree::new(), test_stats(), sites);

        assert_eq!(
            served(&adapter, Ino(2)),
            Ok(b"held by the aperture".to_vec())
        );
    }

    /// `stat` and `read` must agree. A content file's size is its
    /// projection's length, here different from the tree's for `/README.md`.
    #[test]
    fn a_content_files_size_is_its_projections_length_not_the_trees() {
        let sites = ContentSites::observe_files(&[ContentFile {
            ino: Ino(2),
            path: b"/README.md".to_vec(),
            bytes: b"held by the aperture",
        }])
        .ok();
        assert!(sites.is_some());
        let Some(sites) = sites else { return };
        let adapter = FuseAdapter::with_sites(FixtureTree::new(), test_stats(), sites);

        let in_tree = adapter
            .tree
            .get(Ino(2))
            .map(warp_drive_core::VirtualNode::size);
        let reported = adapter.tree.get(Ino(2)).map(|node| size_of(&adapter, node));

        assert_ne!(in_tree, Some(20));
        assert_eq!(reported, Some(Ok(20)));
    }

    /// A content file is never served from the tree. When the aperture
    /// cannot give the projection of a site the mount holds, `read` and
    /// `stat` fail with `EIO`, and files without that fault are unaffected.
    #[test]
    fn a_content_file_the_aperture_cannot_project_is_an_io_error_not_the_trees_bytes() {
        let adapter = FuseAdapter::with_sites(
            FixtureTree::new(),
            test_stats(),
            ContentSites::with_unobserved_site(Ino(2)),
        );

        let size = adapter.tree.get(Ino(2)).map(|node| size_of(&adapter, node));

        assert_eq!(served(&adapter, Ino(2)), Err(Errno::EIO.code()));
        assert_eq!(size, Some(Err(Errno::EIO.code())));
        assert!(served(&adapter, Ino(11)).is_ok());
    }

    /// Every node of the real fixture reports the size it reported before
    /// content files had projections.
    #[test]
    fn every_node_of_the_fixture_reports_the_size_the_tree_defines() {
        let adapter = test_adapter();
        assert!(adapter.is_some());
        let Some(adapter) = adapter else { return };

        for ino in (1..=13).map(Ino) {
            let node = adapter.tree.get(ino);
            assert!(node.is_some(), "inode {}", ino.0);
            let Some(node) = node else { return };
            assert_eq!(size_of(&adapter, node), Ok(node.size()), "inode {}", ino.0);
        }
    }

    /// Edge: the largest content file is served whole when it is read in
    /// pieces, as the kernel reads it.
    #[test]
    fn the_largest_content_file_reads_whole_in_pieces() {
        let fixture = FixtureTree::new();
        let adapter = test_adapter();
        assert!(adapter.is_some());
        let Some(adapter) = adapter else { return };
        let largest = fixture
            .content_files()
            .into_iter()
            .max_by_key(|file| file.bytes.len());
        assert!(largest.is_some());
        let Some(largest) = largest else { return };

        let whole = adapter.file_bytes(largest.ino).ok();
        assert!(whole.is_some());
        let Some(whole) = whole else { return };
        let mut pieces = Vec::new();
        let mut offset = 0_u64;
        loop {
            let piece = slice_bytes(&whole, offset, 7);
            if piece.is_empty() {
                break;
            }
            pieces.extend_from_slice(piece);
            offset += 7;
        }

        assert!(largest.bytes.len() > 7);
        assert_eq!(pieces, largest.bytes);
    }

    /// A regular file with no site is a diagnostic. It is read from the tree.
    #[test]
    fn a_diagnostic_file_is_read_from_the_tree() {
        let fixture = FixtureTree::new();
        let adapter = test_adapter();
        assert!(adapter.is_some());
        let Some(adapter) = adapter else { return };

        let expected = match fixture.get(Ino(11)).map(|node| &node.content) {
            Some(NodeContent::Bytes(bytes)) => bytes.clone(),
            _ => Vec::new(),
        };

        assert!(!expected.is_empty());
        assert_eq!(served(&adapter, Ino(11)), Ok(expected));
    }

    #[test]
    fn a_directory_and_a_symlink_refuse_a_read_and_a_missing_inode_is_absent() {
        let adapter = test_adapter();
        assert!(adapter.is_some());
        let Some(adapter) = adapter else { return };

        assert_eq!(served(&adapter, Ino(4)), Err(Errno::EISDIR.code()));
        assert_eq!(served(&adapter, Ino(9)), Err(Errno::EISDIR.code()));
        assert_eq!(served(&adapter, Ino(999)), Err(Errno::ENOENT.code()));
    }

    /// The write-adjacent calls the mount does not support.
    const UNSUPPORTED_CALLS: [WriteCall; 13] = [
        WriteCall::Create,
        WriteCall::Mknod,
        WriteCall::Mkdir,
        WriteCall::Unlink,
        WriteCall::Rmdir,
        WriteCall::Rename,
        WriteCall::Symlink,
        WriteCall::Link,
        WriteCall::Setattr,
        WriteCall::Fallocate,
        WriteCall::Setxattr,
        WriteCall::Removexattr,
        WriteCall::CopyFileRange,
    ];

    /// The write-adjacent calls a clean handle answers with success.
    const SYNC_CALLS: [WriteCall; 3] = [WriteCall::Fsync, WriteCall::Fsyncdir, WriteCall::Flush];

    /// The errno that refuses `call`, or `None` if the mount lets it succeed.
    fn refusal_code(call: WriteCall) -> Option<i32> {
        write_call_reply(call).err().map(Errno::code)
    }

    /// Golden: each unsupported operation has the one errno the topic names.
    #[test]
    fn every_unsupported_write_call_is_refused_as_not_supported() {
        for call in UNSUPPORTED_CALLS {
            assert_eq!(refusal_code(call), Some(libc::ENOTSUP), "{}", call.key());
        }
    }

    /// No handle is open for writing until content writes are admitted, so a
    /// `write` that reached the adapter would be refused like the open was.
    #[test]
    fn a_write_is_refused_as_a_read_only_file_system() {
        assert_eq!(refusal_code(WriteCall::Write), Some(libc::EROFS));
    }

    /// Every handle is clean, and a clean handle has nothing to submit, so
    /// `close()` and `fsync()` succeed. Refusing `flush` would fail the
    /// `close()` of every file that was only read.
    #[test]
    fn flush_fsync_and_fsyncdir_succeed() {
        for call in SYNC_CALLS {
            assert_eq!(refusal_code(call), None, "{}", call.key());
        }
    }

    #[test]
    fn every_write_call_is_unsupported_or_the_write_or_a_sync() {
        let covered = UNSUPPORTED_CALLS.len() + 1 + SYNC_CALLS.len();

        assert_eq!(covered, WriteCall::ALL.len());
        for call in WriteCall::ALL {
            let named = UNSUPPORTED_CALLS.contains(&call)
                || SYNC_CALLS.contains(&call)
                || call == WriteCall::Write;
            assert!(named, "{} has no documented answer", call.key());
        }
    }

    /// Deleting an override would compile: `fuser`'s default would take its
    /// place and answer `ENOSYS`. `write`, `fallocate` and `copy_file_range`
    /// cannot be reached through a mount yet, so no mount test would notice.
    /// This one reads the adapter's source and finds every override.
    #[test]
    fn every_write_adjacent_method_is_overridden_in_the_adapter() {
        let source = include_str!("adapter.rs");

        for call in WriteCall::ALL {
            let method = call.key().trim_end_matches("_count");
            assert!(
                source.contains(&format!("\n    fn {method}(")),
                "the adapter has no override of `{method}`"
            );
        }
    }

    /// `ENOSYS` makes the kernel stop sending a call for the life of the
    /// mount, which would hide later support for it. No call is answered so.
    #[test]
    fn no_write_call_is_answered_with_enosys() {
        for call in WriteCall::ALL {
            assert_ne!(refusal_code(call), Some(libc::ENOSYS), "{}", call.key());
        }
    }

    #[test]
    fn answering_a_write_call_counts_it_whether_or_not_it_is_refused() {
        let adapter = test_adapter();
        assert!(adapter.is_some());
        let Some(adapter) = adapter else { return };

        let refused = adapter.answer(WriteCall::Unlink);
        let allowed = adapter.answer(WriteCall::Flush);

        let snapshot = String::from_utf8_lossy(&adapter.stats.snapshot_json()).into_owned();
        assert_eq!(refused.map_err(Errno::code), Err(libc::ENOTSUP));
        assert!(allowed.is_ok());
        for call in WriteCall::ALL {
            let expected = u64::from(call == WriteCall::Unlink || call == WriteCall::Flush);
            assert!(
                snapshot.contains(&format!("\"{}\":{expected:>20}", call.key())),
                "{} in {snapshot}",
                call.key()
            );
        }
    }

    /// Known failure mode: an override that replies success by accident. A
    /// call whose reply is a new entry, new attributes, an opened file or a
    /// byte count has no such thing to give, so `refuse` never yields
    /// success: where the table has no errno it answers `EIO`.
    #[test]
    fn refuse_gives_the_tables_errno_and_never_a_success() {
        let adapter = test_adapter();
        assert!(adapter.is_some());
        let Some(adapter) = adapter else { return };

        assert_eq!(adapter.refuse(WriteCall::Mkdir).code(), libc::ENOTSUP);
        assert_eq!(adapter.refuse(WriteCall::Write).code(), libc::EROFS);
        assert_eq!(adapter.refuse(WriteCall::Flush).code(), libc::EIO);
    }

    /// A mount started without the write setting presents what G1 defined:
    /// every node owned by root, and no write bit on a file or a directory.
    #[test]
    fn a_read_only_mount_presents_root_owned_nodes_with_no_write_bit() {
        let adapter = test_adapter();
        assert!(adapter.is_some());
        let Some(adapter) = adapter else { return };

        for ino in (1..=13).map(Ino) {
            let node = adapter.tree.get(ino);
            assert!(node.is_some(), "inode {}", ino.0);
            let Some(node) = node else { return };
            let attr = adapter.node_attr(node, 0);
            let expected = match node.kind {
                NodeKind::Directory => 0o555,
                NodeKind::RegularFile => 0o444,
                NodeKind::Symlink => 0o777,
            };
            assert_eq!(attr.perm, expected, "mode of inode {}", ino.0);
            assert_eq!((attr.uid, attr.gid), (0, 0), "owner of inode {}", ino.0);
        }
    }

    /// A writable mount belongs to the user who mounted it. Its content
    /// files and its directories carry the owner's write bit, so the kernel
    /// hands the adapter the calls it then answers.
    #[test]
    fn a_writable_mount_presents_its_owner_and_owner_writable_content() {
        let adapter = test_adapter().map(|adapter| {
            adapter.presenting(Presentation::Writable {
                uid: 1234,
                gid: 5678,
            })
        });
        assert!(adapter.is_some());
        let Some(adapter) = adapter else { return };
        let content: Vec<Ino> = FixtureTree::new()
            .content_files()
            .iter()
            .map(|file| file.ino)
            .collect();
        assert_eq!(content.len(), 4);

        for ino in (1..=13).map(Ino) {
            let node = adapter.tree.get(ino);
            assert!(node.is_some(), "inode {}", ino.0);
            let Some(node) = node else { return };
            let attr = adapter.node_attr(node, 0);
            let expected = match node.kind {
                NodeKind::Directory => 0o755,
                NodeKind::RegularFile if content.contains(&ino) => 0o644,
                NodeKind::RegularFile => 0o444,
                NodeKind::Symlink => 0o777,
            };
            assert_eq!(attr.perm, expected, "mode of inode {}", ino.0);
            assert_eq!(
                (attr.uid, attr.gid),
                (1234, 5678),
                "owner of inode {}",
                ino.0
            );
        }
    }

    /// Edge: the diagnostics under `/.warp/` are never writable, whoever
    /// owns the mount.
    #[test]
    fn a_writable_mount_keeps_every_diagnostic_file_read_only() {
        let adapter = test_adapter()
            .map(|adapter| adapter.presenting(Presentation::Writable { uid: 1, gid: 1 }));
        assert!(adapter.is_some());
        let Some(adapter) = adapter else { return };

        for ino in [Ino(11), Ino(12), WARP_STATS_INO, WARP_LAST_INTENT_INO] {
            let perm = adapter
                .tree
                .get(ino)
                .map(|node| adapter.node_attr(node, 0).perm);
            assert_eq!(perm, Some(0o444), "inode {}", ino.0);
        }
    }
}
