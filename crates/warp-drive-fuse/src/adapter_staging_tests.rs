// SPDX-License-Identifier: Apache-2.0
// © James Ross Ω FLYING•ROBOTS <https://github.com/flyingrobots>

//! What the adapter does with a write session, asserted on the adapter
//! itself.
//!
//! These need no FUSE mount, so they run everywhere the crate builds. They
//! cover the mount's own rules: which open gets a session, whose bytes a
//! read is served, where an append goes, what a refused change leaves
//! behind, and that a mount without the staging capability answers as it did
//! before. What the kernel sends, and what a system call returns, is
//! asserted through a real mount in `tests/staging.rs`.

use std::time::Duration;

use echo_file_aperture::FileObstructionReason;
use fuser::{Errno, FileHandle, FopenFlags, INodeNo, OpenFlags};
use warp_drive_core::{FixtureTree, InMemoryRecovery, Ino, NodeKind, WARP_STATS_INO};

use super::{ATTR_TTL, FuseAdapter, NO_SESSION, Presentation, not_saved};
use crate::staging::{SESSION_BYTE_LIMIT, SaveError};
use crate::stats::{GateLabel, MountStats, RuntimeLabel, WriteCall};

/// `/README.md`, a content file.
const README: Ino = Ino(2);

/// `/package.json`, another content file.
const PACKAGE: Ino = Ino(3);

/// `/.warp/runtime`, a diagnostic file.
const RUNTIME: Ino = Ino(12);

/// A handle number no test's adapter has given out.
const NEVER_OPENED: FileHandle = FileHandle(99);

/// The adapter of a mount started with `--writable` alone, or `None` if the
/// fixture could not be observed. Each test asserts it is `Some` first.
fn writable_adapter() -> Option<FuseAdapter> {
    let stats = MountStats::new(GateLabel::G1, RuntimeLabel::InMemory, 0, 0);
    let adapter = FuseAdapter::new(FixtureTree::new(), stats).ok()?;
    Some(adapter.presenting(Presentation::Writable {
        uid: 1000,
        gid: 1000,
    }))
}

/// The adapter of a mount started with the staging capability.
fn staging_adapter() -> Option<FuseAdapter> {
    writable_adapter().map(FuseAdapter::staging)
}

/// The adapter of a mount started with in-memory writes.
fn saving_adapter() -> Option<FuseAdapter> {
    writable_adapter()?.saving(InMemoryRecovery::new()).ok()
}

/// The bytes the fixture defines for `ino`, which are its saved bytes.
fn saved(ino: Ino) -> Vec<u8> {
    FixtureTree::new()
        .content_files()
        .into_iter()
        .find(|file| file.ino == ino)
        .map(|file| file.bytes.to_vec())
        .unwrap_or_default()
}

/// A result with its errno as a number, so a test can compare it.
fn code<T>(result: Result<T, Errno>) -> Result<T, i32> {
    result.map_err(|errno| errno.code())
}

/// What `open()` replies for `ino` opened with the flag `bits`.
fn open(adapter: &FuseAdapter, ino: Ino, bits: i32) -> Result<(FileHandle, FopenFlags), i32> {
    code(adapter.open_file(ino, OpenFlags(bits)))
}

/// The handle of an open of `ino` for reading and writing with the extra
/// flag `bits`, or `None` if the open was refused.
fn opened(adapter: &FuseAdapter, ino: Ino, bits: i32) -> Option<FileHandle> {
    open(adapter, ino, libc::O_RDWR | bits)
        .ok()
        .map(|(handle, _)| handle)
}

/// Everything a `read()` call through `handle` is served from its session,
/// or `None` when it is served the saved bytes.
fn held(adapter: &FuseAdapter, ino: Ino, handle: FileHandle) -> Result<Option<Vec<u8>>, i32> {
    code(adapter.staged_read(ino, handle, 0, u32::MAX, true))
}

/// Stage `data` at `offset` through `handle`, which was opened with the
/// flag `bits`.
fn write(
    adapter: &FuseAdapter,
    ino: Ino,
    handle: FileHandle,
    offset: u64,
    data: &[u8],
    bits: i32,
) -> Result<u32, i32> {
    code(adapter.stage_write(ino, handle, offset, data, OpenFlags(libc::O_RDWR | bits)))
}

/// The length a truncation of `ino` to `size` through `handle` reports.
fn truncate(adapter: &FuseAdapter, ino: Ino, handle: FileHandle, size: u64) -> Result<u64, i32> {
    code(adapter.stage_truncation(ino, Some(handle), Some(size), false)).map(|attr| attr.size)
}

