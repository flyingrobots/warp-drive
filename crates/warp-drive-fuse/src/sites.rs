// SPDX-License-Identifier: Apache-2.0
// © James Ross Ω FLYING•ROBOTS <https://github.com/flyingrobots>

//! Host file sites — the mount's content files, held in Echo's file aperture.
//!
//! At start the mount observes each content file of its [`FixtureTree`] into
//! an [`InMemoryFileAperture`]. Each file then has a file site and a
//! projection: its bytes with a basis token. `read()` serves the projection,
//! so the aperture is the one source of a content file's bytes.
//!
//! A site is the mount's own identity for a file within this mount. The
//! mount assigns it as it assigns an inode, and it grants no authority
//! outside this mount. It is derived from the inode, so it is unique within
//! one mount's aperture and does not tell two mounts apart. Each mount has
//! its own aperture today.
//!
//! **Layer:** platform (depends on `warp-drive-core` and Echo's
//! `echo-file-aperture` contract; no Echo runtime).

use std::collections::HashMap;
use std::fmt;
use std::io;
use std::sync::Mutex;

use echo_file_aperture::{
    CausalSiteId, FileApertureError, FileApertureIncarnation, FileBindingScope,
    FileContentIntentReceipt, FileContentProjection, FileContentProposal, FileProposalError,
    FileSessionLimits, FileSiteBinding, FileSiteId, HostFileIdentity, HostFileSnapshot,
    InMemoryFileAperture,
};
use warp_drive_core::{ContentFile, FixtureTree, Ino};

use crate::operations::{OperationIds, new_incarnation};
use crate::receipt::{Attempt, Unanswered};
use crate::staging::Propose;

/// Prefix of the platform identity the mount assigns a content file.
const SITE_IDENTITY_PREFIX: &str = "warp-drive.mount.ino:";

/// How many sessions a mount's aperture holds, and how many operations each
/// can have that the mount is not finished with. The mount opens the aperture
/// with these, so it knows when a session has no room.
pub(crate) const SESSION_LIMITS: FileSessionLimits = FileSessionLimits::DEFAULT;

/// The mount's content files, each observed into Echo's in-memory aperture.
pub(crate) struct ContentSites {
    /// Behind a lock, because a proposal changes it.
    aperture: Mutex<InMemoryFileAperture>,
    sites: HashMap<Ino, FileSiteId>,
    /// The content limit a test has this state.
    #[cfg(test)]
    pub(crate) stated_limit: Option<u64>,
}

/// Why a content file has no projection to give.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum ProjectionError {
    /// The aperture answered with an error.
    Aperture(FileApertureError),
    /// A thread panicked while it held the aperture.
    Poisoned,
}

impl fmt::Display for ProjectionError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Aperture(error) => error.fmt(f),
            Self::Poisoned => f.write_str("a thread panicked while it held the file aperture"),
        }
    }
}

/// `label` as thirty-two bytes, the rest of them zero. A label that is too
/// long does not compile where this is used in a constant.
const fn labelled(label: &[u8]) -> [u8; 32] {
    let mut bytes = [0; 32];
    let mut index = 0;
    while index < label.len() {
        bytes[index] = label[index];
        index += 1;
    }
    bytes
}

/// The scope every binding of a mount is declared in.
///
/// Each mount has an aperture of its own, and nothing carries a reading or a
/// token from one to another, so one name serves them all.
const MOUNT_SCOPE: FileBindingScope =
    FileBindingScope::from_bytes(labelled(b"warp-drive.in-memory-mount"));

/// The causal site of the `index`th content file of a tree.
///
/// Whoever owns a causal history issues its site IDs. The history of an
/// in-memory aperture is the mount's own, so the mount issues them, in the
/// order of the tree. The number is not derived from the file's inode, its
/// path or its bytes.
fn causal_site(index: u64) -> CausalSiteId {
    let mut bytes = labelled(b"warp-drive.causal-site");
    bytes[24..].copy_from_slice(&index.to_be_bytes());
    CausalSiteId::from_bytes(bytes)
}

