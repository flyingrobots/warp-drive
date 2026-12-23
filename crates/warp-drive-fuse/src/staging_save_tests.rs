// SPDX-License-Identifier: Apache-2.0
// © James Ross Ω FLYING•ROBOTS <https://github.com/flyingrobots>

//! What a write session does with the answer to a save, asserted over an
//! aperture the test controls.
//!
//! A mounted process cannot be made to lose an answer, to forget an
//! operation, or to refuse a save for a reason its aperture never gives, so
//! those are asserted here. What the kernel and a system call make of a save
//! is asserted through a real mount in `tests/saving.rs`.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::sync::{Mutex, mpsc};
use std::time::Duration;

use echo_file_aperture::{
    FileApertureError, FileApertureIncarnation, FileContentDecision, FileContentDigest,
    FileContentIntentReceipt, FileContentProjection, FileContentProposal, FileEvidence,
    FileEvidenceGap, FileObstructionReason, FileProposalError, FileRuntimeEvidence, FileSessionId,
};
use warp_drive_core::{ContentFile, InMemoryRecovery, Ino, KeptOutcome, RecoveryFull};

use super::{Placement, Propose, SaveError, Sessions, StageError, WriteSession};
use crate::operations::OperationIds;
use crate::receipt::{Asked, Attempt, LastReceipt, Receipt, Unanswered};
use crate::recovering::{ChangeError, Recovery};
use crate::sites::{ContentSites, SESSION_LIMITS};
use crate::stats::WriteCall;

/// The one file of these tests.
const FILE: Ino = Ino(2);

/// What the file holds before anything is saved.
const ORIGINAL: &[u8] = b"original";

/// How a [`Scripted`] aperture answers one proposal.
#[derive(Debug, Clone, Copy)]
enum Answer {
    /// Decide it, and give the decision.
    Decide,
    /// Decide it, and lose the decision on the way back.
    LoseTheReply,
    /// Lose it before anything decides it.
    LoseTheProposal,
    /// Refuse it for this reason without looking at it.
    Obstruct(FileObstructionReason),
    /// Say that the operation may have been decided and is forgotten.
    Forget,
    /// Say that the session has no room for the operation.
    WindowFull,
    /// Say that the content is longer than a file holds.
    TooLarge,
}

/// The name of every aperture here. Each test has its own, and nothing
/// passes between two.
const INCARNATION: FileApertureIncarnation = FileApertureIncarnation::from_bytes([7; 16]);

/// The aperture of a mount whose one file, [`FILE`], holds `bytes`. The two
/// sessions that [`ids`] numbers in are open.
fn sites_holding(bytes: &[u8]) -> Option<ContentSites> {
    let files = [ContentFile {
        ino: FILE,
        path: b"/README.md".to_vec(),
        bytes,
    }];
    let sites = ContentSites::observe_as(&files, INCARNATION).ok()?;
    sites.operation_ids().ok()?;
    Some(sites)
}

/// An aperture over a real one, which answers as a script says and remembers
/// what it was sent. With the script used up it decides.
struct Scripted {
    sites: ContentSites,
    script: RefCell<VecDeque<Answer>>,
    /// The most bytes it holds in one file. It says so, and turns longer
    /// content away whatever the script says.
    limit: Option<u64>,
    sent: RefCell<Vec<FileContentProposal>>,
    last: LastReceipt,
    /// The first operation this refused by itself. The real aperture never
    /// heard of it, so it is not told that the mount is finished with it.
    /// What a mount acknowledges after any other answer goes through as it
    /// is, and the real aperture turns a wrong one away.
    refused_here: RefCell<Option<u64>>,
    receipt: RefCell<Option<Receipt>>,
}

impl Scripted {
    /// An aperture that holds [`FILE`] and answers as `script` says, or
    /// `None` if the file could not be observed.
    fn answering(script: &[Answer]) -> Option<Self> {
        let sites = sites_holding(ORIGINAL)?;
        Some(Self {
            sites,
            script: RefCell::new(script.iter().copied().collect()),
            limit: None,
            sent: RefCell::new(Vec::new()),
            last: LastReceipt::new(|| None),
            refused_here: RefCell::new(None),
            receipt: RefCell::new(None),
        })
    }

    /// An aperture that decides, and holds at most `limit` bytes in a file.
    fn holding_at_most(limit: u64) -> Option<Self> {
        Some(Self {
            limit: Some(limit),
            ..Self::answering(&[])?
        })
    }

    /// What the file holds now.
    fn projection(&self) -> Option<FileContentProjection> {
        self.sites.projection(FILE)?.ok()
    }

    /// The bytes the file holds now.
    fn saved(&self) -> Vec<u8> {
        self.projection()
            .map(|projection| projection.bytes)
            .unwrap_or_default()
    }

    /// A session of an `open()` made now.
    fn open(&self) -> Option<WriteSession> {
        WriteSession::clean(self.projection()?).ok()
    }

    /// What `/.warp/intents/last` would hold now.
    fn receipt(&self) -> String {
        String::from_utf8_lossy(&self.last.bytes()).into_owned()
    }

    /// How many proposals have arrived.
    fn count(&self) -> usize {
        self.sent.borrow().len()
    }

    /// The number and the acknowledgement of every proposal that arrived.
    fn acknowledged(&self) -> Vec<(u64, u64)> {
        self.sent
            .borrow()
            .iter()
            .map(|sent| (sent.operation_id.number().get(), sent.acknowledged_through))
            .collect()
    }
}

impl Propose for Scripted {
    fn content_limit(&self) -> Option<u64> {
        self.limit
    }

    fn propose(
        &self,
        attempt: Attempt,
        mut proposal: FileContentProposal,
    ) -> Result<FileContentIntentReceipt, Unanswered> {
        self.sent.borrow_mut().push(proposal.clone());
        let asked = Asked::by(&proposal, attempt);
        let length = u64::try_from(proposal.bytes.len()).unwrap_or(u64::MAX);
        let answer = if self.limit.is_some_and(|limit| length > limit) {
            Some(Answer::TooLarge)
        } else {
            self.script.borrow_mut().pop_front()
        };
        let operation_id = proposal.operation_id;
        let mut refused_here = self.refused_here.borrow_mut();
        if let Some(refused) = *refused_here {
            proposal.acknowledged_through =
                proposal.acknowledged_through.min(refused.saturating_sub(1));
        }
        let unanswered = |error| Err(Unanswered { error, sent: true });
        if matches!(answer, Some(Answer::Obstruct(_))) {
            refused_here.get_or_insert(operation_id.number().get());
        }
        let answered = match answer.unwrap_or(Answer::Decide) {
            Answer::Decide => self.sites.propose(attempt, proposal),
            Answer::LoseTheReply => self.sites.propose(attempt, proposal).and(Err(Unanswered {
                error: FileProposalError::IndeterminateSettlement {
                    detail: "the test lost the answer".to_owned(),
                },
                sent: true,
            })),
            Answer::LoseTheProposal => Err(Unanswered {
                error: FileProposalError::InfrastructureFailure {
                    detail: "the test lost the proposal".to_owned(),
                },
                sent: true,
            }),
            Answer::Obstruct(reason) => Ok(FileContentIntentReceipt {
                operation_id: proposal.operation_id,
                site_id: proposal.site_id,
                previous_basis: proposal.basis,
                input_digest: FileContentDigest::for_bytes(&proposal.bytes),
                decision: FileContentDecision::Obstructed { reason },
                prior_revision: FileEvidence::Unavailable(FileEvidenceGap::NotReported),
                settled_revision: FileEvidence::Unavailable(FileEvidenceGap::Refused),
                runtime: FileRuntimeEvidence::unavailable(FileEvidenceGap::NoRuntime),
            }),
            Answer::Forget => unanswered(FileProposalError::OutcomeUnknown { operation_id }),
            Answer::WindowFull => unanswered(FileProposalError::WindowFull {
                operation_id,
                last: 0,
            }),
            Answer::TooLarge => unanswered(FileProposalError::MalformedRequest(
                FileApertureError::ContentTooLarge {
                    len: length,
                    limit: self.limit.unwrap_or(1),
                },
            )),
        };
        self.receipt
            .replace(Some(self.last.record(&asked, &answered)));
        answered
    }
}

