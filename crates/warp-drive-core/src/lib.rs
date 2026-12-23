// SPDX-License-Identifier: Apache-2.0
// © James Ross Ω FLYING•ROBOTS <https://github.com/flyingrobots>

//! Domain types and hardcoded fixture tree for the G1 gate.
//!
//! **What this crate owns:** virtual filesystem node model; the G1 fixture tree.
//!
//! **What this crate must not know:** FUSE, libc, OS paths, Echo, sockets,
//! environment variables, wall-clock time, or async runtimes.
//!
//! **Layer:** core.
//!
//! **Introduced at:** G1.

use std::collections::HashMap;
use std::error::Error;
use std::fmt;

mod names;
mod recovery;

pub use names::{FileObject, NameError, NameEvent, WorkspaceNames};
pub use recovery::{
    InMemoryRecovery, KeptOutcome, KeptProposal, RECOVERY_BYTE_LIMIT, RECOVERY_METADATA_BYTES,
    RECOVERY_SLOTS, RecoveryFull, RecoveryStore, RecoveryUsage, Reservation,
};

/// A stable inode number.
///
/// FUSE reserves inode `1` for the root directory. All other inodes in the
/// G1 fixture are statically assigned and will never change for the same
/// logical node.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Ino(pub u64);

/// Root inode — always 1 per FUSE convention.
pub const ROOT_INO: Ino = Ino(1);

/// Inode of `/.warp/stats`.
///
/// The FUSE adapter always serves this inode's content live (see G3): the
/// bytes stored in the fixture tree for this inode are an unreachable
/// sentinel, never what a `read()` of this path actually returns.
pub const WARP_STATS_INO: Ino = Ino(13);

/// Inode of `/.warp/intents/last`, which the FUSE adapter serves live as it
/// does [`WARP_STATS_INO`].
pub const WARP_LAST_INTENT_INO: Ino = Ino(17);

/// Inode of `/.warp/intents/`.
const WARP_INTENTS_INO: Ino = Ino(16);

/// Inode of `/.warp/intents/index`, which the FUSE adapter serves live on a
/// mount that keeps recovery records.
pub const WARP_RECOVERY_INDEX_INO: Ino = Ino(18);

/// The inode of the first recovery slot. Each slot has four: its directory
/// and the three files of [`RecoveryPart`].
const FIRST_RECOVERY_INO: u64 = 1024;

/// One file of a recovery slot.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecoveryPart {
    /// What the file held at the proposal's basis.
    Original,
    /// What the writer proposed.
    Proposed,
    /// The receipt.
    Receipt,
}

impl RecoveryPart {
    /// Every part, in the order a slot lists them.
    pub const ALL: [Self; 3] = [Self::Original, Self::Proposed, Self::Receipt];

    /// The part's file name.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Original => "original",
            Self::Proposed => "proposed",
            Self::Receipt => "receipt",
        }
    }
}

/// A node of a recovery slot: which slot, and which of its files, or `None`
/// for its directory.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RecoveryNode {
    /// The number of the slot.
    pub slot: usize,
    /// The file, or `None` for the directory.
    pub part: Option<RecoveryPart>,
}

impl RecoveryNode {
    /// The node of a recovery slot that `ino` names, if it names one.
    #[must_use]
    pub fn of(ino: Ino) -> Option<Self> {
        let index = usize::try_from(ino.0.checked_sub(FIRST_RECOVERY_INO)?).ok()?;
        let (slot, within) = (index / 4, index % 4);
        (slot < RECOVERY_SLOTS).then(|| Self {
            slot,
            part: within
                .checked_sub(1)
                .and_then(|part| RecoveryPart::ALL.get(part).copied()),
        })
    }
}

/// The name of recovery slot `slot`.
#[must_use]
pub fn recovery_slot_name(slot: usize) -> String {
    format!("{slot:03}")
}

/// Schema version shared by the `/.warp/runtime`, `/.warp/stats` and
/// `/.warp/intents/last` diagnostic surfaces. A single source of truth —
/// every JSON builder that emits a `"schema_version"` field for those files
/// must use this constant instead of an independently hardcoded literal.
pub const WARP_DIAGNOSTICS_SCHEMA_VERSION: u32 = 1;

/// The build profile this binary was compiled with.
///
/// Pure and deterministic — no OS, environment, or wall-clock dependency.
#[must_use]
pub const fn build_mode() -> &'static str {
    if cfg!(debug_assertions) {
        "debug"
    } else {
        "release"
    }
}

