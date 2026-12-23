// SPDX-License-Identifier: Apache-2.0
// © James Ross Ω FLYING•ROBOTS <https://github.com/flyingrobots>

//! Live mount diagnostics owned by the FUSE adapter.
//!
//! `MountStats` is the counter state behind `/.warp/stats`, and the label
//! pair (`GateLabel`, `RuntimeLabel`) behind both `/.warp/stats` and
//! `/.warp/runtime`'s `"gate"`/`"runtime"` fields.
//!
//! **Layer:** platform (FUSE glue; depends on `warp-drive-core` only).
//!
//! **Introduced at:** G3.

use std::sync::atomic::{AtomicU64, Ordering};

use echo_file_aperture::{FileContentDecision, FileContentIntentReceipt, FileObstructionReason};
use warp_drive_core::WARP_DIAGNOSTICS_SCHEMA_VERSION;

use crate::receipt::Unanswered;

/// Gate identity reported by live mount diagnostics.
///
/// Identifies which CLI `--gate`/fixture-construction path built this mount
/// — not necessarily the gate whose Echo payload provenance produced
/// `/echo/head.json`'s bytes (G3 reuses G2b's exact projection call
/// unmodified; only the surrounding metadata and counters are new).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GateLabel {
    /// G1 in-memory POSIX-read gate.
    G1,
    /// G2a Echo coordinate gate.
    G2a,
    /// G2b Echo projected-file gate.
    G2b,
    /// G3 live-diagnostics gate.
    G3,
}

impl GateLabel {
    const fn as_str(self) -> &'static str {
        match self {
            Self::G1 => "G1",
            Self::G2a => "G2a",
            Self::G2b => "G2b",
            Self::G3 => "G3",
        }
    }
}

/// Runtime backend identity reported by live mount diagnostics.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RuntimeLabel {
    /// Hardcoded in-memory fixture tree.
    InMemory,
    /// Embedded Echo rlib backend.
    EchoRlib,
}

impl RuntimeLabel {
    const fn as_str(self) -> &'static str {
        match self {
            Self::InMemory => "in-memory",
            Self::EchoRlib => "echo-rlib",
        }
    }
}

/// A write-adjacent FUSE callback counted in `/.warp/stats`.
///
/// Each is a call the kernel hands the adapter only on a writable mount,
/// except `Fsync`, `Fsyncdir` and `Flush`, which also arrive on a read-only
/// one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum WriteCall {
    /// `create`: make and open a new regular file.
    Create,
    /// `mknod`: make a file node.
    Mknod,
    /// `mkdir`: make a directory.
    Mkdir,
    /// `unlink`: remove a file.
    Unlink,
    /// `rmdir`: remove a directory.
    Rmdir,
    /// `rename`: move or rename an entry.
    Rename,
    /// `symlink`: make a symbolic link.
    Symlink,
    /// `link`: make a hard link.
    Link,
    /// `setattr`: change mode, owner, size or times.
    Setattr,
    /// `fallocate`: reserve or punch file space.
    Fallocate,
    /// `setxattr`: set an extended attribute.
    Setxattr,
    /// `removexattr`: remove an extended attribute.
    Removexattr,
    /// `copy_file_range`: copy bytes between two open files.
    CopyFileRange,
    /// `write`: write bytes to an open file.
    Write,
    /// `fsync`: synchronize an open file.
    Fsync,
    /// `fsyncdir`: synchronize an open directory.
    Fsyncdir,
    /// `flush`: one `close()` of a descriptor.
    Flush,
}

impl WriteCall {
    /// Every write-adjacent callback, in the order `/.warp/stats` lists them.
    pub(crate) const ALL: [Self; 17] = [
        Self::Create,
        Self::Mknod,
        Self::Mkdir,
        Self::Unlink,
        Self::Rmdir,
        Self::Rename,
        Self::Symlink,
        Self::Link,
        Self::Setattr,
        Self::Fallocate,
        Self::Setxattr,
        Self::Removexattr,
        Self::CopyFileRange,
        Self::Write,
        Self::Fsync,
        Self::Fsyncdir,
        Self::Flush,
    ];

