// SPDX-License-Identifier: Apache-2.0
// © James Ross Ω FLYING•ROBOTS <https://github.com/flyingrobots>

//! The receipt of the most recent proposal, as `/.warp/intents/last` shows
//! it.
//!
//! A receipt reports what the file aperture answered and adds nothing to it.
//! What the aperture could not supply is present and says why. Two things
//! are the mount's own, and are named as such: how a proposal failed to get
//! an answer, and the host's time.
//!
//! A proposal can end without a decision, and an obstruction can answer the
//! retry of one that did. Neither says that the first submission was
//! refused, so neither has the disposition `Obstructed`.
//!
//! **Layer:** platform (no FUSE types; depends on Echo's `echo-file-aperture`
//! contract for what a receipt holds).

use std::fmt::{self, Write as _};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{SystemTime, UNIX_EPOCH};

use echo_file_aperture::{
    FileBasisToken, FileContentDecision, FileContentDigest, FileContentIntentReceipt,
    FileContentProposal, FileEvidence, FileEvidenceGap, FileObstructionReason, FileOperationId,
    FileProposalError, FileRuntimeEvidence, FileSiteId,
};
use warp_drive_core::{KeptOutcome, WARP_DIAGNOSTICS_SCHEMA_VERSION, recovery_slot_name};

/// Which submission of an operation a proposal is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Attempt {
    /// The operation was never sent before.
    First,
    /// The operation was sent before, and that ended with no decision.
    Retry,
}

/// A proposal that got no decision.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Unanswered {
    /// What the aperture said, or what kept the proposal from it.
    pub(crate) error: FileProposalError,
    /// Whether the proposal may have reached whatever decides it. A mount
    /// that cannot tell says that it may have.
    pub(crate) sent: bool,
}

/// What a proposal asked for, kept while it is sent.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Asked {
    attempt: Attempt,
    operation: FileOperationId,
    site: FileSiteId,
    basis: FileBasisToken,
    input: FileContentDigest,
}

impl Asked {
    /// What `proposal` asks for, as `attempt`.
    pub(crate) fn by(proposal: &FileContentProposal, attempt: Attempt) -> Self {
        Self {
            attempt,
            operation: proposal.operation_id,
            site: proposal.site_id,
            basis: proposal.basis,
            input: FileContentDigest::for_bytes(&proposal.bytes),
        }
    }
}

/// Where a receipt's `observed_at` comes from. It gives nothing when the
/// host has no usable time.
pub(crate) type Clock = fn() -> Option<SystemTime>;

/// The host's wall clock.
pub(crate) fn host_clock() -> Option<SystemTime> {
    Some(SystemTime::now())
}

/// What was reported of one proposal.
#[derive(Debug, Clone)]
pub(crate) struct Receipt {
    operation: Option<FileOperationId>,
    /// Whether everything proposed is in the file.
    is_saved: bool,
    /// The JSON object, without the brace that ends it.
    members: String,
}

/// A staged change that ends with nothing said about it by an aperture.
pub(crate) struct Unreported<'a> {
    pub(crate) operation: Option<FileOperationId>,
    pub(crate) outcome: KeptOutcome,
    pub(crate) site: FileSiteId,
    pub(crate) basis: FileBasisToken,
    pub(crate) bytes: &'a [u8],
    pub(crate) time: Option<SystemTime>,
}

/// What a recovery record adds to the receipt of its proposal.
pub(crate) struct Recorded<'a> {
    pub(crate) outcome: KeptOutcome,
    pub(crate) path: &'a [u8],
    /// The callback that submitted it first, if one did.
    pub(crate) submitted_by: Option<&'static str>,
    pub(crate) original: FileContentDigest,
    pub(crate) original_bytes: u64,
    pub(crate) proposed_bytes: u64,
    pub(crate) survives_unmount: bool,
}

impl Receipt {
    /// The receipt of a proposal that `asked` and was `answered`, at `time`.
    fn of(
        asked: &Asked,
        answered: &Result<FileContentIntentReceipt, Unanswered>,
        time: Option<SystemTime>,
    ) -> Self {
        let is_saved = answered
            .as_ref()
            .is_ok_and(|receipt| receipt.decision.obstruction().is_none());
        Self {
            operation: Some(asked.operation),
            is_saved,
            members: rendered(asked, answered, time),
        }
    }

