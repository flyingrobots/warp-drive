// SPDX-License-Identifier: Apache-2.0
// © James Ross Ω FLYING•ROBOTS <https://github.com/flyingrobots>

//! Write sessions — what a mount that stages writes holds for each `open()`
//! for writing.
//!
//! A session belongs to one open file. The descriptors duplicated from one
//! `open()` share it, because they share the file handle the mount gave that
//! `open()`, and every `open()` gets a session of its own. A session keeps
//! the reading its `open()` took, with the file site and the basis in it,
//! the bytes the handle holds, and how far those bytes are from being saved.
//!
//! On a mount that saves, [`WriteSession::save`] proposes what is staged to
//! a [`Propose`], and the decision moves the session to its next state. On a
//! mount that only stages, nothing calls it. A session ends when its handle
//! is released. What it held unsaved is discarded on a mount that only
//! stages, and kept as `recovering.rs` says on one that saves.
//! `docs/design/echo-file-aperture-write-path.md` has the states and what
//! moves a session between them.
//!
//! [`Sessions`] holds every session of a mount behind one lock, so the
//! callbacks on one session are applied one at a time, a proposal never
//! holds part of a write, and neither does what a reader of a session sees.
//!
//! **Layer:** platform (no FUSE types; depends on Echo's `echo-file-aperture`
//! contract for the reading a session keeps and the proposal it makes).

use std::collections::HashMap;
use std::ops::Range;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

use echo_file_aperture::{
    FileApertureError, FileBasisToken, FileCapabilityRef, FileContentDecision,
    FileContentIntentReceipt, FileContentProjection, FileContentProposal, FileObstructionReason,
    FileOperationId, FileProposalError, FileSiteId,
};

use crate::operations::{NoOperation, OperationIds};
use crate::receipt::{Attempt, Unanswered};
use crate::recovering::Safekeeping;

/// The most bytes one write session holds: 16 MiB.
///
/// A write request or a truncation that would pass it is refused and stages
/// nothing, and a file saved with more bytes than this gets no session
/// unless its `open()` truncates it. The kernel splits a large `write()`
/// into several requests, so a `write()` that crosses the limit can be a
/// short write: the requests before the refused one stay staged.
/// `docs/topics/fuse-method-surface/README.md` documents the number.
pub(crate) const SESSION_BYTE_LIMIT: u64 = 16 * 1024 * 1024;

/// The first file handle a session is given. Zero is the handle of every
/// open that has no session, so it never names one.
const FIRST_HANDLE: u64 = 1;

/// The capability every proposal names.
///
/// The contract has each request name the authority it is made under. The
/// in-memory reference holds no policy and enforces nothing by it, and no
/// one has granted this mount anything, so the mount sends one fixed value
/// that names no grant. A runtime that enforces capabilities has to be given
/// a real one.
pub(crate) const NO_GRANT: FileCapabilityRef = FileCapabilityRef::from_bytes([0; 32]);

/// Where a write goes in what a session holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Placement {
    /// At this offset from the start.
    At(u64),
    /// At the end of what the session holds, for a write on an `O_APPEND`
    /// open. The offset the kernel sends for such a write is the end of the
    /// file as the kernel last heard it, which is not the session's.
    End,
}

/// Why a session staged nothing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum StageError {
    /// The change would leave the session holding more than
    /// [`SESSION_BYTE_LIMIT`] bytes.
    PastLimit,
    /// A save of the session was obstructed for a stale basis, so nothing it
    /// staged could ever be saved.
    Stale,
    /// The outcome of a save of the session is not known. Until it is, the
    /// session has to hold exactly what it proposed.
    Undecided,
}

/// Why a session is not saved.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SaveError {
    /// The save was obstructed for a stale basis: the file was changed after
    /// this session read it. The session is finished.
    Stale,
    /// The save was obstructed for another reason. The session keeps what it
    /// staged.
    Refused(FileObstructionReason),
    /// The aperture holds no content this long in one file. Nothing was
    /// decided, and the session keeps what it staged.
    TooLarge,
    /// The mount has too many operations it is not finished with, so this
    /// save was not proposed. The session keeps what it staged, and the same
    /// call can save it once there is room.
    WindowFull,
    /// There is no decision to report. Either none was asked for, or what
    /// was asked got no answer that says whether the save happened.
    Undecided,
}

/// Where a session sends a proposal: Echo's file aperture, or a stand-in
/// that a test controls.
pub(crate) trait Propose {
    /// The most bytes the aperture holds in one file, or `None` when it has
    /// no limit of its own.
    ///
    /// Echo's contract names a limit only in the error for content past it,
    /// and that error leaves the number of the operation undecided for good.
    /// So whoever connects an aperture has to say its limit here.
    fn content_limit(&self) -> Option<u64>;

    /// Ask for a decision on `proposal`, which is `attempt` at its operation.
    ///
    /// # Errors
    ///
    /// Returns an error when the proposal got no decision. A refusal is a
    /// decision, and arrives in the receipt.
    fn propose(
        &self,
        attempt: Attempt,
        proposal: FileContentProposal,
    ) -> Result<FileContentIntentReceipt, Unanswered>;
}