/// The length `getattr` reports for `ino` when the call names `handle`.
fn length(adapter: &FuseAdapter, ino: Ino, handle: Option<FileHandle>) -> Result<u64, i32> {
    let Some(node) = adapter.tree.get(ino) else {
        return Err(libc::ENOENT);
    };
    code(adapter.attr_of_node(INodeNo(ino.0), node, handle)).map(|attr| attr.size)
}

/// Whether `/.warp/stats` would show `call` counted `expected` times.
fn counted(adapter: &FuseAdapter, call: WriteCall, expected: u64) -> bool {
    let snapshot = String::from_utf8_lossy(&adapter.stats.snapshot_json()).into_owned();
    snapshot.contains(&format!("\"{}\":{expected:>20}", call.key()))
}

/// `saved` with `bytes` over its start.
fn with_start(saved: &[u8], bytes: &[u8]) -> Vec<u8> {
    let mut staged = saved.to_vec();
    for (slot, byte) in staged.iter_mut().zip(bytes) {
        *slot = *byte;
    }
    staged
}

// ── Opening ─────────────────────────────────────────────────────────────

/// A mount without the capability answers every open as it did before
/// staging existed.
#[test]
fn without_the_capability_an_open_for_writing_is_refused_and_no_open_has_a_session() {
    let adapter = writable_adapter();
    assert!(adapter.is_some());
    let Some(adapter) = adapter else { return };

    assert_eq!(open(&adapter, README, libc::O_WRONLY), Err(libc::EROFS));
    assert_eq!(open(&adapter, README, libc::O_RDWR), Err(libc::EROFS));
    assert_eq!(
        open(&adapter, README, libc::O_WRONLY | libc::O_TRUNC),
        Err(libc::EROFS)
    );
    assert_eq!(
        open(&adapter, README, libc::O_RDONLY),
        Ok((NO_SESSION, FopenFlags::empty()))
    );
    assert_eq!(
        open(&adapter, README, libc::O_RDONLY | libc::O_TRUNC),
        Ok((NO_SESSION, FopenFlags::empty()))
    );
    assert_eq!(
        open(&adapter, WARP_STATS_INO, libc::O_RDONLY),
        Ok((NO_SESSION, FopenFlags::FOPEN_DIRECT_IO))
    );
}

/// With the capability every open is answered with direct I/O. An open for
/// reading has no session, and each open for writing gets a handle of its
/// own, even for one file.
#[test]
fn with_the_capability_every_open_uses_direct_io_and_each_writing_open_has_its_own_handle() {
    let adapter = staging_adapter();
    assert!(adapter.is_some());
    let Some(adapter) = adapter else { return };
    let direct = FopenFlags::FOPEN_DIRECT_IO;

    assert_eq!(
        open(&adapter, README, libc::O_RDONLY),
        Ok((NO_SESSION, direct))
    );
    assert_eq!(
        open(&adapter, README, libc::O_RDWR),
        Ok((FileHandle(1), direct))
    );
    assert_eq!(
        open(&adapter, README, libc::O_WRONLY),
        Ok((FileHandle(2), direct))
    );
    assert_eq!(
        open(&adapter, PACKAGE, libc::O_WRONLY | libc::O_APPEND),
        Ok((FileHandle(3), direct))
    );
    assert_eq!(
        open(&adapter, WARP_STATS_INO, libc::O_RDONLY),
        Ok((NO_SESSION, direct))
    );
}

/// A diagnostic carries no write bit, and root passes the kernel's check of
/// it. The mount refuses root with the errno the kernel gives everyone else.
#[test]
fn a_diagnostic_file_is_never_opened_for_writing() {
    let adapter = staging_adapter();
    assert!(adapter.is_some());
    let Some(adapter) = adapter else { return };

    assert_eq!(open(&adapter, RUNTIME, libc::O_WRONLY), Err(libc::EACCES));
    assert_eq!(
        open(&adapter, WARP_STATS_INO, libc::O_RDWR),
        Err(libc::EACCES)
    );
    assert_eq!(
        open(&adapter, RUNTIME, libc::O_RDWR | libc::O_TRUNC),
        Err(libc::EACCES)
    );
    assert!(open(&adapter, RUNTIME, libc::O_RDONLY).is_ok());
}