    /// The receipt of a change no aperture reported on.
    pub(crate) fn unreported(change: &Unreported<'_>) -> Self {
        let gap = match change.outcome {
            KeptOutcome::NeverSubmitted => Gap::Reported(FileEvidenceGap::NotSubmitted),
            KeptOutcome::Unknown | KeptOutcome::Obstructed => Gap::NoDecision,
        };
        Self {
            operation: change.operation,
            is_saved: false,
            members: members(
                &Named {
                    answers: None,
                    operation: change.operation,
                    site: change.site,
                    basis: change.basis,
                    input: FileContentDigest::for_bytes(change.bytes),
                },
                &Answered::nothing(change.outcome.as_str(), gap),
                change.time,
            ),
        }
    }

    /// The operation this reports on.
    pub(crate) const fn operation(&self) -> Option<FileOperationId> {
        self.operation
    }

    /// The whole receipt of a recovery record.
    pub(crate) fn for_record(&self, recorded: &Recorded<'_>) -> String {
        format!(
            "{},\"record\":{{\"outcome\":\"{}\",\"path\":{},\"submitted_by\":{},\
             \"original_digest\":\"{}\",\"original_bytes\":{},\"proposed_bytes\":{},\
             \"survives_unmount\":{}}}}}\n",
            self.members,
            recorded.outcome.as_str(),
            string(&String::from_utf8_lossy(recorded.path)),
            recorded
                .submitted_by
                .map_or_else(|| NULL.to_owned(), string),
            recorded.original,
            recorded.original_bytes,
            recorded.proposed_bytes,
            recorded.survives_unmount,
        )
    }

    /// The whole receipt as `/.warp/intents/last` shows it, with the record
    /// in `slot` named.
    fn as_last(&self, slot: Option<usize>) -> String {
        let record = match slot {
            Some(slot) => format!("\"/.warp/intents/{}\"", recovery_slot_name(slot)),
            None if self.is_saved => NULL.to_owned(),
            None => unavailable(Gap::StillOpen),
        };
        format!("{},\"record\":{record}}}\n", self.members)
    }
}

/// The receipt of a mount's most recent proposal.
#[derive(Debug)]
pub(crate) struct LastReceipt {
    last: Mutex<Option<(Receipt, Option<usize>)>>,
    clock: Clock,
}

impl LastReceipt {
    /// The state before anything is proposed. Receipts will carry the time
    /// `clock` gives.
    pub(crate) const fn new(clock: Clock) -> Self {
        Self {
            last: Mutex::new(None),
            clock,
        }
    }

    /// Record how a proposal that `asked` was answered. It replaces the
    /// receipt before it.
    pub(crate) fn record(
        &self,
        asked: &Asked,
        answered: &Result<FileContentIntentReceipt, Unanswered>,
    ) -> Receipt {
        let receipt = Receipt::of(asked, answered, self.now());
        *self.last() = Some((receipt.clone(), None));
        receipt
    }

    /// The proposal of `operation` is kept in `slot`. A receipt of another
    /// operation is left as it is.
    pub(crate) fn kept(&self, operation: Option<FileOperationId>, slot: usize) {
        if let Some((receipt, kept)) = self.last().as_mut()
            && receipt.operation == operation
        {
            *kept = Some(slot);
        }
    }

    /// The host's time, for a record.
    pub(crate) fn now(&self) -> Option<SystemTime> {
        (self.clock)()
    }

    /// The bytes of `/.warp/intents/last` now.
    pub(crate) fn bytes(&self) -> Vec<u8> {
        self.last()
            .as_ref()
            .map_or_else(before_any_proposal, |(receipt, slot)| {
                receipt.as_last(*slot)
            })
            .into_bytes()
    }