/// How far what a session holds is from being saved.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum State {
    /// Nothing is staged that a decision has not settled.
    Clean,
    /// A change is staged and was never proposed.
    Staged,
    /// What is staged was obstructed, for a reason that is not a stale
    /// basis, and nothing was staged since.
    Refused(FileObstructionReason),
    /// What is staged is longer than the aperture holds in one file. A save
    /// of it was asked for, and nothing was staged since.
    TooLarge,
    /// What is staged was proposed under this ID and got no decision.
    Uncertain(FileOperationId),
    /// The retry of an uncertain proposal was obstructed. That does not say
    /// what became of the first submission, so the outcome stays unknown.
    Unresolved {
        operation: FileOperationId,
        retry_answered: FileObstructionReason,
    },
    /// A proposal was obstructed for a stale basis.
    Stale,
}

/// What one `open()` for writing holds.
#[derive(Debug)]
pub(crate) struct WriteSession {
    /// What the file held when the session last knew: at its `open()`, or
    /// at its last save.
    reading: Arc<FileContentProjection>,
    bytes: Vec<u8>,
    state: State,
    /// What the mount holds so that nothing staged here is lost.
    pub(crate) keeping: Safekeeping,
}

impl WriteSession {
    /// The session of an `open()` that read `projection`. It holds the
    /// projection's bytes, and nothing is staged on it.
    ///
    /// # Errors
    ///
    /// Returns [`StageError::PastLimit`] when the file is saved with more
    /// than [`SESSION_BYTE_LIMIT`] bytes, so that no session ever holds more
    /// than the limit. Such a file can still be opened with `O_TRUNC`, which
    /// starts from [`Self::truncated`].
    pub(crate) fn clean(
        projection: impl Into<Arc<FileContentProjection>>,
    ) -> Result<Self, StageError> {
        let reading = projection.into();
        let length = u64::try_from(reading.bytes.len()).map_err(|_| StageError::PastLimit)?;
        if length > SESSION_BYTE_LIMIT {
            return Err(StageError::PastLimit);
        }
        Ok(Self {
            bytes: reading.bytes.clone(),
            reading,
            state: State::Clean,
            keeping: Safekeeping::default(),
        })
    }

    /// The session of an `open()` with `O_TRUNC` that read `projection`. It
    /// is staged from the start and holds no bytes, on the basis that
    /// `open()` read.
    pub(crate) fn truncated(projection: impl Into<Arc<FileContentProjection>>) -> Self {
        Self {
            reading: projection.into(),
            bytes: Vec::new(),
            state: State::Staged,
            keeping: Safekeeping::default(),
        }
    }

    /// Everything the session holds. A clean session that holds no bytes is
    /// left in its place.
    fn taken(&mut self) -> Self {
        let left = Self {
            reading: Arc::clone(&self.reading),
            bytes: Vec::new(),
            state: State::Clean,
            keeping: Safekeeping::default(),
        };
        std::mem::replace(self, left)
    }

    /// The site of the file this session's `open()` opened.
    pub(crate) fn site(&self) -> FileSiteId {
        self.reading.site_id
    }

    /// The basis this session's next proposal is made on: the one its
    /// `open()` read, or the one its last save returned. Nothing staged
    /// changes it, and nothing another writer does.
    pub(crate) fn basis(&self) -> FileBasisToken {
        self.reading.basis
    }

    /// The reading [`Self::basis`] belongs to.
    pub(crate) const fn reading(&self) -> &Arc<FileContentProjection> {
        &self.reading
    }

    /// The bytes the handle holds.
    pub(crate) fn bytes(&self) -> &[u8] {
        &self.bytes
    }

    /// How many bytes the handle holds.
    pub(crate) fn byte_len(&self) -> u64 {
        u64::try_from(self.bytes.len()).unwrap_or(u64::MAX)
    }

    /// Whether the session holds a change that is not known to be saved.
    pub(crate) const fn is_staged(&self) -> bool {
        !matches!(self.state, State::Clean)
    }

    /// The operation whose outcome is not known, when the session has one,
    /// and the obstruction its retry was answered with, if it was.
    pub(crate) const fn unknown_outcome(
        &self,
    ) -> Option<(FileOperationId, Option<FileObstructionReason>)> {
        match self.state {
            State::Uncertain(operation) => Some((operation, None)),
            State::Unresolved {
                operation,
                retry_answered,
            } => Some((operation, Some(retry_answered))),
            State::Clean | State::Staged | State::Refused(_) | State::TooLarge | State::Stale => {
                None
            }
        }
    }

    /// Whether the session may take a change.
    ///
    /// # Errors
    ///
    /// Returns [`StageError::Stale`] for a finished session, and
    /// [`StageError::Undecided`] for one whose last save has no known
    /// outcome.
    pub(crate) const fn takes_changes(&self) -> Result<(), StageError> {
        match self.state {
            State::Clean | State::Staged | State::Refused(_) | State::TooLarge => Ok(()),
            State::Stale => Err(StageError::Stale),
            State::Uncertain(_) | State::Unresolved { .. } => Err(StageError::Undecided),
        }
    }

