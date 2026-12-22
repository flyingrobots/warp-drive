// SPDX-License-Identifier: Apache-2.0
// © James Ross Ω FLYING•ROBOTS <https://github.com/flyingrobots>

//! What the Linux kernel does for three ways of scoping an unsaved change,
//! for the decision in flyingrobots/warp-drive#68.
//!
//! These are measurements of the kernel, not tests of WARP DRIVE. They mount
//! the filesystem in `support/scope_fs.rs` and have several processes use
//! it. The questions are the owner's:
//!
//! - **D, a workspace.** Every file has one kernel node inside a workspace,
//!   and another in the next workspace. What do programs meet, and which
//!   guarantees of a node for each open are gone?
//! - **E, a transaction beside a canonical file.** Can a server that
//!   publishes new content take part in the leases on the canonical file?
//! - **F, an honest refusal.** Can a mount with a node for each open have the
//!   kernel refuse a lease, with nothing but what the mount controls?
//!
//! Wherever a workspace is said to behave as an ordinary directory does, the
//! same steps are run on an ordinary directory and compared. Wherever
//! something is said not to happen, the test also shows it happening.
//!
//! The findings are in `docs/research/speculation-scope.md`. A test that
//! fails here means a kernel does something else, and that record no longer
//! holds.
//!
//! Linux only. It requires a real FUSE mount and skips or fails without one
//! exactly as `mount_smoke.rs` does. It also requires Python, Git and Vim.

#![cfg(target_os = "linux")]
#![allow(
    clippy::print_stdout,
    reason = "printing what was measured, or why a test skipped, so a skip is never mistaken for a pass"
)]

#[path = "support/environment.rs"]
mod environment;
#[path = "support/scope_fs.rs"]
mod scope_fs;

use std::env;
use std::fs::{self, File, OpenOptions};
use std::io::{BufRead, BufReader, Write};
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::os::unix::process::ExitStatusExt;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::thread;
use std::time::{Duration, Instant};

use environment::MountOutcome;
use fuser::INodeNo;
use rustix::fs::{AtFlags, StatxFlags};
use scope_fs::{
    CANONICAL, Guard, PATIENCE, README, SAVED, Scope, ScopeOptions, TRANSACTION,
    open_without_waiting,
};

/// How long a process may take over something that waits for nobody.
const PROMPTLY: Duration = Duration::from_secs(20);

/// How long a process is watched before it is said to be waiting.
const A_WHILE: Duration = Duration::from_millis(400);

/// Longer than two pages of up to 64 KiB.
static LONG: [u8; 2 * 65_536] = [b'L'; 2 * 65_536];

/// A mount configured as `options` says, or `None` after printing why this
/// environment skips it.
fn mounted(options: ScopeOptions) -> Result<Option<Scope>, String> {
    if let Err(reason) = environment::fuse_device() {
        return match environment::outcome_without_fuse(reason) {
            MountOutcome::Skip(reason) => {
                println!("SKIP: {reason}");
                Ok(None)
            }
            MountOutcome::Fail(reason) => Err(reason),
        };
    }
    let scope = Scope::mount(options)?;
    let kernel = fs::read_to_string("/proc/sys/kernel/osrelease").unwrap_or_default();
    println!("MOUNTED: on kernel {} ({options:?})", kernel.trim());
    Ok(Some(scope))
}

/// A new directory on an ordinary filesystem. It is left for the system to
/// clear with its temporary files.
fn ordinary_directory() -> Result<PathBuf, String> {
    static SEQUENCE: AtomicU64 = AtomicU64::new(0);
    let sequence = SEQUENCE.fetch_add(1, Ordering::Relaxed);
    let directory = env::temp_dir().join(format!(
        "warp-drive-ordinary-{}-{sequence}",
        std::process::id()
    ));
    fs::create_dir_all(&directory).map_err(|error| format!("directory: {error}"))?;
    Ok(directory)
}

/// A new ordinary file that holds `bytes`.
fn ordinary_file(bytes: &[u8]) -> Result<PathBuf, String> {
    let path = ordinary_directory()?.join(README);
    fs::write(&path, bytes).map_err(|error| format!("write: {error}"))?;
    Ok(path)
}

/// Where a program of these tests is.
fn program(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/programs")
        .join(name)
}

// ── Processes that use files as they are told to ────────────────────────