    /// The value, locked. It is replaced whole, so one a panic left behind
    /// is whole.
    fn last(&self) -> MutexGuard<'_, Option<(Receipt, Option<usize>)>> {
        self.last.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// What the file holds before anything is proposed.
fn before_any_proposal() -> String {
    format!(
        "{{\"schema_version\":{WARP_DIAGNOSTICS_SCHEMA_VERSION},\"disposition\":\"None\",\
         \"because\":\"nothing has been proposed on this mount\"}}\n"
    )
}

/// Why a field has no value. The first kind is the aperture's reason and
/// the others are the mount's.
#[derive(Clone, Copy)]
enum Gap {
    /// The aperture said why.
    Reported(FileEvidenceGap),
    /// The aperture answered nothing.
    NoDecision,
    /// The answer was to a retry and does not say what the first submission
    /// did.
    OutcomeUnknown,
    /// The host gave no usable time.
    NoTime,
    /// The record of the proposal is made when its handle is released.
    StillOpen,
}

impl Gap {
    /// The reason's name and its words.
    fn named(self) -> (&'static str, String) {
        match self {
            Self::Reported(gap) => (
                match gap {
                    FileEvidenceGap::NoRuntime => "NoRuntime",
                    FileEvidenceGap::NotSubmitted => "NotSubmitted",
                    FileEvidenceGap::Refused => "Refused",
                    FileEvidenceGap::UnverifiedBasis => "UnverifiedBasis",
                    FileEvidenceGap::NotReported => "NotReported",
                },
                gap.to_string(),
            ),
            Self::NoDecision => ("NoDecision", "the proposal got no decision".to_owned()),
            Self::OutcomeUnknown => (
                "OutcomeUnknown",
                "the outcome of the first submission is not known".to_owned(),
            ),
            Self::NoTime => ("NoTime", "the host gave no usable time".to_owned()),
            Self::StillOpen => (
                "StillOpen",
                "the file is still open, and its record is kept when it is closed".to_owned(),
            ),
        }
    }
}

/// A JSON string of `text`.
pub(crate) fn string(text: &str) -> String {
    let mut json = String::with_capacity(text.len() + 2);
    json.push('"');
    for character in text.chars() {
        match character {
            '"' => json.push_str("\\\""),
            '\\' => json.push_str("\\\\"),
            control if control.is_control() => {
                // Every control character is below U+00A0. A `String` takes
                // whatever is written to it.
                let _ = write!(json, "\\u{:04x}", u32::from(control));
            }
            other => json.push(other),
        }
    }
    json.push('"');
    json
}

/// The JSON of a field that has no value.
fn unavailable(gap: Gap) -> String {
    let (name, because) = gap.named();
    format!(
        "{{\"unavailable\":\"{name}\",\"because\":{}}}",
        string(&because)
    )
}

/// The JSON of one piece of evidence that prints as a name.
fn evidence(evidence: FileEvidence<impl fmt::Display>) -> String {
    match evidence {
        FileEvidence::Available(value) => string(&value.to_string()),
        FileEvidence::Unavailable(gap) => unavailable(Gap::Reported(gap)),
    }
}

/// The contract's name for an obstruction.
const fn obstruction(reason: FileObstructionReason) -> &'static str {
    match reason {
        FileObstructionReason::StaleBasis => "StaleBasis",
        FileObstructionReason::UnknownBasis => "UnknownBasis",
        FileObstructionReason::FootprintConflict => "FootprintConflict",
        FileObstructionReason::PolicyDenied => "PolicyDenied",
        FileObstructionReason::MissingEvidence => "MissingEvidence",
        FileObstructionReason::UnresolvedSite => "UnresolvedSite",
    }
}

/// The fields of a receipt that depend on how the proposal was answered,
/// each as JSON.
struct Answered {
    disposition: &'static str,
    obstruction: String,
    prior_revision: String,
    settled_revision: String,
    result_digest: String,
    updated_basis: String,
    runtime: String,
    tick: String,
    failure: String,
    retry_answer: String,
}

/// The JSON of what a runtime retained, and of the tick beside it.
fn runtime(runtime: &FileRuntimeEvidence) -> (String, String) {
    let tick = match runtime.tick {
        FileEvidence::Available(tick) => tick.to_string(),
        FileEvidence::Unavailable(gap) => unavailable(Gap::Reported(gap)),
    };
    (
        format!(
            "{{\"reference\":{},\"submission\":{},\"commit\":{},\
             \"state_root_before\":{},\"state_root_after\":{}}}",
            evidence(runtime.reference),
            evidence(runtime.submission),
            evidence(runtime.commit),
            evidence(runtime.state_root_before),
            evidence(runtime.state_root_after),
        ),
        tick,
    )
}

const NULL: &str = "null";