/// Kind of virtual filesystem node.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NodeKind {
    /// A regular file with byte content.
    RegularFile,
    /// A directory containing named child nodes.
    Directory,
    /// A symbolic link with a byte-string target.
    Symlink,
}

/// Content payload for a virtual node.
pub enum NodeContent {
    /// Byte content (regular files). Owned to allow dynamic content at G2+.
    Bytes(Vec<u8>),
    /// Named children of a directory: `(child_ino, name_bytes)`.
    Children(Vec<(Ino, Vec<u8>)>),
    /// Symlink target as raw bytes (not assumed to be UTF-8).
    Link(Vec<u8>),
}

const DEBUG_PREVIEW_BYTES: usize = 64;
const DEBUG_PREVIEW_CHILDREN: usize = 16;

struct DebugChildEntries<'a>(&'a [(Ino, Vec<u8>)]);

impl fmt::Debug for DebugChildEntries<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut list = f.debug_list();
        for (ino, name) in self.0 {
            list.entry(&DebugChildEntry {
                ino: *ino,
                name: name.as_slice(),
            });
        }
        list.finish()
    }
}

struct DebugChildEntry<'a> {
    ino: Ino,
    name: &'a [u8],
}

impl fmt::Debug for DebugChildEntry<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let preview_len = self.name.len().min(DEBUG_PREVIEW_BYTES);
        let preview: &[u8] = &self.name[..preview_len];
        f.debug_struct("Child")
            .field("ino", &self.ino)
            .field("name_len", &self.name.len())
            .field("name_preview", &preview)
            .field("name_truncated", &(preview_len < self.name.len()))
            .finish()
    }
}

fn debug_bytes_variant(name: &str, bytes: &[u8], f: &mut fmt::Formatter<'_>) -> fmt::Result {
    let preview_len = bytes.len().min(DEBUG_PREVIEW_BYTES);
    let preview: &[u8] = &bytes[..preview_len];
    f.debug_struct(name)
        .field("len", &bytes.len())
        .field("preview", &preview)
        .field("truncated", &(preview_len < bytes.len()))
        .finish()
}

fn debug_children(children: &[(Ino, Vec<u8>)], f: &mut fmt::Formatter<'_>) -> fmt::Result {
    let preview_len = children.len().min(DEBUG_PREVIEW_CHILDREN);
    let preview = DebugChildEntries(&children[..preview_len]);
    f.debug_struct("Children")
        .field("len", &children.len())
        .field("preview", &preview)
        .field("entries_truncated", &(preview_len < children.len()))
        .finish()
}

impl fmt::Debug for NodeContent {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Bytes(bytes) => debug_bytes_variant("Bytes", bytes, f),
            Self::Children(children) => debug_children(children, f),
            Self::Link(target) => debug_bytes_variant("Link", target, f),
        }
    }
}

/// A single node in the virtual filesystem.
#[derive(Debug)]
pub struct VirtualNode {
    /// Stable inode number.
    pub ino: Ino,
    /// Inode of the parent directory. For the root, parent is itself.
    pub parent_ino: Ino,
    /// Node type.
    pub kind: NodeKind,
    /// Node content.
    pub content: NodeContent,
}

impl VirtualNode {
    /// Byte size of this node's content.
    ///
    /// For directories this returns `0`; FUSE computes directory size from
    /// the kernel's readdir results, not from a size field.
    #[must_use]
    pub fn size(&self) -> u64 {
        match &self.content {
            NodeContent::Bytes(b) => b.len() as u64,
            NodeContent::Children(_) => 0,
            NodeContent::Link(l) => l.len() as u64,
        }
    }
}

/// Names of the root directories whose files the mount synthesizes.
const SYNTHESIZED_ROOT_DIRECTORIES: [&[u8]; 2] = [b".warp", b"echo"];

/// A regular file whose bytes are the mount's content, as opposed to a
/// diagnostic or a runtime projection the mount synthesizes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContentFile<'a> {
    /// Inode of the file.
    pub ino: Ino,
    /// Path from the mount root, starting with `/`. Raw bytes, not assumed
    /// to be UTF-8.
    pub path: Vec<u8>,
    /// The file's bytes.
    pub bytes: &'a [u8],
}