    /// Stage a `write()` of `data` at `placement`.
    ///
    /// A gap between the end of what the session holds and the write is
    /// filled with zero bytes. A write of no bytes changes nothing and
    /// stages nothing.
    ///
    /// # Errors
    ///
    /// Returns [`StageError::PastLimit`] when the write would end past
    /// [`SESSION_BYTE_LIMIT`], and the other errors when the session takes
    /// no change. The session is then exactly as it was.
    pub(crate) fn write(&mut self, placement: Placement, data: &[u8]) -> Result<(), StageError> {
        self.takes_changes()?;
        if data.is_empty() {
            return Ok(());
        }
        let start = match placement {
            Placement::At(offset) => offset,
            Placement::End => self.byte_len(),
        };
        let range = range_within_limit(start, data.len())?;
        if self.bytes.len() < range.end {
            self.bytes.resize(range.end, 0);
        }
        self.bytes[range].copy_from_slice(data);
        self.state = State::Staged;
        Ok(())
    }

    /// Stage a truncation to `length` bytes. A longer length is filled with
    /// zero bytes. The session is staged even when `length` is what it
    /// already held.
    ///
    /// # Errors
    ///
    /// Returns [`StageError::PastLimit`] when `length` is more than
    /// [`SESSION_BYTE_LIMIT`], and the other errors when the session takes
    /// no change. The session is then exactly as it was.
    pub(crate) fn truncate(&mut self, length: u64) -> Result<(), StageError> {
        self.takes_changes()?;
        if length > SESSION_BYTE_LIMIT {
            return Err(StageError::PastLimit);
        }
        let length = usize::try_from(length).map_err(|_| StageError::PastLimit)?;
        self.bytes.resize(length, 0);
        self.state = State::Staged;
        Ok(())
    }

    /// Whether everything the session holds is saved, without asking for a
    /// decision.
    ///
    /// # Errors
    ///
    /// Returns the answer the last save got when it was not a success, and
    /// [`SaveError::Undecided`] for a change that was never proposed.
    pub(crate) const fn saved(&self) -> Result<(), SaveError> {
        match self.state {
            State::Clean => Ok(()),
            State::Stale => Err(SaveError::Stale),
            State::Refused(reason) => Err(SaveError::Refused(reason)),
            State::TooLarge => Err(SaveError::TooLarge),
            State::Staged | State::Uncertain(_) | State::Unresolved { .. } => {
                Err(SaveError::Undecided)
            }
        }
    }

    /// Save what the session holds: propose it to `aperture` when it is
    /// staged and has no decision, and otherwise give the answer it already
    /// has.
    ///
    /// A first submission takes its ID from `ids`. A submission that got no
    /// decision is retried under the ID it had, and since the session took
    /// no change in between, with the same site, basis and bytes.
    ///
    /// This finishes no operation in `ids`. A refusal is not finished with
    /// before its recovery record exists, and that is made after this.
    ///
    /// # Errors
    ///
    /// Returns [`SaveError::Stale`] when the session is finished,
    /// [`SaveError::Refused`] when a first submission was obstructed for
    /// another reason, [`SaveError::TooLarge`] when the content is longer than
    /// the aperture holds, [`SaveError::WindowFull`] when nothing was proposed
    /// because `ids` has no room, and [`SaveError::Undecided`] when there is
    /// no decision to report. That includes a retry that was obstructed for
    /// any reason. The answer does not say whether it repeats what became of
    /// the first submission or is an obstruction met while asking about it,
    /// and only the first of these would settle the operation.
    pub(crate) fn save(
        &mut self,
        ids: &OperationIds,
        aperture: &impl Propose,
    ) -> Result<(), SaveError> {
        match self.state {
            State::Staged => {
                // Before a number is given: the aperture would never decide
                // it, and nothing could be acknowledged past it.
                if aperture
                    .content_limit()
                    .is_some_and(|limit| self.byte_len() > limit)
                {
                    self.state = State::TooLarge;
                    return Err(SaveError::TooLarge);
                }
                let operation = ids.issue().map_err(|none| match none {
                    NoOperation::WindowFull => SaveError::WindowFull,
                    NoOperation::UsedUp => SaveError::Undecided,
                })?;
                let decision = self.submit(operation, Attempt::First, ids, aperture)?;
                match decision {
                    FileContentDecision::Committed { projection }
                    | FileContentDecision::Unchanged { projection } => self.settle(projection),
                    FileContentDecision::Obstructed {
                        reason: FileObstructionReason::StaleBasis,
                    } => self.state = State::Stale,
                    FileContentDecision::Obstructed { reason } => {
                        self.state = State::Refused(reason);
                    }
                }
            }
            State::Uncertain(operation) => {
                let decision = self.submit(operation, Attempt::Retry, ids, aperture)?;
                match decision {
                    FileContentDecision::Committed { projection }
                    | FileContentDecision::Unchanged { projection } => self.settle(projection),
                    FileContentDecision::Obstructed { reason } => {
                        self.state = State::Unresolved {
                            operation,
                            retry_answered: reason,
                        };
                    }
                }
            }
            State::Clean
            | State::Refused(_)
            | State::TooLarge
            | State::Unresolved { .. }
            | State::Stale => {}
        }
        self.saved()
    }