/// A read-only open has no session to stage a truncation on.
#[test]
fn an_open_for_reading_that_carries_o_trunc_is_refused_as_unsupported() {
    let adapter = staging_adapter();
    assert!(adapter.is_some());
    let Some(adapter) = adapter else { return };

    assert_eq!(
        open(&adapter, README, libc::O_RDONLY | libc::O_TRUNC),
        Err(libc::ENOTSUP)
    );
    assert_eq!(
        length(&adapter, README, None),
        Ok(saved(README).len() as u64)
    );
}

/// A handle opened with `O_TRUNC` is staged from the start and holds no
/// bytes, so its `fsync` fails although it never wrote.
#[test]
fn a_handle_opened_with_o_trunc_starts_staged_and_empty() {
    let adapter = staging_adapter();
    assert!(adapter.is_some());
    let Some(adapter) = adapter else { return };

    let handle = opened(&adapter, README, libc::O_TRUNC);
    assert!(handle.is_some());
    let Some(handle) = handle else { return };

    assert_eq!(held(&adapter, README, handle), Ok(Some(Vec::new())));
    assert_eq!(length(&adapter, README, Some(handle)), Ok(0));
    assert_eq!(
        code(adapter.sync(WriteCall::Fsync, README, handle)),
        Err(libc::EIO)
    );
    assert_eq!(
        length(&adapter, README, None),
        Ok(saved(README).len() as u64)
    );
}

// ── Whose bytes a read is served ────────────────────────────────────────

/// Golden: a `read()` call through a staged handle is served what its
/// session holds. A read that names no lock owner is one the kernel makes
/// to fill its page cache, and it is served the saved bytes whatever handle
/// it names.
#[test]
fn a_read_call_is_served_the_sessions_bytes_and_a_page_cache_read_the_saved_bytes() {
    let adapter = staging_adapter();
    assert!(adapter.is_some());
    let Some(adapter) = adapter else { return };
    let handle = opened(&adapter, README, 0);
    assert!(handle.is_some());
    let Some(handle) = handle else { return };
    assert_eq!(write(&adapter, README, handle, 0, b"STAGED", 0), Ok(6));
    let staged = with_start(&saved(README), b"STAGED");

    let read_call = code(adapter.staged_read(README, handle, 0, u32::MAX, true));
    let piece = code(adapter.staged_read(README, handle, 2, 4, true));
    let page_cache_read = code(adapter.staged_read(README, handle, 0, u32::MAX, false));

    assert_eq!(read_call, Ok(Some(staged)));
    assert_eq!(piece, Ok(Some(b"AGED".to_vec())));
    assert_eq!(page_cache_read, Ok(None));
}

/// Every open with no session is served the saved bytes: an open for
/// reading, and a handle number that was never given out.
#[test]
fn a_handle_with_no_session_is_served_the_saved_bytes() {
    let adapter = staging_adapter();
    assert!(adapter.is_some());
    let Some(adapter) = adapter else { return };
    let handle = opened(&adapter, README, 0);
    assert!(handle.is_some());
    let Some(handle) = handle else { return };
    assert_eq!(write(&adapter, README, handle, 0, b"STAGED", 0), Ok(6));

    assert_eq!(held(&adapter, README, NO_SESSION), Ok(None));
    assert_eq!(held(&adapter, README, NEVER_OPENED), Ok(None));
    assert_eq!(
        length(&adapter, README, Some(NO_SESSION)),
        Ok(saved(README).len() as u64)
    );
    assert_eq!(
        length(&adapter, README, None),
        Ok(saved(README).len() as u64)
    );
}

/// Two opens of one file each hold their own bytes and their own length.
#[test]
fn two_handles_on_one_file_hold_their_own_bytes_and_lengths() {
    let adapter = staging_adapter();
    assert!(adapter.is_some());
    let Some(adapter) = adapter else { return };
    let (first, second) = (opened(&adapter, README, 0), opened(&adapter, README, 0));
    assert!(first.is_some() && second.is_some());
    let (Some(first), Some(second)) = (first, second) else {
        return;
    };
    let saved = saved(README);
    let saved_length = saved.len() as u64;

    assert_eq!(write(&adapter, README, first, 0, b"FIRST", 0), Ok(5));
    assert_eq!(truncate(&adapter, README, second, 3), Ok(3));
    assert_eq!(
        write(&adapter, README, first, saved_length, b"more", 0),
        Ok(4)
    );

    assert_eq!(
        held(&adapter, README, first),
        Ok(Some([&with_start(&saved, b"FIRST")[..], b"more"].concat()))
    );
    assert_eq!(
        held(&adapter, README, second),
        Ok(Some(saved[..3].to_vec()))
    );
    assert_eq!(length(&adapter, README, Some(first)), Ok(saved_length + 4));
    assert_eq!(length(&adapter, README, Some(second)), Ok(3));
    assert_eq!(length(&adapter, README, None), Ok(saved_length));
}

