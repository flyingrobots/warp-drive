// SPDX-License-Identifier: Apache-2.0
// © James Ross Ω FLYING•ROBOTS <https://github.com/flyingrobots>

//! Recovery — what a mount that saves does so that no accepted change is
//! lost.
//!
//! A write session takes no change until room for its record is reserved.
//! The room is given back when the change is saved. It becomes the record
//! when a save is refused, and when the handle is released with a change
//! whose outcome is not known or that was never submitted.
//!
//! The records are behind [`RecoveryStore`]. This module says when one is
//! made and what its receipt holds. The adapter shows them under
//! `/.warp/intents/`.
//!
//! **Layer:** platform (no FUSE types).

use std::fmt::Write as _;
use std::sync::Arc;
use std::time::SystemTime;

use echo_file_aperture::FileOperationId;
use warp_drive_core::{
    KeptOutcome, KeptProposal, RecoveryFull, RecoveryPart, RecoveryStore, Reservation,
    WARP_DIAGNOSTICS_SCHEMA_VERSION, recovery_slot_name,
};

use crate::operations::OperationIds;
use crate::receipt::{Receipt, Recorded, Unreported, string};
use crate::staging::{SESSION_BYTE_LIMIT, SaveError, StageError, WriteSession};
use crate::stats::WriteCall;

/// What a session holds for its recovery.
#[derive(Debug, Default)]
pub(crate) struct Safekeeping {
    /// Room for a record of what is staged. A session that holds a change
    /// with no decision has it.
    room: Option<Reservation>,
    /// The last word on a submission whose outcome is not known.
    undecided: Option<Submission>,
}

/// A submission that got no decision.
#[derive(Debug)]
struct Submission {
    receipt: Receipt,
    /// The callback that made the first submission of the operation.
    submitted_by: WriteCall,
}

/// Why a session took no change.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ChangeError {
    /// The session refused it.
    Session(StageError),
    /// There is no room for a record of it.
    NoRoom(RecoveryFull),
}

/// The recovery records of a mount that saves.
pub(crate) struct Recovery {
    store: Box<dyn RecoveryStore>,
}

/// What a proposal is kept with.
struct Keeping {
    operation: Option<FileOperationId>,
    outcome: KeptOutcome,
    submitted_by: Option<WriteCall>,
    receipt: Receipt,
}

impl Recovery {
    /// Records kept in `store`.
    pub(crate) fn kept_in(store: impl RecoveryStore + 'static) -> Self {
        Self {
            store: Box::new(store),
        }
    }

    /// Room for a record of any change `session` may take.
    fn room_for(&self, session: &WriteSession) -> Result<Reservation, ChangeError> {
        self.store
            .reserve(session.reading().byte_len, SESSION_BYTE_LIMIT)
            .map_err(ChangeError::NoRoom)
    }

    /// Reserve room for `session`, which its `open()` staged already with
    /// `O_TRUNC`.
    ///
    /// # Errors
    ///
    /// Returns [`ChangeError::NoRoom`] when there is none. The `open()` must
    /// then be refused.
    pub(crate) fn opened_staged(&self, session: &mut WriteSession) -> Result<(), ChangeError> {
        session.keeping.room = Some(self.room_for(session)?);
        Ok(())
    }

    /// Apply `change` to `session`, with room reserved for its record before
    /// any of it is accepted.
    ///
    /// # Errors
    ///
    /// Returns why the change was not taken. The session is then exactly as
    /// it was, and holds no more room than it did.
    pub(crate) fn change(
        &self,
        session: &mut WriteSession,
        change: impl FnOnce(&mut WriteSession) -> Result<(), StageError>,
    ) -> Result<(), ChangeError> {
        session.takes_changes().map_err(ChangeError::Session)?;
        let had_room = session.keeping.room.is_some();
        if !had_room {
            session.keeping.room = Some(self.room_for(session)?);
        }
        let changed = change(session);
        if !had_room && (changed.is_err() || !session.is_staged()) {
            self.give_back(session);
        }
        changed.map_err(ChangeError::Session)
    }

