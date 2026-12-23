// SPDX-License-Identifier: Apache-2.0
// © James Ross Ω FLYING•ROBOTS <https://github.com/flyingrobots>

//! Operation IDs — the identity a mount gives each save it proposes, and
//! what it tells the aperture it is finished with.
//!
//! Echo names an operation by a session the aperture issued and a number the
//! caller gives. A mount that saves opens one session when it starts and
//! numbers every save of every handle in it. Nothing opens it again: the
//! next mount has another aperture, with an incarnation of its own.
//!
//! The aperture keeps the decision of each operation until the mount
//! acknowledges it, and an acknowledgement covers every lower number too. So
//! the mount acknowledges up to the first operation it is not finished with,
//! and no further. It is finished with one that was decided, once a refusal
//! has its recovery record. It is never finished with one that got no
//! decision, whether its outcome is unknown or it was turned away.
//!
//! The session has a window. A mount that holds an unfinished operation for
//! long enough reaches its end, and then has no number to give. The save that
//! asked is not made, and its bytes stay where they are. A number is never
//! given and then left unproposed, because the aperture takes no
//! acknowledgement past a number it did not decide.
//!
//! A change that was never proposed gets a name for its recovery record. That
//! is a number in a second session, in which nothing is ever proposed.
//!
//! **Layer:** platform (no FUSE types).

use std::collections::BTreeSet;
use std::io::{self, Read};
use std::num::NonZeroU64;
use std::sync::{Mutex, MutexGuard, PoisonError};

use echo_file_aperture::{
    FileAperture, FileApertureIncarnation, FileOperationId, FileSessionError, FileSessionId,
};

/// Where the operating system gives out random bytes.
const RANDOM_SOURCE: &str = "/dev/urandom";

/// The name of a new aperture's life, drawn from the operating system.
///
/// An aperture without storage cannot remember the sessions an earlier one
/// issued, so whoever builds it has to give it a name no other ever had. Two
/// of these are equal only by a collision of 128 random bits.
///
/// # Errors
///
/// Returns the error when the random source cannot be read. A mount that
/// cannot name its aperture apart from another's must not start.
pub(crate) fn new_incarnation() -> io::Result<FileApertureIncarnation> {
    let mut name = [0; 16];
    std::fs::File::open(RANDOM_SOURCE)?.read_exact(&mut name)?;
    Ok(FileApertureIncarnation::from_bytes(name))
}

/// Why there is no operation to propose a save as.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum NoOperation {
    /// The session's window is full: the mount is not finished with an
    /// operation too far back.
    WindowFull,
    /// Every number has been given.
    UsedUp,
}

/// The operation IDs of one mount.
#[derive(Debug)]
pub(crate) struct OperationIds {
    /// The session every save is numbered in.
    saves: FileSessionId,
    /// The session that names changes that were never proposed.
    unsubmitted: FileSessionId,
    /// How far past the last acknowledged number the aperture takes one.
    window: NonZeroU64,
    given: Mutex<Given>,
}

/// The numbers a mount has given.
#[derive(Debug, Default)]
struct Given {
    /// The last number of a save. Zero is none.
    saves: u64,
    /// The saves the mount is not finished with.
    unfinished: BTreeSet<u64>,
    /// The last number of a change that was never proposed.
    unsubmitted: u64,
}

impl Given {
    /// The last number of a save such that the mount is finished with it and
    /// with every one before it.
    fn finished_through(&self) -> u64 {
        self.unfinished.first().map_or(self.saves, |first| {
            // Numbers count from one.
            first.saturating_sub(1)
        })
    }
}

/// The number after `last`, if there is one.
fn after(last: u64) -> Option<NonZeroU64> {
    last.checked_add(1).and_then(NonZeroU64::new)
}