/// The complete virtual filesystem tree for the G1 gate.
///
/// Inode assignment:
///
/// ```text
///  1 = /                      (root directory)
///  2 = /README.md
///  3 = /package.json
///  4 = /src/
///  5 = /src/main.ts
///  6 = /src/lib.ts
///  7 = /empty/
///  8 = /links/
///  9 = /links/readme          (symlink → ../README.md)
/// 10 = /.warp/
/// 11 = /.warp/coordinate
/// 12 = /.warp/runtime
/// 13 = /.warp/stats
/// 16 = /.warp/intents/
/// 17 = /.warp/intents/last
/// ```
///
/// G2b projected-file extension:
///
/// ```text
/// 14 = /echo/
/// 15 = /echo/head.json
/// ```
pub struct FixtureTree {
    nodes: HashMap<Ino, VirtualNode>,
}

/// Errors produced while constructing fixed fixture variants.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FixtureTreeError {
    /// A required metadata inode is missing from the hardcoded fixture.
    MissingMetadataInode(Ino),
    /// A required metadata inode exists but is not a regular file.
    MetadataInodeNotFile(Ino),
    /// A required directory inode is missing from the hardcoded fixture.
    MissingDirectoryInode(Ino),
    /// A required directory inode exists but is not a directory.
    DirectoryInodeNotDirectory(Ino),
    /// A projected fixture extension tried to reuse an existing inode.
    DuplicateFixtureInode(Ino),
    /// A projected fixture extension tried to reuse an existing child name.
    DuplicateDirectoryEntry {
        /// Parent directory that already contains the child name.
        parent: Ino,
        /// Duplicate child name.
        name: &'static str,
    },
}

impl fmt::Display for FixtureTreeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::MissingMetadataInode(ino) => {
                write!(f, "fixture metadata inode {} is missing", ino.0)
            }
            Self::MetadataInodeNotFile(ino) => {
                write!(f, "fixture metadata inode {} is not a regular file", ino.0)
            }
            Self::MissingDirectoryInode(ino) => {
                write!(f, "fixture directory inode {} is missing", ino.0)
            }
            Self::DirectoryInodeNotDirectory(ino) => {
                write!(f, "fixture directory inode {} is not a directory", ino.0)
            }
            Self::DuplicateFixtureInode(ino) => {
                write!(f, "fixture extension inode {} already exists", ino.0)
            }
            Self::DuplicateDirectoryEntry { parent, name } => {
                write!(
                    f,
                    "fixture directory inode {} already has child entry {name}",
                    parent.0
                )
            }
        }
    }
}

impl Error for FixtureTreeError {}