/// The IDs of a mount whose aperture is named by sevens, in the sessions
/// [`sites_holding`] opened.
fn ids() -> OperationIds {
    let session = |ordinal| FileSessionId::from_parts(INCARNATION, ordinal);
    OperationIds::numbered_in(session(0), session(1), SESSION_LIMITS.window)
}

/// A save commits, the session is clean on what it saved, and its next save
/// is a new operation that the first does not obstruct.
#[test]
fn a_session_saves_again_after_it_saved() {
    let aperture = Scripted::answering(&[]);
    assert!(aperture.is_some());
    let Some(aperture) = aperture else { return };
    let session = aperture.open();
    assert!(session.is_some());
    let Some(mut session) = session else { return };
    let ids = ids();

    assert_eq!(session.write(Placement::At(0), b"first"), Ok(()));
    assert_eq!(session.save(&ids, &aperture), Ok(()));
    assert!(!session.is_staged());
    assert_eq!(aperture.saved(), b"firstnal");
    assert_eq!(
        Some(session.basis()),
        aperture.projection().map(|now| now.basis)
    );

    assert_eq!(session.write(Placement::End, b" and more"), Ok(()));
    assert_eq!(session.save(&ids, &aperture), Ok(()));
    assert_eq!(aperture.saved(), b"firstnal and more");

    let sent = aperture.sent.borrow();
    assert_eq!(sent.len(), 2);
    assert_ne!(sent[0].operation_id, sent[1].operation_id);
}

/// A clean session has nothing to save, however often it is asked.
#[test]
fn saving_a_clean_session_proposes_nothing() {
    let aperture = Scripted::answering(&[]);
    assert!(aperture.is_some());
    let Some(aperture) = aperture else { return };
    let session = aperture.open();
    assert!(session.is_some());
    let Some(mut session) = session else { return };

    assert_eq!(session.save(&ids(), &aperture), Ok(()));
    assert_eq!(session.save(&ids(), &aperture), Ok(()));
    assert_eq!(aperture.count(), 0);
}

/// A session obstructed for a stale basis is finished, whatever it is asked
/// next, and the aperture hears nothing more from it.
#[test]
fn a_stale_session_takes_nothing_and_proposes_nothing() {
    let aperture = Scripted::answering(&[]);
    assert!(aperture.is_some());
    let Some(aperture) = aperture else { return };
    let (winner, loser) = (aperture.open(), aperture.open());
    assert!(winner.is_some() && loser.is_some());
    let (Some(mut winner), Some(mut loser)) = (winner, loser) else {
        return;
    };
    let ids = ids();
    assert_eq!(winner.write(Placement::At(0), b"winner"), Ok(()));
    assert_eq!(loser.write(Placement::At(0), b"loser"), Ok(()));
    assert_eq!(winner.save(&ids, &aperture), Ok(()));

    assert_eq!(loser.save(&ids, &aperture), Err(SaveError::Stale));

    assert_eq!(
        loser.write(Placement::At(0), b"again"),
        Err(StageError::Stale)
    );
    assert_eq!(loser.truncate(0), Err(StageError::Stale));
    assert_eq!(loser.save(&ids, &aperture), Err(SaveError::Stale));
    assert_eq!(loser.saved(), Err(SaveError::Stale));
    assert_eq!(aperture.count(), 2);
    assert_eq!(aperture.saved(), b"winneral");
}

/// An answer that never arrives leaves the save uncertain. The session then
/// takes no change, and the retry is the same operation with the same bytes.
/// Once it is decided, the next change is a new operation.
#[test]
fn a_lost_answer_is_retried_as_the_same_operation_and_then_settles() {
    for lost in [Answer::LoseTheReply, Answer::LoseTheProposal] {
        let aperture = Scripted::answering(&[lost]);
        assert!(aperture.is_some());
        let Some(aperture) = aperture else { return };
        let session = aperture.open();
        assert!(session.is_some());
        let Some(mut session) = session else { return };
        let ids = ids();
        assert_eq!(session.write(Placement::At(0), b"STAGED"), Ok(()));

        assert_eq!(session.save(&ids, &aperture), Err(SaveError::Undecided));
        assert_eq!(session.saved(), Err(SaveError::Undecided));
        assert_eq!(
            session.write(Placement::At(0), b"x"),
            Err(StageError::Undecided)
        );
        assert_eq!(session.truncate(0), Err(StageError::Undecided));
        assert_eq!(session.bytes(), b"STAGEDal", "{lost:?}");

        assert_eq!(session.save(&ids, &aperture), Ok(()), "{lost:?}");
        assert_eq!(aperture.saved(), b"STAGEDal");
        assert_eq!(session.write(Placement::End, b"!"), Ok(()));
        assert_eq!(session.save(&ids, &aperture), Ok(()));

        let sent = aperture.sent.borrow();
        assert_eq!(sent.len(), 3);
        assert_eq!(sent[0], sent[1], "a retry is the same proposal, whole");
        assert_ne!(sent[1].operation_id, sent[2].operation_id);
    }
}

/// A save lands and its answer is lost. The retry meets the session's own
/// commit and is called stale. The session must not call that a refusal,
/// because the file holds its bytes.
#[test]
fn a_stale_answer_to_a_retry_leaves_the_outcome_unknown() {
    let aperture = Scripted::answering(&[
        Answer::LoseTheReply,
        Answer::Obstruct(FileObstructionReason::StaleBasis),
    ]);
    assert!(aperture.is_some());
    let Some(aperture) = aperture else { return };
    let session = aperture.open();
    assert!(session.is_some());
    let Some(mut session) = session else { return };
    let ids = ids();
    assert_eq!(session.write(Placement::At(0), b"STAGED"), Ok(()));
    assert_eq!(session.save(&ids, &aperture), Err(SaveError::Undecided));
    let operation = aperture.sent.borrow().first().map(|sent| sent.operation_id);
    assert_eq!(
        session.unknown_outcome(),
        operation.map(|operation| (operation, None))
    );

    assert_eq!(session.save(&ids, &aperture), Err(SaveError::Undecided));

    assert_eq!(aperture.saved(), b"STAGEDal", "the first submission landed");
    assert_eq!(
        session.unknown_outcome(),
        operation.map(|operation| (operation, Some(FileObstructionReason::StaleBasis)))
    );
    assert_eq!(
        session.write(Placement::At(0), b"x"),
        Err(StageError::Undecided)
    );
    assert_eq!(session.save(&ids, &aperture), Err(SaveError::Undecided));
    assert_eq!(aperture.count(), 2, "nothing more is sent for it");
}

