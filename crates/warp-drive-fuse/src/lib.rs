// SPDX-License-Identifier: Apache-2.0
// © James Ross Ω FLYING•ROBOTS <https://github.com/flyingrobots>

//! Shared FUSE mounting surface for WARP DRIVE binaries.
//!
//! The default workspace binary mounts the in-memory G1 fixture. Local-only
//! Echo gate binaries can reuse this module without adding Echo path
//! dependencies to the default workspace.
//!
//! Every mount holds its content files in Echo's file aperture, through the
//! `echo-file-aperture` contract crate. That crate is a Git dependency pinned
//! to one Echo commit. It is not an Echo runtime and needs no Echo checkout.
//!
//! A mount is read-only unless it is started with [`MountAccess::Writable`].
//! A writable mount admits no write yet: it lets mutating calls reach the
//! adapter, which answers each one with a documented errno.
//!
//! [`MountAccess::ExperimentalStagingSavesNothing`] is an experiment on the
//! way to admitting writes. It stages writes in memory and saves none.
//! [`MountAccess::ExperimentalInMemoryWrites`] is the next one. It saves what
//! a program synchronizes, in memory, and the saves are gone when the mount
//! is.

mod adapter;
mod locks;
mod nodes;
mod operations;
mod receipt;
mod recovering;
mod sites;
mod staging;
mod stats;

use std::path::Path;

use fuser::MountOption;
use nix::unistd::{Gid, Uid};
use warp_drive_core::{FixtureTree, InMemoryRecovery};

use crate::adapter::{FuseAdapter, Presentation};
use crate::operations::OperationIds;
pub use crate::stats::{GateLabel, MountStats, RuntimeLabel};

/// Whether a mount hands mutating calls to WARP DRIVE.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum MountAccess {
    /// The mount passes `ro`. The kernel answers every mutation with `EROFS`
    /// and WARP DRIVE never sees it.
    #[default]
    ReadOnly,
    /// The write path is on. The mount passes `rw`, its nodes belong to the
    /// user who mounted it, and its content files and directories carry the
    /// owner's write bit, so the kernel hands that user's mutating calls to
    /// WARP DRIVE. Each one is answered with the errno documented in
    /// `docs/topics/fuse-method-surface/README.md`. No write is admitted yet.
    Writable,
    /// Experimental, and it saves nothing. The mount is [`Self::Writable`]
    /// and also grants an `open()` for writing of a content file. Writes and
    /// truncations through that handle are staged in memory, where only that
    /// handle reads them back. `fsync()` and `close()` of a handle that
    /// staged a change fail with `EIO`, and what it staged is discarded when
    /// the handle is released. Every other open reads the file's saved
    /// bytes.
    ///
    /// The cost falls on every file of the mount: no `read()` is served from
    /// the page cache, and no open can be mapped shared.
    ///
    /// The kernel is given a node of its own for each lookup of a regular
    /// file, which keeps one open's unsaved length from every other process.
    /// Programs still see the file's one inode number. `flock()` and
    /// `fcntl()` locks exclude between opens, but a program that asks to
    /// wait for one is refused with `ENOLCK`. The kernel grants a lease
    /// (`F_SETLEASE`) without asking the mount, and it excludes nobody.
    /// `docs/topics/fuse-method-surface/README.md` records what was measured.
    ///
    /// It stays beside [`Self::ExperimentalInMemoryWrites`], because it is
    /// what the measurements of isolation and locking were made on.
    ExperimentalStagingSavesNothing,
    /// Experimental, and what it saves is lost at unmount. The mount is
    /// [`Self::ExperimentalStagingSavesNothing`] with one difference:
    /// `fsync()` of a handle that staged a change proposes it to Echo's
    /// in-memory file aperture, on the basis the handle read at `open()`. A
    /// save that is admitted is what every later `open()` reads. A save on a
    /// basis another writer has replaced fails with `ESTALE` and changes
    /// nothing.
    ///
    /// An open made before a save goes on reading what it read. A `close()`
    /// of a handle with an unsaved change saves it as `fsync()` does.
    ///
    /// A change that is not saved is kept, with the bytes its writer read,
    /// in a numbered directory under `/.warp/intents/`. These records are in
    /// memory, and unmounting destroys them. Room for a record is reserved
    /// before a change is accepted, and a change with no room is refused with
    /// `ENOSPC`.
    ///
    /// Everything the staging setting costs is true here too, and a lease
    /// still excludes nobody, on a mount whose files now change. The owner
    /// allowed that for this setting because it is experimental and keeps
    /// nothing (flyingrobots/warp-drive#68). It is not allowed for
    /// [`Self::Writable`].
    ExperimentalInMemoryWrites,
}