impl FixtureTree {
    /// Construct the hardcoded G1 fixture tree.
    ///
    /// # Why the `too_many_lines` allow
    ///
    /// The 15-node fixture requires 15 explicit `nodes.insert(…)` blocks. Splitting
    /// them into sub-functions would add abstraction with no modularity benefit —
    /// the verbosity is inherent to the static definition, not a design smell.
    #[must_use]
    #[allow(clippy::too_many_lines)]
    pub fn new() -> Self {
        let mut nodes: HashMap<Ino, VirtualNode> = HashMap::new();

        // ── /README.md (ino 2) ───────────────────────────────────────────────
        nodes.insert(
            Ino(2),
            VirtualNode {
                ino: Ino(2),
                parent_ino: ROOT_INO,
                kind: NodeKind::RegularFile,
                content: NodeContent::Bytes(
                    b"# WARP DRIVE G1 Fixture\n\
                  A minimal fake tree for proving the POSIX translation layer.\n"
                        .to_vec(),
                ),
            },
        );

        // ── /package.json (ino 3) ────────────────────────────────────────────
        nodes.insert(
            Ino(3),
            VirtualNode {
                ino: Ino(3),
                parent_ino: ROOT_INO,
                kind: NodeKind::RegularFile,
                content: NodeContent::Bytes(
                    b"{\n  \"name\": \"warp-drive-g1\",\n  \"version\": \"0.0.1\"\n}\n".to_vec(),
                ),
            },
        );

        // ── /src/main.ts (ino 5) ─────────────────────────────────────────────
        nodes.insert(
            Ino(5),
            VirtualNode {
                ino: Ino(5),
                parent_ino: Ino(4),
                kind: NodeKind::RegularFile,
                content: NodeContent::Bytes(
                    b"export function main(): void {\n\
                  \x20\x20console.log(\"hello from warp-drive G1 fixture\");\n\
                  }\n"
                    .to_vec(),
                ),
            },
        );

        // ── /src/lib.ts (ino 6) ──────────────────────────────────────────────
        nodes.insert(
            Ino(6),
            VirtualNode {
                ino: Ino(6),
                parent_ino: Ino(4),
                kind: NodeKind::RegularFile,
                content: NodeContent::Bytes(
                    b"export function identity<T>(x: T): T {\n\
                  \x20\x20return x;\n\
                  }\n"
                    .to_vec(),
                ),
            },
        );

        // ── /src/ (ino 4) ────────────────────────────────────────────────────
        nodes.insert(
            Ino(4),
            VirtualNode {
                ino: Ino(4),
                parent_ino: ROOT_INO,
                kind: NodeKind::Directory,
                content: NodeContent::Children(vec![
                    (Ino(5), b"main.ts".to_vec()),
                    (Ino(6), b"lib.ts".to_vec()),
                ]),
            },
        );

        // ── /empty/ (ino 7) ──────────────────────────────────────────────────
        nodes.insert(
            Ino(7),
            VirtualNode {
                ino: Ino(7),
                parent_ino: ROOT_INO,
                kind: NodeKind::Directory,
                content: NodeContent::Children(vec![]),
            },
        );

        // ── /links/readme (ino 9, symlink → ../README.md) ────────────────────
        nodes.insert(
            Ino(9),
            VirtualNode {
                ino: Ino(9),
                parent_ino: Ino(8),
                kind: NodeKind::Symlink,
                content: NodeContent::Link(b"../README.md".to_vec()),
            },
        );

        // ── /links/ (ino 8) ──────────────────────────────────────────────────
        nodes.insert(
            Ino(8),
            VirtualNode {
                ino: Ino(8),
                parent_ino: ROOT_INO,
                kind: NodeKind::Directory,
                content: NodeContent::Children(vec![(Ino(9), b"readme".to_vec())]),
            },
        );

        // ── /.warp/coordinate (ino 11) ───────────────────────────────────────
        nodes.insert(
            Ino(11),
            VirtualNode {
                ino: Ino(11),
                parent_ino: Ino(10),
                kind: NodeKind::RegularFile,
                content: NodeContent::Bytes(
                    b"{\"worldline\":\"00000000-0000-0000-0000-000000000001\",\
                  \"frontier\":\"genesis\",\
                  \"gate\":\"G1\"}\n"
                        .to_vec(),
                ),
            },
        );

        // ── /.warp/runtime (ino 12) ──────────────────────────────────────────
        nodes.insert(
            Ino(12),
            VirtualNode {
                ino: Ino(12),
                parent_ino: Ino(10),
                kind: NodeKind::RegularFile,
                content: NodeContent::Bytes(
                    b"{\"kind\":\"in-memory\",\
                  \"driver\":\"warp-drive-driver-memory\",\
                  \"gate\":\"G1\"}\n"
                        .to_vec(),
                ),
            },
        );

        // ── /.warp/stats (ino 13) ────────────────────────────────────────────
        // Unreachable sentinel as of G3: the FUSE adapter always serves this
        // inode's GETATTR/READ from a live `MountStats` snapshot instead of
        // these stored bytes. The bytes only need to exist so the node has a
        // `RegularFile` kind for `lookup`/`readdir`/path-shape purposes.
        nodes.insert(
            WARP_STATS_INO,
            VirtualNode {
                ino: WARP_STATS_INO,
                parent_ino: Ino(10),
                kind: NodeKind::RegularFile,
                content: NodeContent::Bytes(b"{}".to_vec()),
            },
        );

        // ── /.warp/intents/last (ino 17) ─────────────────────────────────────
        // A sentinel, for the reason `/.warp/stats` is one.
        nodes.insert(
            WARP_LAST_INTENT_INO,
            VirtualNode {
                ino: WARP_LAST_INTENT_INO,
                parent_ino: Ino(16),
                kind: NodeKind::RegularFile,
                content: NodeContent::Bytes(b"{}".to_vec()),
            },
        );

        // ── /.warp/intents/ (ino 16) ─────────────────────────────────────────
        nodes.insert(
            Ino(16),
            VirtualNode {
                ino: Ino(16),
                parent_ino: Ino(10),
                kind: NodeKind::Directory,
                content: NodeContent::Children(vec![(WARP_LAST_INTENT_INO, b"last".to_vec())]),
            },
        );

        // ── /.warp/ (ino 10) ─────────────────────────────────────────────────
        nodes.insert(
            Ino(10),
            VirtualNode {
                ino: Ino(10),
                parent_ino: ROOT_INO,
                kind: NodeKind::Directory,
                content: NodeContent::Children(vec![
                    (Ino(11), b"coordinate".to_vec()),
                    (Ino(12), b"runtime".to_vec()),
                    (WARP_STATS_INO, b"stats".to_vec()),
                    (Ino(16), b"intents".to_vec()),
                ]),
            },
        );

        // ── / (ino 1) ────────────────────────────────────────────────────────
        nodes.insert(
            ROOT_INO,
            VirtualNode {
                ino: ROOT_INO,
                parent_ino: ROOT_INO,
                kind: NodeKind::Directory,
                content: NodeContent::Children(vec![
                    (Ino(2), b"README.md".to_vec()),
                    (Ino(3), b"package.json".to_vec()),
                    (Ino(4), b"src".to_vec()),
                    (Ino(7), b"empty".to_vec()),
                    (Ino(8), b"links".to_vec()),
                    (Ino(10), b".warp".to_vec()),
                ]),
            },
        );

        Self { nodes }
    }