/// No kind of obstruction answered to a retry says what became of the first
/// submission.
#[test]
fn any_obstruction_of_a_retry_leaves_the_outcome_unknown() {
    for kind in OTHER_KINDS {
        let aperture = Scripted::answering(&[Answer::LoseTheReply, Answer::Obstruct(kind)]);
        assert!(aperture.is_some());
        let Some(aperture) = aperture else { return };
        let session = aperture.open();
        assert!(session.is_some());
        let Some(mut session) = session else { return };
        assert_eq!(session.write(Placement::At(0), b"STAGED"), Ok(()));
        let ids = ids();

        assert_eq!(session.save(&ids, &aperture), Err(SaveError::Undecided));
        assert_eq!(session.save(&ids, &aperture), Err(SaveError::Undecided));
        assert_eq!(
            session.unknown_outcome().and_then(|(_, answer)| answer),
            Some(kind)
        );
    }
}

/// Every reason for an obstruction but a stale basis.
const OTHER_KINDS: [FileObstructionReason; 5] = [
    FileObstructionReason::UnknownBasis,
    FileObstructionReason::FootprintConflict,
    FileObstructionReason::PolicyDenied,
    FileObstructionReason::MissingEvidence,
    FileObstructionReason::UnresolvedSite,
];

/// Only a stale basis ends a session. After any other obstruction it still
/// holds what it staged, asking again sends nothing and gets the same
/// answer, and a new change goes out as a new operation.
#[test]
fn another_obstruction_keeps_the_session_and_what_it_staged() {
    for kind in OTHER_KINDS {
        let aperture = Scripted::answering(&[Answer::Obstruct(kind)]);
        assert!(aperture.is_some());
        let Some(aperture) = aperture else { return };
        let session = aperture.open();
        assert!(session.is_some());
        let Some(mut session) = session else { return };
        let ids = ids();
        assert_eq!(session.write(Placement::At(0), b"STAGED"), Ok(()));

        assert_eq!(session.save(&ids, &aperture), Err(SaveError::Refused(kind)));
        assert_eq!(session.save(&ids, &aperture), Err(SaveError::Refused(kind)));
        assert_eq!(session.saved(), Err(SaveError::Refused(kind)));
        assert_eq!(aperture.count(), 1);
        assert_eq!(session.bytes(), b"STAGEDal");
        assert_eq!(aperture.saved(), ORIGINAL);

        assert_eq!(session.write(Placement::End, b"!"), Ok(()));
        assert_eq!(session.save(&ids, &aperture), Ok(()));
        assert_eq!(aperture.saved(), b"STAGEDal!");
        let sent = aperture.sent.borrow();
        assert_ne!(sent[0].operation_id, sent[1].operation_id);
        assert_eq!(sent[0].basis, sent[1].basis);
    }
}

/// A mount that has no ID left saves nothing and says so, and keeps what was
/// staged.
#[test]
fn a_save_with_no_id_left_proposes_nothing() {
    let aperture = Scripted::answering(&[]);
    assert!(aperture.is_some());
    let Some(aperture) = aperture else { return };
    let session = aperture.open();
    assert!(session.is_some());
    let Some(mut session) = session else { return };
    assert_eq!(session.write(Placement::At(0), b"STAGED"), Ok(()));

    assert_eq!(
        session.save(&OperationIds::used_up(), &aperture),
        Err(SaveError::Undecided)
    );
    assert_eq!(aperture.count(), 0);
    assert_eq!(session.save(&ids(), &aperture), Ok(()));
}

/// The bytes of every proposal it was sent. It decides nothing itself.
struct Collecting {
    sites: ContentSites,
    sent: Mutex<Vec<Vec<u8>>>,
}

impl Propose for Collecting {
    fn content_limit(&self) -> Option<u64> {
        None
    }

    fn propose(
        &self,
        attempt: Attempt,
        proposal: FileContentProposal,
    ) -> Result<FileContentIntentReceipt, Unanswered> {
        if let Ok(mut sent) = self.sent.lock() {
            sent.push(proposal.bytes.clone());
        }
        self.sites.propose(attempt, proposal)
    }
}

/// A save takes as long as the aperture does. While one waits for its
/// decision, a call on another handle is answered.
#[test]
fn a_save_that_waits_for_its_decision_holds_up_no_other_handle() {
    let patience = Duration::from_secs(5);
    let aperture = Scripted::answering(&[]);
    assert!(aperture.is_some());
    let Some(aperture) = aperture else { return };
    let sessions = Sessions::new();
    let opened = || sessions.open(aperture.open()?).ok();
    let handles = (opened(), opened());
    assert!(matches!(handles, (Some(_), Some(_))));
    let (Some(saving), Some(other)) = handles else {
        return;
    };
    let (entered, has_entered) = mpsc::channel();
    let (answered, was_answered) = mpsc::channel();
    let (decide, may_decide) = mpsc::channel::<()>();

    let answer = std::thread::scope(|scope| {
        let sessions = &sessions;
        scope.spawn(move || {
            sessions.with(saving, |_| {
                let told = entered.send(());
                (told, may_decide.recv())
            })
        });
        has_entered.recv_timeout(patience).ok()?;
        scope.spawn(move || answered.send(sessions.with(other, |session| session.byte_len())));
        let answer = was_answered.recv_timeout(patience).ok();
        decide.send(()).ok()?;
        answer
    });

    assert_eq!(answer, Some(Ok(Some(ORIGINAL.len() as u64))));
}

/// One thread writes blocks of one repeated byte while another saves the
/// same session. No proposal holds a block that is part one byte and part
/// another.
#[test]
fn a_save_racing_a_write_proposes_whole_writes_only() {
    const BLOCK: usize = 64 * 1024;
    const ROUNDS: u8 = 60;
    let sites = sites_holding(&[0; BLOCK]);
    assert!(sites.is_some());
    let Some(sites) = sites else { return };
    let session = sites
        .projection(FILE)
        .and_then(Result::ok)
        .and_then(|projection| WriteSession::clean(projection).ok());
    assert!(session.is_some());
    let Some(session) = session else { return };
    let aperture = Collecting {
        sites,
        sent: Mutex::new(Vec::new()),
    };
    let sessions = Sessions::new();
    let handle = sessions.open(session);
    assert!(handle.is_ok());
    let Ok(handle) = handle else { return };
    let ids = ids();

    std::thread::scope(|scope| {
        scope.spawn(|| {
            for round in 1..=ROUNDS {
                let written = sessions.with(handle, |session| {
                    session.write(Placement::At(0), &[round; BLOCK])
                });
                assert_eq!(written, Ok(Some(Ok(()))));
            }
        });
        for _ in 0..ROUNDS {
            let saved = sessions.with(handle, |session| session.save(&ids, &aperture));
            assert_eq!(saved, Ok(Some(Ok(()))));
        }
    });

    let last = sessions.with(handle, |session| session.save(&ids, &aperture));
    assert_eq!(last, Ok(Some(Ok(()))));
    let sent = aperture.sent.lock();
    assert!(sent.is_ok());
    let Ok(sent) = sent else { return };
    assert!(!sent.is_empty());
    for bytes in sent.iter() {
        assert_eq!(bytes.len(), BLOCK);
        assert!(
            bytes.iter().all(|byte| Some(byte) == bytes.first()),
            "a proposal held part of a write"
        );
    }
}