impl MountAccess {
    /// Whether the mount passes `rw` and belongs to the user who mounts it.
    const fn is_writable(self) -> bool {
        match self {
            Self::ReadOnly => false,
            Self::Writable
            | Self::ExperimentalStagingSavesNothing
            | Self::ExperimentalInMemoryWrites => true,
        }
    }

    /// Whether the mount keeps a write session for each `open()` for writing.
    const fn stages(self) -> bool {
        match self {
            Self::ReadOnly | Self::Writable => false,
            Self::ExperimentalStagingSavesNothing | Self::ExperimentalInMemoryWrites => true,
        }
    }

    /// Whether the mount proposes what a write session staged.
    const fn saves(self) -> bool {
        match self {
            Self::ReadOnly | Self::Writable | Self::ExperimentalStagingSavesNothing => false,
            Self::ExperimentalInMemoryWrites => true,
        }
    }
}

/// Mount `tree` as a read-only WARP DRIVE FUSE filesystem, serving live
/// diagnostics from `stats` at `/.warp/stats`.
///
/// The content files of `tree` are observed into Echo's in-memory file
/// aperture before the mount starts, and reads of them are served from it.
///
/// # Errors
///
/// Returns an error if a content file cannot be observed into the aperture,
/// and any error produced by `fuser::mount2`, including missing FUSE support
/// or mount permission failures.
pub fn mount_tree(tree: FixtureTree, stats: MountStats, mount: &Path) -> std::io::Result<()> {
    mount_tree_with(tree, stats, mount, MountAccess::ReadOnly)
}

/// Mount `tree` as [`mount_tree`] does, read-only or with the write path on
/// as `access` says.
///
/// # Errors
///
/// Returns an error if a content file cannot be observed into the aperture,
/// if a mount that saves cannot draw the random bytes that name its saves,
/// and any error produced by `fuser::mount2`, including missing FUSE support
/// or mount permission failures.
pub fn mount_tree_with(
    tree: FixtureTree,
    stats: MountStats,
    mount: &Path,
    access: MountAccess,
) -> std::io::Result<()> {
    let adapter = FuseAdapter::new(tree, stats)
        .map_err(std::io::Error::other)?
        .presenting(presentation(access));
    let adapter = if access.saves() {
        adapter
            .saving(OperationIds::for_new_mount()?, InMemoryRecovery::new())
            .map_err(std::io::Error::other)?
    } else if access.stages() {
        adapter.staging()
    } else {
        adapter
    };

    let mut config = fuser::Config::default();
    config.mount_options = mount_options(access);

    fuser::mount2(adapter, mount, &config)
}

/// The options a mount passes to the kernel. The access option comes first,
/// and the rest are the same for every kind of mount.
fn mount_options(access: MountAccess) -> Vec<MountOption> {
    vec![
        if access.is_writable() {
            MountOption::RW
        } else {
            MountOption::RO
        },
        MountOption::FSName("warp-drive".to_owned()),
        MountOption::Subtype("warp-drive".to_owned()),
        MountOption::DefaultPermissions,
    ]
}