    /// Construct the G1 fixture tree with caller-provided `.warp/` file bytes.
    ///
    /// This is the G2a bridge: the POSIX tree stays seeded from the G1 fixture,
    /// while runtime metadata files can be produced by an external backend.
    ///
    /// `/.warp/stats` is not a parameter here: as of G3 the FUSE adapter
    /// always serves that inode's content live from `MountStats`, so any
    /// caller-provided bytes for it would be dead on arrival.
    ///
    /// # Errors
    ///
    /// Returns [`FixtureTreeError`] if the hardcoded `.warp/` metadata inodes
    /// are missing or no longer point at regular files.
    pub fn with_warp_metadata(
        coordinate: Vec<u8>,
        runtime: Vec<u8>,
    ) -> Result<Self, FixtureTreeError> {
        let mut tree = Self::new();
        tree.replace_file_bytes(Ino(11), coordinate)?;
        tree.replace_file_bytes(Ino(12), runtime)?;
        Ok(tree)
    }

    /// Construct the G1 fixture tree with dynamic `.warp/` metadata and one
    /// Echo-projected regular file at `/echo/head.json`.
    ///
    /// This is the G2b bridge: most POSIX-visible files remain fixture-backed,
    /// but `/echo/head.json` is supplied by the Echo projection path.
    ///
    /// # Errors
    ///
    /// Returns [`FixtureTreeError`] if required fixture inodes are missing,
    /// have the wrong kind, or the projected file extension would collide with
    /// an existing inode/name.
    pub fn with_warp_metadata_and_echo_head_file(
        coordinate: Vec<u8>,
        runtime: Vec<u8>,
        echo_head_json: Vec<u8>,
    ) -> Result<Self, FixtureTreeError> {
        let mut tree = Self::with_warp_metadata(coordinate, runtime)?;
        tree.insert_echo_head_file(echo_head_json)?;
        Ok(tree)
    }

    /// The same tree with the index and every slot of the recovery records
    /// under `/.warp/intents/`. A slot's node is there before a record is,
    /// and whoever serves the tree shows only the slots that hold one.
    ///
    /// The bytes of each file are a sentinel, for the reason `/.warp/stats`
    /// has one.
    ///
    /// # Errors
    ///
    /// Returns [`FixtureTreeError`] if `/.warp/intents/` is missing or is
    /// not a directory, or if the tree has these nodes already.
    pub fn with_recovery_slots(mut self) -> Result<Self, FixtureTreeError> {
        if self.nodes.contains_key(&WARP_RECOVERY_INDEX_INO) {
            return Err(FixtureTreeError::DuplicateFixtureInode(
                WARP_RECOVERY_INDEX_INO,
            ));
        }
        let mut listed = vec![(WARP_RECOVERY_INDEX_INO, b"index".to_vec())];
        let mut added = vec![(WARP_RECOVERY_INDEX_INO, WARP_INTENTS_INO, None)];
        for (directory, slot) in (FIRST_RECOVERY_INO..).step_by(4).zip(0..RECOVERY_SLOTS) {
            let files: Vec<(Ino, Vec<u8>)> = (directory + 1..)
                .map(Ino)
                .zip(RecoveryPart::ALL)
                .map(|(ino, part)| (ino, part.name().as_bytes().to_vec()))
                .collect();
            added.extend(files.iter().map(|(ino, _)| (*ino, Ino(directory), None)));
            added.push((Ino(directory), WARP_INTENTS_INO, Some(files)));
            listed.push((Ino(directory), recovery_slot_name(slot).into_bytes()));
        }
        match self
            .nodes
            .get_mut(&WARP_INTENTS_INO)
            .map(|node| &mut node.content)
        {
            Some(NodeContent::Children(children)) => children.extend(listed),
            Some(NodeContent::Bytes(_) | NodeContent::Link(_)) => {
                return Err(FixtureTreeError::DirectoryInodeNotDirectory(
                    WARP_INTENTS_INO,
                ));
            }
            None => return Err(FixtureTreeError::MissingDirectoryInode(WARP_INTENTS_INO)),
        }
        for (ino, parent_ino, children) in added {
            let (kind, content) = children.map_or_else(
                || (NodeKind::RegularFile, NodeContent::Bytes(b"{}".to_vec())),
                |children| (NodeKind::Directory, NodeContent::Children(children)),
            );
            self.nodes.insert(
                ino,
                VirtualNode {
                    ino,
                    parent_ino,
                    kind,
                    content,
                },
            );
        }
        Ok(self)
    }