    /// The callback's name, which its key in `/.warp/stats` starts with.
    pub(crate) fn name(self) -> &'static str {
        self.key().trim_end_matches("_count")
    }

    /// The callback's key in `/.warp/stats`.
    pub(crate) const fn key(self) -> &'static str {
        match self {
            Self::Create => "create_count",
            Self::Mknod => "mknod_count",
            Self::Mkdir => "mkdir_count",
            Self::Unlink => "unlink_count",
            Self::Rmdir => "rmdir_count",
            Self::Rename => "rename_count",
            Self::Symlink => "symlink_count",
            Self::Link => "link_count",
            Self::Setattr => "setattr_count",
            Self::Fallocate => "fallocate_count",
            Self::Setxattr => "setxattr_count",
            Self::Removexattr => "removexattr_count",
            Self::CopyFileRange => "copy_file_range_count",
            Self::Write => "write_count",
            Self::Fsync => "fsync_count",
            Self::Fsyncdir => "fsyncdir_count",
            Self::Flush => "flush_count",
        }
    }
}

/// What came of one proposal, as `/.warp/stats` counts it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Outcome {
    /// The file was changed.
    Committed,
    /// The proposal was valid, and the file held its bytes already.
    Unchanged,
    /// The file was changed after the proposal's basis was read.
    ObstructedStale,
    /// The proposal was refused for another reason.
    ObstructedOther,
    /// The proposal got no decision.
    Undecided,
}

impl Outcome {
    /// Every outcome, in the order `/.warp/stats` lists them.
    const ALL: [Self; 5] = [
        Self::Committed,
        Self::Unchanged,
        Self::ObstructedStale,
        Self::ObstructedOther,
        Self::Undecided,
    ];

    /// The outcome's key in `/.warp/stats`.
    const fn key(self) -> &'static str {
        match self {
            Self::Committed => "proposal_committed_count",
            Self::Unchanged => "proposal_unchanged_count",
            Self::ObstructedStale => "proposal_obstructed_stale_count",
            Self::ObstructedOther => "proposal_obstructed_other_count",
            Self::Undecided => "proposal_undecided_count",
        }
    }

    /// The outcome `answered` reports.
    const fn of(answered: &Result<FileContentIntentReceipt, Unanswered>) -> Self {
        match answered {
            Ok(receipt) => match &receipt.decision {
                FileContentDecision::Committed { .. } => Self::Committed,
                FileContentDecision::Unchanged { .. } => Self::Unchanged,
                FileContentDecision::Obstructed {
                    reason: FileObstructionReason::StaleBasis,
                } => Self::ObstructedStale,
                FileContentDecision::Obstructed { .. } => Self::ObstructedOther,
            },
            Err(_) => Self::Undecided,
        }
    }
}

/// Live operation counters served by `/.warp/stats`.
///
/// Counters are per mount process; they reset on remount. Each counter is an
/// independent [`AtomicU64`] incremented with [`Ordering::Relaxed`] — there is
/// no ordering dependency between the fields, so a snapshot read across all
/// of them is not transactionally coherent (two fields read a moment apart
/// may reflect different instants under concurrent FUSE worker threads).
/// That's an accepted, documented property of this design, not a bug.
pub struct MountStats {
    gate: GateLabel,
    runtime: RuntimeLabel,
    lookup_count: AtomicU64,
    getattr_count: AtomicU64,
    readdir_count: AtomicU64,
    open_count: AtomicU64,
    read_count: AtomicU64,
    readlink_count: AtomicU64,
    runtime_observe_count: AtomicU64,
    runtime_observe_error_count: AtomicU64,
    /// One counter for each [`WriteCall`], in [`WriteCall::ALL`]'s order.
    write_calls: [AtomicU64; 17],
    /// One counter for each [`Outcome`], in [`Outcome::ALL`]'s order.
    outcomes: [AtomicU64; 5],
}