    /// Send what the session holds to `aperture` as `operation`, and give
    /// the decision. The session is uncertain until there is one. The
    /// proposal acknowledges what `ids` is finished with.
    ///
    /// # Errors
    ///
    /// Returns [`SaveError::TooLarge`] when a first submission was longer than
    /// the aperture holds although [`Propose::content_limit`] did not say so.
    /// It is certain that nothing was saved, and a shorter change can be. The
    /// operation is never finished with, because it was never decided, so an
    /// aperture whose limit is stated wrongly uses up the window.
    ///
    /// Returns [`SaveError::Undecided`] when there is no decision otherwise. The
    /// session stays uncertain, whatever the error says: one that claims
    /// nothing was submitted means the mount broke a rule of the contract,
    /// and a mount that did that should not take more work on this handle.
    /// An aperture that says it does not know the outcome is not saying that
    /// it refused. The operation is asked about again under its own ID, which
    /// an aperture never decides a second time.
    fn submit(
        &mut self,
        operation: FileOperationId,
        attempt: Attempt,
        ids: &OperationIds,
        aperture: &impl Propose,
    ) -> Result<FileContentDecision, SaveError> {
        self.state = State::Uncertain(operation);
        FileContentProposal::new(
            operation,
            NO_GRANT,
            self.site(),
            self.basis(),
            self.bytes.clone(),
        )
        .map_err(|error| Unanswered {
            error: FileProposalError::MalformedRequest(error),
            sent: false,
        })
        .and_then(|proposal| {
            aperture.propose(attempt, proposal.acknowledging(ids.finished_through()))
        })
        .map(|receipt| receipt.decision)
        .map_err(|Unanswered { error, sent }| {
            tracing::error!(%operation, %error, sent, "a proposal got no decision");
            match (attempt, error) {
                (
                    Attempt::First,
                    FileProposalError::MalformedRequest(FileApertureError::ContentTooLarge {
                        ..
                    }),
                ) => {
                    self.state = State::TooLarge;
                    SaveError::TooLarge
                }
                _ => SaveError::Undecided,
            }
        })
    }

    /// Continue from `projection`, which a save returned.
    fn settle(&mut self, projection: FileContentProjection) {
        self.bytes.clone_from(&projection.bytes);
        self.reading = Arc::new(projection);
        self.state = State::Clean;
    }
}

/// The bytes a write of `length` bytes at `start` covers.
///
/// # Errors
///
/// Returns [`StageError::PastLimit`] when the write would end past
/// [`SESSION_BYTE_LIMIT`], or at an offset that cannot be represented.
fn range_within_limit(start: u64, length: usize) -> Result<Range<usize>, StageError> {
    let length = u64::try_from(length).map_err(|_| StageError::PastLimit)?;
    let end = start
        .checked_add(length)
        .filter(|end| *end <= SESSION_BYTE_LIMIT)
        .ok_or(StageError::PastLimit)?;
    let start = usize::try_from(start).map_err(|_| StageError::PastLimit)?;
    let end = usize::try_from(end).map_err(|_| StageError::PastLimit)?;
    Ok(start..end)
}

/// The session table cannot be used: a thread panicked while it held the
/// table, or the mount has given out every handle number.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Unavailable;

/// The write sessions of one mount, each under the file handle its `open()`
/// was given.
///
/// Each session has a lock of its own, and the table's is held only to find
/// one. So this table makes a call on one handle wait for that handle's save
/// and for no other's. A mount serves one call at a time today, and its
/// in-memory aperture has one lock, so the calls of a mount still wait for
/// each other.
#[derive(Debug)]
pub(crate) struct Sessions {
    table: Mutex<Table>,
    /// Set when a thread panicked inside a session.
    broken: AtomicBool,
}

/// Marks the sessions of a mount broken when a thread unwinds through it.
struct BreaksOnPanic<'a>(&'a AtomicBool);

impl Drop for BreaksOnPanic<'_> {
    fn drop(&mut self) {
        if std::thread::panicking() {
            self.0.store(true, Ordering::SeqCst);
        }
    }
}

/// What the lock of [`Sessions`] guards.
#[derive(Debug)]
struct Table {
    next_handle: u64,
    open: HashMap<u64, Arc<Mutex<WriteSession>>>,
}

impl Sessions {
    /// A table with no session in it.
    pub(crate) fn new() -> Self {
        Self::starting_at(FIRST_HANDLE)
    }

    /// A table with no session in it, whose first handle is `next_handle`.
    fn starting_at(next_handle: u64) -> Self {
        Self {
            table: Mutex::new(Table {
                next_handle,
                open: HashMap::new(),
            }),
            broken: AtomicBool::new(false),
        }
    }