/// `path` as one word of a command. The agent splits its commands as a shell
/// does.
fn word(path: &Path) -> String {
    format!("'{}'", path.display().to_string().replace('\'', r#"'"'"'"#))
}

/// A second process, running `programs/file_agent.py`. Dropping it ends it.
struct Agent {
    process: Child,
    input: ChildStdin,
    answers: Receiver<String>,
}

impl Agent {
    fn start() -> Result<Self, String> {
        let mut process = Command::new("python3")
            .arg(program("file_agent.py"))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .map_err(|error| format!("python3 did not start: {error}"))?;
        let input = process.stdin.take().ok_or("the agent has no input")?;
        let output = process.stdout.take().ok_or("the agent has no output")?;
        let (say, answers) = mpsc::channel();
        thread::spawn(move || {
            for line in BufReader::new(output).lines().map_while(Result::ok) {
                if say.send(line).is_err() {
                    break;
                }
            }
        });
        Ok(Self {
            process,
            input,
            answers,
        })
    }

    /// Give a command and do not wait for the answer.
    fn begin(&mut self, command: &str) -> Result<(), String> {
        writeln!(self.input, "{command}").map_err(|error| format!("{command}: {error}"))
    }

    /// The answer to the oldest command that has none yet: `None` if it does
    /// not come within `patience`, and the signal if the process was ended
    /// by one.
    fn answer_within(&mut self, patience: Duration) -> Result<Option<String>, String> {
        match self.answers.recv_timeout(patience) {
            Ok(answer) => Ok(Some(answer)),
            Err(RecvTimeoutError::Timeout) => Ok(None),
            Err(RecvTimeoutError::Disconnected) => {
                let status = self.process.wait().map_err(|error| error.to_string())?;
                match status.signal() {
                    Some(libc::SIGBUS) => Ok(Some("ended by SIGBUS".to_owned())),
                    _ => Err(format!("the agent ended with {status}")),
                }
            }
        }
    }

    /// Give a command that waits for nobody and return the answer.
    fn ask(&mut self, command: &str) -> Result<String, String> {
        self.begin(command)?;
        let answer = self
            .answer_within(PROMPTLY)?
            .ok_or_else(|| format!("no answer to {command}"))?;
        println!("  {}: {command} -> {answer}", self.process.id());
        Ok(answer)
    }

    /// Give several commands that must all succeed.
    fn does(&mut self, commands: &[&str]) -> Result<(), String> {
        for command in commands {
            let answer = self.ask(command)?;
            if answer != "ok" {
                return Err(format!("{command}: {answer}"));
            }
        }
        Ok(())
    }

    /// Open `path` as `name`. `how` is the kind of access, and `nonblock` for
    /// one that does not wait for a lease.
    fn open(&mut self, name: &str, path: &Path, how: &str) -> Result<String, String> {
        self.ask(&format!("open {name} {} {how}", word(path)))
    }

    /// Open `path` as `f`, which must succeed.
    fn opens(&mut self, path: &Path, how: &str) -> Result<(), String> {
        match self.open("f", path, how)?.as_str() {
            "ok" => Ok(()),
            refused => Err(format!("open {} {how}: {refused}", path.display())),
        }
    }
}

impl Drop for Agent {
    fn drop(&mut self) {
        let _ = self.process.kill();
        let _ = self.process.wait();
    }
}

/// What `programs/file_lease.py` finds on the filesystem that holds `path`.
fn leases_on(path: &Path) -> Result<Vec<String>, String> {
    let output = Command::new("python3")
        .arg(program("file_lease.py"))
        .arg(path)
        .output()
        .map_err(|error| format!("python3 did not start: {error}"))?;
    let said = String::from_utf8_lossy(&output.stdout).into_owned();
    println!("{}: {said}", path.display());
    if !output.status.success() {
        return Err(String::from_utf8_lossy(&output.stderr).into_owned());
    }
    Ok(said.lines().map(str::to_owned).collect())
}

/// What the lease probe finds where a lease excludes.
const LEASES_WORK: [&str; 4] = [
    "write lease: granted",
    "competing open: EAGAIN",
    "holder told: yes",
    "read lease beside a writer: EAGAIN",
];

/// What it finds where a lease is granted and excludes nobody.
const LEASES_EXCLUDE_NOBODY: [&str; 4] = [
    "write lease: granted",
    "competing open: granted",
    "holder told: no",
    "read lease beside a writer: granted",
];

/// What it finds where no lease is granted.
const LEASES_ARE_REFUSED: [&str; 4] = [
    "write lease: EAGAIN",
    "competing open: granted",
    "holder told: no",
    "read lease beside a writer: EAGAIN",
];

// ── The means of measuring ──────────────────────────────────────────────

/// A path is one word to the agent, whatever is in it.
#[test]
fn an_agent_opens_a_path_with_spaces_and_quotes_in_it() -> Result<(), String> {
    let path = ordinary_directory()?.join("it's a \"file\"");
    fs::write(&path, SAVED).map_err(|error| error.to_string())?;
    let mut agent = Agent::start()?;
    agent.opens(&path, "read")?;
    assert_eq!(agent.ask("read f 5")?, "saved");
    Ok(())
}

/// A script that fails is not taken for one that ran, whatever it printed.
#[test]
fn a_script_that_fails_is_an_error() -> Result<(), String> {
    let directory = ordinary_directory()?;
    assert_eq!(script_in(&directory, "echo ran")?, "ran\n");
    assert!(script_in(&directory, "echo ran; exit 3").is_err());
    Ok(())
}

/// Syncing the transaction publishes it also when the kernel knows it by a
/// node of the lookup's own.
#[test]
fn syncing_the_transaction_publishes_it_with_a_node_for_each_lookup() -> Result<(), String> {
    let Some(scope) = mounted(ScopeOptions {
        node_for_each_lookup: true,
        ..ScopeOptions::plain()
    })?
    else {
        return Ok(());
    };
    let mut writer = Agent::start()?;
    writer.opens(&scope.path(TRANSACTION), "write")?;
    writer.does(&["put f 0 COMMIT", "sync f"])?;
    assert_eq!(
        fs::read(scope.path(CANONICAL)).ok().as_deref(),
        Some(&b"COMMITsaved saved\n"[..])
    );
    Ok(())
}

/// A publisher's open and its wait for leases are about one node. If the name
/// has another by the time it writes, it writes nothing.
#[test]
fn a_publisher_writes_nothing_to_a_file_that_replaced_the_one_it_opened() -> Result<(), String> {
    for node_for_each_lookup in [false, true] {
        let Some(scope) = mounted(ScopeOptions {
            node_for_each_lookup,
            ..ScopeOptions::plain()
        })?
        else {
            return Ok(());
        };
        let published = scope.publish_across_a_replacement(b"another\n");
        scope
            .notifier()
            .inval_entry(INodeNo::ROOT, CANONICAL.as_ref())
            .map_err(|error| error.to_string())?;
        assert_eq!(
            fs::read(scope.path(CANONICAL)).ok().as_deref(),
            Some(&b"another\n"[..])
        );
        assert_eq!(published, Err(libc::ESTALE));
    }
    Ok(())
}

// ── Control ─────────────────────────────────────────────────────────────

/// With one kernel node for a file, a lease on a FUSE mount does what it does
/// on an ordinary file. With a node for each lookup on the same filesystem it
/// does not.
#[test]
fn a_lease_works_on_a_fuse_mount_when_a_file_has_one_kernel_node() -> Result<(), String> {
    let Some(shared) = mounted(ScopeOptions::plain())? else {
        return Ok(());
    };
    let Some(split) = mounted(ScopeOptions {
        node_for_each_lookup: true,
        ..ScopeOptions::plain()
    })?
    else {
        return Ok(());
    };

    assert_eq!(leases_on(&ordinary_file(SAVED)?)?, LEASES_WORK);
    assert_eq!(leases_on(&shared.path("a/README.md"))?, LEASES_WORK);
    assert_eq!(
        leases_on(&split.path("a/README.md"))?,
        LEASES_EXCLUDE_NOBODY
    );
    Ok(())
}

// ── D: a workspace ──────────────────────────────────────────────────────

/// A lease holds off an open through the same workspace, whose opener waits
/// until the holder lets go. An open of the same file in another workspace is
/// granted at once and the holder is told nothing.
#[test]
fn a_lease_coordinates_inside_a_workspace_and_not_across_workspaces() -> Result<(), String> {
    let Some(scope) = mounted(ScopeOptions::plain())? else {
        return Ok(());
    };
    let (here, there) = (scope.path("a/README.md"), scope.path("b/README.md"));
    let (mut holder, mut other) = (Agent::start()?, Agent::start()?);
    holder.opens(&here, "write")?;
    holder.does(&["lease f write"])?;

    assert_eq!(other.open("across", &there, "write nonblock")?, "ok");
    assert_eq!(holder.ask("breaks 0.4")?, "0");

    other.begin(&format!("open within {} write", word(&here)))?;
    assert_eq!(holder.ask("breaks 5")?, "1");
    assert_eq!(other.answer_within(A_WHILE)?, None);
    holder.does(&["lease f none"])?;
    assert_eq!(other.answer_within(PROMPTLY)?.as_deref(), Some("ok"));
    Ok(())
}

/// The kernel keeps `flock()` and `fcntl()` locks itself. Both exclude inside
/// a workspace, a caller can wait for one, and the two kinds do not exclude
/// each other. Neither reaches another workspace.
#[test]
fn locks_exclude_and_can_be_waited_for_inside_a_workspace_and_not_across() -> Result<(), String> {
    let Some(scope) = mounted(ScopeOptions::plain())? else {
        return Ok(());
    };
    let (here, there) = (scope.path("a/README.md"), scope.path("b/README.md"));
    for (kind, other_kind) in [("flock", "posix"), ("posix", "flock")] {
        let (mut holder, mut other) = (Agent::start()?, Agent::start()?);
        holder.opens(&here, "write")?;
        holder.does(&[&format!("{kind} f exclusive")])?;
        other.opens(&here, "write")?;
        assert_eq!(other.open("across", &there, "write")?, "ok");

        assert_eq!(other.ask(&format!("{kind} f exclusive"))?, "EAGAIN");
        assert_eq!(other.ask(&format!("{other_kind} f exclusive"))?, "ok");
        assert_eq!(other.ask(&format!("{kind} across exclusive"))?, "ok");

        other.begin(&format!("{kind} f exclusive wait"))?;
        assert_eq!(other.answer_within(A_WHILE)?, None);
        holder.does(&[&format!("{kind} f none")])?;
        assert_eq!(other.answer_within(PROMPTLY)?.as_deref(), Some("ok"));
    }
    Ok(())
}

/// What a process that holds `file` open and mapped finds when another
/// process writes, extends, appends to and truncates it without saving.
fn what_a_neighbour_sees(file: &Path) -> Result<Vec<String>, String> {
    let (mut reader, mut writer) = (Agent::start()?, Agent::start()?);
    reader.opens(file, "append")?;
    writer.opens(file, "append")?;
    reader.does(&["map f private"])?;
    let mut seen = vec![reader.ask("read f 99")?];
    // A new open that writes at a place, since these two append.
    if writer.open("w", file, "write")? != "ok" {
        return Err("the second open failed".to_owned());
    }
    writer.does(&["put w 0 STAGED"])?;
    seen.push(format!("read: {}", reader.ask("read f 99")?));
    seen.push(format!("mapping: {}", reader.ask("peek f 0 6")?));

    // One appends after the other has asked for the length, and then the
    // other does.
    seen.push(format!("size: {}", reader.ask("size f")?));
    writer.does(&["add f [writer]"])?;
    reader.does(&["add f [reader]"])?;
    seen.push(format!("position: {}", reader.ask("position f")?));
    seen.push(format!("both appends: {}", writer.ask("read w 99")?));

    writer.does(&["cut w 0"])?;
    seen.push(format!(
        "size after a truncation: {}",
        reader.ask("size f")?
    ));
    seen.push(format!("mapping: {}", reader.ask("peek f 0 6")?));
    println!("SEEN on {}: {seen:#?}", file.display());
    Ok(seen)
}

/// What a workspace gives up. Inside one, an open is shown what every other
/// open wrote and nobody saved: its bytes, its length, its appends and its
/// truncation, which ends a process that reads its mapping. With a node for
/// each open none of these happens. All of it is what an ordinary file does.
#[test]
fn inside_a_workspace_every_open_is_shown_every_unsaved_change_as_on_an_ordinary_file()
-> Result<(), String> {
    let Some(scope) = mounted(ScopeOptions::plain())? else {
        return Ok(());
    };

    let seen = what_a_neighbour_sees(&scope.path("a/README.md"))?;

    assert_eq!(
        seen,
        [
            "saved saved saved\\n",
            "read: STAGEDsaved saved\\n",
            "mapping: STAGED",
            "size: 18",
            "position: 34",
            "both appends: STAGEDsaved saved\\n[writer][reader]",
            "size after a truncation: 0",
            "mapping: ended by SIGBUS",
        ]
    );
    assert_eq!(seen, what_a_neighbour_sees(&ordinary_file(SAVED)?)?);
    Ok(())
}

/// None of that reaches another workspace. A process there that has the file
/// open and mapped keeps its bytes, its length and its mapping.
#[test]
fn an_unsaved_change_in_one_workspace_reaches_no_open_in_another() -> Result<(), String> {
    let Some(scope) = mounted(ScopeOptions::plain())? else {
        return Ok(());
    };
    let mut bystander = Agent::start()?;
    bystander.opens(&scope.path("b/README.md"), "write")?;
    bystander.does(&["map f shared"])?;

    let inside = what_a_neighbour_sees(&scope.path("a/README.md"))?;

    assert_eq!(
        inside.last().map(String::as_str),
        Some("mapping: ended by SIGBUS")
    );
    assert_eq!(bystander.ask("read f 99")?, "saved saved saved\\n");
    assert_eq!(bystander.ask("size f")?, "18");
    assert_eq!(bystander.ask("peek f 0 5")?, "saved");
    assert_eq!(
        fs::read(scope.path("b/README.md")).ok().as_deref(),
        Some(SAVED)
    );
    Ok(())
}

/// What two processes find that map `file` for both to write.
fn shared_mappings_of(file: &Path) -> Result<Vec<String>, String> {
    let (mut one, mut two) = (Agent::start()?, Agent::start()?);
    for agent in [&mut one, &mut two] {
        agent.opens(file, "write")?;
        agent.does(&["map f shared write"])?;
    }
    one.does(&["poke f 0 MAPPED"])?;
    let mut seen = vec![two.ask("peek f 0 6")?, two.ask("read f 6")?];
    two.does(&["poke f 6 !"])?;
    seen.push(one.ask("peek f 0 7")?);
    one.does(&["sync f"])?;
    Ok(seen)
}

/// Two processes can map a file of a workspace for writing and see each
/// other's bytes, as on an ordinary file. The other workspace's file keeps
/// its own. The staging mount refuses a shared mapping with `ENODEV`.
#[test]
fn a_shared_mapping_is_shared_inside_a_workspace_and_not_across() -> Result<(), String> {
    let Some(scope) = mounted(ScopeOptions::plain())? else {
        return Ok(());
    };

    let seen = shared_mappings_of(&scope.path("a/README.md"))?;

    assert_eq!(seen, ["MAPPED", "MAPPED", "MAPPED!"]);
    assert_eq!(seen, shared_mappings_of(&ordinary_file(SAVED)?)?);
    assert_eq!(
        fs::read(scope.path("b/README.md")).ok().as_deref(),
        Some(SAVED)
    );
    Ok(())
}

/// In a workspace a file has one inode number however it is asked for, and
/// the path of an open descriptor stays valid after another lookup. In the
/// next workspace of the same mount it has another number, so programs take
/// the two for different files.
#[test]
fn a_file_has_one_inode_number_in_a_workspace_and_another_in_the_next() -> Result<(), String> {
    let Some(scope) = mounted(ScopeOptions::plain())? else {
        return Ok(());
    };
    let path = scope.path("a/README.md");
    let fail = |error: std::io::Error| error.to_string();
    let first = File::open(&path).map_err(fail)?;
    let second = OpenOptions::new().append(true).open(&path).map_err(fail)?;
    let unsynchronized = rustix::fs::statx(
        &first,
        "",
        AtFlags::EMPTY_PATH | AtFlags::STATX_DONT_SYNC,
        StatxFlags::INO,
    )
    .map_err(|error| error.to_string())?
    .stx_ino;
    let descriptor = format!("/proc/self/fd/{}", std::os::fd::AsRawFd::as_raw_fd(&first));

    let numbers = [
        fs::metadata(&path).map_err(fail)?.ino(),
        first.metadata().map_err(fail)?.ino(),
        second.metadata().map_err(fail)?.ino(),
        unsynchronized,
    ];
    let next = fs::metadata(scope.path("b/README.md")).map_err(fail)?;

    println!("INODE NUMBERS: {numbers:?}, and {} next door", next.ino());
    assert_eq!(numbers, [numbers[0]; 4]);
    assert_ne!(next.ino(), numbers[0]);
    assert_eq!(next.dev(), first.metadata().map_err(fail)?.dev());
    assert_eq!(fs::read_link(descriptor).ok(), Some(path));
    Ok(())
}

/// A day's work with real programs. It prints what they say and what is left,
/// with nothing in it that differs between two directories. It ends with an
/// error at the first command that fails, except for the two that have to.
const PROGRAMS: &str = r#"
set -euo pipefail
exec 3>&1 2>&1
export GIT_CONFIG_NOSYSTEM=1 GIT_CONFIG_GLOBAL=/dev/null LC_ALL=C
git() { command git -c user.name=test -c user.email=test@example.invalid "$@"; }
echo "== git"
git -c init.defaultBranch=main init -q .
git add -A
git commit -q -m first
git status --porcelain
echo more >> README.md
git diff --stat
git commit -q -a -m second
git checkout -q HEAD~1
cat README.md
git checkout -q main
git gc -q
git fsck
git diff-files --name-only
echo "== vim"
vim -es -u NONE -i NONE -N README.md -c '%s/more/less/' -c wq </dev/null; echo "vim: $?"
vim -es -u NONE -i NONE -N README.md -c 'set backup backupcopy=no' -c '%s/less/fewer/' -c wq </dev/null
echo "vim: $?"
cat README.md
echo "== cp"
status=0; cp README.md README.md || status=$?; echo "onto itself: $status"
cp -p README.md copy
cmp README.md copy; echo "copy: $?"
echo "== sed"
sed -i s/fewer/none/ copy
tail -n 1 copy
echo "== flock"
flock README.md sh -c 'flock -n README.md true || echo kept out'
coproc HOLDER { exec 9>>lock; flock 9; echo held; sleep 0.3; echo first >&3; }
holder=$HOLDER_PID
read -r _ <&"${HOLDER[0]}"
flock lock echo second
wait "$holder"
echo "== status"
git status --porcelain
"#;

/// Run `script` in `directory` with a time limit and return what it printed.
/// It is an error if the script fails.
fn script_in(directory: &Path, script: &str) -> Result<String, String> {
    let output = Command::new("timeout")
        .args(["60", "bash", "-c", script])
        .current_dir(directory)
        .stdin(Stdio::null())
        .output()
        .map_err(|error| format!("bash did not start: {error}"))?;
    let said = String::from_utf8_lossy(&output.stdout).into_owned();
    println!("IN {}: {}\n{said}", directory.display(), output.status);
    if !output.status.success() {
        return Err(format!("the script ended with {}: {said}", output.status));
    }
    Ok(said)
}

/// `cp`, Git, Vim, `sed -i` and `flock` say and leave in a workspace exactly
/// what they do in an ordinary directory, and the next workspace has none of
/// it. `cp` between workspaces copies.
#[test]
fn programs_work_in_a_workspace_as_in_an_ordinary_directory() -> Result<(), String> {
    let Some(scope) = mounted(ScopeOptions::plain())? else {
        return Ok(());
    };
    let ordinary = ordinary_file(SAVED)?;
    let ordinary = ordinary.parent().ok_or("no directory")?;

    let said = script_in(&scope.path("a"), PROGRAMS)?;

    assert_eq!(said, script_in(ordinary, PROGRAMS)?);
    assert!(said.contains("onto itself: 1") && said.contains("kept out"));
    assert!(said.contains("vim: 0\nvim: 0\nsaved saved saved\nfewer\n"));
    let next: Vec<_> = fs::read_dir(scope.path("b"))
        .map_err(|error| error.to_string())?
        .filter_map(|entry| entry.ok().map(|entry| entry.file_name()))
        .collect();
    assert_eq!(next, [README]);
    assert_eq!(
        script_in(
            &scope.path("a"),
            "cp README.md ../b/README.md && cat ../b/README.md"
        )?,
        "saved saved saved\nfewer\n"
    );
    Ok(())
}

// ── E: publishing to a canonical file ───────────────────────────────────

/// Nothing the server does by itself breaks a lease: not changing the
/// content, not invalidating the inode or the name, not storing pages, not
/// putting a new node under the name. The holder keeps its lease and is told
/// nothing. An open for writing breaks it, so the holder was listening.
#[test]
fn neither_new_content_nor_any_notification_breaks_a_lease() -> Result<(), String> {
    for kind in ["read", "write"] {
        let Some(scope) = mounted(ScopeOptions::plain())? else {
            return Ok(());
        };
        let node = scope.node(CANONICAL)?;
        let notifier = scope.notifier();
        let mut holder = Agent::start()?;
        holder.opens(&scope.path(CANONICAL), "read")?;
        holder.does(&[&format!("lease f {kind}")])?;

        let fail = |error: std::io::Error| error.to_string();
        scope.change_in_the_server(CANONICAL, b"published once\n")?;
        notifier.inval_inode(node, 0, 0).map_err(fail)?;
        assert_eq!(holder.ask("read f 99")?, "published once\\n");
        notifier.store(node, 0, b"PUBLISHED").map_err(fail)?;
        notifier
            .inval_entry(INodeNo::ROOT, CANONICAL.as_ref())
            .map_err(fail)?;

        assert_eq!(holder.ask("breaks 0.4")?, "0");
        assert_eq!(holder.ask("held f")?, kind);

        let refused = open_without_waiting(&scope.path(CANONICAL));
        assert_eq!(
            refused.err().map(|error| error.kind()),
            Some(std::io::ErrorKind::WouldBlock)
        );
        assert_eq!(holder.ask("breaks 5")?, "1");
        // The kernel names the lease the holder is asked to step down to.
        assert_eq!(holder.ask("held f")?, "none");
    }
    Ok(())
}

/// A publisher that opens the canonical file for writing takes part in its
/// leases. It is refused while one is held, the holder is told, and it gets
/// in once the holder lets go. While it keeps that descriptor nobody is given
/// a lease of either kind, so it can change the content in between.
///
/// The publisher is a process of its own. A process that another test is
/// starting holds a copy of every descriptor of this one until it runs its
/// program, so one opened and closed here can outlive its close.
#[test]
fn a_publisher_that_opens_the_canonical_file_waits_for_leases_and_keeps_new_ones_out()
-> Result<(), String> {
    for kind in ["read", "write"] {
        let Some(scope) = mounted(ScopeOptions::plain())? else {
            return Ok(());
        };
        let path = scope.path(CANONICAL);
        let (mut holder, mut publisher) = (Agent::start()?, Agent::start()?);
        holder.opens(&path, "read")?;
        holder.does(&[&format!("lease f {kind}")])?;

        assert_eq!(publisher.open("f", &path, "write nonblock")?, "EAGAIN");
        assert_eq!(holder.ask("breaks 5")?, "1");
        assert_eq!(publisher.open("f", &path, "write nonblock")?, "EAGAIN");
        holder.does(&["lease f none"])?;
        publisher.opens(&path, "write nonblock")?;

        assert_eq!(holder.ask("lease f read")?, "EAGAIN");
        assert_eq!(holder.ask("lease f write")?, "EAGAIN");
        scope.change_in_the_server(CANONICAL, b"published\n")?;
        scope
            .notifier()
            .inval_inode(scope.node(CANONICAL)?, 0, 0)
            .map_err(|error| error.to_string())?;
        publisher.does(&["close f"])?;
        assert_eq!(holder.ask("read f 99")?, "published\\n");
        holder.does(&[&format!("lease f {kind}")])?;
    }
    Ok(())
}

/// A program that is running cannot be opened for writing, so a publisher
/// that has to do that first cannot publish it until it ends. The same is so
/// of an ordinary file.
#[test]
fn a_publisher_cannot_open_a_canonical_file_that_is_running() -> Result<(), String> {
    let Some(scope) = mounted(ScopeOptions::plain())? else {
        return Ok(());
    };
    for program in [scope.path("sleep"), ordinary_directory()?.join("sleep")] {
        // `cp` is a process of its own, so no copy of its descriptor is left
        // in a process another test is starting.
        let copied = Command::new("cp").arg("/bin/sleep").arg(&program).status();
        assert!(copied.is_ok_and(|status| status.success()));
        let mut running = Command::new(&program)
            .arg("30")
            .spawn()
            .map_err(|error| error.to_string())?;

        let refused = open_without_waiting(&program).err();
        let _ = running.kill();
        let _ = running.wait();
        let after = open_without_waiting(&program).err();

        println!("{}: {refused:?}, then {after:?}", program.display());
        assert_eq!(
            refused.and_then(|error| error.raw_os_error()),
            Some(libc::ETXTBSY)
        );
        assert!(after.is_none());
    }
    Ok(())
}

/// A publisher in the server that opens the canonical file and waits does not
/// stop the mount, which serves the kernel with one thread. The kernel sends
/// no `open` until the lease is gone, and other requests are answered.
#[test]
fn a_publisher_thread_of_the_server_can_wait_for_a_lease_while_the_mount_serves()
-> Result<(), String> {
    let Some(scope) = mounted(ScopeOptions::plain())? else {
        return Ok(());
    };
    let path = scope.path(CANONICAL);
    let mut holder = Agent::start()?;
    holder.opens(&path, "read")?;
    holder.does(&["lease f read"])?;

    let (say, opened) = mpsc::channel();
    let publisher = thread::spawn({
        let path = path.clone();
        move || say.send(OpenOptions::new().write(true).open(path).is_ok())
    });
    assert_eq!(holder.ask("breaks 5")?, "1");
    assert_eq!(opened.recv_timeout(A_WHILE), Err(RecvTimeoutError::Timeout));
    fs::write(scope.path("a/meanwhile"), b"served").map_err(|error| error.to_string())?;
    holder.does(&["lease f none"])?;

    assert_eq!(opened.recv_timeout(PROMPTLY), Ok(true));
    publisher
        .join()
        .map_err(|_| "the publisher panicked")?
        .map_err(|error| error.to_string())
}

/// A commit asked for with `fsync()` publishes once the holder of a lease has
/// let go, while the caller waits. A caller that holds the lease itself, and
/// whose only thread is in the call, cannot let go: it learns of the break
/// when the call returns. So the server has to give up, and here it does, with
/// `EBUSY` and nothing published. If another thread of the caller lets go, the
/// commit succeeds.
#[test]
fn a_commit_waits_for_a_holder_and_fails_for_a_caller_whose_only_thread_is_the_holder()
-> Result<(), String> {
    let Some(scope) = mounted(ScopeOptions::plain())? else {
        return Ok(());
    };
    let (canonical, transaction) = (scope.path(CANONICAL), scope.path(TRANSACTION));
    let (mut holder, mut caller) = (Agent::start()?, Agent::start()?);
    holder.opens(&canonical, "read")?;
    holder.does(&["lease f read"])?;
    caller.opens(&transaction, "write")?;
    caller.does(&["put f 0 COMMIT"])?;

    caller.begin("sync f")?;
    assert_eq!(holder.ask("breaks 5")?, "1");
    holder.does(&["lease f none"])?;
    assert_eq!(caller.answer_within(PROMPTLY)?.as_deref(), Some("ok"));
    let published = fs::read(&canonical).map_err(|error| error.to_string())?;
    assert_eq!(published, b"COMMITsaved saved\n");

    drop(holder);
    caller.does(&["put f 0 SECOND"])?;
    assert_eq!(caller.open("canonical", &canonical, "read")?, "ok");
    caller.does(&["lease canonical read"])?;
    let asked = Instant::now();
    assert_eq!(caller.ask("sync f")?, "EBUSY");
    assert!(asked.elapsed() >= PATIENCE);
    assert_eq!(caller.ask("breaks 5")?, "1");
    let after = fs::read(&canonical).map_err(|error| error.to_string())?;
    assert_eq!(after, published);

    caller.does(&[
        "lease canonical none",
        "lease canonical read",
        "yield canonical",
    ])?;
    caller.does(&["sync f"])?;
    let after = fs::read(&canonical).map_err(|error| error.to_string())?;
    assert_eq!(after, b"SECONDsaved saved\n");
    Ok(())
}

/// A holder that ignores the break is not waited for beyond the host's
/// `lease-break-time`, after which the kernel takes the lease away.
#[test]
#[ignore = "waits for /proc/sys/fs/lease-break-time, 45 seconds by default"]
fn a_lease_whose_holder_does_not_answer_is_taken_away_after_the_hosts_limit() -> Result<(), String>
{
    let limit: u64 = fs::read_to_string("/proc/sys/fs/lease-break-time")
        .map_err(|error| error.to_string())?
        .trim()
        .parse()
        .map_err(|_| "no number")?;
    let Some(scope) = mounted(ScopeOptions::plain())? else {
        return Ok(());
    };
    let (mut holder, mut publisher) = (Agent::start()?, Agent::start()?);
    holder.opens(&scope.path(CANONICAL), "read")?;
    holder.does(&["lease f read"])?;

    let asked = Instant::now();
    publisher.begin(&format!("open f {} write", word(&scope.path(CANONICAL))))?;
    let answer = publisher.answer_within(Duration::from_secs(limit + 20))?;

    println!("WAITED: {:?} with a limit of {limit} s", asked.elapsed());
    assert_eq!(answer.as_deref(), Some("ok"));
    assert!(asked.elapsed() + Duration::from_secs(2) >= Duration::from_secs(limit));
    Ok(())
}

/// How new content is put in place of old.
#[derive(Debug, Clone, Copy)]
enum Publication {
    /// The same node gets new bytes, and the kernel is told to drop what it
    /// kept of the old ones.
    SameNode,
    /// The name gets a new node, and the kernel is told to forget the name.
    NewNode,
}

/// What a process finds that holds a lease on `file`, which is long, and has
/// it mapped, once `publish` has put three bytes there. It is asked for the
/// first bytes of the mapping, whether it still holds its lease, whether it
/// was told, what a new open of the path reads, and for the mapping's last
/// bytes.
fn what_a_reader_keeps(
    file: &Path,
    publish: impl FnOnce() -> Result<(), String>,
) -> Result<Vec<String>, String> {
    let mut reader = Agent::start()?;
    reader.opens(file, "read")?;
    reader.does(&["map f private"])?;
    let end = LONG.len() - 3;
    reader.ask("peek f 0 6")?;
    reader.ask(&format!("peek f {end} 3"))?;
    reader.does(&["lease f read"])?;
    publish()?;
    let mut kept = vec![format!("start: {}", reader.ask("peek f 0 6")?)];
    kept.push(format!("lease: {}", reader.ask("held f")?));
    kept.push(format!("told: {}", reader.ask("breaks 0.4")?));
    let now = fs::read(file).map_err(|error| error.to_string())?;
    kept.push(format!("a new open reads: {} bytes", now.len()));
    kept.push(format!("end: {}", reader.ask(&format!("peek f {end} 3"))?));
    println!("KEPT on {}: {kept:#?}", file.display());
    Ok(kept)
}

/// Publishing to the same node takes the old content from a process that has
/// it mapped, and ends that process if the new content is shorter. It is not
/// told, although it holds a lease. Publishing to a new node leaves it the
/// old content and its lease, on a file that is no longer under the name.
/// That second result is also what replacing an ordinary file by `rename()`
/// does, and no lease is broken there either.
#[test]
fn a_reader_keeps_its_mapping_when_the_published_file_is_a_new_node_and_not_when_it_is_the_same()
-> Result<(), String> {
    let mut results = Vec::new();
    for publication in [Publication::SameNode, Publication::NewNode] {
        let Some(scope) = mounted(ScopeOptions::plain())? else {
            return Ok(());
        };
        scope.change_in_the_server(CANONICAL, &LONG)?;
        let notifier = scope.notifier();
        let fail = |error: std::io::Error| error.to_string();
        println!("{publication:?}");
        results.push(what_a_reader_keeps(
            &scope.path(CANONICAL),
            || match publication {
                Publication::SameNode => {
                    scope.change_in_the_server(CANONICAL, b"new")?;
                    notifier
                        .inval_inode(scope.node(CANONICAL)?, 0, 0)
                        .map_err(fail)
                }
                Publication::NewNode => {
                    scope.replace_in_the_server(CANONICAL, b"new")?;
                    notifier
                        .inval_entry(INodeNo::ROOT, CANONICAL.as_ref())
                        .map_err(fail)
                }
            },
        )?);
    }
    let ordinary = ordinary_file(&LONG)?;
    let renamed = what_a_reader_keeps(&ordinary, || {
        let beside = ordinary.with_extension("new");
        fs::write(&beside, b"new")
            .and_then(|()| fs::rename(&beside, &ordinary))
            .map_err(|error| error.to_string())
    })?;

    assert_eq!(
        results[0],
        [
            "start: new\\0\\0\\0",
            "lease: read",
            "told: 0",
            "a new open reads: 3 bytes",
            "end: ended by SIGBUS",
        ]
    );
    assert_eq!(
        results[1],
        [
            "start: LLLLLL",
            "lease: read",
            "told: 0",
            "a new open reads: 3 bytes",
            "end: LLL",
        ]
    );
    assert_eq!(results[1], renamed);
    Ok(())
}

// ── F: refusing a lease ─────────────────────────────────────────────────

/// A node for each lookup, with every open guarded.
const fn guarded() -> ScopeOptions {
    ScopeOptions {
        guard: Guard::Opens,
        node_for_each_lookup: true,
        ..ScopeOptions::plain()
    }
}

/// Wait until `scope` holds no guard.
fn until_no_guard_is_held(scope: &Scope) -> Result<(), String> {
    let deadline = Instant::now() + PROMPTLY;
    while scope.guards() > 0 {
        if Instant::now() > deadline {
            return Err(format!("{} guards are still held", scope.guards()));
        }
        thread::sleep(Duration::from_millis(5));
    }
    Ok(())
}

/// A server that opens each node for writing before it answers the open of a
/// client has the kernel refuse every lease on it, with `EAGAIN`, which is
/// what the kernel says of a file somebody else has open. Competing opens go
/// on being granted. It holds however the client opened the file, also for a
/// file it created and for a delegation, and it takes nothing but one
/// descriptor of the server for each open. Without the guard each of these is
/// granted.
#[test]
fn a_server_that_holds_each_node_open_for_writing_has_the_kernel_refuse_every_lease()
-> Result<(), String> {
    let Some(scope) = mounted(guarded())? else {
        return Ok(());
    };
    let Some(unguarded) = mounted(ScopeOptions {
        guard: Guard::Nothing,
        ..guarded()
    })?
    else {
        return Ok(());
    };
    assert_eq!(leases_on(&scope.path("a/README.md"))?, LEASES_ARE_REFUSED);
    assert_eq!(
        leases_on(&unguarded.path("a/README.md"))?,
        LEASES_EXCLUDE_NOBODY
    );

    // Delegations are newer than leases. A kernel without them says `EINVAL`
    // of an ordinary file, and then there is nothing to refuse.
    let mut client = Agent::start()?;
    client.opens(&ordinary_file(SAVED)?, "read")?;
    let delegation = client.ask("delegation f read")?;
    if delegation == "EINVAL" {
        println!("SKIP: the kernel has no delegations for user space");
    } else {
        assert_eq!(delegation, "ok");
    }

    for (mount, expected) in [(&scope, "EAGAIN"), (&unguarded, "ok")] {
        let path = mount.path("a/README.md");
        let created = mount.path("a/created");
        let _file = File::create(&created).map_err(|error| error.to_string())?;
        for (path, how, lease) in [
            (&path, "read", "lease f read"),
            (&path, "read", "lease f write"),
            (&path, "read", "delegation f read"),
            (&path, "write", "lease f write"),
            (&path, "truncate", "lease f write"),
            (&created, "read", "lease f read"),
        ] {
            if lease.starts_with("delegation") && delegation == "EINVAL" {
                continue;
            }
            let mut client = Agent::start()?;
            client.opens(path, how)?;
            assert_eq!(client.ask(lease)?, expected, "{how}, {lease}");
        }
    }
    until_no_guard_is_held(&scope)
}

/// An open of `/proc/self/fd/N` shares its node, and closing the first open
/// leaves the second one guarded.
#[test]
fn a_guard_lasts_as_long_as_the_open_it_guards() -> Result<(), String> {
    let Some(scope) = mounted(guarded())? else {
        return Ok(());
    };
    let first = File::open(scope.path("a/README.md")).map_err(|error| error.to_string())?;
    assert_eq!(scope.guards(), 1);
    let mut client = Agent::start()?;
    let through = PathBuf::from(format!(
        "/proc/{}/fd/{}",
        std::process::id(),
        std::os::fd::AsRawFd::as_raw_fd(&first)
    ));
    client.opens(&through, "read")?;
    assert_eq!(scope.guards(), 2);
    drop(first);
    let deadline = Instant::now() + PROMPTLY;
    while scope.guards() > 1 && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(5));
    }

    assert_eq!(scope.guards(), 1);
    assert_eq!(client.ask("lease f read")?, "EAGAIN");
    client.does(&["map f private", "close f"])?;
    assert_eq!(client.ask("peek f 0 5")?, "saved");
    drop(client);
    until_no_guard_is_held(&scope)
}

