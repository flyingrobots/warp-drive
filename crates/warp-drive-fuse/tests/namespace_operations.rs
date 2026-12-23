// SPDX-License-Identifier: Apache-2.0
// © James Ross Ω FLYING•ROBOTS <https://github.com/flyingrobots>

//! What Echo's in-memory file aperture answers when a host tries to express
//! creating, replacing, renaming and removing a file with what the contract
//! has today, for flyingrobots/warp-drive#85.
//!
//! These are measurements of the reference at the pinned commit, not tests of
//! WARP DRIVE, which refuses all four calls. Nothing is mounted. The findings
//! are in `docs/research/namespace-operations.md`. A test that fails here
//! means the reference does something else, and that page no longer holds.
//!
//! A directory in these tests is a file site whose content is a listing, one
//! `name=file` line for each entry. Echo knows nothing of it. The encoding is
//! made up here and proposed nowhere.

use std::error::Error;
use std::num::NonZeroU64;

use echo_file_aperture::{
    CausalSiteId, FileApertureError, FileApertureIncarnation, FileBasisToken, FileBindingScope,
    FileCapabilityRef, FileContentDecision, FileContentProposal, FileObstructionReason,
    FileOperationId, FileSessionError, FileSessionId, FileSiteBinding, FileSiteId,
    HostFileIdentity, HostFileSnapshot, HostObservationPosture, InMemoryFileAperture,
};

type TestResult = Result<(), Box<dyn Error>>;

const SCOPE: FileBindingScope = FileBindingScope::from_bytes([1; 32]);

/// Each test has an aperture of its own and nothing passes between two, so
/// they can share a name.
const INCARNATION: FileApertureIncarnation = FileApertureIncarnation::from_bytes([1; 16]);

/// One aperture, and a session with the number of the next operation in it.
struct Host {
    aperture: InMemoryFileAperture,
    session: FileSessionId,
    next_operation: NonZeroU64,
}

/// The identity a mount would give the file it numbers `number`.
fn identity(number: u8) -> Result<HostFileIdentity, FileApertureError> {
    HostFileIdentity::new([number], Some(vec![number]))
}

impl Host {
    fn new() -> Result<Self, FileSessionError> {
        let mut aperture = InMemoryFileAperture::new(SCOPE, INCARNATION);
        let session = aperture.open_session()?;
        aperture.confirm_session(session)?;
        Ok(Self {
            aperture,
            session,
            next_operation: NonZeroU64::MIN,
        })
    }

    /// Binds the file `number` to the causal site `number`.
    fn bind(&mut self, number: u8) -> Result<FileSiteId, FileApertureError> {
        self.bind_to(number, number)
    }

    fn bind_to(&mut self, number: u8, causal: u8) -> Result<FileSiteId, FileApertureError> {
        let host_site = identity(number)?.site_id()?;
        self.aperture.declare_binding(FileSiteBinding {
            scope: SCOPE,
            host_site,
            causal_site: CausalSiteId::from_bytes([causal; 32]),
        })?;
        Ok(host_site)
    }

    fn observe(
        &mut self,
        number: u8,
        bytes: &[u8],
    ) -> Result<HostObservationPosture, FileApertureError> {
        let snapshot = HostFileSnapshot::new(identity(number)?, bytes)?;
        Ok(self.aperture.observe(snapshot)?.posture)
    }

    /// A file that exists when the test starts.
    fn existing(&mut self, number: u8, bytes: &[u8]) -> Result<FileSiteId, FileApertureError> {
        let site = self.bind(number)?;
        self.observe(number, bytes)?;
        Ok(site)
    }

    fn basis(&mut self, site: FileSiteId) -> Result<FileBasisToken, FileApertureError> {
        Ok(self.aperture.projection(site)?.basis)
    }

    fn bytes(&mut self, site: FileSiteId) -> Result<Vec<u8>, FileApertureError> {
        Ok(self.aperture.projection(site)?.bytes)
    }

    /// Proposes `bytes` as a new operation. `None` is a commit.
    fn propose(
        &mut self,
        site: FileSiteId,
        basis: FileBasisToken,
        bytes: &[u8],
    ) -> Result<Option<FileObstructionReason>, Box<dyn Error>> {
        let operation = FileOperationId::new(self.session, self.next_operation);
        self.next_operation = self.next_operation.saturating_add(1);
        let receipt = self.aperture.propose_content(FileContentProposal::new(
            operation,
            FileCapabilityRef::from_bytes([0; 32]),
            site,
            basis,
            bytes,
        )?)?;
        match receipt.decision {
            FileContentDecision::Committed { .. } => Ok(None),
            FileContentDecision::Obstructed { reason } => Ok(Some(reason)),
            FileContentDecision::Unchanged { .. } => {
                Err("no test here proposes equal bytes".into())
            }
        }
    }
}