    /// The table, locked.
    ///
    /// # Errors
    ///
    /// Returns [`Unavailable`] when a thread panicked while it held the
    /// table or a session. A session may then hold part of a write, so none
    /// is served.
    fn lock(&self) -> Result<MutexGuard<'_, Table>, Unavailable> {
        if self.broken.load(Ordering::SeqCst) {
            return Err(Unavailable);
        }
        self.table.lock().map_err(|_| Unavailable)
    }

    /// Keep `session` and give the file handle that names it from now on.
    /// The handle is never zero and never one this table gave before.
    ///
    /// # Errors
    ///
    /// Returns [`Unavailable`] when the table cannot be used.
    pub(crate) fn open(&self, session: WriteSession) -> Result<u64, Unavailable> {
        let mut table = self.lock()?;
        let handle = table.next_handle;
        table.next_handle = handle.checked_add(1).ok_or(Unavailable)?;
        table.open.insert(handle, Arc::new(Mutex::new(session)));
        Ok(handle)
    }

    /// Apply `apply` to the session `handle` names, with that session locked
    /// for the whole of it and the table not. `None` means `handle` names no session.
    ///
    /// # Errors
    ///
    /// Returns [`Unavailable`] when the table cannot be used.
    pub(crate) fn with<R>(
        &self,
        handle: u64,
        apply: impl FnOnce(&mut WriteSession) -> R,
    ) -> Result<Option<R>, Unavailable> {
        // The table's lock is given back at the end of this statement.
        let found = self.lock()?.open.get(&handle).map(Arc::clone);
        let Some(session) = found else {
            return Ok(None);
        };
        let _breaks = BreaksOnPanic(&self.broken);
        let mut session = session.lock().map_err(|_| Unavailable)?;
        Ok(Some(apply(&mut session)))
    }

    /// Forget the session `handle` names and give it back, with whatever it
    /// held. `None` means `handle` named no session. This waits for a
    /// call that is still inside the session. The kernel sends `release` after
    /// every other call of an open, so there is normally none.
    ///
    /// # Errors
    ///
    /// Returns [`Unavailable`] when the table cannot be used.
    pub(crate) fn close(&self, handle: u64) -> Result<Option<WriteSession>, Unavailable> {
        // The table's lock is given back at the end of this statement.
        let found = self.lock()?.open.remove(&handle);
        found
            .map(|session| match Arc::try_unwrap(session) {
                Ok(alone) => alone.into_inner().map_err(|_| Unavailable),
                Err(shared) => shared
                    .lock()
                    .map(|mut session| session.taken())
                    .map_err(|_| Unavailable),
            })
            .transpose()
    }
}

#[cfg(test)]
#[path = "staging_save_tests.rs"]
mod save_tests;

#[cfg(test)]
mod tests {
    use echo_file_aperture::FileContentProjection;
    use warp_drive_core::{ContentFile, Ino};

    use super::{Placement, SESSION_BYTE_LIMIT, Sessions, StageError, Unavailable, WriteSession};
    use crate::sites::ContentSites;

    /// The limit as a length in memory.
    const LIMIT: usize = 16 * 1024 * 1024;

    /// The projection the aperture gives a file that holds `bytes`, or
    /// `None` if it could not be observed. Each test asserts it is `Some`
    /// first, so a failure reads as an assertion.
    fn projection_of(bytes: &[u8]) -> Option<FileContentProjection> {
        let sites = ContentSites::observe_files(&[ContentFile {
            ino: Ino(2),
            path: b"/README.md".to_vec(),
            bytes,
        }])
        .ok()?;
        sites.projection(Ino(2))?.ok()
    }

    /// A clean session over a file that holds `bytes`.
    fn clean(bytes: &[u8]) -> Option<WriteSession> {
        projection_of(bytes).and_then(|projection| WriteSession::clean(projection).ok())
    }

    /// What `session` holds and whether it is staged, to compare a session
    /// before and after a refused change.
    fn state_of(session: &WriteSession) -> (Vec<u8>, bool) {
        (session.bytes().to_vec(), session.is_staged())
    }

    #[test]
    fn a_clean_session_holds_the_bytes_its_open_read_and_nothing_is_staged() {
        let projection = projection_of(b"saved bytes");
        assert!(projection.is_some());
        let Some(projection) = projection else { return };
        let (site, basis) = (projection.site_id, projection.basis);

        let session = WriteSession::clean(projection);
        assert!(session.is_ok());
        let Ok(session) = session else { return };

        assert_eq!(session.bytes(), b"saved bytes");
        assert_eq!(session.byte_len(), 11);
        assert!(!session.is_staged());
        assert_eq!(session.site(), site);
        assert_eq!(session.basis(), basis);
    }

    /// A file saved exactly as long as the limit gets a clean session that
    /// holds all of it.
    #[test]
    fn a_file_saved_exactly_at_the_limit_gets_a_clean_session() {
        let projection = projection_of(&vec![b'x'; LIMIT]);
        assert!(projection.is_some());
        let Some(projection) = projection else { return };

        let held = WriteSession::clean(projection).map(|session| session.byte_len());

        assert_eq!(held, Ok(SESSION_BYTE_LIMIT));
    }

