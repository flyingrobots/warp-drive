// SPDX-License-Identifier: Apache-2.0
// © James Ross Ω FLYING•ROBOTS <https://github.com/flyingrobots>

//! Advisory locks, kept for a file and not for a kernel node.
//!
//! Left alone, the kernel keeps `flock()` and `fcntl()` locks on a node. On
//! a mount with the staging capability each open by path has a node of its
//! own, so two programs would both be told they hold an exclusive lock. The
//! mount asks to be sent every lock request instead, and keeps the locks
//! here under the file they are for.
//!
//! `fuser` does not say which of the two calls a request came from, so both
//! are kept in one table and exclude each other. On an ordinary Linux
//! filesystem they do not. A program can be refused a lock it would have
//! been given there, and is never given one that excludes nobody.
//!
//! **Layer:** platform (no FUSE types).

use std::collections::HashMap;
use std::sync::{Mutex, MutexGuard};

use warp_drive_core::Ino;

use crate::staging::Unavailable;

/// Whether a lock admits other locks beside it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum LockKind {
    /// Any number of owners can hold one over the same bytes.
    Shared,
    /// No other owner can hold any lock over the same bytes.
    Exclusive,
}

/// One lock an owner holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct HeldLock {
    /// The first byte it covers.
    pub(crate) start: u64,
    /// The last byte it covers.
    pub(crate) end: u64,
    /// Whether it admits others.
    pub(crate) kind: LockKind,
    /// The process that took it, as the kernel named it.
    pub(crate) pid: u32,
    /// Who holds it, as the kernel names owners: one open for `flock()`, and
    /// one process for `fcntl()`.
    pub(crate) owner: u64,
    /// The handle of the open it was taken through.
    pub(crate) handle: u64,
}

impl HeldLock {
    const fn overlaps(&self, start: u64, end: u64) -> bool {
        self.start <= end && start <= self.end
    }

    fn excludes(&self, other: &Self) -> bool {
        self.owner != other.owner
            && self.overlaps(other.start, other.end)
            && (self.kind == LockKind::Exclusive || other.kind == LockKind::Exclusive)
    }
}

/// The advisory locks of one mount, each under the file it is for.
#[derive(Debug)]
pub(crate) struct Locks {
    held: Mutex<HashMap<Ino, Vec<HeldLock>>>,
}

impl Locks {
    /// A table with no lock in it.
    pub(crate) fn new() -> Self {
        Self {
            held: Mutex::new(HashMap::new()),
        }
    }

    fn lock(&self) -> Result<MutexGuard<'_, HashMap<Ino, Vec<HeldLock>>>, Unavailable> {
        self.held.lock().map_err(|_| Unavailable)
    }

    /// The lock another owner holds on `file` that excludes `wanted`.
    ///
    /// # Errors
    ///
    /// Returns [`Unavailable`] when the table cannot be used.
    pub(crate) fn conflict(
        &self,
        file: Ino,
        wanted: &HeldLock,
    ) -> Result<Option<HeldLock>, Unavailable> {
        Ok(conflict_in(self.lock()?.get(&file), wanted))
    }

    /// Give `wanted` on `file` to its owner, in place of whatever that owner
    /// held over the same bytes. Gives back the lock that excludes it, and
    /// changes nothing, when there is one.
    ///
    /// # Errors
    ///
    /// Returns [`Unavailable`] when the table cannot be used.
    pub(crate) fn take(
        &self,
        file: Ino,
        wanted: HeldLock,
    ) -> Result<Result<(), HeldLock>, Unavailable> {
        let mut held = self.lock()?;
        if let Some(conflict) = conflict_in(held.get(&file), &wanted) {
            return Ok(Err(conflict));
        }
        let locks = held.entry(file).or_default();
        give_up(locks, wanted.owner, wanted.start, wanted.end);
        locks.push(wanted);
        Ok(Ok(()))
    }

    /// Take from `owner` every lock it holds on `file` over `start..=end`. A
    /// lock that reaches past the range keeps what is outside it.
    ///
    /// # Errors
    ///
    /// Returns [`Unavailable`] when the table cannot be used.
    pub(crate) fn release(
        &self,
        file: Ino,
        owner: u64,
        start: u64,
        end: u64,
    ) -> Result<(), Unavailable> {
        let mut held = self.lock()?;
        if let Some(locks) = held.get_mut(&file) {
            give_up(locks, owner, start, end);
            if locks.is_empty() {
                held.remove(&file);
            }
        }
        Ok(())
    }

    /// Take away every lock on `file` that was taken through the open
    /// `handle`, whoever holds it.
    ///
    /// # Errors
    ///
    /// Returns [`Unavailable`] when the table cannot be used.
    pub(crate) fn release_through(&self, file: Ino, handle: u64) -> Result<(), Unavailable> {
        let mut held = self.lock()?;
        if let Some(locks) = held.get_mut(&file) {
            locks.retain(|lock| lock.handle != handle);
            if locks.is_empty() {
                held.remove(&file);
            }
        }
        Ok(())
    }
}

