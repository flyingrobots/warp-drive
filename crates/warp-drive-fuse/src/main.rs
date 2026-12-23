// SPDX-License-Identifier: Apache-2.0
// © James Ross Ω FLYING•ROBOTS <https://github.com/flyingrobots>

//! WARP DRIVE FUSE mount binary (in-memory gate runner: G1, G3).
//!
//! Mounts a read-only POSIX filesystem backed by a cached [`FixtureTree`],
//! plus live `/.warp/stats` diagnostics as of G3. Implements the 7 syscalls
//! required by the gate acceptance scripts: LOOKUP, GETATTR, READDIR, OPEN,
//! READ, READLINK, RELEASE.
//!
//! `--writable` turns the write path on. No write is admitted yet: the flag
//! lets mutating calls reach the mount, which answers each with the errno
//! documented in `docs/topics/fuse-method-surface/README.md`.
//!
//! `--experimental-staging-saves-nothing`, beside `--writable`, grants an
//! open for writing and stages what is written in memory for that handle
//! alone. Nothing is saved: the staged bytes are discarded when the handle
//! is released. The same document says what each call is answered with.
//!
//! `--experimental-in-memory-writes`, by itself, stages the same way and also
//! saves: `fsync` proposes what a handle staged to Echo's in-memory file
//! aperture. What is saved lasts until the mount ends, and so does the record
//! of what was not.
//!
//! G2a/G2b/G3-echo Echo metadata acceptance uses the excluded
//! `warp-drive-fuse-echo` binary through `cargo xtask acceptance --runtime
//! echo-rlib`.
//!
//! **Layer:** platform (FUSE binary; wraps `warp-drive-core` fixture tree).
//!
//! **Introduced at:** G1. Gate selection added at G3.
//!
//! **Requirements:**
//! - Linux: FUSE kernel module (shipped with the kernel on most distros).
//! - macOS: macFUSE — install with `cargo xtask install-deps`.
//!   Until macFUSE is installed the binary compiles (with the
//!   `compile-without-macfuse` feature) but `mount2` returns an error.

use std::path::PathBuf;

use clap::Parser;
use warp_drive_core::FixtureTree;
use warp_drive_fuse::{GateLabel, MountAccess, MountStats, RuntimeLabel};

// ── CLI ─────────────────────────────────────────────────────────────────────

/// Gates this binary can serve.
#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
enum Gate {
    /// POSIX translation over the static in-memory fixture tree.
    #[value(name = "g1")]
    G1,
    /// Live `/.warp/` diagnostics and operation counters.
    #[value(name = "g3")]
    G3,
}

/// WARP DRIVE FUSE mount.
///
/// Mounts an in-memory POSIX filesystem, read-only unless `--writable` is
/// given. Unmount with `cargo xtask unmount --path <dir>` (or `umount` /
/// `fusermount -u`).
#[derive(Debug, Parser)]
#[command(author, version, about)]
struct Cli {
    /// Existing directory to use as the mount point.
    #[arg(long)]
    mount: PathBuf,

    /// Gate to serve.
    #[arg(long, value_enum, default_value = "g1")]
    gate: Gate,

    /// Turn the write path on.
    ///
    /// Without this flag the mount is read-only and the kernel refuses every
    /// mutation with EROFS. With it, the mount belongs to the user who
    /// started it and mutating calls reach WARP DRIVE, which answers each
    /// with a documented errno. No write is admitted yet.
    #[arg(long)]
    writable: bool,

    /// EXPERIMENTAL: stage writes in memory. This saves nothing.
    ///
    /// Needs --writable. An open for writing of a content file is granted,
    /// and what is written through it is kept in memory for that open alone
    /// to read back. Nothing is saved: fsync and close of a handle that
    /// wrote fail with EIO, the bytes are discarded when the handle is
    /// released, and every other open reads the file as it was. On this
    /// mount no read is served from the page cache and no file can be
    /// mapped shared. A program that would wait for a file lock is refused,
    /// and a file lease protects nothing.
    #[arg(long, requires = "writable")]
    experimental_staging_saves_nothing: bool,