    /// Look up a child of `parent` by raw name bytes.
    ///
    /// Returns `None` if `parent` does not exist, is not a directory, or has
    /// no child with the given name.
    #[must_use]
    pub fn lookup(&self, parent: Ino, name: &[u8]) -> Option<&VirtualNode> {
        let parent_node = self.nodes.get(&parent)?;
        let NodeContent::Children(children) = &parent_node.content else {
            return None;
        };
        for (child_ino, child_name) in children {
            if *child_name == name {
                return self.nodes.get(child_ino);
            }
        }
        None
    }

    /// Get a node by inode number.
    #[must_use]
    pub fn get(&self, ino: Ino) -> Option<&VirtualNode> {
        self.nodes.get(&ino)
    }

    /// Total number of nodes (files, directories, and symlinks) in the tree.
    ///
    /// Used for honest `statfs` reporting — the real inode count of this
    /// synthetic filesystem, not a fabricated placeholder.
    #[must_use]
    pub fn node_count(&self) -> u64 {
        self.nodes.len() as u64
    }

    /// Return the ordered child entries of a directory node.
    ///
    /// Each entry is `(child_ino, name_bytes)`. Returns `None` if `ino` does
    /// not exist or is not a directory.
    #[must_use]
    pub fn readdir_entries(&self, ino: Ino) -> Option<impl Iterator<Item = (Ino, &[u8])> + '_> {
        match &self.nodes.get(&ino)?.content {
            NodeContent::Children(c) => Some(
                c.iter()
                    .map(|(child_ino, name)| (*child_ino, name.as_slice())),
            ),
            _ => None,
        }
    }

    /// Return the tree's content files in inode order, each with its path
    /// from the mount root.
    ///
    /// A content file is a regular file outside the root directories the
    /// mount synthesizes, `/.warp/` and `/echo/`. Those hold diagnostics and
    /// a runtime projection. A symbolic link is not a content file.
    #[must_use]
    pub fn content_files(&self) -> Vec<ContentFile<'_>> {
        let mut files = Vec::new();
        let mut pending = vec![(ROOT_INO, Vec::new())];
        while let Some((directory, prefix)) = pending.pop() {
            let Some(entries) = self.readdir_entries(directory) else {
                continue;
            };
            for (ino, name) in entries {
                if directory == ROOT_INO && SYNTHESIZED_ROOT_DIRECTORIES.contains(&name) {
                    continue;
                }
                let mut path = prefix.clone();
                path.push(b'/');
                path.extend_from_slice(name);
                match self.get(ino).map(|node| &node.content) {
                    Some(NodeContent::Bytes(bytes)) => files.push(ContentFile { ino, path, bytes }),
                    Some(NodeContent::Children(_)) => pending.push((ino, path)),
                    Some(NodeContent::Link(_)) | None => {}
                }
            }
        }
        files.sort_by_key(|file| file.ino.0);
        files
    }

    fn replace_file_bytes(&mut self, ino: Ino, bytes: Vec<u8>) -> Result<(), FixtureTreeError> {
        let Some(node) = self.nodes.get_mut(&ino) else {
            return Err(FixtureTreeError::MissingMetadataInode(ino));
        };
        if node.kind != NodeKind::RegularFile {
            return Err(FixtureTreeError::MetadataInodeNotFile(ino));
        }
        node.content = NodeContent::Bytes(bytes);
        Ok(())
    }

    fn insert_echo_head_file(&mut self, bytes: Vec<u8>) -> Result<(), FixtureTreeError> {
        const ECHO_DIR_INO: Ino = Ino(14);
        const ECHO_HEAD_INO: Ino = Ino(15);

        if self.nodes.contains_key(&ECHO_DIR_INO) {
            return Err(FixtureTreeError::DuplicateFixtureInode(ECHO_DIR_INO));
        }
        if self.nodes.contains_key(&ECHO_HEAD_INO) {
            return Err(FixtureTreeError::DuplicateFixtureInode(ECHO_HEAD_INO));
        }

        let Some(root) = self.nodes.get_mut(&ROOT_INO) else {
            return Err(FixtureTreeError::MissingDirectoryInode(ROOT_INO));
        };
        let NodeContent::Children(root_children) = &mut root.content else {
            return Err(FixtureTreeError::DirectoryInodeNotDirectory(ROOT_INO));
        };
        if root_children
            .iter()
            .any(|(_, name)| name.as_slice() == b"echo")
        {
            return Err(FixtureTreeError::DuplicateDirectoryEntry {
                parent: ROOT_INO,
                name: "echo",
            });
        }
        root_children.push((ECHO_DIR_INO, b"echo".to_vec()));

        self.nodes.insert(
            ECHO_DIR_INO,
            VirtualNode {
                ino: ECHO_DIR_INO,
                parent_ino: ROOT_INO,
                kind: NodeKind::Directory,
                content: NodeContent::Children(vec![(ECHO_HEAD_INO, b"head.json".to_vec())]),
            },
        );
        self.nodes.insert(
            ECHO_HEAD_INO,
            VirtualNode {
                ino: ECHO_HEAD_INO,
                parent_ino: ECHO_DIR_INO,
                kind: NodeKind::RegularFile,
                content: NodeContent::Bytes(bytes),
            },
        );

        Ok(())
    }
}