/// The first of `locks` that excludes `wanted`.
fn conflict_in(locks: Option<&Vec<HeldLock>>, wanted: &HeldLock) -> Option<HeldLock> {
    locks?.iter().find(|held| held.excludes(wanted)).copied()
}

/// Take `start..=end` away from each lock of `owner` in `locks`.
fn give_up(locks: &mut Vec<HeldLock>, owner: u64, start: u64, end: u64) {
    let mut kept = Vec::with_capacity(locks.len() + 1);
    for held in locks.drain(..) {
        if held.owner != owner || !held.overlaps(start, end) {
            kept.push(held);
            continue;
        }
        if held.start < start {
            kept.push(HeldLock {
                end: start - 1,
                ..held
            });
        }
        if held.end > end {
            kept.push(HeldLock {
                start: end + 1,
                ..held
            });
        }
    }
    *locks = kept;
}

#[cfg(test)]
mod tests {
    use super::{HeldLock, LockKind, Locks, Unavailable};
    use warp_drive_core::Ino;

    const README: Ino = Ino(2);
    const PACKAGE: Ino = Ino(3);
    const ALL: (u64, u64) = (0, u64::MAX);

    fn lock(owner: u64, (start, end): (u64, u64), kind: LockKind) -> HeldLock {
        HeldLock {
            start,
            end,
            kind,
            pid: 100,
            owner,
            handle: owner,
        }
    }

    #[test]
    fn an_open_that_ends_takes_only_the_locks_taken_through_it() -> Result<(), Unavailable> {
        let locks = Locks::new();
        let (first, second) = (
            lock(1, (0, 9), LockKind::Exclusive),
            lock(2, (10, 19), LockKind::Exclusive),
        );
        assert_eq!(locks.take(README, first)?, Ok(()));
        assert_eq!(locks.take(README, second)?, Ok(()));

        locks.release_through(README, first.handle)?;

        assert_eq!(
            locks.conflict(README, &lock(3, ALL, LockKind::Shared))?,
            Some(second)
        );
        Ok(())
    }

    #[test]
    fn an_exclusive_lock_excludes_every_other_owner_of_the_same_file() -> Result<(), Unavailable> {
        let locks = Locks::new();
        let first = lock(1, ALL, LockKind::Exclusive);
        assert_eq!(locks.take(README, first)?, Ok(()));

        for kind in [LockKind::Shared, LockKind::Exclusive] {
            assert_eq!(locks.take(README, lock(2, ALL, kind))?, Err(first));
            assert_eq!(locks.take(PACKAGE, lock(2, ALL, kind))?, Ok(()));
        }
        assert_eq!(
            locks.take(README, first)?,
            Ok(()),
            "its owner can ask again"
        );
        Ok(())
    }

    #[test]
    fn shared_locks_stand_together_and_keep_an_exclusive_one_out() -> Result<(), Unavailable> {
        let locks = Locks::new();
        assert_eq!(locks.take(README, lock(1, ALL, LockKind::Shared))?, Ok(()));
        assert_eq!(locks.take(README, lock(2, ALL, LockKind::Shared))?, Ok(()));
        assert!(
            locks
                .take(README, lock(1, ALL, LockKind::Exclusive))?
                .is_err(),
            "an upgrade waits for the other holder"
        );

        locks.release(README, 2, ALL.0, ALL.1)?;
        assert_eq!(
            locks.take(README, lock(1, ALL, LockKind::Exclusive))?,
            Ok(())
        );
        Ok(())
    }

    #[test]
    fn a_refused_upgrade_leaves_the_shared_lock_held() -> Result<(), Unavailable> {
        let locks = Locks::new();
        let mine = lock(1, ALL, LockKind::Shared);
        assert_eq!(locks.take(README, mine)?, Ok(()));
        assert_eq!(locks.take(README, lock(2, ALL, LockKind::Shared))?, Ok(()));
        assert!(
            locks
                .take(README, lock(1, ALL, LockKind::Exclusive))?
                .is_err()
        );
        locks.release(README, 2, ALL.0, ALL.1)?;

        assert_eq!(
            locks.conflict(README, &lock(3, ALL, LockKind::Exclusive))?,
            Some(mine)
        );
        Ok(())
    }

    #[test]
    fn releasing_the_middle_of_a_lock_keeps_both_ends() -> Result<(), Unavailable> {
        let locks = Locks::new();
        assert_eq!(
            locks.take(README, lock(1, (0, 99), LockKind::Exclusive))?,
            Ok(())
        );
        locks.release(README, 1, 10, 19)?;

        let wants = |range| lock(2, range, LockKind::Exclusive);
        assert_eq!(locks.conflict(README, &wants((10, 19)))?, None);
        assert_eq!(
            locks.conflict(README, &wants((9, 9)))?,
            Some(lock(1, (0, 9), LockKind::Exclusive))
        );
        assert_eq!(
            locks.conflict(README, &wants((20, 20)))?,
            Some(lock(1, (20, 99), LockKind::Exclusive))
        );
        Ok(())
    }
}