impl OperationIds {
    /// The IDs of a mount, in two sessions opened in `aperture` now, whose
    /// sessions have a window of `window`.
    ///
    /// The session of the saves is confirmed, so it is the mount's until it
    /// ends. The other is not. Nothing is lost if it gives way to another,
    /// because its identity is not issued twice and nothing is proposed in it.
    ///
    /// # Errors
    ///
    /// Returns the aperture's error when it opens no session.
    pub(crate) fn opened_in(
        aperture: &mut impl FileAperture,
        window: NonZeroU64,
    ) -> Result<Self, FileSessionError> {
        let saves = aperture.open_session()?;
        aperture.confirm_session(saves)?;
        let unsubmitted = aperture.open_session()?;
        Ok(Self::numbered_in(saves, unsubmitted, window))
    }

    /// The IDs in sessions that are open, from the first of each.
    pub(crate) fn numbered_in(
        saves: FileSessionId,
        unsubmitted: FileSessionId,
        window: NonZeroU64,
    ) -> Self {
        Self {
            saves,
            unsubmitted,
            window,
            given: Mutex::default(),
        }
    }

    /// The IDs of a mount that has given every one.
    #[cfg(test)]
    pub(crate) fn used_up() -> Self {
        let session = FileSessionId::from_parts(FileApertureIncarnation::from_bytes([0; 16]), 0);
        let ids = Self::numbered_in(session, session, NonZeroU64::MIN);
        *ids.given() = Given {
            saves: u64::MAX,
            unfinished: BTreeSet::new(),
            unsubmitted: u64::MAX,
        };
        ids
    }

    /// What was given. A panic in here leaves at most a number that is
    /// unfinished and was not given, which holds acknowledgement back.
    fn given(&self) -> MutexGuard<'_, Given> {
        self.given.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// An ID never given before, for a save that is proposed now. The mount
    /// is not finished with it until [`Self::finish`].
    ///
    /// # Errors
    ///
    /// Returns why there is none. Nothing was given then.
    pub(crate) fn issue(&self) -> Result<FileOperationId, NoOperation> {
        let mut given = self.given();
        let number = after(given.saves).ok_or(NoOperation::UsedUp)?;
        if number.get() - given.finished_through() > self.window.get() {
            return Err(NoOperation::WindowFull);
        }
        given.unfinished.insert(number.get());
        given.saves = number.get();
        drop(given);
        Ok(FileOperationId::new(self.saves, number))
    }

    /// The mount has written down everything it needs of the answer
    /// `operation` got, and will not ask about it again.
    pub(crate) fn finish(&self, operation: FileOperationId) {
        if operation.session() == self.saves {
            self.given().unfinished.remove(&operation.number().get());
        }
    }

    /// What the next proposal acknowledges: the mount is finished with every
    /// save up to this number.
    pub(crate) fn finished_through(&self) -> u64 {
        self.given().finished_through()
    }

    /// A name never given before, for a change that was never proposed. No
    /// proposal carries it. `None` when there is none left.
    pub(crate) fn name_unsubmitted(&self) -> Option<FileOperationId> {
        let mut given = self.given();
        let number = after(given.unsubmitted)?;
        given.unsubmitted = number.get();
        drop(given);
        Some(FileOperationId::new(self.unsubmitted, number))
    }
}

#[cfg(test)]
mod tests {
    use std::num::NonZeroU64;

    use echo_file_aperture::{
        FileApertureIncarnation, FileBindingScope, FileOperationId, FileSessionId,
        InMemoryFileAperture,
    };

    use super::{NoOperation, OperationIds, new_incarnation};

    const fn session(ordinal: u64) -> FileSessionId {
        FileSessionId::from_parts(FileApertureIncarnation::from_bytes([7; 16]), ordinal)
    }

    /// The IDs of a mount whose session has a window of `window`.
    fn ids(window: u64) -> OperationIds {
        let window = NonZeroU64::MIN.saturating_add(window - 1);
        OperationIds::numbered_in(session(0), session(1), window)
    }