/// Whether the JSON `receipt` has the member `key` with exactly `value`.
fn says(receipt: &str, key: &str, value: &str) -> bool {
    let member = format!("\"{key}\":{value}");
    receipt
        .split_once(&member)
        .is_some_and(|(_, rest)| rest.starts_with([',', '}']))
}

/// The first operation ID of [`ids`], as a receipt prints it.
const FIRST_ID: &str = "\"07070707070707070707070707070707/0/1\"";

/// The first name [`ids`] gives a change that was never proposed, as a
/// receipt prints it.
const FIRST_UNSUBMITTED: &str = "\"07070707070707070707070707070707/1/1\"";

/// A submission whose answer was lost has a receipt that says the save may
/// have landed. The retry that is answered `Committed` replaces it, under
/// the same operation ID.
#[test]
fn a_lost_answer_is_receipted_as_unknown_until_its_retry_is_decided() {
    let aperture = Scripted::answering(&[Answer::LoseTheReply]);
    assert!(aperture.is_some());
    let Some(aperture) = aperture else { return };
    let session = aperture.open();
    assert!(session.is_some());
    let Some(mut session) = session else { return };
    let ids = ids();
    assert_eq!(session.write(Placement::At(0), b"CHANGED!"), Ok(()));

    assert_eq!(session.save(&ids, &aperture), Err(SaveError::Undecided));

    let unknown = aperture.receipt();
    for (key, value) in [
        ("disposition", "\"Unknown\""),
        ("obstruction", "null"),
        ("answers", "\"first submission\""),
        ("operation_id", FIRST_ID),
        ("kind", "\"IndeterminateSettlement\""),
        ("sent", "true"),
        ("save_may_have_landed", "true"),
    ] {
        assert!(says(&unknown, key, value), "{key} in {unknown}");
    }

    assert_eq!(session.save(&ids, &aperture), Ok(()));

    let decided = aperture.receipt();
    for (key, value) in [
        ("disposition", "\"Committed\""),
        ("answers", "\"retry\""),
        ("operation_id", FIRST_ID),
        ("failure", "null"),
        ("retry_answer", "null"),
    ] {
        assert!(says(&decided, key, value), "{key} in {decided}");
    }
}

/// An obstruction that answers a retry is reported as the retry's. The first
/// submission's outcome stays unknown, here because it did land.
#[test]
fn an_obstructed_retry_is_not_receipted_as_a_refusal() {
    let stale = Answer::Obstruct(FileObstructionReason::StaleBasis);
    let aperture = Scripted::answering(&[Answer::LoseTheReply, stale]);
    assert!(aperture.is_some());
    let Some(aperture) = aperture else { return };
    let session = aperture.open();
    assert!(session.is_some());
    let Some(mut session) = session else { return };
    let ids = ids();
    assert_eq!(session.write(Placement::At(0), b"CHANGED!"), Ok(()));
    assert_eq!(session.save(&ids, &aperture), Err(SaveError::Undecided));
    assert_eq!(aperture.saved(), b"CHANGED!");

    assert_eq!(session.save(&ids, &aperture), Err(SaveError::Undecided));

    let receipt = aperture.receipt();
    let (outcome, retry) = receipt.split_once("\"retry_answer\":").unwrap_or_default();
    for (key, value) in [
        ("disposition", "\"Unknown\""),
        ("obstruction", "null"),
        ("answers", "\"retry\""),
        ("operation_id", FIRST_ID),
    ] {
        assert!(says(outcome, key, value), "{key} in {receipt}");
    }
    assert!(!outcome.contains("Obstructed"), "{receipt}");
    assert!(!outcome.contains("Refused"), "{receipt}");
    assert!(says(retry, "disposition", "\"Obstructed\""), "{receipt}");
    assert!(says(retry, "obstruction", "\"StaleBasis\""), "{receipt}");
}

// ── What is kept ────────────────────────────────────────────────────────

/// The path of [`FILE`].
const PATH: &[u8] = b"/README.md";

/// Records with room for `slots`.
fn records(slots: usize) -> Recovery {
    Recovery::kept_in(InMemoryRecovery::bounded(slots, u64::MAX))
}

/// Write `bytes` over the start of `session`, with room reserved in
/// `recovery`.
fn staged(
    recovery: &Recovery,
    session: &mut WriteSession,
    bytes: &[u8],
) -> Result<(), ChangeError> {
    recovery.change(session, |session| session.write(Placement::At(0), bytes))
}

/// Save `session` as `call`, and have `recovery` act on the answer as the
/// adapter does. Gives the answer and the slot of the record it made.
fn saved_by(
    recovery: &Recovery,
    session: &mut WriteSession,
    ids: &OperationIds,
    aperture: &Scripted,
    call: WriteCall,
) -> (Result<(), SaveError>, Option<usize>) {
    let answer = session.save(ids, aperture);
    let slot = aperture
        .receipt
        .take()
        .and_then(|receipt| recovery.answered(session, PATH, call, ids, receipt));
    (answer, slot)
}

/// How many records `recovery` holds, and how many reservations.
fn used(recovery: &Recovery) -> (u64, u64) {
    let stats = recovery.stats_members();
    let count = |key: &str| {
        stats
            .split_once(&format!("\"{key}\":"))
            .and_then(|(_, rest)| rest.trim_start().split(',').next()?.parse().ok())
            .unwrap_or(u64::MAX)
    };
    (
        count("recovery_record_count"),
        count("recovery_reserved_count"),
    )
}

/// The receipt of the record in `slot`.
fn receipt_of(recovery: &Recovery, slot: usize) -> String {
    recovery.record(slot).map_or_else(String::new, |record| {
        String::from_utf8_lossy(&record.receipt).into_owned()
    })
}

/// Room is held from the first change until its save is decided. A commit
/// gives it back, and so does a change that was refused.
#[test]
fn room_is_held_from_the_first_change_until_the_save_commits() {
    let (aperture, recovery, ids) = (Scripted::answering(&[]), records(4), ids());
    let session = aperture.as_ref().and_then(Scripted::open);
    let (Some(aperture), Some(mut session)) = (aperture, session) else {
        return;
    };
    let past_limit = recovery.change(&mut session, |session| session.truncate(u64::MAX));
    assert_eq!(past_limit, Err(ChangeError::Session(StageError::PastLimit)));
    assert_eq!(staged(&recovery, &mut session, b""), Ok(()));
    assert_eq!(used(&recovery), (0, 0));

    assert_eq!(staged(&recovery, &mut session, b"one"), Ok(()));
    assert_eq!(staged(&recovery, &mut session, b"two"), Ok(()));
    assert_eq!(used(&recovery), (0, 1));

    let saved = saved_by(&recovery, &mut session, &ids, &aperture, WriteCall::Fsync);
    assert_eq!(saved, (Ok(()), None));
    assert_eq!(used(&recovery), (0, 0));
    assert_eq!(recovery.released(&mut session, PATH, &ids, None), None);
    assert_eq!(used(&recovery), (0, 0));
}