    /// A file saved longer than the limit gets no clean session, so no
    /// session ever holds more than the limit. Without this, a write inside
    /// such a file and a truncation that shortened it would both be refused
    /// as past a limit the session had already passed. Opened with a
    /// truncation the session holds nothing, and that is allowed.
    #[test]
    fn a_file_saved_longer_than_the_limit_gets_no_clean_session() {
        let projection = projection_of(&vec![b'x'; LIMIT + 1]);
        assert!(projection.is_some());
        let Some(projection) = projection else { return };

        assert_eq!(WriteSession::truncated(projection.clone()).byte_len(), 0);
        let refused = WriteSession::clean(projection).err();

        assert_eq!(refused, Some(StageError::PastLimit));
    }

    /// A handle opened with `O_TRUNC` is staged from the start. Without that
    /// an emptied file would never be proposed.
    #[test]
    fn a_session_opened_with_a_truncation_is_staged_and_holds_no_bytes() {
        let projection = projection_of(b"saved bytes");
        assert!(projection.is_some());
        let Some(projection) = projection else { return };

        let session = WriteSession::truncated(projection.clone());

        assert_eq!(session.bytes(), b"");
        assert_eq!(session.byte_len(), 0);
        assert!(session.is_staged());
        assert_eq!(session.site(), projection.site_id);
        assert_eq!(session.basis(), projection.basis);
    }

    /// Golden: a write replaces bytes in place and stages the session.
    #[test]
    fn a_write_replaces_bytes_in_place_and_stages_the_session() {
        let session = clean(b"saved bytes");
        assert!(session.is_some());
        let Some(mut session) = session else { return };

        let written = session.write(Placement::At(0), b"STAGED");

        assert_eq!(written, Ok(()));
        assert_eq!(session.bytes(), b"STAGEDbytes");
        assert!(session.is_staged());
    }

    /// Whatever is staged, the session stays on the basis its `open()` read.
    #[test]
    fn staging_never_changes_the_basis_or_the_site() {
        let session = clean(b"saved bytes");
        assert!(session.is_some());
        let Some(mut session) = session else { return };
        let (site, basis) = (session.site(), session.basis());

        let written = session.write(Placement::At(0), b"STAGED");
        let truncated = session.truncate(2);

        assert_eq!((written, truncated), (Ok(()), Ok(())));
        assert_eq!(session.site(), site);
        assert_eq!(session.basis(), basis);
    }

    #[test]
    fn a_write_that_passes_the_end_makes_the_session_longer() {
        let session = clean(b"saved");
        assert!(session.is_some());
        let Some(mut session) = session else { return };

        let written = session.write(Placement::At(3), b"ED AND MORE");

        assert_eq!(written, Ok(()));
        assert_eq!(session.bytes(), b"savED AND MORE");
        assert_eq!(session.byte_len(), 14);
    }

    #[test]
    fn a_write_past_the_end_fills_the_gap_with_zero_bytes() {
        let session = clean(b"saved");
        assert!(session.is_some());
        let Some(mut session) = session else { return };

        let written = session.write(Placement::At(8), b"far");

        assert_eq!(written, Ok(()));
        assert_eq!(session.bytes(), b"saved\0\0\0far");
    }

    /// The kernel's offset for an append is the end of the file as it last
    /// heard it. The session places an append at its own end, so two appends
    /// are both held, and one after a truncation lands where the session
    /// ends.
    #[test]
    fn a_write_placed_at_the_end_follows_what_the_session_holds() {
        let session = clean(b"saved");
        assert!(session.is_some());
        let Some(mut session) = session else { return };

        let first = session.write(Placement::End, b" one");
        let second = session.write(Placement::End, b" two");
        assert_eq!((first, second), (Ok(()), Ok(())));
        assert_eq!(session.bytes(), b"saved one two");

        let cut = session.truncate(3);
        let third = session.write(Placement::End, b"xyz");
        assert_eq!((cut, third), (Ok(()), Ok(())));
        assert_eq!(session.bytes(), b"savxyz");
    }

    /// Edge: a write of no bytes has no result, wherever it is placed.
    #[test]
    fn a_write_of_no_bytes_changes_nothing_and_stages_nothing() {
        let session = clean(b"saved");
        assert!(session.is_some());
        let Some(mut session) = session else { return };

        let inside = session.write(Placement::At(2), b"");
        let past_the_end = session.write(Placement::At(40), b"");
        let past_the_limit = session.write(Placement::At(SESSION_BYTE_LIMIT + 1), b"");
        let appended = session.write(Placement::End, b"");

        assert_eq!(inside, Ok(()));
        assert_eq!(past_the_end, Ok(()));
        assert_eq!(past_the_limit, Ok(()));
        assert_eq!(appended, Ok(()));
        assert_eq!(state_of(&session), (b"saved".to_vec(), false));
    }