    #[test]
    fn one_mount_never_issues_an_id_twice_and_counts_in_its_session() {
        let ids = ids(64);
        let (first, second) = (ids.issue(), ids.issue());

        assert!(first.is_ok());
        assert_ne!(first, second);
        assert_eq!(
            second.map(|id| (id.session(), id.number().get())),
            Ok((session(0), 2))
        );
    }

    /// Two mounts each start their numbers at one, so only the session keeps
    /// their first IDs apart. Neither session is one an earlier mount had.
    #[test]
    fn the_first_ids_of_two_mounts_differ() {
        let first_of_a_mount = || {
            let scope = FileBindingScope::from_bytes([1; 32]);
            let mut aperture = InMemoryFileAperture::new(scope, new_incarnation().ok()?);
            let ids = OperationIds::opened_in(&mut aperture, NonZeroU64::MIN).ok()?;
            ids.issue().ok()
        };
        let (one, other) = (first_of_a_mount(), first_of_a_mount());

        assert!(one.is_some() && other.is_some());
        assert_ne!(
            one.map(|id| id.session().incarnation()),
            other.map(|id| id.session().incarnation())
        );
    }

    #[test]
    fn a_mount_that_has_issued_every_id_issues_no_more() {
        let ids = ids(64);
        ids.given().saves = u64::MAX - 1;

        assert!(ids.issue().is_ok());
        assert_eq!(ids.issue(), Err(NoOperation::UsedUp));
        assert_eq!(ids.issue(), Err(NoOperation::UsedUp));
        assert_eq!(OperationIds::used_up().name_unsubmitted(), None);
    }

    /// Operations finish in any order. What is acknowledged stops short of
    /// the first that has not, and catches up when it does.
    #[test]
    fn nothing_is_acknowledged_past_an_unfinished_operation() {
        let ids = ids(64);
        assert_eq!(ids.finished_through(), 0);
        let issued: Vec<FileOperationId> = (0..4).filter_map(|_| ids.issue().ok()).collect();
        assert_eq!(issued.len(), 4);
        let [first, second, third, _] = issued[..] else {
            return;
        };
        assert_eq!(ids.finished_through(), 0);

        ids.finish(third);
        assert_eq!(ids.finished_through(), 0);
        ids.finish(first);
        assert_eq!(ids.finished_through(), 1);
        ids.finish(second);
        assert_eq!(ids.finished_through(), 3, "the fourth is unfinished");
    }

    /// A full window gives nothing, so no number is left unproposed, and the
    /// next one follows the last once there is room.
    #[test]
    fn a_full_window_gives_no_id_until_the_oldest_is_finished() {
        let ids = ids(2);
        let (first, second) = (ids.issue(), ids.issue());
        assert!(first.is_ok() && second.is_ok());
        let (Ok(first), Ok(second)) = (first, second) else {
            return;
        };

        ids.finish(second);
        assert_eq!(ids.issue(), Err(NoOperation::WindowFull));
        assert_eq!(ids.issue(), Err(NoOperation::WindowFull));

        ids.finish(first);
        assert_eq!(ids.issue().map(|id| id.number().get()), Ok(3));
    }

    /// The name of a change that was never proposed takes no number from the
    /// saves. The aperture would never be able to forget past it.
    #[test]
    fn naming_an_unsubmitted_change_leaves_the_saves_as_they_were() {
        let ids = ids(1);
        let (one, other) = (ids.name_unsubmitted(), ids.name_unsubmitted());

        assert!(one.is_some());
        assert_ne!(one, other);
        assert_eq!(one.map(|name| name.session()), Some(session(1)));
        assert_eq!(ids.finished_through(), 0);
        assert_eq!(ids.issue().map(|id| id.number().get()), Ok(1));
        if let Some(name) = one {
            ids.finish(name);
        }
        assert_eq!(ids.finished_through(), 0, "a name is not a save");
    }
}