impl Default for FixtureTree {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::{
        FixtureTree, Ino, NodeContent, NodeKind, RECOVERY_SLOTS, RecoveryNode, RecoveryPart,
        WARP_LAST_INTENT_INO, WARP_RECOVERY_INDEX_INO, WARP_STATS_INO, recovery_slot_name,
    };

    fn long_payload() -> Vec<u8> {
        (0_u8..80).collect()
    }

    /// Regular-file bytes at `ino`, or empty if the node is missing/not a
    /// regular file — lets assertions below fail with a normal comparison
    /// diff instead of reaching for a banned `unwrap`/`expect`/`panic!`.
    fn regular_file_bytes(tree: &FixtureTree, ino: Ino) -> Vec<u8> {
        match tree.get(ino).map(|node| &node.content) {
            Some(NodeContent::Bytes(bytes)) => bytes.clone(),
            _ => Vec::new(),
        }
    }

    /// Every slot's nodes are found by name, name their slot and part by
    /// inode, and collide with nothing the tree had.
    #[test]
    fn the_recovery_slots_are_added_beside_the_last_receipt() {
        let before = FixtureTree::new().node_count();
        let tree = FixtureTree::new().with_recovery_slots();
        assert!(tree.is_ok());
        let Ok(tree) = tree else { return };
        let slots = u64::try_from(RECOVERY_SLOTS).unwrap_or(0);
        assert_eq!(tree.node_count(), before + 1 + 4 * slots);

        let find = |parent: Ino, name: &str| tree.lookup(parent, name.as_bytes()).map(|n| n.ino);
        let intents = find(Ino(10), "intents").unwrap_or(Ino(0));
        assert_eq!(find(intents, "last"), Some(WARP_LAST_INTENT_INO));
        assert_eq!(find(intents, "index"), Some(WARP_RECOVERY_INDEX_INO));
        for slot in 0..RECOVERY_SLOTS {
            let directory = find(intents, &recovery_slot_name(slot)).unwrap_or(Ino(0));
            assert_eq!(
                RecoveryNode::of(directory),
                Some(RecoveryNode { slot, part: None })
            );
            for part in RecoveryPart::ALL {
                let file = find(directory, part.name()).unwrap_or(Ino(0));
                let part = Some(part);
                assert_eq!(RecoveryNode::of(file), Some(RecoveryNode { slot, part }));
            }
        }
        assert_eq!(find(intents, &recovery_slot_name(RECOVERY_SLOTS)), None);
        for other in [0, 1, 18, 1023, 1024 + 4 * slots, u64::MAX] {
            assert_eq!(RecoveryNode::of(Ino(other)), None);
        }
        assert!(tree.with_recovery_slots().is_err());
    }

    #[test]
    fn new_serves_g1_labeled_coordinate_and_runtime() {
        let tree = FixtureTree::new();

        let coordinate = String::from_utf8_lossy(&regular_file_bytes(&tree, Ino(11))).into_owned();
        assert!(coordinate.contains("\"gate\":\"G1\""));

        let runtime = String::from_utf8_lossy(&regular_file_bytes(&tree, Ino(12))).into_owned();
        assert!(runtime.contains("\"kind\":\"in-memory\""));
        assert!(runtime.contains("\"gate\":\"G1\""));
    }