impl Propose for ContentSites {
    /// The in-memory aperture has none. An aperture over Echo's runtime has.
    fn content_limit(&self) -> Option<u64> {
        #[cfg(test)]
        if self.stated_limit.is_some() {
            return self.stated_limit;
        }
        None
    }

    fn propose(
        &self,
        _attempt: Attempt,
        proposal: FileContentProposal,
    ) -> Result<FileContentIntentReceipt, Unanswered> {
        self.aperture
            .lock()
            .map_err(|_| Unanswered {
                error: FileProposalError::InfrastructureFailure {
                    detail: ProjectionError::Poisoned.to_string(),
                },
                sent: false,
            })?
            .propose_content(proposal)
            .map_err(|error| Unanswered { error, sent: true })
    }
}

/// An aperture named `incarnation` that holds `files`, each bound to a causal
/// site of its own, and the host file site of each in their order.
///
/// Nothing ends or moves one of these bindings while the mount runs, so the
/// versions the aperture gives them are not kept.
fn aperture_over(
    files: impl IntoIterator<Item = (HostFileIdentity, Vec<u8>)>,
    incarnation: FileApertureIncarnation,
    limits: FileSessionLimits,
) -> Result<(InMemoryFileAperture, Vec<FileSiteId>), FileApertureError> {
    let mut aperture = InMemoryFileAperture::with_session_limits(MOUNT_SCOPE, incarnation, limits);
    let mut sites = Vec::new();
    for (index, (identity, bytes)) in (0_u64..).zip(files) {
        aperture.declare_binding(FileSiteBinding {
            scope: MOUNT_SCOPE,
            host_site: identity.site_id()?,
            causal_site: causal_site(index),
        })?;
        let observed = aperture.observe(HostFileSnapshot::new(identity, bytes)?)?;
        sites.push(observed.site_id);
    }
    Ok((aperture, sites))
}

impl ContentSites {
    /// Observe every content file of `tree`.
    ///
    /// # Errors
    ///
    /// Returns the aperture's error if a file's identity or bytes cannot be
    /// encoded, and the operating system's if it gives no random bytes to
    /// name the aperture with.
    pub(crate) fn observe(tree: &FixtureTree) -> io::Result<Self> {
        Self::observe_files(&tree.content_files())
    }

