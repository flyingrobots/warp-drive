// SPDX-License-Identifier: Apache-2.0
// © James Ross Ω FLYING•ROBOTS <https://github.com/flyingrobots>

//! Minimal FUSE mount lifecycle harness for `warp-drive-fuse` integration
//! tests.
//!
//! Scoped tight for G4a prep, not issue #5's full `warp-drive-fixtures`/
//! `warp-drive-test-harness` scope: just enough to spawn the real
//! `warp-drive-fuse` binary against a temp mount point, wait for the kernel
//! to report it as a live FUSE mount, and unmount + reap the child on drop.
//! G4a's write-path tests need precise control over file-handle lifetime,
//! write offsets, and `fsync` timing that shell-script acceptance probes
//! handle awkwardly — this is the foundation those tests build on.
//!
//! An absent capability is a documented, visible condition — never a
//! silent pass. Two distinct failure shapes matter here, and callers MUST
//! NOT collapse them:
//!
//! - **Unavailable**: `/dev/fuse` genuinely isn't present. Skippable on a
//!   machine that was never expected to have FUSE — but not silently: set
//!   `WARP_DRIVE_REQUIRE_FUSE=1` to turn this into a hard failure instead,
//!   which CI does once a runner is known to support FUSE for real. A
//!   plain graceful skip on every run would let a genuine regression (a
//!   FUSE install disappearing from CI, say) turn back into permanent
//!   green with nobody noticing.
//! - **Failed**: mount point creation, spawning the binary, or the mount
//!   never appearing within the timeout. Always a hard failure, in every
//!   environment, regardless of `WARP_DRIVE_REQUIRE_FUSE` — these mean
//!   something is actually broken, not merely absent.

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

/// Counts the mounts this test process has started, so each gets its own
/// mount point.
static MOUNT_SEQUENCE: AtomicU64 = AtomicU64::new(0);

/// How many times a guard tries to unmount before it kills the mount.
const UNMOUNT_ATTEMPTS: usize = 20;

/// How long a guard waits between unmount attempts.
const UNMOUNT_RETRY_DELAY: Duration = Duration::from_millis(50);

/// How long a guard waits for a mount's process to exit after its unmount
/// succeeded, before it kills the process and fails the test.
const EXIT_AFTER_UNMOUNT_LIMIT: Duration = Duration::from_secs(10);

/// How often a guard asks whether a mount's process has exited.
const EXIT_POLL_INTERVAL: Duration = Duration::from_millis(20);

/// Why a mount attempt did not produce a live mount.
#[derive(Debug)]
pub(crate) enum MountAttemptError {
    /// `/dev/fuse` genuinely isn't present in this environment.
    Unavailable(String),
    /// Something is actually broken — never influenced by
    /// `WARP_DRIVE_REQUIRE_FUSE`.
    Failed(String),
}

impl std::fmt::Display for MountAttemptError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Unavailable(reason) | Self::Failed(reason) => write!(f, "{reason}"),
        }
    }
}

/// What a caller should do about a [`MountAttemptError`]: skip the test, or
/// fail it with a message.
pub(crate) enum MountOutcome {
    /// A legitimate, visible skip — print the reason and return early.
    Skip(String),
    /// A hard failure — the caller should fail the test with this message.
    Fail(String),
}

/// Mount the in-memory fixture, or decide whether the caller should skip
/// or fail based on `WARP_DRIVE_REQUIRE_FUSE`.
///
/// This is the entry point integration tests should call — never
/// [`MountGuard::mount_in_memory`] directly — so the
/// `WARP_DRIVE_REQUIRE_FUSE` policy is applied in exactly one place.
///
/// `mount_args` are passed to the binary after `--gate` and `--mount`.
/// `&[]` is the read-only mount, and `&["--writable"]` turns the write path
/// on.
pub(crate) fn mount_or_decide(gate: &str, mount_args: &[&str]) -> Result<MountGuard, MountOutcome> {
    MountGuard::mount_in_memory(gate, mount_args).map_err(|err| match err {
        MountAttemptError::Unavailable(reason) => {
            if std::env::var_os("WARP_DRIVE_REQUIRE_FUSE").is_some() {
                MountOutcome::Fail(format!(
                    "WARP_DRIVE_REQUIRE_FUSE is set, but FUSE is unavailable: {reason}"
                ))
            } else {
                MountOutcome::Skip(reason)
            }
        }
        MountAttemptError::Failed(reason) => MountOutcome::Fail(reason),
    })
}