    /// EXPERIMENTAL: save writes in memory. Everything is lost at unmount.
    ///
    /// Takes the place of --writable. An open for writing of a content file
    /// is granted, and fsync saves what was written, if no one else saved
    /// the file since it was opened. If someone did, fsync fails with ESTALE
    /// and the file is unchanged. A close saves what no fsync saved, and
    /// fails the same way. /.warp/intents/last has the receipt of the last
    /// save. What a refused save would have written is kept in a numbered
    /// directory under /.warp/intents/, and a write is refused with ENOSPC
    /// when there is no room to keep it. Nothing is written to disk: every
    /// save and every kept record is gone when the mount ends. Files that are open keep showing what they
    /// showed when they were opened. No read is served from the page cache
    /// and no file can be mapped shared. A program that would wait for a
    /// file lock is refused. A file lease protects nothing, so a program
    /// that relies on one can miss a change.
    #[arg(
        long,
        conflicts_with_all = ["writable", "experimental_staging_saves_nothing"]
    )]
    experimental_in_memory_writes: bool,
}

impl Cli {
    /// The access this command line asks for.
    const fn access(&self) -> MountAccess {
        if self.experimental_in_memory_writes {
            MountAccess::ExperimentalInMemoryWrites
        } else if self.experimental_staging_saves_nothing {
            MountAccess::ExperimentalStagingSavesNothing
        } else if self.writable {
            MountAccess::Writable
        } else {
            MountAccess::ReadOnly
        }
    }
}

fn main() -> std::io::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::from_default_env())
        .init();

    let cli = Cli::parse();
    let access = cli.access();
    tracing::info!(
        mount = %cli.mount.display(),
        gate = ?cli.gate,
        access = ?access,
        "WARP DRIVE mounting"
    );
    let (tree, stats) = fixture_tree(cli.gate)?;

    warp_drive_fuse::mount_tree_with(tree, stats, &cli.mount, access)?;

    tracing::info!("unmounted");
    Ok(())
}

fn fixture_tree(gate: Gate) -> std::io::Result<(FixtureTree, MountStats)> {
    match gate {
        Gate::G1 => Ok((
            FixtureTree::new(),
            MountStats::new(GateLabel::G1, RuntimeLabel::InMemory, 0, 0),
        )),
        Gate::G3 => {
            let tree = FixtureTree::with_warp_metadata(
                g3_coordinate_json().into_bytes(),
                g3_runtime_json().into_bytes(),
            )
            .map_err(std::io::Error::other)?;
            Ok((
                tree,
                MountStats::new(GateLabel::G3, RuntimeLabel::InMemory, 0, 0),
            ))
        }
    }
}

/// Placeholder `/.warp/coordinate` content for the in-memory G3 mount — no
/// Echo backend is involved, so this is a genesis placeholder labeled for
/// the active gate, matching the shape the G1 fixture already used.
fn g3_coordinate_json() -> String {
    "{\"worldline\":\"00000000-0000-0000-0000-000000000001\",\
      \"frontier\":\"genesis\",\
      \"gate\":\"G3\"}\n"
        .to_owned()
}

/// `/.warp/runtime` content for the in-memory G3 mount, per the G3 design
/// doc's required shape.
fn g3_runtime_json() -> String {
    format!(
        "{{\"gate\":\"G3\",\"runtime\":\"in-memory\",\"driver\":\"warp-drive-driver-memory\",\
          \"build_mode\":\"{}\",\"stats\":\"live\",\"schema_version\":{}}}\n",
        warp_drive_core::build_mode(),
        warp_drive_core::WARP_DIAGNOSTICS_SCHEMA_VERSION
    )
}

#[cfg(test)]
mod tests {
    use clap::{CommandFactory, Parser};
    use warp_drive_fuse::MountAccess;

    use super::Cli;

    /// The access a command line asks for, or `None` if it does not parse.
    fn access_of(args: &[&str]) -> Option<MountAccess> {
        Cli::try_parse_from(args).ok().map(|cli| cli.access())
    }

    #[test]
    fn a_mount_is_read_only_without_the_writable_flag() {
        assert_eq!(
            access_of(&["warp-drive-fuse", "--mount", "/mnt/warp"]),
            Some(MountAccess::ReadOnly)
        );
        assert_eq!(
            access_of(&["warp-drive-fuse", "--mount", "/mnt/warp", "--gate", "g3"]),
            Some(MountAccess::ReadOnly)
        );
    }

    #[test]
    fn the_writable_flag_turns_the_write_path_on() {
        assert_eq!(
            access_of(&["warp-drive-fuse", "--mount", "/mnt/warp", "--writable"]),
            Some(MountAccess::Writable)
        );
    }

