// SPDX-License-Identifier: Apache-2.0
// © James Ross Ω FLYING•ROBOTS <https://github.com/flyingrobots>

//! Operation IDs — the identity a mount gives each save it proposes.
//!
//! Echo asks for sixteen opaque bytes that name one operation, and refuses
//! an ID that comes back with different input. An aperture may remember an ID
//! for longer than a mount lives, so a counter that starts again with each
//! mount would not do.
//!
//! An ID here is ten random bytes the mount draws once when it starts, its
//! *issuer*, and then a six-byte sequence number, most significant byte
//! first. Within a mount the sequence never repeats. Between two mounts the
//! issuers differ, short of a collision of eighty random bits.
//!
//! **Layer:** platform (no FUSE types).

use std::io::{self, Read};
use std::sync::atomic::{AtomicU64, Ordering};

use echo_file_aperture::FileOperationId;

/// How many bytes of an ID name the mount that issued it.
const ISSUER_LEN: usize = 10;

/// The sequence numbers six bytes can hold.
const SEQUENCE_LIMIT: u64 = 1 << 48;

/// Where the operating system gives out random bytes.
const RANDOM_SOURCE: &str = "/dev/urandom";

/// The operation IDs of one mount.
#[derive(Debug)]
pub(crate) struct OperationIds {
    issuer: [u8; ISSUER_LEN],
    next: AtomicU64,
}

impl OperationIds {
    /// The IDs of a new mount, under an issuer drawn from the operating
    /// system.
    ///
    /// # Errors
    ///
    /// Returns the error when the random source cannot be read. A mount that
    /// cannot name its saves apart from another's must not start.
    pub(crate) fn for_new_mount() -> io::Result<Self> {
        let mut issuer = [0; ISSUER_LEN];
        std::fs::File::open(RANDOM_SOURCE)?.read_exact(&mut issuer)?;
        Ok(Self::issued_by(issuer))
    }

    /// The IDs of `issuer`, from the first.
    pub(crate) const fn issued_by(issuer: [u8; ISSUER_LEN]) -> Self {
        Self {
            issuer,
            next: AtomicU64::new(0),
        }
    }

    /// The IDs of a mount that has issued every one.
    #[cfg(test)]
    pub(crate) const fn used_up() -> Self {
        Self {
            issuer: [0; ISSUER_LEN],
            next: AtomicU64::new(SEQUENCE_LIMIT),
        }
    }

    /// An ID never given before, or `None` when every one has been.
    pub(crate) fn issue(&self) -> Option<FileOperationId> {
        let sequence = self
            .next
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |next| {
                (next < SEQUENCE_LIMIT).then_some(next + 1)
            })
            .ok()?;
        let mut bytes = [0; 16];
        bytes[..ISSUER_LEN].copy_from_slice(&self.issuer);
        bytes[ISSUER_LEN..].copy_from_slice(&sequence.to_be_bytes()[2..]);
        Some(FileOperationId::from_bytes(bytes))
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::Ordering;

    use super::{OperationIds, SEQUENCE_LIMIT};

    #[test]
    fn one_mount_never_issues_an_id_twice_and_counts_under_its_issuer() {
        let ids = OperationIds::issued_by([7; 10]);
        let (first, second) = (ids.issue(), ids.issue());

        assert!(first.is_some());
        assert_ne!(first, second);
        assert_eq!(
            second.map(|id| *id.as_bytes()),
            Some([7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 0, 0, 0, 0, 0, 1])
        );
    }

    /// Two mounts each start their sequence at zero, so only the issuer
    /// keeps their first IDs apart.
    #[test]
    fn the_first_ids_of_two_mounts_differ() {
        let first_of_a_mount = || {
            OperationIds::for_new_mount()
                .ok()
                .and_then(|ids| ids.issue())
        };
        let (one, other) = (first_of_a_mount(), first_of_a_mount());

        assert!(one.is_some() && other.is_some());
        assert_ne!(one, other);
    }

    #[test]
    fn a_mount_that_has_issued_every_id_issues_no_more() {
        let ids = OperationIds::issued_by([7; 10]);
        ids.next.store(SEQUENCE_LIMIT - 1, Ordering::Relaxed);

        assert!(ids.issue().is_some());
        assert_eq!(ids.issue(), None);
        assert_eq!(ids.issue(), None);
    }
}
