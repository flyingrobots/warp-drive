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

mod adapter;
mod sites;
mod stats;

use std::path::Path;

use fuser::MountOption;
use nix::unistd::{Gid, Uid};
use warp_drive_core::FixtureTree;

use crate::adapter::{FuseAdapter, Presentation};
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

    let mut config = fuser::Config::default();
    config.mount_options = mount_options(access);

    fuser::mount2(adapter, mount, &config)
}

/// The options a mount passes to the kernel. The access option comes first,
/// and the rest are the same for both kinds of mount.
fn mount_options(access: MountAccess) -> Vec<MountOption> {
    vec![
        match access {
            MountAccess::ReadOnly => MountOption::RO,
            MountAccess::Writable => MountOption::RW,
        },
        MountOption::FSName("warp-drive".to_owned()),
        MountOption::Subtype("warp-drive".to_owned()),
        MountOption::DefaultPermissions,
    ]
}

/// How a mount with `access` presents its nodes. A writable mount belongs to
/// the effective user and group of the process that mounts it.
fn presentation(access: MountAccess) -> Presentation {
    match access {
        MountAccess::ReadOnly => Presentation::ReadOnly,
        MountAccess::Writable => Presentation::Writable {
            uid: Uid::effective().as_raw(),
            gid: Gid::effective().as_raw(),
        },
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
}