impl MountStats {
    /// Construct fresh, zeroed FUSE-side counters, seeded with the startup
    /// Echo-observation accounting the caller already performed (`0`/`0` for
    /// runtimes with no Echo involvement).
    #[must_use]
    pub const fn new(
        gate: GateLabel,
        runtime: RuntimeLabel,
        runtime_observe_count: u64,
        runtime_observe_error_count: u64,
    ) -> Self {
        Self {
            gate,
            runtime,
            lookup_count: AtomicU64::new(0),
            getattr_count: AtomicU64::new(0),
            readdir_count: AtomicU64::new(0),
            open_count: AtomicU64::new(0),
            read_count: AtomicU64::new(0),
            readlink_count: AtomicU64::new(0),
            runtime_observe_count: AtomicU64::new(runtime_observe_count),
            runtime_observe_error_count: AtomicU64::new(runtime_observe_error_count),
            write_calls: [const { AtomicU64::new(0) }; 17],
            outcomes: [const { AtomicU64::new(0) }; 5],
        }
    }

    /// Count one proposal by how it was `answered`. A retry is a proposal
    /// too, so an operation that was sent twice counts twice.
    pub(crate) fn record_proposal(&self, answered: &Result<FileContentIntentReceipt, Unanswered>) {
        let outcome = Outcome::of(answered);
        for (counted, counter) in Outcome::ALL.iter().zip(&self.outcomes) {
            if *counted == outcome {
                counter.fetch_add(1, Ordering::Relaxed);
            }
        }
    }

    /// The counts of proposals, as further members of `/.warp/stats`' JSON
    /// body: how many were sent, and how many got each outcome. Only a mount
    /// that saves shows them, because no other mount can send one.
    pub(crate) fn proposal_members(&self) -> String {
        let counts: Vec<(&str, u64)> = Outcome::ALL
            .iter()
            .zip(&self.outcomes)
            .map(|(outcome, counter)| (outcome.key(), counter.load(Ordering::Relaxed)))
            .collect();
        let sent = counts.iter().map(|(_, count)| count).sum();
        std::iter::once(("proposal_count", sent))
            .chain(counts.iter().copied())
            .map(|(key, count)| format!(",\"{key}\":{count:>20}"))
            .collect()
    }

    /// Count one delivery of a write-adjacent callback.
    pub(crate) fn record_write_call(&self, call: WriteCall) {
        for (counted, counter) in WriteCall::ALL.iter().zip(&self.write_calls) {
            if *counted == call {
                counter.fetch_add(1, Ordering::Relaxed);
            }
        }
    }

    pub(crate) fn record_lookup(&self) {
        self.lookup_count.fetch_add(1, Ordering::Relaxed);
    }

    pub(crate) fn record_getattr(&self) {
        self.getattr_count.fetch_add(1, Ordering::Relaxed);
    }

    pub(crate) fn record_readdir(&self) {
        self.readdir_count.fetch_add(1, Ordering::Relaxed);
    }

    pub(crate) fn record_open(&self) {
        self.open_count.fetch_add(1, Ordering::Relaxed);
    }

    pub(crate) fn record_read(&self) {
        self.read_count.fetch_add(1, Ordering::Relaxed);
    }

    pub(crate) fn record_readlink(&self) {
        self.readlink_count.fetch_add(1, Ordering::Relaxed);
    }