impl Answered {
    /// Nothing is known but `disposition`. Every other field is missing for
    /// `gap`.
    fn nothing(disposition: &'static str, gap: Gap) -> Self {
        let missing = || unavailable(gap);
        Self {
            disposition,
            obstruction: NULL.to_owned(),
            prior_revision: missing(),
            settled_revision: missing(),
            result_digest: missing(),
            updated_basis: missing(),
            runtime: format!(
                "{{\"reference\":{0},\"submission\":{0},\"commit\":{0},\
                 \"state_root_before\":{0},\"state_root_after\":{0}}}",
                missing()
            ),
            tick: missing(),
            failure: NULL.to_owned(),
            retry_answer: NULL.to_owned(),
        }
    }

    /// The answer in `receipt`, for a proposal it answers itself.
    fn decided(receipt: &FileContentIntentReceipt) -> Self {
        let (runtime, tick) = runtime(&receipt.runtime);
        let (disposition, obstructed) = match &receipt.decision {
            FileContentDecision::Committed { .. } => ("Committed", NULL.to_owned()),
            FileContentDecision::Unchanged { .. } => ("Unchanged", NULL.to_owned()),
            FileContentDecision::Obstructed { reason } => {
                ("Obstructed", string(obstruction(*reason)))
            }
        };
        Self {
            disposition,
            obstruction: obstructed,
            prior_revision: evidence(receipt.prior_revision),
            settled_revision: evidence(receipt.settled_revision),
            result_digest: evidence(receipt.result_digest()),
            updated_basis: evidence(receipt.updated_basis()),
            runtime,
            tick,
            failure: NULL.to_owned(),
            retry_answer: NULL.to_owned(),
        }
    }

    /// The answer in `receipt`, an obstruction for `reason` that a retry got.
    /// It may be an obstruction met while asking, and not what became of the
    /// first submission, so the outcome stays unknown.
    fn obstructed_retry(receipt: &FileContentIntentReceipt, reason: FileObstructionReason) -> Self {
        let (runtime, tick) = runtime(&receipt.runtime);
        Self {
            prior_revision: evidence(receipt.prior_revision),
            retry_answer: format!(
                "{{\"disposition\":\"Obstructed\",\"obstruction\":\"{}\",\
                 \"runtime\":{runtime},\"tick\":{tick}}}",
                obstruction(reason)
            ),
            ..Self::nothing("Unknown", Gap::OutcomeUnknown)
        }
    }

    /// No answer.
    fn unanswered(attempt: Attempt, unanswered: &Unanswered) -> Self {
        let (kind, sent) = match &unanswered.error {
            FileProposalError::MalformedRequest(_) => ("MalformedRequest", false),
            FileProposalError::InfrastructureFailure { .. } => {
                ("InfrastructureFailure", unanswered.sent)
            }
            FileProposalError::IndeterminateSettlement { .. } => ("IndeterminateSettlement", true),
            FileProposalError::OutcomeUnknown { .. } => ("OutcomeUnknown", false),
            FileProposalError::WindowFull { .. } => ("WindowFull", false),
        };
        // Nothing was submitted for a proposal whose outcome the aperture
        // does not know. An earlier submission of the operation may have been
        // saved, also when the mount knows of none.
        let is_forgotten = matches!(unanswered.error, FileProposalError::OutcomeUnknown { .. });
        let may_have_landed = sent || attempt == Attempt::Retry || is_forgotten;
        Self {
            failure: format!(
                "{{\"kind\":\"{kind}\",\"sent\":{sent},\
                 \"save_may_have_landed\":{may_have_landed},\"detail\":{}}}",
                string(&unanswered.error.to_string())
            ),
            ..Self::nothing(
                if may_have_landed {
                    "Unknown"
                } else {
                    "NotSaved"
                },
                Gap::NoDecision,
            )
        }
    }
}

/// What a receipt says of the change it is about.
struct Named {
    answers: Option<&'static str>,
    operation: Option<FileOperationId>,
    site: FileSiteId,
    basis: FileBasisToken,
    input: FileContentDigest,
}