/// An active WARP DRIVE in-memory mount for the duration of a test.
///
/// Unmounts and reaps the child process on drop, best-effort — `Drop`
/// cannot return a `Result`, and by the time teardown runs the test's own
/// assertions have already had their chance to fail loudly.
pub(crate) struct MountGuard {
    mount_point: PathBuf,
    child: Child,
}

impl MountGuard {
    /// Mount the in-memory `warp-drive-fuse` binary at a fresh temp
    /// directory for the given `--gate` value (e.g. `"g1"`, `"g3"`), with
    /// `mount_args` as further arguments.
    ///
    /// Prefer [`mount_or_decide`] over calling this directly — it applies
    /// the `WARP_DRIVE_REQUIRE_FUSE` policy consistently.
    ///
    /// # Errors
    ///
    /// See [`MountAttemptError`] for what each variant means.
    pub(crate) fn mount_in_memory(
        gate: &str,
        mount_args: &[&str],
    ) -> Result<Self, MountAttemptError> {
        if !Path::new("/dev/fuse").exists() {
            return Err(MountAttemptError::Unavailable(
                "/dev/fuse not present in this environment".to_owned(),
            ));
        }

        // Tests in one binary run on parallel threads of one process, so the
        // process ID alone would give two mounts of the same gate the same
        // directory. The sequence number keeps each mount's directory its own.
        let sequence = MOUNT_SEQUENCE.fetch_add(1, Ordering::Relaxed);
        let mount_point = std::env::temp_dir().join(format!(
            "warp-drive-harness-{}-{sequence}-{gate}",
            std::process::id()
        ));
        std::fs::create_dir_all(&mount_point).map_err(|e| {
            MountAttemptError::Failed(format!(
                "failed to create mount point {}: {e}",
                mount_point.display()
            ))
        })?;

        let child = Command::new(env!("CARGO_BIN_EXE_warp-drive-fuse"))
            .arg("--gate")
            .arg(gate)
            .arg("--mount")
            .arg(&mount_point)
            .args(mount_args)
            .spawn()
            .map_err(|e| {
                MountAttemptError::Failed(format!("failed to spawn warp-drive-fuse: {e}"))
            })?;

        let guard = Self { mount_point, child };
        guard.wait_until_mounted(Duration::from_secs(5))?;
        Ok(guard)
    }