/// Without room nothing is staged, and the session is as it was.
#[test]
fn a_change_with_no_room_for_its_record_is_not_taken() {
    let (aperture, recovery) = (Scripted::answering(&[]), records(1));
    let first = aperture.as_ref().and_then(Scripted::open);
    let second = aperture.as_ref().and_then(Scripted::open);
    assert!(first.is_some() && second.is_some());
    let (Some(mut first), Some(mut second)) = (first, second) else {
        return;
    };
    let no_room = Err(ChangeError::NoRoom(RecoveryFull::Slots));

    assert_eq!(staged(&recovery, &mut first, b"one"), Ok(()));
    assert_eq!(staged(&recovery, &mut second, b"two"), no_room);
    let cut = recovery.change(&mut second, |session| session.truncate(0));
    assert_eq!(cut, no_room);
    assert_eq!(recovery.opened_staged(&mut second), no_room);

    assert!(!second.is_staged());
    assert_eq!(second.bytes(), ORIGINAL);
    assert_eq!(used(&recovery), (0, 1));
    assert_eq!(staged(&recovery, &mut first, b"more"), Ok(()));
}

/// Every kind of refusal of a first submission leaves a record at once. One
/// that lets the session go on lets the next change reserve again.
#[test]
fn a_refused_save_is_kept_and_the_next_change_reserves_again() {
    for kind in OTHER_KINDS {
        let aperture = Scripted::answering(&[Answer::Obstruct(kind)]);
        let (recovery, ids) = (records(4), ids());
        let session = aperture.as_ref().and_then(Scripted::open);
        assert!(session.is_some());
        let (Some(aperture), Some(mut session)) = (aperture, session) else {
            return;
        };
        assert_eq!(staged(&recovery, &mut session, b"REFUSED!"), Ok(()));

        let refused = saved_by(&recovery, &mut session, &ids, &aperture, WriteCall::Flush);
        assert_eq!(refused, (Err(SaveError::Refused(kind)), Some(0)));
        assert_eq!(used(&recovery), (1, 0));
        let again = saved_by(&recovery, &mut session, &ids, &aperture, WriteCall::Flush);
        assert_eq!(again, (Err(SaveError::Refused(kind)), None));

        assert_eq!(staged(&recovery, &mut session, b"ACCEPTED"), Ok(()));
        assert_eq!(used(&recovery), (1, 1));
        let saved = saved_by(&recovery, &mut session, &ids, &aperture, WriteCall::Flush);
        assert_eq!(saved, (Ok(()), None));

        let record = recovery.record(0);
        assert_eq!(used(&recovery), (1, 0));
        assert_eq!(
            record
                .as_deref()
                .map(|record| (&*record.original, &*record.proposed, record.outcome)),
            Some((ORIGINAL, &b"REFUSED!"[..], KeptOutcome::Obstructed))
        );
    }
}

/// The aperture took the proposal and lost its answer. The room stays held
/// while the outcome is unknown. At the release the record says "unknown",
/// under the operation's own ID, and never "not submitted".
#[test]
fn a_lost_answer_is_kept_at_the_release_as_unknown() {
    for lost in [Answer::LoseTheReply, Answer::LoseTheProposal] {
        let (aperture, recovery, ids) = (Scripted::answering(&[lost]), records(4), ids());
        let session = aperture.as_ref().and_then(Scripted::open);
        assert!(session.is_some());
        let (Some(aperture), Some(mut session)) = (aperture, session) else {
            return;
        };
        assert_eq!(staged(&recovery, &mut session, b"CHANGED!"), Ok(()));

        let answer = saved_by(&recovery, &mut session, &ids, &aperture, WriteCall::Fsync);
        assert_eq!(answer, (Err(SaveError::Undecided), None));
        assert_eq!(used(&recovery), (0, 1));

        let kept = recovery.released(&mut session, PATH, &ids, None);
        let sent = aperture.sent.borrow().first().map(|sent| sent.operation_id);
        assert_eq!(kept, Some((sent, 0)));
        assert_eq!(used(&recovery), (1, 0));
        let receipt = receipt_of(&recovery, 0);
        for (key, value) in [
            ("disposition", "\"Unknown\""),
            ("obstruction", "null"),
            ("operation_id", FIRST_ID),
            ("outcome", "\"Unknown\""),
            ("submitted_by", "\"fsync\""),
        ] {
            assert!(says(&receipt, key, value), "{key} in {receipt}");
        }
        assert!(!receipt.contains("NeverSubmitted"), "{receipt}");
        assert!(!receipt.contains("NotSubmitted"), "{receipt}");
    }
}

/// The aperture answered the retry of an operation as stale. The record gives that as the retry's answer. It carries the ID both
/// submissions had, and names the callback that made the first.
#[test]
fn an_obstructed_retry_is_kept_as_unknown_with_the_retrys_answer() {
    let stale = Answer::Obstruct(FileObstructionReason::StaleBasis);
    let aperture = Scripted::answering(&[Answer::LoseTheReply, stale]);
    let (recovery, ids) = (records(4), ids());
    let session = aperture.as_ref().and_then(Scripted::open);
    assert!(session.is_some());
    let (Some(aperture), Some(mut session)) = (aperture, session) else {
        return;
    };
    assert_eq!(staged(&recovery, &mut session, b"CHANGED!"), Ok(()));
    for call in [WriteCall::Fsync, WriteCall::Flush] {
        let answer = saved_by(&recovery, &mut session, &ids, &aperture, call);
        assert_eq!(answer, (Err(SaveError::Undecided), None));
    }
    let sent: Vec<_> = aperture
        .sent
        .borrow()
        .iter()
        .map(|sent| sent.operation_id)
        .collect();
    assert_eq!(sent.len(), 2);
    assert_eq!(sent.first(), sent.last());

    assert!(recovery.released(&mut session, PATH, &ids, None).is_some());

    let record = recovery.record(0);
    assert_eq!(
        record.map(|record| (record.outcome, record.proposed.clone())),
        Some((KeptOutcome::Unknown, b"CHANGED!".to_vec()))
    );
    let receipt = receipt_of(&recovery, 0);
    let (outcome, retry) = receipt.split_once("\"retry_answer\":").unwrap_or_default();
    assert!(says(outcome, "disposition", "\"Unknown\""), "{receipt}");
    assert!(says(outcome, "obstruction", "null"), "{receipt}");
    assert!(says(outcome, "operation_id", FIRST_ID), "{receipt}");
    assert!(says(retry, "obstruction", "\"StaleBasis\""), "{receipt}");
    assert!(says(retry, "outcome", "\"Unknown\""), "{receipt}");
    assert!(says(retry, "submitted_by", "\"fsync\""), "{receipt}");
}

/// A retry that commits leaves nothing to keep.
#[test]
fn a_retry_that_commits_gives_the_room_back() {
    let aperture = Scripted::answering(&[Answer::LoseTheReply]);
    let (recovery, ids) = (records(4), ids());
    let session = aperture.as_ref().and_then(Scripted::open);
    assert!(session.is_some());
    let (Some(aperture), Some(mut session)) = (aperture, session) else {
        return;
    };
    assert_eq!(staged(&recovery, &mut session, b"CHANGED!"), Ok(()));
    let lost = saved_by(&recovery, &mut session, &ids, &aperture, WriteCall::Fsync);
    let found = saved_by(&recovery, &mut session, &ids, &aperture, WriteCall::Flush);

    assert_eq!(lost.0, Err(SaveError::Undecided));
    assert_eq!(found, (Ok(()), None));
    assert_eq!(recovery.released(&mut session, PATH, &ids, None), None);
    assert_eq!(used(&recovery), (0, 0));
}

