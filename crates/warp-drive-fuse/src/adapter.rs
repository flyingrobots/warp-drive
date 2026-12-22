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
//! **Layer:** platform (FUSE glue; depends on `warp-drive-core` and, through
//! [`ContentSites`], on Echo's `echo-file-aperture` contract).

use std::borrow::Cow;
use std::ffi::OsStr;
use std::os::unix::ffi::OsStrExt;
use std::time::{Duration, SystemTime};

use echo_file_aperture::{FileApertureError, FileContentProjection};
use fuser::{
    Errno, FileAttr, FileHandle, FileType, FopenFlags, Generation, INodeNo, LockOwner, OpenAccMode,
    OpenFlags, ReplyAttr, ReplyData, ReplyDirectory, ReplyEmpty, ReplyEntry, ReplyOpen,
    ReplyStatfs, Request,
};
use warp_drive_core::{FixtureTree, Ino, NodeContent, NodeKind, VirtualNode, WARP_STATS_INO};

use crate::sites::ContentSites;
use crate::stats::MountStats;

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
const STATS_TTL: Duration = Duration::ZERO;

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
}

impl FuseAdapter {
    /// Wrap a [`FixtureTree`] and its [`MountStats`] in the FUSE adapter,
    /// observing the tree's content files into Echo's in-memory aperture.
    ///
    /// # Errors
    ///
    /// Returns the aperture's error if a content file cannot be observed.
    pub(crate) fn new(tree: FixtureTree, stats: MountStats) -> Result<Self, FileApertureError> {
        let sites = ContentSites::observe(&tree)?;
        Ok(Self::with_sites(tree, stats, sites))
    }

    /// Wrap a tree, its stats and content sites that were observed already.
    const fn with_sites(tree: FixtureTree, stats: MountStats, sites: ContentSites) -> Self {
        Self { tree, stats, sites }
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
        Ok(node_attr_with_size(node, size))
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

    /// Return the stats-inode's backing node iff `ino` is `WARP_STATS_INO`
    /// *and* the fixture tree actually backs it with a regular-file sentinel.
    ///
    /// Centralizing this check means `lookup()`, `getattr()`, `read()`, and
    /// `open()`'s direct-I/O policy all agree on when live diagnostics apply
    /// — a guessed magic inode number must not succeed if the tree shape
    /// doesn't actually back it.
    fn live_stats_node(&self, ino: Ino) -> Option<&VirtualNode> {
        if ino != WARP_STATS_INO {
            return None;
        }
        let node = self.tree.get(ino)?;
        is_live_stats(ino, Some(node.kind)).then_some(node)
    }
}

/// Pure decision: does `(ino, kind)` identify the live stats inode?
///
/// Split out from `live_stats_node` so the inode/kind decision itself is
/// directly unit-testable, including the "right inode number, wrong node
/// kind" branch, without needing a `FixtureTree`/`FuseAdapter` to exercise
/// it — the same narrowing already applied to `open_reply_flags`.
const fn is_live_stats(ino: Ino, kind: Option<NodeKind>) -> bool {
    ino.0 == WARP_STATS_INO.0 && matches!(kind, Some(NodeKind::RegularFile))
}

/// Map a domain [`NodeKind`] to a fuser [`FileType`].
const fn fuse_kind(kind: NodeKind) -> FileType {
    match kind {
        NodeKind::RegularFile => FileType::RegularFile,
        NodeKind::Directory => FileType::Directory,
        NodeKind::Symlink => FileType::Symlink,
    }
}

/// Build a fuser [`FileAttr`] from a domain [`VirtualNode`] and the size to
/// report for it.
///
/// The size is passed in because the tree does not always hold it: a content
/// file's is its projection's length (see `FuseAdapter::attr`), and the live
/// stats inode's is the length of a fresh snapshot.
fn node_attr_with_size(node: &VirtualNode, size: u64) -> FileAttr {
    let kind = fuse_kind(node.kind);
    let perm: u16 = match node.kind {
        NodeKind::Directory => 0o555,
        NodeKind::RegularFile => 0o444,
        NodeKind::Symlink => 0o777,
    };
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
        kind,
        perm,
        nlink,
        uid: 0,
        gid: 0,
        rdev: 0,
        blksize: 4096,
        flags: 0,
    }
}