    /// Serialize a fresh snapshot of every counter as `/.warp/stats`' JSON
    /// body.
    ///
    /// Every `u64` is right-aligned in a fixed 20-character field —
    /// insignificant whitespace before a JSON number is legal, so this keeps
    /// the document's byte length constant regardless of counter magnitude
    /// (no digit-growth/stale-cached-size race as counters cross decimal
    /// boundaries).
    ///
    /// The eight counters G3 defined come first, unchanged. One counter for
    /// each [`WriteCall`] follows. Adding a counter does not change
    /// `schema_version`: a reader that knows the G3 keys still finds them.
    pub(crate) fn snapshot_json(&self) -> Vec<u8> {
        let mut json = format!(
            "{{\"gate\":\"{}\",\"runtime\":\"{}\",\"schema_version\":{},\
              \"lookup_count\":{:>20},\"getattr_count\":{:>20},\
              \"readdir_count\":{:>20},\"open_count\":{:>20},\
              \"read_count\":{:>20},\"readlink_count\":{:>20},\
              \"runtime_observe_count\":{:>20},\"runtime_observe_error_count\":{:>20}",
            self.gate.as_str(),
            self.runtime.as_str(),
            WARP_DIAGNOSTICS_SCHEMA_VERSION,
            self.lookup_count.load(Ordering::Relaxed),
            self.getattr_count.load(Ordering::Relaxed),
            self.readdir_count.load(Ordering::Relaxed),
            self.open_count.load(Ordering::Relaxed),
            self.read_count.load(Ordering::Relaxed),
            self.readlink_count.load(Ordering::Relaxed),
            self.runtime_observe_count.load(Ordering::Relaxed),
            self.runtime_observe_error_count.load(Ordering::Relaxed),
        );
        for (call, counter) in WriteCall::ALL.iter().zip(&self.write_calls) {
            json.push_str(&format!(
                ",\"{}\":{:>20}",
                call.key(),
                counter.load(Ordering::Relaxed)
            ));
        }
        json.push_str("}\n");
        json.into_bytes()
    }
}

#[cfg(test)]
mod tests {
    use super::{GateLabel, MountStats, RuntimeLabel, WriteCall};

    fn json(stats: &MountStats) -> String {
        // `snapshot_json` only ever interpolates `Display` of integers and
        // `&'static str` labels via `format!`, so the result is always valid
        // UTF-8 — `from_utf8_lossy` is a no-op here, just one that doesn't
        // need `.unwrap()`/`.expect()` (denied workspace-wide).
        String::from_utf8_lossy(&stats.snapshot_json()).into_owned()
    }

    #[test]
    fn fresh_snapshot_is_all_zero_with_correct_labels() {
        let stats = MountStats::new(GateLabel::G3, RuntimeLabel::InMemory, 0, 0);
        let snapshot = json(&stats);

        assert!(snapshot.contains("\"gate\":\"G3\""));
        assert!(snapshot.contains("\"runtime\":\"in-memory\""));
        assert!(snapshot.contains("\"schema_version\":1"));
        for key in [
            "lookup_count",
            "getattr_count",
            "readdir_count",
            "open_count",
            "read_count",
            "readlink_count",
            "runtime_observe_count",
            "runtime_observe_error_count",
        ] {
            assert!(
                snapshot.contains(&format!("\"{key}\":{:>20}", 0)),
                "missing or non-zero {key} in {snapshot}"
            );
        }
    }

    #[test]
    fn record_methods_bump_only_their_own_counter() {
        let stats = MountStats::new(GateLabel::G1, RuntimeLabel::InMemory, 0, 0);
        stats.record_lookup();
        let snapshot = json(&stats);

        assert!(snapshot.contains(&format!("\"lookup_count\":{:>20}", 1)));
        for key in [
            "getattr_count",
            "readdir_count",
            "open_count",
            "read_count",
            "readlink_count",
            "runtime_observe_count",
            "runtime_observe_error_count",
        ] {
            assert!(snapshot.contains(&format!("\"{key}\":{:>20}", 0)));
        }
    }

    #[test]
    fn snapshot_has_the_eleven_g3_keys_and_one_for_each_write_call() {
        let stats = MountStats::new(GateLabel::G2b, RuntimeLabel::EchoRlib, 2, 0);
        let snapshot = json(&stats);

        let g3_keys = [
            "gate",
            "runtime",
            "schema_version",
            "lookup_count",
            "getattr_count",
            "readdir_count",
            "open_count",
            "read_count",
            "readlink_count",
            "runtime_observe_count",
            "runtime_observe_error_count",
        ];
        let write_keys = WriteCall::ALL.map(WriteCall::key);
        for key in g3_keys.iter().chain(write_keys.iter()) {
            assert!(
                snapshot.contains(&format!("\"{key}\":")),
                "missing key {key}"
            );
        }
        assert_eq!(snapshot.matches("\":").count(), 28);
    }