/// A handle names its session only for the file it opened.
#[test]
fn a_handle_does_not_reach_its_session_through_another_file() {
    let adapter = staging_adapter();
    assert!(adapter.is_some());
    let Some(adapter) = adapter else { return };
    let handle = opened(&adapter, README, 0);
    assert!(handle.is_some());
    let Some(handle) = handle else { return };

    let written = write(&adapter, PACKAGE, handle, 0, b"STAGED", 0);
    let truncated = truncate(&adapter, PACKAGE, handle, 0);

    assert_eq!(written, Err(libc::EROFS));
    assert_eq!(truncated, Err(libc::ENOTSUP));
    assert_eq!(held(&adapter, PACKAGE, handle), Ok(None));
    assert_eq!(
        length(&adapter, PACKAGE, Some(handle)),
        Ok(saved(PACKAGE).len() as u64)
    );
    assert_eq!(held(&adapter, README, handle), Ok(Some(saved(README))));
    assert_eq!(code(adapter.sync(WriteCall::Fsync, README, handle)), Ok(()));
}

// ── Writing ─────────────────────────────────────────────────────────────

/// The kernel sent two appends to one offset once a `stat` of the path had
/// been told the saved length. The mount places an append at the end of
/// what the session holds, so both are held. Without `O_APPEND` the offset
/// is the kernel's, and the second write lands on the first.
#[test]
fn a_write_on_an_append_open_goes_to_the_end_of_the_session_whatever_offset_arrived() {
    let adapter = staging_adapter();
    assert!(adapter.is_some());
    let Some(adapter) = adapter else { return };
    let (appending, plain) = (
        opened(&adapter, README, libc::O_APPEND),
        opened(&adapter, README, 0),
    );
    assert!(appending.is_some() && plain.is_some());
    let (Some(appending), Some(plain)) = (appending, plain) else {
        return;
    };
    let saved = saved(README);
    let saved_end = saved.len() as u64;

    for data in [b"one\n", b"two\n"] {
        assert_eq!(
            write(&adapter, README, appending, saved_end, data, libc::O_APPEND),
            Ok(4)
        );
        assert_eq!(write(&adapter, README, plain, saved_end, data, 0), Ok(4));
    }
    assert_eq!(
        write(&adapter, README, appending, 0, b"end", libc::O_APPEND),
        Ok(3)
    );

    assert_eq!(
        held(&adapter, README, appending),
        Ok(Some([&saved[..], b"one\ntwo\nend"].concat()))
    );
    assert_eq!(
        held(&adapter, README, plain),
        Ok(Some([&saved[..], b"two\n"].concat()))
    );
}

/// A write past the session's limit is `EFBIG` and stages nothing: the
/// handle holds what it held and is as clean as it was.
#[test]
fn a_write_past_the_limit_is_too_big_and_stages_nothing() {
    let adapter = staging_adapter();
    assert!(adapter.is_some());
    let Some(adapter) = adapter else { return };
    let handle = opened(&adapter, README, 0);
    assert!(handle.is_some());
    let Some(handle) = handle else { return };

    let past = write(&adapter, README, handle, SESSION_BYTE_LIMIT, b"x", 0);
    let across = write(&adapter, README, handle, SESSION_BYTE_LIMIT - 1, b"xy", 0);

    assert_eq!(past, Err(libc::EFBIG));
    assert_eq!(across, Err(libc::EFBIG));
    assert_eq!(held(&adapter, README, handle), Ok(Some(saved(README))));
    assert_eq!(code(adapter.sync(WriteCall::Fsync, README, handle)), Ok(()));
    assert!(counted(&adapter, WriteCall::Write, 2));
}