    #[test]
    fn the_writable_flag_takes_no_value() {
        assert_eq!(
            access_of(&["warp-drive-fuse", "--mount", "/mnt/warp", "--writable=no"]),
            None
        );
    }

    /// The name of the staging flag, as `clap` knows it.
    const STAGING_FLAG: &str = "experimental_staging_saves_nothing";

    #[test]
    fn the_staging_flag_beside_the_writable_flag_turns_staging_on() {
        assert_eq!(
            access_of(&[
                "warp-drive-fuse",
                "--mount",
                "/mnt/warp",
                "--writable",
                "--experimental-staging-saves-nothing",
            ]),
            Some(MountAccess::ExperimentalStagingSavesNothing)
        );
    }

    /// Staging is a second flag beside `--writable`. Alone it is a usage
    /// error, so a read-only mount can never be asked to stage.
    #[test]
    fn the_staging_flag_is_refused_without_the_writable_flag() {
        assert_eq!(
            access_of(&[
                "warp-drive-fuse",
                "--mount",
                "/mnt/warp",
                "--experimental-staging-saves-nothing",
            ]),
            None
        );
    }

    /// `--writable` alone still asks for the mount that refuses every write.
    #[test]
    fn the_writable_flag_alone_does_not_turn_staging_on() {
        assert_eq!(
            access_of(&["warp-drive-fuse", "--mount", "/mnt/warp", "--writable"]),
            Some(MountAccess::Writable)
        );
    }

    /// The mount that saves is asked for by its own name. `--writable` stays
    /// the mount that refuses every write, so the two are never combined.
    #[test]
    fn the_in_memory_flag_stands_alone_and_is_the_only_one_that_saves() {
        let with = |flags: &[&str]| {
            let mut args = vec!["warp-drive-fuse", "--mount", "/mnt/warp"];
            args.extend_from_slice(flags);
            access_of(&args)
        };
        let in_memory = "--experimental-in-memory-writes";

        assert_eq!(
            with(&[in_memory]),
            Some(MountAccess::ExperimentalInMemoryWrites)
        );
        assert_eq!(with(&[in_memory, "--writable"]), None);
        assert_eq!(
            with(&[
                in_memory,
                "--writable",
                "--experimental-staging-saves-nothing"
            ]),
            None
        );
    }

    /// What this flag saves does not outlive the mount, and leases do not
    /// work. Both forms of its help say what is lost.
    #[test]
    fn the_in_memory_flags_help_says_what_is_lost() {
        let command = Cli::command();
        let flag = command
            .get_arguments()
            .find(|argument| argument.get_id() == "experimental_in_memory_writes");
        assert!(flag.is_some());
        let Some(flag) = flag else { return };

        let short_help = flag.get_help().map(ToString::to_string);
        let long_help = flag.get_long_help().map(ToString::to_string);

        assert!(
            short_help.as_deref().is_some_and(
                |help| help.contains("EXPERIMENTAL") && help.contains("lost at unmount")
            ),
            "{short_help:?}"
        );
        for said in [
            "gone when the mount ends",
            "ESTALE",
            "lease protects nothing",
        ] {
            let words = long_help
                .as_deref()
                .map(|help| help.split_whitespace().collect::<Vec<_>>().join(" "));
            assert!(
                words.as_deref().is_some_and(|help| help.contains(said)),
                "no {said:?} in {long_help:?}"
            );
        }
    }

    /// Someone who passes the flag expecting saves loses work. Its name and
    /// both forms of its help say that it saves nothing.
    #[test]
    fn the_staging_flags_name_and_help_say_it_saves_nothing() {
        let command = Cli::command();
        let flag = command
            .get_arguments()
            .find(|argument| argument.get_id() == STAGING_FLAG);
        assert!(flag.is_some());
        let Some(flag) = flag else { return };

        let short_help = flag.get_help().map(ToString::to_string);
        let long_help = flag.get_long_help().map(ToString::to_string);

        assert_eq!(flag.get_long(), Some("experimental-staging-saves-nothing"));
        assert!(
            short_help
                .as_deref()
                .is_some_and(|help| help.contains("EXPERIMENTAL") && help.contains("saves nothing")),
            "{short_help:?}"
        );
        assert!(
            long_help
                .as_deref()
                .is_some_and(|help| help.contains("Nothing is saved") && help.contains("EIO")),
            "{long_help:?}"
        );
    }
}