    /// Give back the room `session` holds, if it holds any.
    fn give_back(&self, session: &mut WriteSession) {
        if let Some(room) = session.keeping.room.take() {
            self.store.release(room);
        }
    }

    /// Act on what `submitted_by` proposed for `session`, a file at `path`,
    /// which was answered with `receipt`. The slot of the record is given
    /// when the answer made one.
    ///
    /// This is where `ids` finishes an operation, and so where the mount
    /// lets the aperture forget it. A save that was made leaves nothing to
    /// keep. A refusal is finished with once its record is kept. Whatever got
    /// no decision is not finished with.
    pub(crate) fn answered(
        &self,
        session: &mut WriteSession,
        path: &[u8],
        submitted_by: WriteCall,
        ids: &OperationIds,
        receipt: Receipt,
    ) -> Option<usize> {
        let operation = receipt.operation();
        let kept_as = |outcome, submitted_by, receipt| Keeping {
            operation,
            outcome,
            submitted_by,
            receipt,
        };
        match session.saved() {
            Ok(()) => {
                session.keeping.undecided = None;
                self.give_back(session);
                if let Some(operation) = operation {
                    ids.finish(operation);
                }
                None
            }
            Err(SaveError::Stale | SaveError::Refused(_)) => {
                session.keeping.undecided = None;
                let refused = kept_as(KeptOutcome::Obstructed, Some(submitted_by), receipt);
                let slot = self.keep(session, path, refused)?;
                if let Some(operation) = operation {
                    ids.finish(operation);
                }
                Some(slot)
            }
            // The aperture turned it away before anything was submitted, and
            // had stated no such limit. Its number stays unfinished.
            Err(SaveError::TooLarge) => {
                let turned_away = kept_as(KeptOutcome::NeverSubmitted, None, receipt);
                self.keep(session, path, turned_away)
            }
            // A session's own answer is never that the window is full, because
            // nothing was proposed then.
            Err(SaveError::Undecided | SaveError::WindowFull) => {
                let submitted_by = session
                    .keeping
                    .undecided
                    .take()
                    .map_or(submitted_by, |earlier| earlier.submitted_by);
                session.keeping.undecided = Some(Submission {
                    receipt,
                    submitted_by,
                });
                None
            }
        }
    }

    /// Keep what `session` still holds that has no decision, now that its
    /// handle is released at `time`. The operation and the slot of the
    /// record are given when there was something to keep.
    ///
    /// A change that was never submitted has no operation. Its record gets
    /// a name from `ids`, which no proposal will ever carry. An operation
    /// whose outcome is not known stays unfinished in `ids`.
    pub(crate) fn released(
        &self,
        session: &mut WriteSession,
        path: &[u8],
        ids: &OperationIds,
        time: Option<SystemTime>,
    ) -> Option<(Option<FileOperationId>, usize)> {
        // Content past the limit still has its room when it was never
        // proposed. When the aperture turned it away, its record has the room.
        let holds_unkept = match session.saved() {
            Err(SaveError::Undecided) => true,
            Err(SaveError::TooLarge) => session.keeping.room.is_some(),
            Ok(()) | Err(SaveError::Stale | SaveError::Refused(_) | SaveError::WindowFull) => false,
        };
        if !holds_unkept {
            self.give_back(session);
            return None;
        }
        let unknown = session.unknown_outcome().map(|(operation, _)| operation);
        let operation = unknown.or_else(|| ids.name_unsubmitted());
        let outcome = if unknown.is_some() {
            KeptOutcome::Unknown
        } else {
            KeptOutcome::NeverSubmitted
        };
        let (receipt, submitted_by) = match session.keeping.undecided.take() {
            Some(submission) => (submission.receipt, Some(submission.submitted_by)),
            None => (
                Receipt::unreported(&Unreported {
                    operation,
                    outcome,
                    site: session.site(),
                    basis: session.basis(),
                    bytes: session.bytes(),
                    time,
                }),
                None,
            ),
        };
        self.keep(
            session,
            path,
            Keeping {
                operation,
                outcome,
                submitted_by,
                receipt,
            },
        )
        .map(|slot| (operation, slot))
    }