    /// Observe `files` into a new aperture, giving each a site derived from
    /// its inode.
    ///
    /// # Errors
    ///
    /// As [`Self::observe`].
    pub(crate) fn observe_files(files: &[ContentFile<'_>]) -> io::Result<Self> {
        Self::observe_as(files, new_incarnation()?).map_err(io::Error::other)
    }

    /// [`Self::observe_files`], into an aperture named `incarnation`.
    ///
    /// # Errors
    ///
    /// Returns the aperture's error if a file's identity or bytes cannot be
    /// encoded.
    pub(crate) fn observe_as(
        files: &[ContentFile<'_>],
        incarnation: FileApertureIncarnation,
    ) -> Result<Self, FileApertureError> {
        let identified = files
            .iter()
            .map(|file| {
                let platform_identity = format!("{SITE_IDENTITY_PREFIX}{}", file.ino.0);
                let identity =
                    HostFileIdentity::new(file.path.clone(), Some(platform_identity.into_bytes()))?;
                Ok((identity, file.bytes.to_vec()))
            })
            .collect::<Result<Vec<_>, FileApertureError>>()?;
        let (aperture, sites) = aperture_over(identified, incarnation, SESSION_LIMITS)?;
        Ok(Self {
            aperture: Mutex::new(aperture),
            sites: files.iter().map(|file| file.ino).zip(sites).collect(),
            #[cfg(test)]
            stated_limit: None,
        })
    }

    /// The operation IDs of a mount that saves to this aperture, in sessions
    /// opened now.
    ///
    /// # Errors
    ///
    /// Returns why the aperture opened none.
    pub(crate) fn operation_ids(&self) -> io::Result<OperationIds> {
        let mut aperture = self
            .aperture
            .lock()
            .map_err(|_| io::Error::other(ProjectionError::Poisoned.to_string()))?;
        OperationIds::opened_in(&mut *aperture, SESSION_LIMITS.window).map_err(io::Error::other)
    }

    /// The site of `ino`, if it is a content file.
    pub(crate) fn site(&self, ino: Ino) -> Option<FileSiteId> {
        self.sites.get(&ino).copied()
    }

    /// The current projection of `ino`'s content.
    ///
    /// `None` means `ino` is not a content file. `Some(Err(_))` means it is
    /// one and the aperture cannot give its projection. The caller must
    /// report that as a failure and not serve the file from anywhere else.
    ///
    /// Each call copies the file's bytes, because the reference aperture
    /// returns an owned projection. Fixture files are small.
    ///
    /// The basis it names changes with every save to any file, although this
    /// one was not written. The older basis stays valid then.
    pub(crate) fn projection(
        &self,
        ino: Ino,
    ) -> Option<Result<FileContentProjection, ProjectionError>> {
        let site = self.site(ino)?;
        Some(match self.aperture.lock() {
            Ok(mut aperture) => aperture.projection(site).map_err(ProjectionError::Aperture),
            Err(_) => Err(ProjectionError::Poisoned),
        })
    }

    /// How many decisions the aperture still holds for the mount.
    #[cfg(test)]
    pub(crate) fn remembered_operations(&self) -> Option<usize> {
        let aperture = self.aperture.lock().ok()?;
        Some(aperture.remembered_operations())
    }

    /// Sites that hold `ino` as a content file the aperture never observed,
    /// so its projection fails.
    #[cfg(test)]
    pub(crate) fn with_unobserved_site(ino: Ino) -> Self {
        Self {
            aperture: Mutex::new(InMemoryFileAperture::new(
                MOUNT_SCOPE,
                FileApertureIncarnation::from_bytes([0; 16]),
            )),
            sites: HashMap::from([(ino, FileSiteId::from_bytes([0x5a; 32]))]),
            stated_limit: None,
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;
    use std::error::Error;

    use echo_file_aperture::conformance::{CaseFile, Subject, failures};
    use echo_file_aperture::{
        FileApertureIncarnation, FileCapabilityRef, FileContentDigest, FileContentProjection,
        FileSessionLimits, FileSiteIdentityPosture, InMemoryFileAperture,
    };
    use warp_drive_core::{ContentFile, FixtureTree, Ino, WARP_STATS_INO};

    use super::{ContentSites, aperture_over};
    use crate::staging::NO_GRANT;

    /// The aperture as a mount opens and fills it, under the capability a
    /// mount names.
    struct MountsAperture;

    impl Subject for MountsAperture {
        type Aperture = InMemoryFileAperture;

        fn open(
            &self,
            files: &[CaseFile],
            limits: FileSessionLimits,
        ) -> Result<Self::Aperture, Box<dyn Error>> {
            let files = files
                .iter()
                .map(|file| (file.identity.clone(), file.bytes.clone()));
            let incarnation = FileApertureIncarnation::from_bytes([7; 16]);
            Ok(aperture_over(files, incarnation, limits)?.0)
        }

        fn capability(&self) -> FileCapabilityRef {
            NO_GRANT
        }
    }

    /// Echo's own cases for its contract, at the commit this repository pins,
    /// over an aperture the mount's code opened.
    #[test]
    fn the_mounts_aperture_passes_every_case_of_echos_contract() {
        assert_eq!(failures(&MountsAperture), []);
    }

    /// The sites of `tree`'s content files, or `None` if observing failed —
    /// lets a test fail on an ordinary assertion instead of a banned
    /// `unwrap`/`expect`/`panic!`.
    fn observed(tree: &FixtureTree) -> Option<ContentSites> {
        ContentSites::observe(tree).ok()
    }

    /// The projection of `ino`, or `None` if there are no sites, `ino` has
    /// no site, or the aperture cannot give the projection.
    fn projected(sites: Option<&ContentSites>, ino: Ino) -> Option<FileContentProjection> {
        sites?.projection(ino)?.ok()
    }

    #[test]
    fn each_content_file_has_a_projection_holding_its_bytes() {
        let tree = FixtureTree::new();
        let sites = observed(&tree);
        let files = tree.content_files();

        assert_eq!(files.len(), 4);
        for file in files {
            let projection = projected(sites.as_ref(), file.ino);
            assert_eq!(
                projection.as_ref().map(|found| found.bytes.as_slice()),
                Some(file.bytes),
                "bytes of inode {}",
                file.ino.0
            );
            assert_eq!(
                projection.as_ref().map(|found| found.byte_len),
                Some(file.bytes.len() as u64)
            );
            assert_eq!(
                projection.as_ref().map(|found| found.content_digest),
                Some(FileContentDigest::for_bytes(file.bytes))
            );
            assert_eq!(
                projection.map(|found| found.site_identity_posture),
                Some(FileSiteIdentityPosture::PlatformStable)
            );
        }
    }

    #[test]
    fn no_two_content_files_share_a_site_or_a_basis() {
        let tree = FixtureTree::new();
        let sites = observed(&tree);
        let inos: Vec<Ino> = tree.content_files().iter().map(|file| file.ino).collect();

        let site_ids: HashSet<_> = inos
            .iter()
            .filter_map(|ino| sites.as_ref()?.site(*ino))
            .collect();
        let bases: HashSet<_> = inos
            .iter()
            .filter_map(|ino| Some(projected(sites.as_ref(), *ino)?.basis))
            .collect();

        assert_eq!(inos.len(), 4);
        assert_eq!(site_ids.len(), inos.len());
        assert_eq!(bases.len(), inos.len());
    }

    /// A directory, a symbolic link and the mount's diagnostics hold no
    /// content, so none has a site.
    #[test]
    fn a_directory_a_symlink_and_a_diagnostic_file_have_no_site() {
        let tree = FixtureTree::new();
        let sites = observed(&tree);

        assert!(sites.is_some());
        for ino in [Ino(1), Ino(4), Ino(9), Ino(11), Ino(12), WARP_STATS_INO] {
            let site = sites.as_ref().and_then(|sites| sites.site(ino));
            let projection = sites.as_ref().and_then(|sites| sites.projection(ino));
            assert_eq!(site, None, "site of inode {}", ino.0);
            assert_eq!(projection, None, "projection of inode {}", ino.0);
        }
    }

    #[test]
    fn an_empty_content_file_has_a_site_and_an_empty_projection() {
        let files = [ContentFile {
            ino: Ino(40),
            path: b"/empty.txt".to_vec(),
            bytes: b"",
        }];

        let sites = ContentSites::observe_files(&files).ok();

        let projection = projected(sites.as_ref(), Ino(40));
        assert!(
            sites
                .as_ref()
                .and_then(|sites| sites.site(Ino(40)))
                .is_some()
        );
        assert_eq!(
            projection.as_ref().map(|found| found.bytes.as_slice()),
            Some(b"".as_slice())
        );
        assert_eq!(projection.map(|found| found.byte_len), Some(0));
    }

    /// The site comes from the inode the mount assigned, not from the path:
    /// two files with one path are two sites, and neither's bytes reach the
    /// other.
    #[test]
    fn two_files_with_one_path_and_different_inodes_are_different_sites() {
        let files = [
            ContentFile {
                ino: Ino(40),
                path: b"/same.txt".to_vec(),
                bytes: b"first",
            },
            ContentFile {
                ino: Ino(41),
                path: b"/same.txt".to_vec(),
                bytes: b"second",
            },
        ];

        let sites = ContentSites::observe_files(&files).ok();

        let site = |ino| sites.as_ref().and_then(|sites| sites.site(ino));
        let bytes = |ino| projected(sites.as_ref(), ino).map(|found| found.bytes);
        assert!(site(Ino(40)).is_some());
        assert_ne!(site(Ino(40)), site(Ino(41)));
        assert_eq!(bytes(Ino(40)), Some(b"first".to_vec()));
        assert_eq!(bytes(Ino(41)), Some(b"second".to_vec()));
    }

    /// A site the mount holds and the aperture never observed is a failure
    /// the caller can see. It is not the same answer as "not a content file".
    #[test]
    fn a_held_site_the_aperture_never_observed_reports_an_error_not_absence() {
        let sites = ContentSites::with_unobserved_site(Ino(40));

        assert!(matches!(sites.projection(Ino(40)), Some(Err(_))));
        assert!(sites.projection(Ino(41)).is_none());
    }
}
