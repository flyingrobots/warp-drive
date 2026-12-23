// SPDX-License-Identifier: Apache-2.0
// © James Ross Ω FLYING•ROBOTS <https://github.com/flyingrobots>

//! The recovery port — where a mount keeps a proposal that was not saved.
//!
//! A mount reserves room before it accepts a change, so every change it
//! accepts has room for its record. A reservation ends in one of two ways:
//! it is given back when the change was saved, or it becomes the record.
//!
//! [`InMemoryRecovery`] is the only store today. Its records go when the
//! mount does, and it says so.
//!
//! `docs/topics/write-path-recovery/README.md` has the owner's rulings.
//!
//! **Layer:** core (no FUSE types, no Echo types, no clock).

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

/// How many records an [`InMemoryRecovery`] holds at most, reservations
/// included.
pub const RECOVERY_SLOTS: usize = 64;

/// How many bytes an [`InMemoryRecovery`] holds at most, reservations
/// included: 1.5 GiB.
pub const RECOVERY_BYTE_LIMIT: u64 = 1536 * 1024 * 1024;

/// How many bytes a reservation counts for a record's receipt and path.
pub const RECOVERY_METADATA_BYTES: u64 = 64 * 1024;

/// What is known about a kept proposal.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeptOutcome {
    /// It was submitted and refused.
    Obstructed,
    /// It was submitted, and whether it was saved is not known.
    Unknown,
    /// It was never submitted.
    NeverSubmitted,
}

impl KeptOutcome {
    /// The outcome's name in a receipt and in the index.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Obstructed => "Obstructed",
            Self::Unknown => "Unknown",
            Self::NeverSubmitted => "NeverSubmitted",
        }
    }
}

/// A proposal to keep.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeptProposal {
    /// The identity of the operation, as text, or `None` when the mount had
    /// no identity left to give.
    pub operation_id: Option<String>,
    /// The path of the file when the proposal was made.
    pub path: Vec<u8>,
    /// What is known about it.
    pub outcome: KeptOutcome,
    /// What the file held at the proposal's basis.
    pub original: Vec<u8>,
    /// What the writer proposed.
    pub proposed: Vec<u8>,
    /// The receipt, without the address the record is kept at.
    pub receipt: Vec<u8>,
}

impl KeptProposal {
    /// How many bytes keeping this takes.
    fn size(&self) -> u64 {
        [&self.path, &self.original, &self.proposed, &self.receipt]
            .iter()
            .fold(0, |total, part| {
                total.saturating_add(u64::try_from(part.len()).unwrap_or(u64::MAX))
            })
    }
}

/// Room for one record. It is given back to the store that made it, with
/// [`RecoveryStore::release`] or [`RecoveryStore::keep`].
#[derive(Debug, PartialEq, Eq)]
#[must_use = "room that is not given back stays reserved until the mount ends"]
pub struct Reservation {
    bytes: u64,
}

/// Why a store has no room for another record.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecoveryFull {
    /// Every slot holds a record or is reserved.
    Slots,
    /// The record could need more bytes than are left.
    Bytes,
}

/// How much of a store is in use.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RecoveryUsage {
    /// Records kept.
    pub records: usize,
    /// Reservations held for changes that have no outcome yet.
    pub reserved: usize,
    /// Records and reservations the store holds at most.
    pub slots: usize,
    /// Bytes taken by both.
    pub bytes: u64,
    /// Bytes the store holds at most.
    pub byte_limit: u64,
}

/// Where a mount keeps proposals that were not saved.
///
/// Whatever stands behind it, a record is kept whole, is read back exactly,
/// and never changes. Its slot is its address, and no slot is given to a
/// second record. The number says in which order records were kept.
pub trait RecoveryStore: Send + Sync {
    /// Set room aside for a record of a change to a file that holds
    /// `original` bytes, of which the change may leave up to `proposed`.
    ///
    /// # Errors
    ///
    /// Returns which bound has no room left. Nothing is set aside then.
    fn reserve(&self, original: u64, proposed: u64) -> Result<Reservation, RecoveryFull>;

    /// Give back room whose change was saved, or was not made.
    fn release(&self, room: Reservation);