    /// Make the record of what `session` holds, in the room it reserved.
    fn keep(&self, session: &mut WriteSession, path: &[u8], keeping: Keeping) -> Option<usize> {
        let Some(room) = session.keeping.room.take() else {
            tracing::error!(
                bytes = session.byte_len(),
                "a change was accepted with no room for its record, and is lost"
            );
            return None;
        };
        let reading = session.reading();
        let receipt = keeping.receipt.for_record(&Recorded {
            outcome: keeping.outcome,
            path,
            submitted_by: keeping.submitted_by.map(WriteCall::name),
            original: reading.content_digest,
            original_bytes: reading.byte_len,
            proposed_bytes: session.byte_len(),
            survives_unmount: self.store.survives_unmount(),
        });
        Some(self.store.keep(
            room,
            KeptProposal {
                operation_id: keeping.operation.map(|operation| operation.to_string()),
                path: path.to_vec(),
                outcome: keeping.outcome,
                original: reading.bytes.clone(),
                proposed: session.bytes().to_vec(),
                receipt: receipt.into_bytes(),
            },
        ))
    }

    /// The record in `slot`, if there is one.
    pub(crate) fn record(&self, slot: usize) -> Option<Arc<KeptProposal>> {
        self.store.record(slot)
    }

    /// How many records there are.
    pub(crate) fn count(&self) -> usize {
        self.store.usage().records
    }

    /// The bytes of `/.warp/intents/index` now.
    pub(crate) fn index(&self) -> Vec<u8> {
        let usage = self.store.usage();
        let mut json = format!(
            "{{\"schema_version\":{WARP_DIAGNOSTICS_SCHEMA_VERSION},\"slots\":{},\
             \"survives_unmount\":{},\"records\":[",
            usage.slots,
            self.store.survives_unmount(),
        );
        for (slot, record) in (0..usage.records).filter_map(|slot| Some((slot, self.record(slot)?)))
        {
            // A `String` takes whatever is written to it.
            let _ = write!(
                json,
                "{}{{\"slot\":\"{}\",\"operation_id\":{},\"outcome\":\"{}\",\"path\":{},\
                 \"original_bytes\":{},\"proposed_bytes\":{}}}",
                if slot == 0 { "" } else { "," },
                recovery_slot_name(slot),
                record
                    .operation_id
                    .as_deref()
                    .map_or_else(|| "null".to_owned(), string),
                record.outcome.as_str(),
                string(&String::from_utf8_lossy(&record.path)),
                record.original.len(),
                record.proposed.len(),
            );
        }
        json.push_str("]}\n");
        json.into_bytes()
    }

    /// What `/.warp/stats` says of the records, as further members of its
    /// JSON body. Each number has a fixed width, as the others there do.
    pub(crate) fn stats_members(&self) -> String {
        let usage = self.store.usage();
        let count = |count: usize| u64::try_from(count).unwrap_or(u64::MAX);
        format!(
            ",\"recovery_record_count\":{:>20},\"recovery_reserved_count\":{:>20},\
             \"recovery_slot_limit\":{:>20},\"recovery_bytes\":{:>20},\
             \"recovery_byte_limit\":{:>20},\"recovery_survives_unmount\":{:>5}",
            count(usage.records),
            count(usage.reserved),
            count(usage.slots),
            usage.bytes,
            usage.byte_limit,
            self.store.survives_unmount(),
        )
    }

    /// Say what the end of the mount destroys, if it destroys anything.
    pub(crate) fn report_loss(&self) {
        let usage = self.store.usage();
        if self.store.survives_unmount() || (usage.records == 0 && usage.reserved == 0) {
            return;
        }
        tracing::error!(
            records = usage.records,
            unsaved_changes = usage.reserved,
            "the unmount destroyed {} recovery record(s) and {} unsaved change(s)",
            usage.records,
            usage.reserved,
        );
    }
}

/// The bytes of `part` of `record`.
pub(crate) fn part_of(record: &KeptProposal, part: RecoveryPart) -> &[u8] {
    match part {
        RecoveryPart::Original => &record.original,
        RecoveryPart::Proposed => &record.proposed,
        RecoveryPart::Receipt => &record.receipt,
    }
}