/// A write on an open made with `O_SYNC` or `O_DSYNC` asks to be saved
/// before it returns. Nothing is saved, so it is refused with `EIO` and
/// stages nothing: success would tell the writer its bytes were saved. A
/// write of no bytes asks for nothing and succeeds.
#[test]
fn a_write_that_asks_to_be_saved_before_it_returns_is_refused_and_stages_nothing() {
    let adapter = staging_adapter();
    assert!(adapter.is_some());
    let Some(adapter) = adapter else { return };

    for synchronous in [libc::O_SYNC, libc::O_DSYNC] {
        let handle = opened(&adapter, README, synchronous);
        assert!(handle.is_some());
        let Some(handle) = handle else { return };

        let refused = write(&adapter, README, handle, 0, b"x", synchronous);
        let empty = write(&adapter, README, handle, 0, b"", synchronous);

        assert_eq!(refused, Err(libc::EIO));
        assert_eq!(empty, Ok(0));
        assert_eq!(held(&adapter, README, handle), Ok(Some(saved(README))));
        assert_eq!(code(adapter.sync(WriteCall::Fsync, README, handle)), Ok(()));
    }
    assert!(counted(&adapter, WriteCall::Write, 4));
}

/// A `write` on a handle with no session is refused as it was before
/// staging existed, on a mount with the capability and on one without, and
/// counted either way.
#[test]
fn a_write_with_no_session_is_refused_as_a_read_only_file_system() {
    let (staging, writable) = (staging_adapter(), writable_adapter());
    assert!(staging.is_some() && writable.is_some());
    let (Some(staging), Some(writable)) = (staging, writable) else {
        return;
    };

    assert_eq!(
        write(&staging, README, NO_SESSION, 0, b"x", 0),
        Err(libc::EROFS)
    );
    assert_eq!(
        write(&staging, README, NEVER_OPENED, 0, b"x", 0),
        Err(libc::EROFS)
    );
    assert_eq!(
        write(&writable, README, FileHandle(1), 0, b"x", 0),
        Err(libc::EROFS)
    );
    assert!(counted(&staging, WriteCall::Write, 2));
    assert!(counted(&writable, WriteCall::Write, 1));
}

// ── Truncating ──────────────────────────────────────────────────────────

/// A truncation that names the handle of a session is staged on it, and the
/// reply carries the length the session then holds.
#[test]
fn a_truncation_that_names_its_session_is_staged_and_reports_the_new_length() {
    let adapter = staging_adapter();
    assert!(adapter.is_some());
    let Some(adapter) = adapter else { return };
    let handle = opened(&adapter, README, 0);
    assert!(handle.is_some());
    let Some(handle) = handle else { return };
    let saved = saved(README);

    assert_eq!(truncate(&adapter, README, handle, 4), Ok(4));
    assert_eq!(
        held(&adapter, README, handle),
        Ok(Some(saved[..4].to_vec()))
    );
    assert_eq!(truncate(&adapter, README, handle, 6), Ok(6));
    assert_eq!(
        held(&adapter, README, handle),
        Ok(Some([&saved[..4], b"\0\0"].concat()))
    );
    assert_eq!(
        code(adapter.sync(WriteCall::Flush, README, handle)),
        Err(libc::EIO)
    );
    assert_eq!(length(&adapter, README, None), Ok(saved.len() as u64));
    assert!(counted(&adapter, WriteCall::Setattr, 2));
}

/// A truncation to the length a clean session already holds still stages
/// it. Whether the bytes differ is for the aperture to decide.
#[test]
fn a_truncation_to_the_saved_length_still_stages_the_handle() {
    let adapter = staging_adapter();
    assert!(adapter.is_some());
    let Some(adapter) = adapter else { return };
    let handle = opened(&adapter, README, 0);
    assert!(handle.is_some());
    let Some(handle) = handle else { return };
    let saved_length = saved(README).len() as u64;

    assert_eq!(
        truncate(&adapter, README, handle, saved_length),
        Ok(saved_length)
    );

    assert_eq!(
        code(adapter.sync(WriteCall::Fsync, README, handle)),
        Err(libc::EIO)
    );
}

/// A truncation past the limit is `EFBIG` and stages nothing.
#[test]
fn a_truncation_past_the_limit_is_too_big_and_stages_nothing() {
    let adapter = staging_adapter();
    assert!(adapter.is_some());
    let Some(adapter) = adapter else { return };
    let handle = opened(&adapter, README, 0);
    assert!(handle.is_some());
    let Some(handle) = handle else { return };
    assert_eq!(write(&adapter, README, handle, 0, b"STAGED", 0), Ok(6));
    let staged = with_start(&saved(README), b"STAGED");

    let past = truncate(&adapter, README, handle, SESSION_BYTE_LIMIT + 1);

    assert_eq!(past, Err(libc::EFBIG));
    assert_eq!(held(&adapter, README, handle), Ok(Some(staged)));
}