    /// Keep `proposal` in the room set aside for it, and give its slot.
    fn keep(&self, room: Reservation, proposal: KeptProposal) -> usize;

    /// The record in `slot`, if one is kept there.
    fn record(&self, slot: usize) -> Option<Arc<KeptProposal>>;

    /// How much of the store is in use.
    fn usage(&self) -> RecoveryUsage;

    /// Whether a record is still there after the mount ends.
    fn survives_unmount(&self) -> bool;
}

/// A store that keeps records in memory, for as long as it exists.
#[derive(Debug)]
pub struct InMemoryRecovery {
    held: Mutex<Held>,
    slots: usize,
    byte_limit: u64,
}

/// What an [`InMemoryRecovery`] holds.
#[derive(Debug, Default)]
struct Held {
    /// Each record at the index of its slot.
    records: Vec<Arc<KeptProposal>>,
    reserved: usize,
    bytes: u64,
}

impl InMemoryRecovery {
    /// An empty store of [`RECOVERY_SLOTS`] and [`RECOVERY_BYTE_LIMIT`].
    #[must_use]
    pub fn new() -> Self {
        Self::bounded(RECOVERY_SLOTS, RECOVERY_BYTE_LIMIT)
    }

    /// An empty store with bounds of its own. `slots` is at most
    /// [`RECOVERY_SLOTS`], because the mounted tree has no more.
    #[must_use]
    pub fn bounded(slots: usize, byte_limit: u64) -> Self {
        Self {
            held: Mutex::new(Held::default()),
            slots: slots.min(RECOVERY_SLOTS),
            byte_limit,
        }
    }

    /// What is held. Each change to it is a few assignments that cannot
    /// panic, so what a panicked thread left behind is whole.
    fn held(&self) -> MutexGuard<'_, Held> {
        self.held.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl Default for InMemoryRecovery {
    fn default() -> Self {
        Self::new()
    }
}

impl RecoveryStore for InMemoryRecovery {
    fn reserve(&self, original: u64, proposed: u64) -> Result<Reservation, RecoveryFull> {
        let bytes = original
            .saturating_add(proposed)
            .saturating_add(RECOVERY_METADATA_BYTES);
        let mut held = self.held();
        if held.records.len() + held.reserved >= self.slots {
            return Err(RecoveryFull::Slots);
        }
        let total = held
            .bytes
            .checked_add(bytes)
            .filter(|total| *total <= self.byte_limit)
            .ok_or(RecoveryFull::Bytes)?;
        held.bytes = total;
        held.reserved += 1;
        drop(held);
        Ok(Reservation { bytes })
    }

    fn release(&self, room: Reservation) {
        let mut held = self.held();
        held.bytes = held.bytes.saturating_sub(room.bytes);
        held.reserved = held.reserved.saturating_sub(1);
    }

    fn keep(&self, room: Reservation, proposal: KeptProposal) -> usize {
        let size = proposal.size();
        let record = Arc::new(proposal);
        let mut held = self.held();
        let slot = held.records.len();
        held.records.push(record);
        held.bytes = held.bytes.saturating_sub(room.bytes).saturating_add(size);
        held.reserved = held.reserved.saturating_sub(1);
        slot
    }

    fn record(&self, slot: usize) -> Option<Arc<KeptProposal>> {
        self.held().records.get(slot).map(Arc::clone)
    }

    fn usage(&self) -> RecoveryUsage {
        let held = self.held();
        RecoveryUsage {
            records: held.records.len(),
            reserved: held.reserved,
            slots: self.slots,
            bytes: held.bytes,
            byte_limit: self.byte_limit,
        }
    }