/// The receipt of a proposal that `asked` and was `answered`, at `time`,
/// without the brace that ends it.
fn rendered(
    asked: &Asked,
    answered: &Result<FileContentIntentReceipt, Unanswered>,
    time: Option<SystemTime>,
) -> String {
    let fields = match answered {
        Ok(receipt) => match (asked.attempt, receipt.decision.obstruction()) {
            (Attempt::Retry, Some(reason)) => Answered::obstructed_retry(receipt, reason),
            _ => Answered::decided(receipt),
        },
        Err(unanswered) => Answered::unanswered(asked.attempt, unanswered),
    };
    let named = Named {
        answers: Some(match asked.attempt {
            Attempt::First => "first submission",
            Attempt::Retry => "retry",
        }),
        operation: Some(asked.operation),
        site: asked.site,
        basis: asked.basis,
        input: asked.input,
    };
    members(&named, &fields, time)
}

/// The JSON of a receipt for what is `named`, answered with `fields` at
/// `time`, without the brace that ends it.
fn members(named: &Named, fields: &Answered, time: Option<SystemTime>) -> String {
    let observed_at = time
        .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
        .map_or_else(
            || unavailable(Gap::NoTime),
            |since| format!("{{\"clock\":\"host\",\"unix_ms\":{}}}", since.as_millis()),
        );
    format!(
        "{{\"schema_version\":{WARP_DIAGNOSTICS_SCHEMA_VERSION},\
         \"disposition\":\"{}\",\"obstruction\":{},\"answers\":{},\
         \"operation_id\":{},\"site_id\":\"{}\",\
         \"previous_basis\":\"{}\",\"updated_basis\":{},\
         \"input_digest\":\"{}\",\"result_digest\":{},\
         \"prior_revision\":{},\"settled_revision\":{},\
         \"runtime\":{},\"tick\":{},\"observed_at\":{observed_at},\
         \"failure\":{},\"retry_answer\":{}",
        fields.disposition,
        fields.obstruction,
        named.answers.map_or_else(|| NULL.to_owned(), string),
        named
            .operation
            .map_or_else(|| NULL.to_owned(), |id| string(&id.to_string())),
        named.site,
        named.basis,
        fields.updated_basis,
        named.input,
        fields.result_digest,
        fields.prior_revision,
        fields.settled_revision,
        fields.runtime,
        fields.tick,
        fields.failure,
        fields.retry_answer,
    )
}

#[cfg(test)]
mod tests {
    use std::num::NonZeroU64;
    use std::time::{Duration, SystemTime, UNIX_EPOCH};

    use echo_file_aperture::{
        FileApertureError, FileApertureIncarnation, FileBasisToken, FileCommitId,
        FileContentDecision, FileContentDigest, FileContentIntentReceipt, FileContentRevision,
        FileEvidence, FileEvidenceGap, FileEvidenceRef, FileObstructionReason, FileOperationId,
        FileProposalError, FileRuntimeEvidence, FileSessionId, FileSettlementTick, FileSiteId,
        FileStateRoot, FileSubmissionId,
    };

    use super::{Asked, Attempt, LastReceipt, Unanswered, string};

    /// The operation every receipt here is about: the third session of the
    /// aperture named by sixteen ones, and the first number in it.
    const fn operation() -> FileOperationId {
        let aperture = FileApertureIncarnation::from_bytes([1; 16]);
        FileOperationId::new(FileSessionId::from_parts(aperture, 2), NonZeroU64::MIN)
    }

    /// What every receipt here answers.
    fn asked(attempt: Attempt) -> Asked {
        Asked {
            attempt,
            operation: operation(),
            site: FileSiteId::from_bytes([2; 32]),
            basis: FileBasisToken::from_bytes([3; 32]),
            input: FileContentDigest::from_bytes([4; 32]),
        }
    }

    /// `byte` as a receipt prints a digest of it.
    fn hex(byte: u8) -> String {
        format!("\"{}\"", format!("{byte:02x}").repeat(32))
    }

    /// A refusal for `reason` by a runtime that kept `runtime` of it.
    fn refused(
        reason: FileObstructionReason,
        runtime: FileRuntimeEvidence,
    ) -> Result<FileContentIntentReceipt, Unanswered> {
        Ok(FileContentIntentReceipt {
            operation_id: operation(),
            site_id: FileSiteId::from_bytes([2; 32]),
            previous_basis: FileBasisToken::from_bytes([3; 32]),
            input_digest: FileContentDigest::from_bytes([4; 32]),
            decision: FileContentDecision::Obstructed { reason },
            prior_revision: FileEvidence::Available(FileContentRevision::from_bytes([5; 32])),
            settled_revision: FileEvidence::Unavailable(FileEvidenceGap::Refused),
            runtime,
        })
    }