/// How a mount with `access` presents its nodes. A writable mount belongs to
/// the effective user and group of the process that mounts it, and so does
/// one with the staging capability.
fn presentation(access: MountAccess) -> Presentation {
    if access.is_writable() {
        Presentation::Writable {
            uid: Uid::effective().as_raw(),
            gid: Gid::effective().as_raw(),
        }
    } else {
        Presentation::ReadOnly
    }
}

#[cfg(test)]
mod tests {
    use fuser::MountOption;

    use super::{MountAccess, mount_options, presentation};
    use crate::adapter::Presentation;

    #[test]
    fn a_mount_is_read_only_unless_the_write_path_is_turned_on() {
        assert_eq!(MountAccess::default(), MountAccess::ReadOnly);
    }

    /// With `ro` the kernel answers every mutation with `EROFS` itself.
    #[test]
    fn a_read_only_mount_passes_ro() {
        let options = mount_options(MountAccess::ReadOnly);

        assert!(options.contains(&MountOption::RO));
        assert!(!options.contains(&MountOption::RW));
    }

    /// Without `ro` the kernel hands mutating calls to the adapter.
    #[test]
    fn a_writable_mount_passes_rw_and_never_ro() {
        let options = mount_options(MountAccess::Writable);

        assert!(options.contains(&MountOption::RW));
        assert!(!options.contains(&MountOption::RO));
    }

    /// Both mounts leave permission checks to the kernel and carry the same
    /// name, so only the access option differs between them.
    #[test]
    fn the_two_mounts_differ_only_in_the_access_option() {
        let read_only = mount_options(MountAccess::ReadOnly);
        let writable = mount_options(MountAccess::Writable);

        assert_eq!(read_only.len(), writable.len());
        for options in [&read_only, &writable] {
            assert!(options.contains(&MountOption::DefaultPermissions));
            assert!(options.contains(&MountOption::FSName("warp-drive".to_owned())));
            assert!(options.contains(&MountOption::Subtype("warp-drive".to_owned())));
        }
        assert_eq!(read_only[1..], writable[1..]);
    }

    #[test]
    fn a_read_only_mount_is_presented_as_g1_defined_it() {
        assert_eq!(presentation(MountAccess::ReadOnly), Presentation::ReadOnly);
    }

    /// A writable mount belongs to whoever mounts it, so that user's calls
    /// pass the kernel's permission check and reach the adapter.
    #[test]
    fn a_writable_mount_is_presented_as_owned_by_the_user_who_mounts_it() {
        let uid = nix::unistd::Uid::effective().as_raw();
        let gid = nix::unistd::Gid::effective().as_raw();

        assert_eq!(
            presentation(MountAccess::Writable),
            Presentation::Writable { uid, gid }
        );
    }

    /// The staging capability is the writable mount with write sessions
    /// added. The kernel is told the same things, and the nodes are owned
    /// and permitted the same way.
    #[test]
    fn a_staging_mount_is_mounted_and_presented_as_a_writable_one() {
        let staging = MountAccess::ExperimentalStagingSavesNothing;

        assert_eq!(mount_options(staging), mount_options(MountAccess::Writable));
        assert_eq!(presentation(staging), presentation(MountAccess::Writable));
    }

    /// Only the experimental settings keep write sessions, and only one of
    /// them saves. `Writable` alone goes on refusing every open for writing.
    #[test]
    fn only_the_experimental_settings_stage_and_only_one_saves() {
        assert!(MountAccess::ExperimentalInMemoryWrites.saves());
        assert!(!MountAccess::ExperimentalStagingSavesNothing.saves());
        assert!(!MountAccess::Writable.saves());
        assert!(!MountAccess::ReadOnly.saves());
        assert!(MountAccess::ExperimentalInMemoryWrites.stages());
        assert!(MountAccess::ExperimentalStagingSavesNothing.stages());
        assert!(!MountAccess::Writable.stages());
        assert!(!MountAccess::ReadOnly.stages());
    }
}