/// Every `setattr` that is not a truncation of a session stays unsupported
/// and changes nothing: one with no size, one with no handle, which is what
/// `truncate()` on a path sends, one that also changes a mode or an owner,
/// one whose handle has no session, and every one on a mount without the
/// capability. Each is counted.
#[test]
fn every_other_setattr_stays_unsupported() {
    let (staging, writable) = (staging_adapter(), writable_adapter());
    assert!(staging.is_some() && writable.is_some());
    let (Some(staging), Some(writable)) = (staging, writable) else {
        return;
    };
    let handle = opened(&staging, README, 0);
    assert!(handle.is_some());
    let Some(handle) = handle else { return };
    let size_of = |adapter: &FuseAdapter, handle, size, changes_more| {
        code(adapter.stage_truncation(README, handle, size, changes_more)).map(|attr| attr.size)
    };

    assert_eq!(
        size_of(&staging, Some(handle), None, false),
        Err(libc::ENOTSUP)
    );
    assert_eq!(size_of(&staging, None, Some(0), false), Err(libc::ENOTSUP));
    assert_eq!(
        size_of(&staging, Some(handle), Some(0), true),
        Err(libc::ENOTSUP)
    );
    assert_eq!(
        size_of(&staging, Some(NO_SESSION), Some(0), false),
        Err(libc::ENOTSUP)
    );
    assert_eq!(
        size_of(&writable, Some(FileHandle(1)), Some(0), false),
        Err(libc::ENOTSUP)
    );
    assert_eq!(held(&staging, README, handle), Ok(Some(saved(README))));
    assert_eq!(code(staging.sync(WriteCall::Fsync, README, handle)), Ok(()));
    assert!(counted(&staging, WriteCall::Setattr, 4));
    assert!(counted(&writable, WriteCall::Setattr, 1));
}

// ── Synchronizing and releasing ─────────────────────────────────────────

/// Nothing is saved, so `flush` and `fsync` of a staged handle are `EIO`,
/// and the failure discards nothing. A clean handle and a handle with no
/// session have nothing to submit and succeed. Each call is counted.
#[test]
fn flush_and_fsync_fail_for_a_staged_handle_and_succeed_for_a_clean_one() {
    let adapter = staging_adapter();
    assert!(adapter.is_some());
    let Some(adapter) = adapter else { return };
    let handle = opened(&adapter, README, 0);
    assert!(handle.is_some());
    let Some(handle) = handle else { return };
    let sync = |call, handle| code(adapter.sync(call, README, handle));

    assert_eq!(sync(WriteCall::Flush, handle), Ok(()));
    assert_eq!(sync(WriteCall::Fsync, handle), Ok(()));
    assert_eq!(write(&adapter, README, handle, 0, b"STAGED", 0), Ok(6));
    assert_eq!(sync(WriteCall::Flush, handle), Err(libc::EIO));
    assert_eq!(sync(WriteCall::Fsync, handle), Err(libc::EIO));
    assert_eq!(sync(WriteCall::Flush, NO_SESSION), Ok(()));
    assert_eq!(sync(WriteCall::Fsync, NO_SESSION), Ok(()));

    assert_eq!(
        held(&adapter, README, handle),
        Ok(Some(with_start(&saved(README), b"STAGED")))
    );
    assert_eq!(write(&adapter, README, handle, 6, b"more", 0), Ok(4));
    assert!(counted(&adapter, WriteCall::Flush, 3));
    assert!(counted(&adapter, WriteCall::Fsync, 3));
}

/// Releasing a handle discards what it staged. The handle then names no
/// session, and the file is served as saved.
#[test]
fn releasing_a_handle_discards_its_session() {
    let adapter = staging_adapter();
    assert!(adapter.is_some());
    let Some(adapter) = adapter else { return };
    let handle = opened(&adapter, README, 0);
    assert!(handle.is_some());
    let Some(handle) = handle else { return };
    assert_eq!(write(&adapter, README, handle, 0, b"STAGED", 0), Ok(6));

    let released = adapter.release_session(README, handle);

    assert_eq!(
        released.map(|session| (session.bytes().to_vec(), session.is_staged())),
        Some((with_start(&saved(README), b"STAGED"), true))
    );
    assert_eq!(held(&adapter, README, handle), Ok(None));
    assert_eq!(
        write(&adapter, README, handle, 0, b"x", 0),
        Err(libc::EROFS)
    );
    assert_eq!(
        length(&adapter, README, Some(handle)),
        Ok(saved(README).len() as u64)
    );
    assert!(adapter.release_session(README, handle).is_none());
    assert!(adapter.release_session(README, NO_SESSION).is_none());
}