    /// What the file holds after `answered`, by a host with no clock.
    fn receipt(
        attempt: Attempt,
        answered: &Result<FileContentIntentReceipt, Unanswered>,
    ) -> String {
        let last = LastReceipt::new(|| None);
        last.record(&asked(attempt), answered);
        String::from_utf8_lossy(&last.bytes()).into_owned()
    }

    const NO_RUNTIME: FileRuntimeEvidence =
        FileRuntimeEvidence::unavailable(FileEvidenceGap::NoRuntime);

    #[test]
    fn before_any_proposal_the_file_says_so() {
        let last = LastReceipt::new(|| None);

        assert_eq!(
            last.bytes(),
            b"{\"schema_version\":1,\"disposition\":\"None\",\
              \"because\":\"nothing has been proposed on this mount\"}\n"
        );
    }

    /// The whole document, so that a field cannot be renamed, dropped or
    /// moved unnoticed. The runtime supplied everything here.
    #[test]
    fn a_receipt_reports_every_field_the_runtime_supplied() {
        let runtime = FileRuntimeEvidence {
            reference: FileEvidence::Available(FileEvidenceRef::from_bytes([6; 32])),
            submission: FileEvidence::Available(FileSubmissionId::from_bytes([7; 32])),
            commit: FileEvidence::Available(FileCommitId::from_bytes([8; 32])),
            state_root_before: FileEvidence::Available(FileStateRoot::from_bytes([9; 32])),
            state_root_after: FileEvidence::Available(FileStateRoot::from_bytes([10; 32])),
            tick: FileEvidence::Available(FileSettlementTick::from_u64(11)),
        };
        let clock = || Some(UNIX_EPOCH + Duration::from_millis(12));
        let last = LastReceipt::new(clock);
        let gone = "{\"unavailable\":\"Refused\",\"because\":\"the proposal was refused\"}";

        last.record(
            &asked(Attempt::First),
            &refused(FileObstructionReason::StaleBasis, runtime),
        );

        let expected = [
            "{\"schema_version\":1,\"disposition\":\"Obstructed\",\"obstruction\":\"StaleBasis\"",
            "\"answers\":\"first submission\"",
            &format!("\"operation_id\":\"{}/2/1\"", "01".repeat(16)),
            &format!("\"site_id\":{}", hex(2)),
            &format!("\"previous_basis\":{}", hex(3)),
            &format!("\"updated_basis\":{gone}"),
            &format!("\"input_digest\":{}", hex(4)),
            &format!("\"result_digest\":{gone}"),
            &format!("\"prior_revision\":{}", hex(5)),
            &format!("\"settled_revision\":{gone}"),
            &format!("\"runtime\":{{\"reference\":{}", hex(6)),
            &format!("\"submission\":{}", hex(7)),
            &format!("\"commit\":{}", hex(8)),
            &format!("\"state_root_before\":{}", hex(9)),
            &format!("\"state_root_after\":{}}}", hex(10)),
            "\"tick\":11",
            "\"observed_at\":{\"clock\":\"host\",\"unix_ms\":12}",
            "\"failure\":null",
            "\"retry_answer\":null",
            &format!(
                "\"record\":{{\"unavailable\":\"StillOpen\",\"because\":\"{}\"}}}}\n",
                "the file is still open, and its record is kept when it is closed"
            ),
        ]
        .join(",");
        assert_eq!(String::from_utf8_lossy(&last.bytes()), expected);
    }

    /// Two of these reach a program as the same errno.
    #[test]
    fn every_obstruction_has_a_name_of_its_own() {
        for (reason, name) in [
            (FileObstructionReason::StaleBasis, "StaleBasis"),
            (FileObstructionReason::UnknownBasis, "UnknownBasis"),
            (
                FileObstructionReason::FootprintConflict,
                "FootprintConflict",
            ),
            (FileObstructionReason::PolicyDenied, "PolicyDenied"),
            (FileObstructionReason::MissingEvidence, "MissingEvidence"),
            (FileObstructionReason::UnresolvedSite, "UnresolvedSite"),
        ] {
            let json = receipt(Attempt::First, &refused(reason, NO_RUNTIME));
            let member = format!("\"disposition\":\"Obstructed\",\"obstruction\":\"{name}\",");
            assert!(json.contains(&member), "{json}");
        }
    }