    fn survives_unmount(&self) -> bool {
        false
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Barrier;

    use super::{
        InMemoryRecovery, KeptOutcome, KeptProposal, RECOVERY_METADATA_BYTES, RECOVERY_SLOTS,
        RecoveryFull, RecoveryStore,
    };

    /// A refused proposal of `proposed` over `original`.
    fn refused(original: &[u8], proposed: &[u8]) -> KeptProposal {
        KeptProposal {
            operation_id: Some("00".to_owned()),
            path: b"/file".to_vec(),
            outcome: KeptOutcome::Obstructed,
            original: original.to_vec(),
            proposed: proposed.to_vec(),
            receipt: b"{}".to_vec(),
        }
    }

    /// Golden: what is kept is read back whole, in the order it was kept,
    /// and a later record changes no earlier one.
    #[test]
    fn a_record_is_read_back_exactly_from_the_slot_it_was_kept_in() {
        let store = InMemoryRecovery::new();
        let (first, second) = (refused(b"old", b"new"), refused(b"", b"other"));
        for (slot, proposal) in [&first, &second].into_iter().enumerate() {
            let room = store.reserve(3, 5);
            assert!(room.is_ok());
            let Ok(room) = room else { return };
            assert_eq!(store.keep(room, proposal.clone()), slot);
        }

        assert_eq!(store.record(0).as_deref(), Some(&first));
        assert_eq!(store.record(1).as_deref(), Some(&second));
        assert_eq!(store.record(2), None);
        assert_eq!(store.usage().records, 2);
    }

    /// A reservation takes its worst case, and gives back what the record
    /// did not need or everything when nothing is kept.
    #[test]
    fn room_is_counted_when_reserved_and_corrected_when_it_ends() {
        let store = InMemoryRecovery::new();
        let (kept, saved) = (store.reserve(3, 100), store.reserve(3, 100));
        assert!(kept.is_ok() && saved.is_ok());
        let (Ok(kept), Ok(saved)) = (kept, saved) else {
            return;
        };
        let usage = store.usage();
        assert_eq!((usage.records, usage.reserved), (0, 2));
        assert_eq!(usage.bytes, 2 * (103 + RECOVERY_METADATA_BYTES));

        store.release(saved);
        store.keep(kept, refused(b"old", b"new"));

        let usage = store.usage();
        assert_eq!((usage.records, usage.reserved), (1, 0));
        assert_eq!(usage.bytes, 3 + 3 + 5 + 2);
    }

    /// A record and a reservation each take a slot, and a refusal takes
    /// nothing.
    #[test]
    fn a_store_with_every_slot_taken_reserves_no_more() {
        let store = InMemoryRecovery::bounded(2, u64::MAX);
        let (kept, open) = (store.reserve(0, 0), store.reserve(0, 0));
        assert!(kept.is_ok() && open.is_ok());
        let (Ok(kept), Ok(open)) = (kept, open) else {
            return;
        };
        store.keep(kept, refused(b"", b""));
        let before = store.usage();

        assert_eq!(store.reserve(0, 0), Err(RecoveryFull::Slots));
        assert_eq!(store.usage(), before);

        store.release(open);
        assert!(store.reserve(0, 0).is_ok());
    }

    /// The bytes the record could need are what is counted, the original
    /// among them.
    #[test]
    fn a_change_whose_record_might_not_fit_is_not_reserved_for() {
        let store = InMemoryRecovery::bounded(4, RECOVERY_METADATA_BYTES + 10);

        assert_eq!(store.reserve(6, 5), Err(RecoveryFull::Bytes));
        assert_eq!(store.reserve(u64::MAX, 5), Err(RecoveryFull::Bytes));
        assert_eq!(store.usage().bytes, 0);
        assert!(store.reserve(5, 5).is_ok());
    }

    /// Many threads ask for the last slot at once. One gets it.
    #[test]
    fn one_of_many_racing_reservations_gets_the_last_slot() {
        const RACERS: usize = 16;
        for _ in 0..50 {
            let store = InMemoryRecovery::bounded(1, u64::MAX);
            let start = Barrier::new(RACERS);
            let granted = std::thread::scope(|scope| {
                let racers: Vec<_> = (0..RACERS)
                    .map(|_| {
                        scope.spawn(|| {
                            start.wait();
                            store.reserve(1, 1).is_ok()
                        })
                    })
                    .collect();
                racers
                    .into_iter()
                    .filter_map(|racer| racer.join().ok())
                    .filter(|granted| *granted)
                    .count()
            });
            assert_eq!(granted, 1);
        }
    }

    #[test]
    fn the_in_memory_store_never_has_more_slots_than_the_tree_and_says_it_is_volatile() {
        let store = InMemoryRecovery::bounded(usize::MAX, 0);

        assert_eq!(store.usage().slots, RECOVERY_SLOTS);
        assert!(!store.survives_unmount());
    }
}