/// A mount without the capability keeps no session, so its `release` has
/// nothing to give up.
#[test]
fn without_the_capability_release_has_no_session_to_give_up() {
    let adapter = writable_adapter();
    assert!(adapter.is_some());
    let Some(adapter) = adapter else { return };

    assert!(adapter.release_session(README, FileHandle(1)).is_none());
    assert_eq!(held(&adapter, README, FileHandle(1)), Ok(None));
    assert_eq!(
        code(adapter.sync(WriteCall::Fsync, README, FileHandle(1))),
        Ok(())
    );
}

// ── Attribute lifetime ──────────────────────────────────────────────────

/// With the capability the kernel keeps nothing about a regular file, so it
/// asks for the length each time and is answered for the handle it names.
/// Directories and symlinks, and every node of a mount without the
/// capability, keep the lifetime they had.
#[test]
fn only_a_regular_file_on_a_staging_mount_is_given_no_lifetime() {
    let (staging, writable) = (staging_adapter(), writable_adapter());
    assert!(staging.is_some() && writable.is_some());
    let (Some(staging), Some(writable)) = (staging, writable) else {
        return;
    };

    assert_eq!(staging.ttl(NodeKind::RegularFile), Duration::ZERO);
    assert_eq!(staging.ttl(NodeKind::Directory), ATTR_TTL);
    assert_eq!(staging.ttl(NodeKind::Symlink), ATTR_TTL);
    for kind in [
        NodeKind::RegularFile,
        NodeKind::Directory,
        NodeKind::Symlink,
    ] {
        assert_eq!(writable.ttl(kind), ATTR_TTL);
    }
}

/// Each way a save can end without saving has the errno the method surface
/// topic gives it. Only a stale basis is `ESTALE`, and only an outcome that
/// is not known is `EIO`.
#[test]
fn every_save_that_is_not_made_has_its_documented_errno() {
    let refused = |kind| SaveError::Refused(kind);
    for (reason, errno) in [
        (SaveError::Stale, libc::ESTALE),
        (SaveError::Undecided, libc::EIO),
        (SaveError::TooLarge, libc::EFBIG),
        (SaveError::WindowFull, libc::ENOSPC),
        (refused(FileObstructionReason::StaleBasis), libc::ESTALE),
        (refused(FileObstructionReason::PolicyDenied), libc::EACCES),
        (
            refused(FileObstructionReason::FootprintConflict),
            libc::EBUSY,
        ),
        (refused(FileObstructionReason::UnresolvedSite), libc::ENXIO),
        (refused(FileObstructionReason::UnknownBasis), libc::ENODATA),
        (
            refused(FileObstructionReason::MissingEvidence),
            libc::ENODATA,
        ),
    ] {
        assert_eq!(not_saved(reason).code(), errno, "{reason:?}");
    }
}

/// A save can come between the lookup and the open of one `open()` call. A
/// file saved longer then is not opened with the length the lookup gave.
#[test]
fn a_file_saved_longer_between_its_lookup_and_its_open_is_refused() {
    let adapter = saving_adapter();
    assert!(adapter.is_some());
    let Some(adapter) = adapter else { return };
    let look_up = || {
        let node = adapter.tree.get(README)?;
        let attr = adapter.attr(node).ok()?;
        adapter.looked_up(node, attr).ok().map(|attr| attr.ino)
    };
    let opened = |number: Option<INodeNo>, flags| {
        adapter
            .open_node(number.unwrap_or(INodeNo(0)), OpenFlags(flags))
            .map(|(handle, _)| handle)
            .map_err(|errno| errno.code())
    };
    let (looked_up_before, writer) = (look_up(), look_up());
    let handle = opened(writer, libc::O_WRONLY);
    let end = u64::try_from(saved(README).len()).unwrap_or_default();
    let handle = handle.unwrap_or(NEVER_OPENED);
    let longer = adapter.stage_write(README, handle, end, b"longer", OpenFlags(libc::O_WRONLY));
    assert!(longer.is_ok());
    assert!(adapter.sync(WriteCall::Fsync, README, handle).is_ok());

    assert_eq!(opened(looked_up_before, libc::O_RDONLY), Err(libc::ESTALE));
    assert!(opened(look_up(), libc::O_RDONLY).is_ok());
}

// ── The session of a mount ──────────────────────────────────────────────