    /// How a proposal ended with no decision, whether it was sent, which
    /// attempt it was, and what the receipt makes of it.
    #[test]
    fn a_proposal_with_no_decision_says_what_failed_and_whether_the_save_may_have_landed() {
        let infrastructure = FileProposalError::InfrastructureFailure {
            detail: "it \"broke\"".to_owned(),
        };
        let indeterminate = FileProposalError::IndeterminateSettlement {
            detail: "no answer".to_owned(),
        };
        let malformed = FileProposalError::MalformedRequest(FileApertureError::LengthOverflow);
        let too_large = FileProposalError::MalformedRequest(FileApertureError::ContentTooLarge {
            len: 9,
            limit: 8,
        });
        let forgotten = FileProposalError::OutcomeUnknown {
            operation_id: operation(),
        };
        let full = FileProposalError::WindowFull {
            operation_id: operation(),
            last: 0,
        };
        let first = Attempt::First;
        for (error, was_sent, attempt, disposition, failure) in [
            (
                &infrastructure,
                false,
                first,
                "NotSaved",
                "\"InfrastructureFailure\",\"sent\":false,\"save_may_have_landed\":false",
            ),
            (
                &infrastructure,
                true,
                first,
                "Unknown",
                "\"InfrastructureFailure\",\"sent\":true,\"save_may_have_landed\":true",
            ),
            (
                &indeterminate,
                true,
                first,
                "Unknown",
                "\"IndeterminateSettlement\",\"sent\":true,\"save_may_have_landed\":true",
            ),
            (
                &malformed,
                true,
                first,
                "NotSaved",
                "\"MalformedRequest\",\"sent\":false,\"save_may_have_landed\":false",
            ),
            (
                &infrastructure,
                false,
                Attempt::Retry,
                "Unknown",
                "\"InfrastructureFailure\",\"sent\":false,\"save_may_have_landed\":true",
            ),
            (
                &too_large,
                true,
                first,
                "NotSaved",
                "\"MalformedRequest\",\"sent\":false,\"save_may_have_landed\":false",
            ),
            // An operation the aperture forgot may have been saved.
            (
                &forgotten,
                true,
                first,
                "Unknown",
                "\"OutcomeUnknown\",\"sent\":false,\"save_may_have_landed\":true",
            ),
            (
                &full,
                true,
                first,
                "NotSaved",
                "\"WindowFull\",\"sent\":false,\"save_may_have_landed\":false",
            ),
        ] {
            let answered = Err(Unanswered {
                error: error.clone(),
                sent: was_sent,
            });
            let json = receipt(attempt, &answered);
            let starts = format!("{{\"schema_version\":1,\"disposition\":\"{disposition}\",");
            assert!(json.starts_with(&starts), "{json}");
            assert!(
                json.contains(&format!("\"failure\":{{\"kind\":{failure},\"detail\":\"")),
                "{json}"
            );
            assert!(json.contains("\"commit\":{\"unavailable\":\"NoDecision\""));
        }
    }

    /// `operation_id`, `tick` and `observed_at` are three fields. The time is
    /// the host's, and a receipt without one is whole.
    #[test]
    fn the_hosts_time_is_kept_apart_and_may_be_missing() {
        let answered = refused(FileObstructionReason::StaleBasis, NO_RUNTIME);
        let before_1970 = || SystemTime::checked_sub(&UNIX_EPOCH, Duration::from_secs(1));
        for clock in [(|| None) as super::Clock, before_1970] {
            let last = LastReceipt::new(clock);
            last.record(&asked(Attempt::First), &answered);
            let json = String::from_utf8_lossy(&last.bytes()).into_owned();
            assert!(json.contains("\"tick\":{\"unavailable\":\"NoRuntime\""));
            assert!(json.contains("\"observed_at\":{\"unavailable\":\"NoTime\""));
            assert!(json.contains("\"failure\":null,\"retry_answer\":null,"));
            assert!(json.ends_with("}\n"));
        }
    }

    #[test]
    fn a_detail_is_escaped_as_json_requires() {
        assert_eq!(
            string("a\"b\\c\nd\u{7f}é"),
            "\"a\\\"b\\\\c\\u000ad\\u007fé\""
        );
    }
}