/// A file that does not exist has no basis, and a proposal needs one. The
/// only way to put content on a site that holds none is an observation. That
/// is a host's report and not a request, so nothing decides it: of two
/// creators the second replaces the first and is told of no conflict.
#[test]
fn a_creation_cannot_be_proposed_and_an_observation_decides_nothing() -> TestResult {
    let mut host = Host::new()?;
    let other = host.existing(1, b"other\n")?;
    let borrowed = host.basis(other)?;

    let site = host.bind(2)?;
    assert!(
        host.basis(site).is_err(),
        "a site with no content has no basis"
    );
    assert_eq!(
        host.propose(site, borrowed, b"new\n")?,
        Some(FileObstructionReason::UnresolvedSite)
    );

    assert_eq!(
        host.observe(2, b"first\n")?,
        HostObservationPosture::InitialImport
    );
    assert_eq!(
        host.observe(2, b"second\n")?,
        HostObservationPosture::ExternalChange
    );
    assert_eq!(host.bytes(site)?, b"second\n");
    Ok(())
}

/// A save by rename whose temporary file was itself given a site cannot end
/// as a new version of the old file: the aperture binds one host file to a
/// causal site. Moving the binding would be a call of its own, `move_binding`.
#[test]
fn a_file_with_a_site_of_its_own_cannot_take_over_the_site_it_replaces() -> TestResult {
    let mut host = Host::new()?;
    let target = host.existing(1, b"old\n")?;
    let _temporary = host.existing(2, b"new\n")?;

    assert!(matches!(
        host.bind_to(2, 1),
        Err(FileApertureError::CausalSiteAlreadyBound { host_site, .. }) if host_site == target
    ));
    assert_eq!(host.bytes(target)?, b"old\n");
    Ok(())
}

/// The same save, proposed as new content of the file whose name was taken,
/// on the basis that file was read at. Nothing about the temporary file is
/// told to Echo. A second writer that read the same basis is refused.
#[test]
fn a_save_by_rename_can_be_decided_as_a_save_of_the_file_it_replaces() -> TestResult {
    let mut host = Host::new()?;
    let target = host.existing(1, b"old\n")?;
    let read = host.basis(target)?;

    assert_eq!(host.propose(target, read, b"first writer\n")?, None);
    assert_eq!(
        host.propose(target, read, b"second writer\n")?,
        Some(FileObstructionReason::StaleBasis)
    );
    assert_eq!(host.bytes(target)?, b"first writer\n");
    Ok(())
}

/// A directory held as the content of one site makes each of the four
/// operations inside it one ordinary proposal, and two that collide are
/// decided. The cost is that two that do not collide are refused too.
#[test]
fn a_directory_held_as_one_site_decides_every_change_and_refuses_unrelated_ones() -> TestResult {
    let start: &[u8] = b"a=1\nb=2\n";
    let changes: [(&str, &[u8]); 4] = [
        ("create c", b"a=1\nb=2\nc=3\n"),
        ("rename a to d", b"b=2\nd=1\n"),
        ("rename a over b", b"b=1\n"),
        ("remove a", b"b=2\n"),
    ];
    for (change, after) in changes {
        let mut host = Host::new()?;
        let directory = host.existing(9, start)?;
        let read = host.basis(directory)?;
        assert_eq!(host.propose(directory, read, after)?, None, "{change}");
        assert_eq!(
            host.propose(directory, read, b"a=1\nb=2\nunrelated=7\n")?,
            Some(FileObstructionReason::StaleBasis),
            "an unrelated creation on the basis {change} was made on"
        );
        assert_eq!(host.bytes(directory)?, after, "{change}");
    }
    Ok(())
}

/// A rename between two such directories is two proposals. When the second is
/// refused, the order decides what is left: the file has two names, or none.
#[test]
fn half_a_rename_between_two_directories_leaves_two_names_or_none() -> TestResult {
    for add_first in [true, false] {
        let mut host = Host::new()?;
        let from = host.existing(8, b"file=1\n")?;
        let to = host.existing(9, b"")?;
        let (read_from, read_to) = (host.basis(from)?, host.basis(to)?);
        let (first, second): ((_, _, &[u8]), (_, _, &[u8])) = if add_first {
            ((to, read_to, b"file=1\n"), (from, read_from, b""))
        } else {
            ((from, read_from, b""), (to, read_to, b"file=1\n"))
        };

        assert_eq!(host.propose(first.0, first.1, first.2)?, None);
        // Somebody else adds a name to the other directory in between.
        let mut rival = host.bytes(second.0)?;
        rival.extend_from_slice(b"rival=5\n");
        let current = host.basis(second.0)?;
        assert_eq!(host.propose(second.0, current, &rival)?, None);
        assert_eq!(
            host.propose(second.0, second.1, second.2)?,
            Some(FileObstructionReason::StaleBasis)
        );

        let names = [host.bytes(from)?, host.bytes(to)?]
            .iter()
            .filter(|listing| listing.starts_with(b"file=1\n"))
            .count();
        assert_eq!(names, if add_first { 2 } else { 0 });
    }
    Ok(())
}
