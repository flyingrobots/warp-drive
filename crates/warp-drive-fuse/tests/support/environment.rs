// SPDX-License-Identifier: Apache-2.0
// © James Ross Ω FLYING•ROBOTS <https://github.com/flyingrobots>

//! Whether this environment can mount FUSE, and what a test does when it
//! cannot.
//!
//! Every test that mounts decides through this file, so a missing `/dev/fuse`
//! is handled one way however the test mounts: through the `MountGuard`
//! subprocess harness beside this file, or in process, as `kernel_probe.rs`
//! does.

use std::path::Path;

/// What a test should do when it could not mount: skip, or fail with a
/// message.
pub(crate) enum MountOutcome {
    /// A legitimate, visible skip — print the reason and return early.
    Skip(String),
    /// A hard failure — the caller should fail the test with this message.
    Fail(String),
}

/// Whether `/dev/fuse` is present.
///
/// # Errors
///
/// Returns the reason when it is not. That is the one condition a test may
/// skip on, and only as [`outcome_without_fuse`] says.
pub(crate) fn fuse_device() -> Result<(), String> {
    if Path::new("/dev/fuse").exists() {
        Ok(())
    } else {
        Err("/dev/fuse not present in this environment".to_owned())
    }
}

/// What a test does in an environment with no FUSE: a visible skip, or a
/// hard failure when `WARP_DRIVE_REQUIRE_FUSE` is set.
///
/// CI sets the variable. Without it, a FUSE install that disappeared from a
/// runner would turn every real-mount test into a permanent, silent pass.
pub(crate) fn outcome_without_fuse(reason: String) -> MountOutcome {
    if std::env::var_os("WARP_DRIVE_REQUIRE_FUSE").is_some() {
        MountOutcome::Fail(format!(
            "WARP_DRIVE_REQUIRE_FUSE is set, but FUSE is unavailable: {reason}"
        ))
    } else {
        MountOutcome::Skip(reason)
    }
}