/// A change reached the release and was never submitted. Its record says so.
/// The ID it has names the record, and no proposal carried it. A mount with
/// no ID left keeps the record without one.
#[test]
fn a_change_that_was_never_submitted_is_kept_and_says_so() {
    for (ids, named) in [
        (ids(), FIRST_UNSUBMITTED),
        (OperationIds::used_up(), "null"),
    ] {
        let (aperture, recovery) = (Scripted::answering(&[]), records(4));
        let session = aperture.as_ref().and_then(Scripted::open);
        assert!(session.is_some());
        let (Some(aperture), Some(mut session)) = (aperture, session) else {
            return;
        };
        assert_eq!(staged(&recovery, &mut session, b"CHANGED!"), Ok(()));

        assert!(recovery.released(&mut session, PATH, &ids, None).is_some());

        assert_eq!(aperture.count(), 0);
        assert_eq!(used(&recovery), (1, 0));
        let receipt = receipt_of(&recovery, 0);
        for (key, value) in [
            ("disposition", "\"NeverSubmitted\""),
            ("answers", "null"),
            ("operation_id", named),
            ("failure", "null"),
            ("submitted_by", "null"),
        ] {
            assert!(says(&receipt, key, value), "{key} in {receipt}");
        }
        let record = recovery.record(0);
        assert_eq!(
            record.map(|record| (record.original.clone(), record.proposed.clone())),
            Some((ORIGINAL.to_vec(), b"CHANGED!".to_vec()))
        );
    }
}

/// The host's time is in the record when it has one and says why when it has
/// none. The operation, the outcome and the slots are the same either way,
/// with a clock that runs backwards too.
#[test]
fn the_hosts_time_changes_nothing_but_itself() {
    let at = |seconds| std::time::UNIX_EPOCH.checked_add(Duration::from_secs(seconds));
    for (times, said) in [
        ([None, None], "\"observed_at\":{\"unavailable\":\"NoTime\""),
        (
            [at(20), at(10)],
            "\"observed_at\":{\"clock\":\"host\",\"unix_ms\":10000}",
        ),
    ] {
        let (aperture, recovery, ids) = (Scripted::answering(&[]), records(4), ids());
        let mut kept = Vec::new();
        for time in times {
            let session = aperture.as_ref().and_then(Scripted::open);
            assert!(session.is_some());
            let Some(mut session) = session else { return };
            assert_eq!(staged(&recovery, &mut session, b"CHANGED!"), Ok(()));
            kept.push(recovery.released(&mut session, PATH, &ids, time));
        }
        let same = self::ids();
        assert_eq!(
            kept,
            [
                Some((same.name_unsubmitted(), 0)),
                Some((same.name_unsubmitted(), 1))
            ]
        );
        assert!(receipt_of(&recovery, 1).contains(said));
    }
}

// ── What the mount is finished with ─────────────────────────────────────

/// An operation the aperture has forgotten is not refused, not saved and not
/// a new attempt. The handle is frozen, every later save asks about the same
/// operation, and the outcome is settled only by a decision.
#[test]
fn a_forgotten_operation_stays_unknown_and_is_asked_about_under_its_own_id() {
    for script in [
        [Answer::LoseTheReply, Answer::Forget, Answer::Forget],
        [Answer::Forget, Answer::Forget, Answer::Forget],
    ] {
        let (aperture, recovery, ids) = (Scripted::answering(&script), records(4), ids());
        let session = aperture.as_ref().and_then(Scripted::open);
        assert!(session.is_some());
        let (Some(aperture), Some(mut session)) = (aperture, session) else {
            return;
        };
        assert_eq!(staged(&recovery, &mut session, b"CHANGED!"), Ok(()));

        for _ in script {
            let answer = saved_by(&recovery, &mut session, &ids, &aperture, WriteCall::Fsync);
            assert_eq!(answer, (Err(SaveError::Undecided), None));
            assert_eq!(session.takes_changes(), Err(StageError::Undecided));
        }
        let receipt = aperture.receipt();
        for (key, value) in [
            ("disposition", "\"Unknown\""),
            ("obstruction", "null"),
            ("kind", "\"OutcomeUnknown\""),
            ("save_may_have_landed", "true"),
        ] {
            assert!(says(&receipt, key, value), "{key} in {receipt}");
        }
        assert_eq!(aperture.acknowledged(), [(1, 0); 3]);

        let settled = saved_by(&recovery, &mut session, &ids, &aperture, WriteCall::Fsync);
        assert_eq!(settled, (Ok(()), None));
        assert_eq!(aperture.saved(), b"CHANGED!");
        assert_eq!(aperture.acknowledged().last(), Some(&(1, 0)));
    }
}

/// A handle released with a forgotten operation leaves its bytes in a record
/// that says the outcome is unknown.
#[test]
fn a_forgotten_operation_is_kept_at_the_release_as_unknown() {
    let aperture = Scripted::answering(&[Answer::LoseTheReply, Answer::Forget]);
    let (recovery, ids) = (records(4), ids());
    let session = aperture.as_ref().and_then(Scripted::open);
    assert!(session.is_some());
    let (Some(aperture), Some(mut session)) = (aperture, session) else {
        return;
    };
    assert_eq!(staged(&recovery, &mut session, b"CHANGED!"), Ok(()));
    for call in [WriteCall::Fsync, WriteCall::Flush] {
        let (answer, _) = saved_by(&recovery, &mut session, &ids, &aperture, call);
        assert_eq!(answer, Err(SaveError::Undecided));
    }

    assert!(recovery.released(&mut session, PATH, &ids, None).is_some());

    let record = recovery.record(0);
    assert_eq!(
        record.map(|record| (record.outcome, record.proposed.clone())),
        Some((KeptOutcome::Unknown, b"CHANGED!".to_vec()))
    );
    assert_eq!(ids.finished_through(), 0, "the record settles nothing");
}

/// Each proposal acknowledges the operations before it that are finished
/// with: saved, or refused with the record already kept.
#[test]
fn a_decided_operation_is_acknowledged_by_the_next_proposal() {
    let refused = Answer::Obstruct(FileObstructionReason::PolicyDenied);
    let aperture = Scripted::answering(&[Answer::Decide, Answer::Decide, refused]);
    let (recovery, ids) = (records(4), ids());
    let session = aperture.as_ref().and_then(Scripted::open);
    assert!(session.is_some());
    let (Some(aperture), Some(mut session)) = (aperture, session) else {
        return;
    };
    // The second save proposes the bytes the first one saved.
    let denied = Err(SaveError::Refused(FileObstructionReason::PolicyDenied));
    for (bytes, expected) in [
        (b"ONE", (Ok(()), None)),
        (b"ONE", (Ok(()), None)),
        (b"TWO", (denied, Some(0))),
        (b"SIX", (Ok(()), None)),
    ] {
        assert_eq!(staged(&recovery, &mut session, bytes), Ok(()));
        let answer = saved_by(&recovery, &mut session, &ids, &aperture, WriteCall::Fsync);
        assert_eq!(answer, expected);
    }

    assert_eq!(aperture.acknowledged(), [(1, 0), (2, 1), (3, 2), (4, 3)]);
    assert_eq!(used(&recovery), (1, 0));
    assert_eq!(ids.finished_through(), 4);
}