/// The real programs of the workspace test find nothing different on a mount
/// whose opens are all guarded, once the server's own thread is told that it
/// may write a file that its owner may not. Git makes such files. Without
/// that, reading one is refused.
#[test]
fn programs_work_with_every_open_guarded() -> Result<(), String> {
    let options = ScopeOptions {
        guard: Guard::Opens,
        ..ScopeOptions::plain()
    };
    let read_only = |scope: &Scope| {
        let path = scope.path("a/README.md");
        fs::set_permissions(&path, fs::Permissions::from_mode(0o444))
            .map_err(|error| error.to_string())?;
        Ok::<_, String>((path.clone(), File::open(path).map_err(|e| e.kind())))
    };
    let Some(strict) = mounted(options)? else {
        return Ok(());
    };
    let Some(scope) = mounted(ScopeOptions {
        guard_sees_write_permission: true,
        ..options
    })?
    else {
        return Ok(());
    };
    // Root may write any file, so only an ordinary user is refused.
    let (_, opened) = read_only(&strict)?;
    let root = rustix::process::geteuid().is_root();
    assert_eq!(
        opened.err(),
        (!root).then_some(std::io::ErrorKind::PermissionDenied)
    );
    let (path, opened) = read_only(&scope)?;
    drop(opened.map_err(|kind| kind.to_string())?);
    let mut client = Agent::start()?;
    client.opens(&path, "read")?;
    assert_eq!(client.ask("lease f read")?, "EAGAIN");
    let mode = fs::metadata(&path)
        .map_err(|error| error.to_string())?
        .mode();
    assert_eq!(mode & 0o777, 0o444);
    fs::set_permissions(&path, fs::Permissions::from_mode(0o644))
        .map_err(|error| error.to_string())?;

    let ordinary = ordinary_file(SAVED)?;
    let ordinary = ordinary.parent().ok_or("no directory")?;
    assert_eq!(
        script_in(&scope.path("a"), PROGRAMS)?,
        script_in(ordinary, PROGRAMS)?
    );
    drop(client);
    until_no_guard_is_held(&scope)
}

