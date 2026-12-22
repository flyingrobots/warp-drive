// SPDX-License-Identifier: Apache-2.0
// © James Ross Ω FLYING•ROBOTS <https://github.com/flyingrobots>

//! Makes one system call for each line it reads, and says what came of it.
//!
//! The G4a acceptance script drives this. A shell cannot hold two
//! descriptors of one file open across a save, and it cannot see what
//! `close()` returned. This can, and it judges nothing: the script says what
//! each answer should have been.
//!
//! A command is words separated by single spaces. `NAME` is any word, and
//! stands for one open file. `TEXT` is the rest of the line, and may be
//! empty.
//!
//! | Command | Call | Answer on success |
//! | --- | --- | --- |
//! | `open NAME PATH` | `open(PATH, O_RDWR)` | `ok` |
//! | `replace NAME TEXT` | `ftruncate(0)`, then `pwrite(TEXT)` at 0 | `ok` |
//! | `read NAME` | `pread` from 0 to the end | `ok TEXT` |
//! | `fsync NAME` | `fsync()` | `ok` |
//! | `close NAME` | `close()` | `ok` |
//! | `do CALL PATH` | the call that changes `PATH` by name | `ok` |
//!
//! A call that failed is answered with its errno's name, such as `ESTALE`.
//! A line that is not a command is answered `usage`, and the errno names
//! never are.
//!
//! It starts no process. Starting one would close a copy of every
//! descriptor held here, and a mount that saves at `close()` would save.

#![allow(
    clippy::print_stdout,
    reason = "the answers on standard output are what this program is for"
)]

use std::collections::HashMap;
use std::fs::{self, File, OpenOptions};
use std::io::{self, BufRead, Write};
use std::os::unix::fs::{FileExt, PermissionsExt, symlink};

use nix::errno::Errno;

/// What a command came to.
enum Answer {
    /// The call succeeded, with what it read.
    Done(String),
    /// The call failed.
    Failed(Errno),
    /// The line is not a command.
    Usage,
}

impl From<io::Result<String>> for Answer {
    fn from(result: io::Result<String>) -> Self {
        match result {
            Ok(text) => Self::Done(text),
            Err(error) => Self::Failed(Errno::from_raw(error.raw_os_error().unwrap_or_default())),
        }
    }
}

/// `result` with nothing to report but success.
fn quiet<T>(result: io::Result<T>) -> io::Result<String> {
    result.map(|_| String::new())
}

/// Everything `file` holds now, as text without its last line break.
fn read_all(file: &File) -> io::Result<String> {
    let mut bytes = Vec::new();
    let mut chunk = [0_u8; 4096];
    loop {
        let offset = u64::try_from(bytes.len()).unwrap_or(u64::MAX);
        let count = file.read_at(&mut chunk, offset)?;
        if count == 0 {
            break;
        }
        bytes.extend(chunk.iter().take(count));
    }
    Ok(String::from_utf8_lossy(&bytes).trim_end().to_owned())
}

/// Make the call named `call` on `path`.
fn by_name(call: &str, path: &str) -> Answer {
    let beside = || format!("{path}.new");
    match call {
        "create" => quiet(File::create_new(path)).into(),
        "mkdir" => quiet(fs::create_dir(path)).into(),
        "rmdir" => quiet(fs::remove_dir(path)).into(),
        "unlink" => quiet(fs::remove_file(path)).into(),
        "rename" => quiet(fs::rename(path, beside())).into(),
        "link" => quiet(fs::hard_link(path, beside())).into(),
        "symlink" => quiet(symlink("target", path)).into(),
        "chmod" => quiet(fs::set_permissions(path, fs::Permissions::from_mode(0o600))).into(),
        "truncate" => match nix::unistd::truncate(path, 0) {
            Ok(()) => Answer::Done(String::new()),
            Err(errno) => Answer::Failed(errno),
        },
        _ => Answer::Usage,
    }
}

/// Obey one line.
fn obey(line: &str, files: &mut HashMap<String, File>) -> Answer {
    let mut words = line.splitn(3, ' ');
    let (Some(command), Some(name)) = (words.next(), words.next()) else {
        return Answer::Usage;
    };
    let rest = words.next().unwrap_or_default();
    match command {
        "open" => match OpenOptions::new().read(true).write(true).open(rest) {
            Ok(file) => {
                files.insert(name.to_owned(), file);
                Answer::Done(String::new())
            }
            Err(error) => Err(error).into(),
        },
        "do" => by_name(name, rest),
        "close" => match files.remove(name).map(nix::unistd::close) {
            Some(Ok(())) => Answer::Done(String::new()),
            Some(Err(errno)) => Answer::Failed(errno),
            None => Answer::Usage,
        },
        _ => {
            let Some(file) = files.get(name) else {
                return Answer::Usage;
            };
            match command {
                "replace" => quiet(
                    file.set_len(0)
                        .and_then(|()| file.write_all_at(rest.as_bytes(), 0)),
                )
                .into(),
                "read" => read_all(file).into(),
                "fsync" => quiet(file.sync_all()).into(),
                _ => Answer::Usage,
            }
        }
    }
}

fn main() -> io::Result<()> {
    let mut files = HashMap::new();
    for line in io::stdin().lock().lines() {
        match obey(&line?, &mut files) {
            Answer::Done(text) if text.is_empty() => println!("ok"),
            Answer::Done(text) => println!("ok {text}"),
            Answer::Failed(errno) => println!("{errno:?}"),
            Answer::Usage => println!("usage"),
        }
        io::stdout().flush()?;
    }
    Ok(())
}