/// A refusal is finished with when its record exists and not before. A save
/// alone, with nobody to keep the record, finishes nothing.
#[test]
fn a_refusal_is_not_acknowledged_before_its_record_is_kept() {
    let (aperture, recovery, ids) = (Scripted::answering(&[]), records(4), ids());
    let writers = aperture
        .as_ref()
        .and_then(|aperture| Some((aperture.open()?, aperture.open()?)));
    assert!(writers.is_some());
    let (Some(aperture), Some((mut winner, mut loser))) = (aperture, writers) else {
        return;
    };
    assert_eq!(staged(&recovery, &mut winner, b"WINNER"), Ok(()));
    assert_eq!(staged(&recovery, &mut loser, b"LOSER"), Ok(()));
    let won = saved_by(&recovery, &mut winner, &ids, &aperture, WriteCall::Fsync);
    assert_eq!(won, (Ok(()), None));

    assert_eq!(loser.save(&ids, &aperture), Err(SaveError::Stale));
    assert_eq!(ids.finished_through(), 1);

    let receipt = aperture.receipt.take();
    let kept = receipt
        .and_then(|receipt| recovery.answered(&mut loser, PATH, WriteCall::Fsync, &ids, receipt));
    assert_eq!(kept, Some(0));
    assert_eq!(ids.finished_through(), 2);
}

/// A refusal whose record could not be made is not acknowledged. The mount
/// reserves room before it takes a change, so only a fault of its own gets
/// here, and the change is made behind the reservation's back.
#[test]
fn a_refusal_without_a_record_is_not_acknowledged() {
    let refused = FileObstructionReason::PolicyDenied;
    let aperture = Scripted::answering(&[Answer::Obstruct(refused)]);
    let (recovery, ids) = (records(4), ids());
    let session = aperture.as_ref().and_then(Scripted::open);
    assert!(session.is_some());
    let (Some(aperture), Some(mut session)) = (aperture, session) else {
        return;
    };
    assert_eq!(session.write(Placement::At(0), b"NO ROOM"), Ok(()));

    let answer = saved_by(&recovery, &mut session, &ids, &aperture, WriteCall::Fsync);

    assert_eq!(answer, (Err(SaveError::Refused(refused)), None));
    assert_eq!(ids.finished_through(), 0);
}

/// One handle's outcome is unknown while others go on saving. Nothing at or
/// after its operation is acknowledged, so the aperture can still answer it.
/// Once the window is full no save is proposed, nothing is lost, and
/// everything goes on when the operation is settled.
#[test]
fn an_unknown_outcome_holds_back_acknowledgement_until_the_window_is_full() {
    let aperture = Scripted::answering(&[Answer::LoseTheReply]);
    let (recovery, ids) = (records(4), ids());
    let session = aperture.as_ref().and_then(Scripted::open);
    assert!(session.is_some());
    let (Some(aperture), Some(mut uncertain)) = (aperture, session) else {
        return;
    };
    assert_eq!(staged(&recovery, &mut uncertain, b"UNKNOWN"), Ok(()));
    let lost = saved_by(&recovery, &mut uncertain, &ids, &aperture, WriteCall::Fsync);
    assert_eq!(lost, (Err(SaveError::Undecided), None));

    let other = aperture.open();
    assert!(other.is_some());
    let Some(mut other) = other else { return };
    let window = SESSION_LIMITS.window.get();
    for number in 2..=window {
        let bytes = number.to_be_bytes();
        assert_eq!(staged(&recovery, &mut other, &bytes), Ok(()));
        let saved = saved_by(&recovery, &mut other, &ids, &aperture, WriteCall::Fsync);
        assert_eq!(saved, (Ok(()), None), "save {number}");
    }
    assert!(
        aperture
            .acknowledged()
            .iter()
            .all(|(_, through)| *through == 0)
    );
    let sent = aperture.count();
    let before = aperture.saved();

    assert_eq!(staged(&recovery, &mut other, b"WAITING!"), Ok(()));
    for _ in 0..2 {
        let full = saved_by(&recovery, &mut other, &ids, &aperture, WriteCall::Fsync);
        assert_eq!(full, (Err(SaveError::WindowFull), None));
    }
    assert_eq!(aperture.count(), sent, "nothing was proposed");
    assert_eq!(aperture.saved(), before);
    assert_eq!(other.bytes(), b"WAITING!");
    assert_eq!(other.takes_changes(), Ok(()));

    let found = saved_by(&recovery, &mut uncertain, &ids, &aperture, WriteCall::Fsync);
    assert_eq!(found, (Ok(()), None));
    assert_eq!(aperture.saved(), before, "it was saved before the others");
    let saved = saved_by(&recovery, &mut other, &ids, &aperture, WriteCall::Fsync);
    assert_eq!(saved, (Ok(()), None));
    assert_eq!(aperture.saved(), b"WAITING!");
    assert_eq!(aperture.acknowledged().last(), Some(&(window + 1, window)));
    assert_eq!(aperture.sites.remembered_operations(), Some(1));
}

/// A handle released while the window is full leaves its bytes in a record,
/// which says that they were never submitted.
#[test]
fn a_change_released_while_the_window_is_full_is_kept() {
    let (aperture, recovery) = (Scripted::answering(&[]), records(4));
    let session = aperture.as_ref().and_then(Scripted::open);
    assert!(session.is_some());
    let (Some(aperture), Some(mut session)) = (aperture, session) else {
        return;
    };
    let ids = ids();
    for _ in 0..SESSION_LIMITS.window.get() {
        assert!(ids.issue().is_ok());
    }
    assert_eq!(staged(&recovery, &mut session, b"CHANGED!"), Ok(()));
    let full = saved_by(&recovery, &mut session, &ids, &aperture, WriteCall::Flush);
    assert_eq!(full, (Err(SaveError::WindowFull), None));

    assert!(recovery.released(&mut session, PATH, &ids, None).is_some());

    let record = recovery.record(0);
    assert_eq!(
        record.map(|record| (record.outcome, record.proposed.clone())),
        Some((KeptOutcome::NeverSubmitted, b"CHANGED!".to_vec()))
    );
    assert_eq!(aperture.count(), 0);
}

/// The mount asks for no more than the window it opened. An aperture that
/// says otherwise is not believed to have refused: the save is asked for
/// again whole and under its own ID, and nothing else is staged meanwhile.
#[test]
fn an_aperture_that_reports_a_full_window_is_asked_again_with_the_same_operation() {
    let aperture = Scripted::answering(&[Answer::WindowFull]);
    let (recovery, ids) = (records(4), ids());
    let session = aperture.as_ref().and_then(Scripted::open);
    assert!(session.is_some());
    let (Some(aperture), Some(mut session)) = (aperture, session) else {
        return;
    };
    assert_eq!(staged(&recovery, &mut session, b"CHANGED!"), Ok(()));

    let full = saved_by(&recovery, &mut session, &ids, &aperture, WriteCall::Fsync);
    assert_eq!(full, (Err(SaveError::Undecided), None));
    assert_eq!(session.takes_changes(), Err(StageError::Undecided));
    assert_eq!(aperture.saved(), ORIGINAL);
    let saved = saved_by(&recovery, &mut session, &ids, &aperture, WriteCall::Fsync);
    assert_eq!(saved, (Ok(()), None));

    let sent = aperture.sent.borrow();
    assert_eq!(sent.len(), 2);
    assert_eq!(sent[0], sent[1]);
}