    /// Edge: a write may end exactly at the limit, and not one byte later.
    #[test]
    fn a_write_that_ends_at_the_limit_is_staged_and_one_byte_more_is_refused() {
        let session = clean(b"saved");
        assert!(session.is_some());
        let Some(mut session) = session else { return };

        let to_the_limit = session.write(Placement::At(SESSION_BYTE_LIMIT - 1), b"x");
        let appended = session.write(Placement::End, b"y");
        let past = session.write(Placement::At(SESSION_BYTE_LIMIT), b"y");

        assert_eq!(to_the_limit, Ok(()));
        assert_eq!(session.byte_len(), SESSION_BYTE_LIMIT);
        assert_eq!(session.bytes().len(), LIMIT);
        assert_eq!(session.bytes().last(), Some(&b'x'));
        assert_eq!(appended, Err(StageError::PastLimit));
        assert_eq!(past, Err(StageError::PastLimit));
        assert_eq!(session.byte_len(), SESSION_BYTE_LIMIT);
    }

    /// A refused write leaves the session as it was: the same bytes, and
    /// clean if it was clean. A clean session that was refused has nothing
    /// to submit.
    #[test]
    fn a_refused_write_leaves_the_session_as_it_was() {
        let session = clean(b"saved");
        assert!(session.is_some());
        let Some(mut session) = session else { return };

        let across = session.write(Placement::At(SESSION_BYTE_LIMIT - 1), b"xy");
        assert_eq!(across, Err(StageError::PastLimit));
        assert_eq!(state_of(&session), (b"saved".to_vec(), false));

        let staged = session.write(Placement::At(0), b"STAGED");
        let past = session.write(Placement::At(SESSION_BYTE_LIMIT), b"x");
        let unrepresentable = session.write(Placement::At(u64::MAX), b"x");

        assert_eq!(staged, Ok(()));
        assert_eq!(past, Err(StageError::PastLimit));
        assert_eq!(unrepresentable, Err(StageError::PastLimit));
        assert_eq!(state_of(&session), (b"STAGED".to_vec(), true));
    }

    #[test]
    fn a_truncation_cuts_or_fills_with_zero_bytes_and_stages_the_session() {
        let session = clean(b"saved bytes");
        assert!(session.is_some());
        let Some(mut session) = session else { return };

        let shorter = session.truncate(5);
        assert_eq!(shorter, Ok(()));
        assert_eq!(state_of(&session), (b"saved".to_vec(), true));

        let longer = session.truncate(8);
        assert_eq!(longer, Ok(()));
        assert_eq!(session.bytes(), b"saved\0\0\0");

        let nothing = session.truncate(0);
        assert_eq!(nothing, Ok(()));
        assert_eq!(session.bytes(), b"");
    }

    /// A truncation stages its handle whatever it changes. The decision
    /// about whether the bytes differ belongs to the aperture.
    #[test]
    fn a_truncation_to_the_length_already_held_still_stages_the_session() {
        let session = clean(b"saved");
        assert!(session.is_some());
        let Some(mut session) = session else { return };

        let truncated = session.truncate(5);

        assert_eq!(truncated, Ok(()));
        assert_eq!(state_of(&session), (b"saved".to_vec(), true));
    }

    #[test]
    fn a_truncation_past_the_limit_is_refused_and_leaves_the_session_as_it_was() {
        let session = clean(b"saved");
        assert!(session.is_some());
        let Some(mut session) = session else { return };

        let past = session.truncate(SESSION_BYTE_LIMIT + 1);
        let far_past = session.truncate(u64::MAX);
        assert_eq!(past, Err(StageError::PastLimit));
        assert_eq!(far_past, Err(StageError::PastLimit));
        assert_eq!(state_of(&session), (b"saved".to_vec(), false));

        let to_the_limit = session.truncate(SESSION_BYTE_LIMIT);
        assert_eq!(to_the_limit, Ok(()));
        assert_eq!(session.byte_len(), SESSION_BYTE_LIMIT);
    }

    #[test]
    fn every_open_gets_a_handle_of_its_own_and_none_is_zero() {
        let sessions = Sessions::new();
        let mut handles = Vec::new();

        for _ in 0..3 {
            let session = clean(b"saved");
            assert!(session.is_some());
            let Some(session) = session else { return };
            handles.push(sessions.open(session));
        }

        assert_eq!(handles, [Ok(1), Ok(2), Ok(3)]);
    }

    /// Two opens of one file each hold their own bytes.
    #[test]
    fn a_handle_reaches_its_own_session_and_no_other() {
        let sessions = Sessions::new();
        let (first, second) = (clean(b"saved"), clean(b"saved"));
        assert!(first.is_some() && second.is_some());
        let (Some(first), Some(second)) = (first, second) else {
            return;
        };
        let (first, second) = (sessions.open(first), sessions.open(second));
        assert!(first.is_ok() && second.is_ok());
        let (Ok(first), Ok(second)) = (first, second) else {
            return;
        };

        let written = sessions.with(first, |session| session.write(Placement::At(0), b"FIRST"));

        assert_eq!(written, Ok(Some(Ok(()))));
        assert_eq!(
            sessions.with(first, |session| state_of(session)),
            Ok(Some((b"FIRST".to_vec(), true)))
        );
        assert_eq!(
            sessions.with(second, |session| state_of(session)),
            Ok(Some((b"saved".to_vec(), false)))
        );
    }