/// A file somebody holds open for writing cannot be run. The kernel marks an
/// open that is for running a file, and a server that does not guard those
/// can still have files run, as long as each open has a node of its own. With
/// one node for a file, anybody who has it open keeps it from being run.
#[test]
fn a_file_can_be_run_beside_a_guard_only_if_the_guard_is_on_another_node() -> Result<(), String> {
    for (options, expected) in [
        (guarded(), None),
        (
            ScopeOptions {
                guard: Guard::OpensAndRuns,
                ..guarded()
            },
            Some(libc::ETXTBSY),
        ),
        (
            ScopeOptions {
                node_for_each_lookup: false,
                ..guarded()
            },
            Some(libc::ETXTBSY),
        ),
    ] {
        let Some(scope) = mounted(options)? else {
            return Ok(());
        };
        let program = scope.path("a/true");
        fs::copy("/bin/true", &program).map_err(|error| error.to_string())?;
        until_no_guard_is_held(&scope)?;
        let _reader = File::open(&program).map_err(|error| error.to_string())?;

        let ran = Command::new(&program).status();

        println!("RAN: {ran:?}");
        match (ran, expected) {
            (Ok(status), None) => assert!(status.success(), "{status}, {options:?}"),
            (ran, _) => assert_eq!(
                ran.err().and_then(|error| error.raw_os_error()),
                expected,
                "{options:?}"
            ),
        }
    }
    Ok(())
}