    /// Poll `/proc/mounts` until `mount_point` shows a `fuse`-family
    /// filesystem type, or the timeout elapses.
    fn wait_until_mounted(&self, timeout: Duration) -> Result<(), MountAttemptError> {
        let deadline = Instant::now() + timeout;
        let target = self.mount_point.to_string_lossy().into_owned();
        while Instant::now() < deadline {
            if let Ok(mounts) = std::fs::read_to_string("/proc/mounts") {
                for line in mounts.lines() {
                    let mut fields = line.split_whitespace();
                    let mount_dir = fields.nth(1);
                    let fstype = fields.next();
                    if mount_dir == Some(target.as_str())
                        && fstype.is_some_and(|t| t.starts_with("fuse"))
                    {
                        return Ok(());
                    }
                }
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        Err(MountAttemptError::Failed(format!(
            "mount at {target} did not become visible within {timeout:?}"
        )))
    }

    /// The live mount point, for opening files under it.
    #[must_use]
    pub(crate) fn path(&self) -> &Path {
        &self.mount_point
    }
}

impl MountGuard {
    /// Ask `fusermount3`, then `fusermount`, to unmount the mount point.
    /// `quiet` discards what they print, for an attempt that will be retried.
    fn try_unmount(&self, quiet: bool) -> bool {
        ["fusermount3", "fusermount"].iter().any(|tool| {
            let mut command = Command::new(tool);
            command.arg("-u").arg(&self.mount_point);
            if quiet {
                command.stderr(Stdio::null());
            }
            command.status().is_ok_and(|s| s.success())
        })
    }
}

impl Drop for MountGuard {
    fn drop(&mut self) {
        // The kernel can answer an unmount "Device or resource busy" for a
        // moment after the test closed its last file. It was seen once in
        // eighteen parallel mounts on 2026-12-21, and the very next attempt
        // succeeded. So an unmount is retried for up to a second, and only
        // the last attempt prints its reason.
        let unmounted = succeeds_within(UNMOUNT_ATTEMPTS, UNMOUNT_RETRY_DELAY, |_, is_last| {
            self.try_unmount(!is_last)
        });

        if !unmounted {
            // Every unmount attempt failed. The child may still be blocked
            // inside fuser::mount2() waiting for the kernel to report an
            // unmount that never happened. Kill it directly rather than
            // trust that unmounting worked.
            let _ = self.child.kill();
            let _ = self.child.wait();
            let _ = std::fs::remove_dir(&self.mount_point);
            return;
        }

        // A successful unmount does not prove the process will exit. On
        // 2026-12-21 ten mounts were unmounted and their processes stayed
        // blocked reading `/dev/fuse`, and an unconditional wait() here held
        // the test run for hours. So the wait has a limit, and a process
        // that outlives it is killed and reported.
        let pid = self.child.id();
        let reaped = reap_within(&mut self.child, EXIT_AFTER_UNMOUNT_LIMIT);
        let _ = std::fs::remove_dir(&self.mount_point);
        if reaped == Reaped::Killed {
            let report = format!(
                "the mount at {} was unmounted, but its process {pid} had not exited after \
                 {EXIT_AFTER_UNMOUNT_LIMIT:?} and was killed",
                self.mount_point.display()
            );
            // A second panic while a test is already unwinding aborts the
            // whole test binary, so there the report is only printed.
            if std::thread::panicking() {
                println!("{report}");
            } else {
                assert_eq!(reaped, Reaped::Exited, "{report}");
            }
        }
    }
}

/// How a mount's process ended.
#[derive(Debug, PartialEq, Eq)]
enum Reaped {
    /// It exited by itself within the limit.
    Exited,
    /// It was still running at the limit, or could not be asked, and was
    /// killed.
    Killed,
}

/// Wait up to `limit` for `child` to exit. A child that is still running
/// then is killed. Either way the child has been reaped on return.
fn reap_within(child: &mut Child, limit: Duration) -> Reaped {
    let deadline = Instant::now() + limit;
    loop {
        match child.try_wait() {
            Ok(Some(_)) => return Reaped::Exited,
            Ok(None) if Instant::now() < deadline => {
                std::thread::sleep(EXIT_POLL_INTERVAL);
            }
            Ok(None) | Err(_) => {
                let _ = child.kill();
                let _ = child.wait();
                return Reaped::Killed;
            }
        }
    }
}

/// Call `attempt` up to `attempts` times, waiting `delay` before each retry,
/// and stop at the first that returns `true`. `attempt` is given its index
/// and whether it is the last one allowed.
fn succeeds_within(
    attempts: usize,
    delay: Duration,
    mut attempt: impl FnMut(usize, bool) -> bool,
) -> bool {
    (0..attempts).any(|index| {
        if index > 0 {
            std::thread::sleep(delay);
        }
        attempt(index, index + 1 == attempts)
    })
}

#[cfg(test)]
mod tests {
    use std::process::Command;
    use std::time::{Duration, Instant};

    use super::{Reaped, reap_within, succeeds_within};

    #[test]
    fn a_process_that_exits_within_the_limit_is_reaped_and_not_killed() -> std::io::Result<()> {
        let mut child = Command::new("true").spawn()?;

        let reaped = reap_within(&mut child, Duration::from_secs(10));

        assert_eq!(reaped, Reaped::Exited);
        assert!(child.try_wait()?.is_some_and(|status| status.success()));
        Ok(())
    }

    #[test]
    fn a_process_that_outlives_the_limit_is_killed_and_the_wait_ends() -> std::io::Result<()> {
        let mut child = Command::new("sleep").arg("600").spawn()?;
        let started = Instant::now();

        let reaped = reap_within(&mut child, Duration::from_millis(200));

        assert_eq!(reaped, Reaped::Killed);
        assert!(
            started.elapsed() < Duration::from_secs(30),
            "the wait is bounded by the limit, not by the process"
        );
        assert!(
            child.try_wait()?.is_some_and(|status| !status.success()),
            "the killed process was reaped"
        );
        Ok(())
    }

    #[test]
    fn an_attempt_that_succeeds_later_is_retried_until_it_does() {
        let mut calls = Vec::new();

        let succeeded = succeeds_within(5, Duration::ZERO, |attempt, is_last| {
            calls.push((attempt, is_last));
            attempt == 2
        });

        assert!(succeeded);
        assert_eq!(calls, [(0, false), (1, false), (2, false)]);
    }

    #[test]
    fn an_attempt_that_never_succeeds_stops_at_the_limit_and_is_told_which_is_last() {
        let mut calls = Vec::new();

        let succeeded = succeeds_within(3, Duration::ZERO, |attempt, is_last| {
            calls.push((attempt, is_last));
            false
        });

        assert!(!succeeded);
        assert_eq!(calls, [(0, false), (1, false), (2, true)]);
    }
}