    #[test]
    fn snapshot_byte_length_is_stable_across_decimal_boundaries() {
        let zero = MountStats::new(GateLabel::G3, RuntimeLabel::InMemory, 0, 0);
        let len_at_zero = zero.snapshot_json().len();

        for _ in 0..9 {
            zero.record_lookup();
        }
        assert_eq!(
            zero.snapshot_json().len(),
            len_at_zero,
            "length changed at 9"
        );

        zero.record_lookup();
        assert_eq!(
            zero.snapshot_json().len(),
            len_at_zero,
            "length changed at 10"
        );

        let max = MountStats::new(GateLabel::G3, RuntimeLabel::InMemory, u64::MAX, u64::MAX);
        assert_eq!(
            max.snapshot_json().len(),
            len_at_zero,
            "length changed at u64::MAX"
        );
    }

    /// The eight counters G3 defined keep their names, order and width. The
    /// write-adjacent counters follow them, so the G3 shape is a prefix of
    /// this one.
    #[test]
    fn exact_snapshot_string_for_fresh_g1_in_memory() {
        let stats = MountStats::new(GateLabel::G1, RuntimeLabel::InMemory, 0, 0);
        let g3_shape = "{\"gate\":\"G1\",\"runtime\":\"in-memory\",\"schema_version\":1,\
            \"lookup_count\":                   0,\"getattr_count\":                   0,\
            \"readdir_count\":                   0,\"open_count\":                   0,\
            \"read_count\":                   0,\"readlink_count\":                   0,\
            \"runtime_observe_count\":                   0,\"runtime_observe_error_count\":                   0";
        let write_calls = ",\"create_count\":                   0,\"mknod_count\":                   0,\
            \"mkdir_count\":                   0,\"unlink_count\":                   0,\
            \"rmdir_count\":                   0,\"rename_count\":                   0,\
            \"symlink_count\":                   0,\"link_count\":                   0,\
            \"setattr_count\":                   0,\"fallocate_count\":                   0,\
            \"setxattr_count\":                   0,\"removexattr_count\":                   0,\
            \"copy_file_range_count\":                   0,\"write_count\":                   0,\
            \"fsync_count\":                   0,\"fsyncdir_count\":                   0,\
            \"flush_count\":                   0}\n";
        assert_eq!(json(&stats), format!("{g3_shape}{write_calls}"));
    }

    #[test]
    fn a_write_call_bumps_only_its_own_counter() {
        for counted in WriteCall::ALL {
            let stats = MountStats::new(GateLabel::G1, RuntimeLabel::InMemory, 0, 0);
            stats.record_write_call(counted);
            let snapshot = json(&stats);

            for other in WriteCall::ALL {
                let expected = u64::from(other == counted);
                assert!(
                    snapshot.contains(&format!("\"{}\":{expected:>20}", other.key())),
                    "{} after one {}: {snapshot}",
                    other.key(),
                    counted.key()
                );
            }
            assert!(snapshot.contains(&format!("\"lookup_count\":{:>20}", 0)));
        }
    }

    #[test]
    fn the_seventeen_write_calls_have_seventeen_different_keys() {
        let keys: std::collections::HashSet<&str> =
            WriteCall::ALL.iter().map(|call| call.key()).collect();

        assert_eq!(WriteCall::ALL.len(), 17);
        assert_eq!(keys.len(), 17);
        assert!(keys.iter().all(|key| key.ends_with("_count")));
    }

    #[test]
    fn snapshot_byte_length_is_stable_when_a_write_call_is_counted() {
        let stats = MountStats::new(GateLabel::G3, RuntimeLabel::InMemory, 0, 0);
        let len_at_zero = stats.snapshot_json().len();

        for _ in 0..10 {
            stats.record_write_call(WriteCall::Unlink);
        }

        assert_eq!(stats.snapshot_json().len(), len_at_zero);
    }
}