/// The directory to mount at, for the process that is a guarded server.
const SERVE_AT: &str = "WARP_DRIVE_SCOPE_SERVE_AT";

/// What that process prints once it has mounted.
const SERVING: &str = "GUARDED SERVER READY";

/// Not a test of its own. It is the server of the next test, which starts
/// this test binary again to run it.
#[test]
#[ignore = "the server of the next test, which starts it itself"]
fn a_guarded_server_in_a_process_of_its_own() -> Result<(), String> {
    let Some(directory) = env::var_os(SERVE_AT) else {
        return Ok(());
    };
    let _scope = Scope::mount_at(directory.into(), guarded()).map_err(|error| error.to_string())?;
    println!("{SERVING}");
    thread::sleep(Duration::from_secs(60));
    Ok(())
}

/// A server that holds files open on its own mount can still be stopped. If
/// it is killed while it guards an open, it ends, and the mount can be taken
/// away once the client has closed. If it lives, the mount can be taken away
/// after the last close, without force.
#[test]
fn a_guarding_server_can_be_killed_and_its_mount_taken_away() -> Result<(), String> {
    if mounted(ScopeOptions::plain())?.is_none() {
        return Ok(());
    }
    for killed in [true, false] {
        let directory = ordinary_directory()?;
        let binary = env::current_exe().map_err(|error| error.to_string())?;
        let mut server = Command::new(binary)
            .args(["--exact", "a_guarded_server_in_a_process_of_its_own"])
            .args(["--ignored", "--nocapture"])
            .env(SERVE_AT, &directory)
            .stdout(Stdio::piped())
            .spawn()
            .map_err(|error| error.to_string())?;
        let output = server.stdout.take().ok_or("the server is silent")?;
        let mut lines = BufReader::new(output).lines().map_while(Result::ok);
        if !lines.any(|line| line.contains(SERVING)) {
            return Err("the server did not mount".to_owned());
        }
        let client = File::open(directory.join("a/README.md")).map_err(|e| e.to_string())?;
        if killed {
            server.kill().map_err(|error| error.to_string())?;
            let deadline = Instant::now() + PROMPTLY;
            while server.try_wait().map_err(|e| e.to_string())?.is_none() {
                if Instant::now() > deadline {
                    return Err("the killed server did not end".to_owned());
                }
                thread::sleep(Duration::from_millis(10));
            }
        }
        drop(client);

        let deadline = Instant::now() + PROMPTLY;
        let mut tries = 0;
        loop {
            tries += 1;
            let taken = Command::new("fusermount3")
                .arg("-u")
                .arg(&directory)
                .status()
                .map_err(|error| error.to_string())?;
            if taken.success() {
                break;
            }
            if Instant::now() > deadline {
                return Err(format!("killed: {killed}, still mounted"));
            }
            thread::sleep(Duration::from_millis(10));
        }
        println!("UNMOUNTED: killed: {killed}, after {tries} tries");
        let _ = server.kill();
        let _ = server.wait();
    }
    Ok(())
}