/// A mount saves far more often than its session's window is wide, because
/// each save acknowledges the ones before it. The aperture then holds one
/// decision and not all of them.
#[test]
fn a_mount_saves_past_its_window_and_the_aperture_keeps_one_decision() {
    let adapter = saving_adapter();
    let handle = adapter
        .as_ref()
        .and_then(|adapter| opened(adapter, README, 0));
    assert!(handle.is_some());
    let (Some(adapter), Some(handle)) = (adapter, handle) else {
        return;
    };

    for round in 0..=u8::MAX {
        assert_eq!(write(&adapter, README, handle, 0, &[round], 0), Ok(1));
        let saved = code(adapter.sync(WriteCall::Fsync, README, handle));
        assert_eq!(saved, Ok(()), "save {round}");
    }

    assert_eq!(adapter.sites.remembered_operations(), Some(1));
}

/// The limit an aperture states reaches the save of a handle. Content past it
/// is `EFBIG` and is not proposed, and the same handle saves once it is short
/// enough.
#[test]
fn a_mount_keeps_to_the_content_limit_its_aperture_states() {
    let adapter = saving_adapter().map(|mut adapter| {
        adapter.sites.stated_limit = Some(4);
        adapter
    });
    let handle = adapter
        .as_ref()
        .and_then(|adapter| opened(adapter, README, 0));
    assert!(handle.is_some());
    let (Some(adapter), Some(handle)) = (adapter, handle) else {
        return;
    };
    let sync = || code(adapter.sync(WriteCall::Fsync, README, handle));

    assert_eq!(truncate(&adapter, README, handle, 0), Ok(0));
    assert_eq!(write(&adapter, README, handle, 0, b"12345", 0), Ok(5));
    assert_eq!(sync(), Err(libc::EFBIG));
    assert_eq!(adapter.sites.remembered_operations(), Some(0));

    assert_eq!(truncate(&adapter, README, handle, 4), Ok(4));
    assert_eq!(sync(), Ok(()));
    assert_eq!(adapter.sites.remembered_operations(), Some(1));
}

/// The session of a saved operation, as `/.warp/intents/last` prints it.
fn session_of_a_save(adapter: &FuseAdapter) -> Option<String> {
    let handle = opened(adapter, README, 0)?;
    write(adapter, README, handle, 0, b"saved", 0).ok()?;
    adapter.sync(WriteCall::Fsync, README, handle).ok()?;
    let receipt = String::from_utf8(adapter.last.bytes()).ok()?;
    let (_, rest) = receipt.split_once("\"operation_id\":\"")?;
    let (session, _) = rest.split_once('"')?.0.rsplit_once('/')?;
    Some(session.to_owned())
}

/// Every handle of a mount saves in the mount's one session, and another
/// mount of the same tree in another.
#[test]
fn a_mount_has_one_session_and_no_other_mount_has_it() {
    let (one, other) = (saving_adapter(), saving_adapter());
    assert!(one.is_some() && other.is_some());
    let (Some(one), Some(other)) = (one, other) else {
        return;
    };
    let sessions = [&one, &one, &other].map(session_of_a_save);

    assert!(sessions.iter().all(Option::is_some));
    assert_eq!(sessions[0], sessions[1]);
    assert_ne!(sessions[0], sessions[2]);
}

/// A save to one file gives every other file a new basis and no new bytes.
/// An open of a node that is open already, as `/proc/PID/fd/N` makes one, is
/// refused when its own file was saved since and not when another was.
#[test]
fn a_save_to_another_file_does_not_keep_an_open_node_from_being_opened_again() {
    let adapter = saving_adapter();
    assert!(adapter.is_some());
    let Some(adapter) = adapter else { return };
    let node = adapter
        .tree
        .get(README)
        .and_then(|node| adapter.looked_up(node, adapter.attr(node).ok()?).ok())
        .map_or(INodeNo(0), |attr| attr.ino);
    let open_again = || code(adapter.open_node(node, OpenFlags(libc::O_RDONLY))).map(|_| ());
    let basis = || adapter.content(README).ok()?.map(|reading| reading.basis);
    assert_eq!(open_again(), Ok(()));
    let before = basis();

    for (file, reopened) in [(PACKAGE, Ok(())), (README, Err(libc::ESTALE))] {
        let handle = opened(&adapter, file, 0).unwrap_or(NEVER_OPENED);
        assert_eq!(write(&adapter, file, handle, 0, b"SAVED", 0), Ok(5));
        assert_eq!(code(adapter.sync(WriteCall::Fsync, file, handle)), Ok(()));
        assert_ne!(basis(), before);
        assert_eq!(open_again(), reopened);
    }
}