    /// Zero is the handle of every open that has no session.
    #[test]
    fn a_handle_the_table_never_gave_names_no_session() {
        let sessions = Sessions::new();
        let session = clean(b"saved");
        assert!(session.is_some());
        let Some(session) = session else { return };
        assert_eq!(sessions.open(session), Ok(1));

        assert_eq!(sessions.with(0, |session| session.byte_len()), Ok(None));
        assert_eq!(sessions.with(2, |session| session.byte_len()), Ok(None));
        assert!(matches!(sessions.close(0), Ok(None)));
    }

    /// Releasing a handle discards what it staged, and the handle then names
    /// nothing. The table never gives its number again.
    #[test]
    fn closing_a_handle_gives_back_its_session_and_forgets_it() {
        let sessions = Sessions::new();
        let session = clean(b"saved");
        assert!(session.is_some());
        let Some(session) = session else { return };
        assert_eq!(sessions.open(session), Ok(1));
        let written = sessions.with(1, |session| session.write(Placement::At(0), b"STAGED"));
        assert_eq!(written, Ok(Some(Ok(()))));

        let closed = sessions.close(1);

        assert_eq!(
            closed.map(|session| session.as_ref().map(state_of)),
            Ok(Some((b"STAGED".to_vec(), true)))
        );
        assert_eq!(sessions.with(1, |session| session.byte_len()), Ok(None));
        assert!(matches!(sessions.close(1), Ok(None)));
        let next = clean(b"saved");
        assert!(next.is_some());
        let Some(next) = next else { return };
        assert_eq!(sessions.open(next), Ok(2));
    }

    /// A handle number is never given twice. A table that has none left
    /// refuses the open.
    #[test]
    fn a_table_with_no_handle_left_refuses_an_open() {
        let sessions = Sessions::starting_at(u64::MAX - 1);
        let (first, second) = (clean(b"saved"), clean(b"saved"));
        assert!(first.is_some() && second.is_some());
        let (Some(first), Some(second)) = (first, second) else {
            return;
        };

        assert_eq!(sessions.open(first), Ok(u64::MAX - 1));
        assert_eq!(sessions.open(second), Err(Unavailable));
        assert_eq!(
            sessions.with(u64::MAX, |session| session.byte_len()),
            Ok(None)
        );
    }

    /// Whether every byte of `bytes` is the same.
    fn is_one_byte_repeated(bytes: &[u8]) -> bool {
        bytes
            .first()
            .is_none_or(|first| bytes.iter().all(|byte| byte == first))
    }

    /// Two `write()` calls race on one session, many times, while a third
    /// thread reads it. The session holds one whole write or the other at
    /// every moment, and never part of each.
    #[test]
    fn two_writes_racing_on_one_session_never_leave_part_of_a_write() {
        const LENGTH: usize = 64 * 1024;
        const ROUNDS: usize = 200;
        let sessions = Sessions::new();
        let session = clean(b"");
        assert!(session.is_some());
        let Some(session) = session else { return };
        let handle = sessions.open(session);
        assert!(handle.is_ok());
        let Ok(handle) = handle else { return };

        let every_read_was_whole = std::thread::scope(|scope| {
            for fill in *b"ab" {
                let sessions = &sessions;
                scope.spawn(move || {
                    let data = vec![fill; LENGTH];
                    for _ in 0..ROUNDS {
                        let written =
                            sessions.with(handle, |session| session.write(Placement::At(0), &data));
                        assert_eq!(written, Ok(Some(Ok(()))));
                    }
                });
            }
            let reader = scope.spawn(|| {
                (0..ROUNDS).all(|_| {
                    sessions.with(handle, |session| is_one_byte_repeated(session.bytes()))
                        == Ok(Some(true))
                })
            });
            reader.join().ok()
        });

        assert_eq!(every_read_was_whole, Some(true));
        let held = sessions.with(handle, |session| session.bytes().to_vec());
        assert!(held.is_ok());
        let Ok(Some(held)) = held else { return };
        assert_eq!(held.len(), LENGTH);
        assert!(is_one_byte_repeated(&held));
    }

    /// A thread that panics while it holds the table may leave a session
    /// with part of a write. The table then serves no session at all.
    #[test]
    fn a_table_a_thread_panicked_in_is_unavailable() {
        let sessions = Sessions::new();
        let session = clean(b"saved");
        assert!(session.is_some());
        let Some(session) = session else { return };
        assert_eq!(sessions.open(session), Ok(1));

        let panicked = std::thread::scope(|scope| {
            scope
                .spawn(|| sessions.with(1, |_| std::panic::resume_unwind(Box::new(()))))
                .join()
                .is_err()
        });

        assert!(panicked);
        assert_eq!(
            sessions.with(1, |session| session.byte_len()),
            Err(Unavailable)
        );
        assert!(matches!(sessions.close(1), Err(Unavailable)));
        let next = clean(b"saved");
        assert!(next.is_some());
        let Some(next) = next else { return };
        assert_eq!(sessions.open(next), Err(Unavailable));
    }
}