    #[test]
    fn with_warp_metadata_replaces_only_coordinate_and_runtime() {
        let tree =
            FixtureTree::with_warp_metadata(b"coord-bytes".to_vec(), b"runtime-bytes".to_vec())
                .unwrap_or_else(|_| FixtureTree::new());

        assert_eq!(regular_file_bytes(&tree, Ino(11)), b"coord-bytes");
        assert_eq!(regular_file_bytes(&tree, Ino(12)), b"runtime-bytes");

        // Normal fixture files are untouched by the metadata overlay.
        let readme = String::from_utf8_lossy(&regular_file_bytes(&tree, Ino(2))).into_owned();
        assert!(readme.contains("WARP DRIVE G1 Fixture"));
    }

    #[test]
    fn warp_stats_ino_is_a_regular_file() {
        let tree = FixtureTree::new();
        let kind = tree.get(WARP_STATS_INO).map(|node| node.kind);
        assert_eq!(kind, Some(NodeKind::RegularFile));
    }

    #[test]
    fn node_count_reflects_the_real_g1_fixture_size() {
        let tree = FixtureTree::new();
        assert_eq!(tree.node_count(), 15);
    }

    /// `(ino, path)` of each content file, in the order the tree reports.
    fn content_paths(tree: &FixtureTree) -> Vec<(u64, String)> {
        tree.content_files()
            .iter()
            .map(|file| (file.ino.0, String::from_utf8_lossy(&file.path).into_owned()))
            .collect()
    }

    #[test]
    fn content_files_are_the_regular_files_outside_the_synthesized_directories() {
        let tree = FixtureTree::new();

        assert_eq!(
            content_paths(&tree),
            [
                (2, "/README.md".to_owned()),
                (3, "/package.json".to_owned()),
                (5, "/src/main.ts".to_owned()),
                (6, "/src/lib.ts".to_owned()),
            ]
        );
    }

    #[test]
    fn a_content_file_carries_the_bytes_the_tree_serves() {
        let tree = FixtureTree::new();

        let files = tree.content_files();

        assert_eq!(files.len(), 4);
        for file in files {
            assert_eq!(file.bytes, regular_file_bytes(&tree, file.ino));
        }
    }

    /// `/echo/head.json` is projected by the Echo runtime and `/.warp/` holds
    /// diagnostics. Neither is content, with or without the G2b extension.
    #[test]
    fn the_echo_head_file_and_the_warp_diagnostics_are_not_content_files() {
        let plain = FixtureTree::new();
        let extended = FixtureTree::with_warp_metadata_and_echo_head_file(
            b"coord".to_vec(),
            b"runtime".to_vec(),
            b"{}".to_vec(),
        )
        .unwrap_or_else(|_| FixtureTree::new());

        assert_eq!(extended.node_count(), 17);
        assert_eq!(content_paths(&extended), content_paths(&plain));
    }

    #[test]
    fn node_count_grows_with_the_g2b_echo_head_extension() {
        let tree = FixtureTree::with_warp_metadata_and_echo_head_file(
            b"coord".to_vec(),
            b"runtime".to_vec(),
            b"{}".to_vec(),
        )
        .unwrap_or_else(|_| FixtureTree::new());
        assert_eq!(tree.node_count(), 17);
    }

    #[test]
    fn node_content_debug_bounds_regular_file_bytes() {
        let debug = format!("{:?}", NodeContent::Bytes(long_payload()));

        assert!(debug.contains("len: 80"));
        assert!(debug.contains("truncated: true"));
        assert!(!debug.contains("79"));
    }

    #[test]
    fn node_content_debug_bounds_symlink_target_bytes() {
        let debug = format!("{:?}", NodeContent::Link(long_payload()));

        assert!(debug.contains("len: 80"));
        assert!(debug.contains("truncated: true"));
        assert!(!debug.contains("79"));
    }

    #[test]
    fn node_content_debug_bounds_child_names_and_entry_count() {
        let children: Vec<(Ino, Vec<u8>)> = (0_u64..20)
            .map(|idx| {
                let name = if idx == 0 {
                    long_payload()
                } else {
                    idx.to_string().into_bytes()
                };
                (Ino(idx), name)
            })
            .collect();

        let debug = format!("{:?}", NodeContent::Children(children));

        assert!(debug.contains("len: 20"));
        assert!(debug.contains("entries_truncated: true"));
        assert!(debug.contains("name_truncated: true"));
        assert!(!debug.contains("79"));
        assert!(!debug.contains("Ino(19)"));
    }
}