/// What a guard costs: the requests an open and a close make, and the time
/// they take. The time is printed and not asserted.
#[test]
fn a_guard_adds_a_handful_of_requests_to_each_open() -> Result<(), String> {
    const OPENS: u32 = 500;
    let mut requests = Vec::new();
    for guard in [Guard::Nothing, Guard::Opens] {
        let Some(scope) = mounted(ScopeOptions { guard, ..guarded() })? else {
            return Ok(());
        };
        let path = scope.path("a/README.md");
        let (before, began) = (scope.requests(), Instant::now());
        for _ in 0..OPENS {
            drop(File::open(&path).map_err(|error| error.to_string())?);
        }
        let took = began.elapsed() / OPENS;
        until_no_guard_is_held(&scope)?;
        thread::sleep(A_WHILE);
        let made = scope.requests() - before;
        println!("COST: {guard:?}: {took:?} and {made} requests for {OPENS} opens");
        requests.push(made / u64::from(OPENS));
    }
    println!("COST: requests for each open: {requests:?}");
    assert!(requests[1] > requests[0]);
    assert!(requests[1] - requests[0] <= 8);
    Ok(())
}

/// Whether this process may take a lease on a file that is not its own.
fn has_cap_lease() -> Result<bool, String> {
    const CAP_LEASE: u32 = 28;
    let status = fs::read_to_string("/proc/self/status").map_err(|error| error.to_string())?;
    let effective = status
        .lines()
        .find_map(|line| line.strip_prefix("CapEff:"))
        .ok_or("no capabilities")?;
    let effective = u64::from_str_radix(effective.trim(), 16).map_err(|error| error.to_string())?;
    Ok(effective & (1 << CAP_LEASE) != 0)
}