/// Open-reply flags for a successfully opened inode.
///
/// The stats inode gets `FOPEN_DIRECT_IO` so the kernel page cache cannot
/// serve a stale `read()` on a repeat read within one open — the mechanism
/// that makes live counters actually live, not merely correctly-sized.
/// Every other inode keeps normal cached I/O.
const fn open_reply_flags(is_live_stats: bool) -> FopenFlags {
    if is_live_stats {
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
    fn lookup(&self, _req: &Request, parent: INodeNo, name: &OsStr, reply: ReplyEntry) {
        self.stats.record_lookup();
        if let Some(node) = self.tree.lookup(Ino(parent.0), name.as_bytes()) {
            if let Some(stats_node) = self.live_stats_node(node.ino) {
                let size = self.stats.snapshot_json().len() as u64;
                reply.entry(
                    &STATS_TTL,
                    &node_attr_with_size(stats_node, size),
                    Generation(0),
                );
            } else {
                match self.attr(node) {
                    Ok(attr) => reply.entry(&ATTR_TTL, &attr, Generation(0)),
                    Err(errno) => reply.error(errno),
                }
            }
        } else {
            tracing::debug!(parent = parent.0, name = ?name, "lookup miss");
            reply.error(Errno::ENOENT);
        }
    }

    fn getattr(&self, _req: &Request, ino: INodeNo, _fh: Option<FileHandle>, reply: ReplyAttr) {
        self.stats.record_getattr();
        let ino = Ino(ino.0);
        if let Some(stats_node) = self.live_stats_node(ino) {
            let size = self.stats.snapshot_json().len() as u64;
            reply.attr(&STATS_TTL, &node_attr_with_size(stats_node, size));
            return;
        }
        match self.tree.get(ino).map(|node| self.attr(node)) {
            Some(Ok(attr)) => reply.attr(&ATTR_TTL, &attr),
            Some(Err(errno)) => reply.error(errno),
            None => reply.error(Errno::ENOENT),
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

    fn open(&self, _req: &Request, ino: INodeNo, flags: OpenFlags, reply: ReplyOpen) {
        self.stats.record_open();
        if flags.acc_mode() != OpenAccMode::O_RDONLY {
            tracing::debug!("write open rejected (read-only mount)");
            reply.error(Errno::EROFS);
            return;
        }
        let is_live_stats = self.live_stats_node(Ino(ino.0)).is_some();
        reply.opened(FileHandle(0), open_reply_flags(is_live_stats));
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
        let ino = Ino(ino.0);
        if self.live_stats_node(ino).is_some() {
            // Diagnostic self-read: intentionally does not bump read_count —
            // otherwise acceptance could pass by observing the counter
            // instead of proving that ordinary file reads are counted.
            let snapshot = self.stats.snapshot_json();
            reply.data(slice_bytes(&snapshot, offset, size));
            return;
        }
        self.stats.record_read();
        match self.file_bytes(ino) {
            Ok(bytes) => reply.data(slice_bytes(&bytes, offset, size)),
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
            if idx >= skip {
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
    /// Explicit, documented override of `fuser`'s default (which also
    /// replies `ok()`, silently) — this mount is fully stateless: `open()`
    /// always hands out `FileHandle(0)` and never allocates per-handle
    /// state, so there is genuinely nothing to release yet. A future write
    /// path (G4a) will need real per-handle cleanup here instead of a bare
    /// acknowledgement — see `docs/design/g4a-intent-admission-receipts.md`.
    fn release(
        &self,
        _req: &Request,
        _ino: INodeNo,
        _fh: FileHandle,
        _flags: OpenFlags,
        _lock_owner: Option<LockOwner>,
        _flush: bool,
        reply: ReplyEmpty,
    ) {
        reply.ok();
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
        reply.statfs(0, 0, 0, self.tree.node_count(), 0, 4096, 255, 0);
    }
}

#[cfg(test)]
mod tests {
    use super::{FuseAdapter, is_live_stats, open_reply_flags, slice_bytes};
    use crate::sites::ContentSites;
    use crate::stats::{GateLabel, MountStats, RuntimeLabel};
    use fuser::{Errno, FopenFlags};
    use warp_drive_core::{ContentFile, FixtureTree, Ino, NodeContent, NodeKind, WARP_STATS_INO};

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
    fn is_live_stats_requires_both_stats_ino_and_regular_file_kind() {
        assert!(is_live_stats(WARP_STATS_INO, Some(NodeKind::RegularFile)));
        assert!(!is_live_stats(WARP_STATS_INO, Some(NodeKind::Directory)));
        assert!(!is_live_stats(WARP_STATS_INO, Some(NodeKind::Symlink)));
        assert!(!is_live_stats(WARP_STATS_INO, None));
        assert!(!is_live_stats(Ino(2), Some(NodeKind::RegularFile)));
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
    fn live_stats_node_is_none_for_any_ino_other_than_warp_stats_ino() {
        let adapter = test_adapter();
        assert!(adapter.is_some());
        let Some(adapter) = adapter else { return };
        assert!(adapter.live_stats_node(Ino(2)).is_none());
        assert!(adapter.live_stats_node(Ino(999)).is_none());
    }

    #[test]
    fn live_stats_node_is_some_for_warp_stats_ino_in_the_real_fixture() {
        let adapter = test_adapter();
        assert!(adapter.is_some());
        let Some(adapter) = adapter else { return };
        let node = adapter.live_stats_node(WARP_STATS_INO);
        assert!(node.is_some());
        assert_eq!(node.map(|n| n.kind), Some(NodeKind::RegularFile));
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
}