/// Content past the aperture's limit is not proposed. It takes no number, so
/// others go on saving past a whole window, and nothing holds the
/// acknowledgement back. Content at the limit is saved.
#[test]
fn content_past_the_limit_takes_no_number_and_stops_no_other_save() {
    let (aperture, recovery, ids) = (Scripted::holding_at_most(8), records(4), ids());
    let writers = aperture
        .as_ref()
        .and_then(|aperture| Some((aperture.open()?, aperture.open()?)));
    assert!(writers.is_some());
    let (Some(aperture), Some((mut long, mut other))) = (aperture, writers) else {
        return;
    };
    assert_eq!(staged(&recovery, &mut long, b"NINE BYTE"), Ok(()));
    for _ in 0..2 {
        let (refused, _) = saved_by(&recovery, &mut long, &ids, &aperture, WriteCall::Fsync);
        assert_eq!(refused, Err(SaveError::TooLarge));
    }
    assert_eq!(long.bytes(), b"NINE BYTE");

    let saves = SESSION_LIMITS.window.get() + 1;
    for number in 1..=saves {
        assert_eq!(staged(&recovery, &mut other, &number.to_be_bytes()), Ok(()));
        let saved = saved_by(&recovery, &mut other, &ids, &aperture, WriteCall::Fsync);
        assert_eq!(saved, (Ok(()), None), "save {number}");
    }
    assert_eq!(ids.finished_through(), saves);
    assert_eq!(aperture.acknowledged().first(), Some(&(1, 0)));

    let shorter = recovery.change(&mut long, |session| session.truncate(4));
    assert_eq!(shorter, Ok(()));
    let decided = saved_by(&recovery, &mut long, &ids, &aperture, WriteCall::Fsync);
    assert_eq!(decided, (Err(SaveError::Stale), Some(0)), "it was decided");
}

/// A handle whose content was past the limit is made shorter and saves. It is
/// the first operation, and nothing is left to keep.
#[test]
fn content_made_shorter_than_the_limit_is_saved() {
    let (aperture, recovery, ids) = (Scripted::holding_at_most(8), records(4), ids());
    let session = aperture.as_ref().and_then(Scripted::open);
    assert!(session.is_some());
    let (Some(aperture), Some(mut session)) = (aperture, session) else {
        return;
    };
    assert_eq!(staged(&recovery, &mut session, b"NINE BYTE"), Ok(()));
    let refused = saved_by(&recovery, &mut session, &ids, &aperture, WriteCall::Fsync);
    assert_eq!(refused, (Err(SaveError::TooLarge), None));

    let shorter = recovery.change(&mut session, |session| session.truncate(8));
    assert_eq!(shorter, Ok(()));
    let saved = saved_by(&recovery, &mut session, &ids, &aperture, WriteCall::Fsync);

    assert_eq!(saved, (Ok(()), None));
    assert_eq!(aperture.saved(), b"NINE BYT");
    assert_eq!(aperture.acknowledged(), [(1, 0)]);
    assert_eq!(recovery.released(&mut session, PATH, &ids, None), None);
    assert_eq!(used(&recovery), (0, 0));
}

/// A handle released with content past the limit leaves its bytes in a
/// record, although nothing was proposed.
#[test]
fn content_past_the_limit_is_kept_at_the_release() {
    let (aperture, recovery, ids) = (Scripted::holding_at_most(8), records(4), ids());
    let session = aperture.as_ref().and_then(Scripted::open);
    assert!(session.is_some());
    let (Some(aperture), Some(mut session)) = (aperture, session) else {
        return;
    };
    assert_eq!(staged(&recovery, &mut session, b"NINE BYTE"), Ok(()));
    let refused = saved_by(&recovery, &mut session, &ids, &aperture, WriteCall::Flush);
    assert_eq!(refused, (Err(SaveError::TooLarge), None));

    let kept = recovery.released(&mut session, PATH, &ids, None);

    assert_eq!(kept.map(|(_, slot)| slot), Some(0));
    let record = recovery.record(0);
    assert_eq!(
        record.map(|record| (record.outcome, record.proposed.clone())),
        Some((KeptOutcome::NeverSubmitted, b"NINE BYTE".to_vec()))
    );
    assert!(says(
        &receipt_of(&recovery, 0),
        "operation_id",
        FIRST_UNSUBMITTED
    ));
    assert_eq!(used(&recovery), (1, 0));
}

/// An aperture that stated no limit and still calls content too large was
/// connected wrongly. The content is not saved, for certain. Its bytes are
/// kept at once, asking again sends nothing, and a shorter change is a new
/// operation. The one that was turned away was never decided, so nothing is
/// acknowledged past it.
#[test]
fn content_that_is_too_large_is_kept_and_a_shorter_change_is_a_new_operation() {
    let aperture = Scripted::answering(&[Answer::TooLarge]);
    let (recovery, ids) = (records(4), ids());
    let session = aperture.as_ref().and_then(Scripted::open);
    assert!(session.is_some());
    let (Some(aperture), Some(mut session)) = (aperture, session) else {
        return;
    };
    assert_eq!(staged(&recovery, &mut session, b"TOO LONG"), Ok(()));

    let refused = saved_by(&recovery, &mut session, &ids, &aperture, WriteCall::Fsync);
    assert_eq!(refused, (Err(SaveError::TooLarge), Some(0)));
    let again = saved_by(&recovery, &mut session, &ids, &aperture, WriteCall::Fsync);
    assert_eq!(again, (Err(SaveError::TooLarge), None));
    assert_eq!(aperture.count(), 1);
    assert_eq!(session.bytes(), b"TOO LONG");
    assert_eq!(aperture.saved(), ORIGINAL);
    let record = recovery.record(0);
    assert_eq!(
        record.map(|record| (record.outcome, record.proposed.clone())),
        Some((KeptOutcome::NeverSubmitted, b"TOO LONG".to_vec()))
    );
    let receipt = receipt_of(&recovery, 0);
    for (key, value) in [
        ("disposition", "\"NotSaved\""),
        ("operation_id", FIRST_ID),
        ("save_may_have_landed", "false"),
        ("submitted_by", "null"),
    ] {
        assert!(says(&receipt, key, value), "{key} in {receipt}");
    }

    let shorter = recovery.change(&mut session, |session| session.truncate(3));
    assert_eq!(shorter, Ok(()));
    let saved = saved_by(&recovery, &mut session, &ids, &aperture, WriteCall::Fsync);
    assert_eq!(saved, (Ok(()), None));
    assert_eq!(aperture.saved(), b"TOO");
    assert_eq!(aperture.acknowledged(), [(1, 0), (2, 0)]);
    assert_eq!(recovery.released(&mut session, PATH, &ids, None), None);
    assert_eq!(used(&recovery), (1, 0));
}

/// Only a first submission can be known not to have been saved. A retry that
/// is called too large leaves the first one's outcome unknown.
#[test]
fn a_retry_that_is_called_too_large_leaves_the_outcome_unknown() {
    let aperture = Scripted::answering(&[Answer::LoseTheReply, Answer::TooLarge]);
    let ids = ids();
    let session = aperture.as_ref().and_then(Scripted::open);
    assert!(session.is_some());
    let (Some(aperture), Some(mut session)) = (aperture, session) else {
        return;
    };
    assert_eq!(session.write(Placement::At(0), b"CHANGED!"), Ok(()));

    assert_eq!(session.save(&ids, &aperture), Err(SaveError::Undecided));
    assert_eq!(session.save(&ids, &aperture), Err(SaveError::Undecided));
    assert_eq!(session.takes_changes(), Err(StageError::Undecided));
}