/// Reporting every file as somebody else's has the kernel refuse a lease with
/// `EACCES`, unless the caller has `CAP_LEASE`, as root on a host does. It
/// also takes from the user what only an owner may do: setting a mode or a
/// time. So `git init` fails for an ordinary user although only files are
/// foreign. For root that works, and Git then refuses a repository whose
/// directory is foreign.
#[test]
fn a_file_reported_as_somebody_elses_refuses_a_lease_to_all_but_a_privileged_user()
-> Result<(), String> {
    const OWNER_ONLY: &str = "exec 2>&1; export LC_ALL=C
        echo written >> README.md; echo \"write: $?\"
        chmod 600 README.md; echo \"chmod: $?\"
        touch -d 2001-01-01 README.md; echo \"touch: $?\"
        cp -p README.md copy; echo \"cp -p: $?\"
        vim -es -u NONE -i NONE -N README.md -c '%s/written/edited/' -c wq </dev/null; echo \"vim: $?\"";
    const GIT: &str = "exec 2>&1; export GIT_CONFIG_NOSYSTEM=1 GIT_CONFIG_GLOBAL=/dev/null LC_ALL=C
        git init -q . && git add -A &&
        git -c user.name=test -c user.email=test@example.invalid commit -q -m one &&
        git status --porcelain; echo \"git: $?\"";
    let foreign = ScopeOptions {
        files_are_foreign: true,
        ..ScopeOptions::plain()
    };
    let Some(scope) = mounted(foreign)? else {
        return Ok(());
    };
    let Some(all) = mounted(ScopeOptions {
        directories_are_foreign: true,
        ..foreign
    })?
    else {
        return Ok(());
    };
    let Some(own) = mounted(ScopeOptions::plain())? else {
        return Ok(());
    };
    let lease = |scope: &Scope| {
        let mut client = Agent::start()?;
        client.opens(&scope.path("a/README.md"), "write")?;
        client.ask("lease f write")
    };

    let privileged = has_cap_lease()?;
    println!("CAP_LEASE: {privileged}");
    assert_eq!(lease(&own)?, "ok");
    assert_eq!(lease(&scope)?, if privileged { "ok" } else { "EACCES" });

    let root = rustix::process::geteuid().is_root();
    let done = script_in(&own.path("a"), OWNER_ONLY)?;
    assert_eq!(done, "write: 0\nchmod: 0\ntouch: 0\ncp -p: 0\nvim: 0\n");
    let done = script_in(&scope.path("a"), OWNER_ONLY)?;
    assert!(done.contains("write: 0") && done.contains("vim: 0"));
    for command in ["chmod: ", "touch: "] {
        let failed = done.contains(&format!("{command}1"));
        assert_eq!(failed, !root, "{command}");
    }

    assert!(script_in(&own.path("b"), GIT)?.ends_with("git: 0\n"));
    let files = script_in(&scope.path("b"), GIT)?;
    let everything = script_in(&all.path("b"), GIT)?;
    println!("GIT: files: {files}\nGIT: everything: {everything}");
    if root {
        assert!(files.ends_with("git: 0\n"));
        assert!(everything.contains("dubious ownership"));
    } else {
        assert!(files.contains("Operation not permitted") && files.ends_with("git: 128\n"));
    }
    Ok(())
}
