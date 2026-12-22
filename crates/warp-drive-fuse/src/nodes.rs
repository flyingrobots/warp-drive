// SPDX-License-Identifier: Apache-2.0
// © James Ross Ω FLYING•ROBOTS <https://github.com/flyingrobots>

//! Kernel nodes — which node number the kernel knows a regular file by on a
//! mount with the staging capability.
//!
//! The kernel keeps one length and one append position for each node. A file
//! with one node therefore has one length for every open, and an unsaved
//! truncation through one open takes the file's pages from every process
//! that maps it. So on a staging mount each lookup of a regular file is
//! answered with a node number never given out before, and an open by path
//! has the kernel's state to itself. `kernel_probe.rs` has the measurements.
//!
//! A node can still be opened twice, because an open of `/proc/PID/fd/N`
//! looks no name up here. [`Nodes`] counts the opens of each node so that
//! the adapter can guard a shared one.
//!
//! A node lives until the kernel has forgotten every lookup of it and
//! released every open of it.
//!
//! **Layer:** platform (no FUSE types).

use std::collections::HashMap;
use std::sync::{Mutex, MutexGuard};

use warp_drive_core::Ino;

use crate::staging::Unavailable;

/// The first node number given out. It is far above every inode number a
/// tree assigns, so a number names a node or a tree inode and never both.
const FIRST_NODE: u64 = 1 << 48;

/// The first handle given to an open with no write session. Write sessions
/// count their handles from one, so a handle names one open and never two.
const FIRST_READER: u64 = 1 << 63;

/// What the kernel holds of one node.
#[derive(Debug)]
struct Node {
    file: Ino,
    /// Lookups the kernel has been answered and has not forgotten.
    lookups: u64,
    /// Opens that have not been released.
    opens: u64,
    /// The handles of the node's write sessions, oldest first.
    writers: Vec<u64>,
    /// Whether the kernel may hold a length for the node that is shorter
    /// than the saved one.
    cut_short: bool,
}

/// Why an open of a node was not counted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum OpenRefusal {
    /// The open would truncate a node that is open already. The kernel cuts
    /// a file short for every open of its node when such an open succeeds.
    WouldTruncateShared,
    /// The kernel holds a length for the node shorter than the saved one. A
    /// process that mapped the file through this open would be ended when it
    /// read past that length, and no reply to an open can correct it.
    CutShort,
    /// The table cannot be used.
    Unavailable,
}

/// The regular-file nodes of one mount that the kernel still knows.
#[derive(Debug)]
pub(crate) struct Nodes {
    table: Mutex<Table>,
}

/// What the lock of [`Nodes`] guards.
#[derive(Debug)]
struct Table {
    next: u64,
    next_reader: u64,
    known: HashMap<u64, Node>,
}

impl Nodes {
    /// A table with no node in it.
    pub(crate) fn new() -> Self {
        Self {
            table: Mutex::new(Table {
                next: FIRST_NODE,
                next_reader: FIRST_READER,
                known: HashMap::new(),
            }),
        }
    }

    /// The table, locked.
    ///
    /// # Errors
    ///
    /// Returns [`Unavailable`] when a thread panicked while it held the lock.
    fn lock(&self) -> Result<MutexGuard<'_, Table>, Unavailable> {
        self.table.lock().map_err(|_| Unavailable)
    }

    /// Answer one lookup of `file` with a node number never given before.
    ///
    /// # Errors
    ///
    /// Returns [`Unavailable`] when the table cannot be used or has given
    /// out every number.
    pub(crate) fn look_up(&self, file: Ino) -> Result<u64, Unavailable> {
        let mut table = self.lock()?;
        let number = table.next;
        table.next = number.checked_add(1).ok_or(Unavailable)?;
        table.known.insert(
            number,
            Node {
                file,
                lookups: 1,
                opens: 0,
                writers: Vec::new(),
                cut_short: false,
            },
        );
        Ok(number)
    }

    /// The file `number` is a node of, or `None` when it is not a node.
    ///
    /// # Errors
    ///
    /// Returns [`Unavailable`] when the table cannot be used.
    pub(crate) fn file(&self, number: u64) -> Result<Option<Ino>, Unavailable> {
        Ok(self.lock()?.known.get(&number).map(|node| node.file))
    }

    /// The kernel forgot `lookups` lookups of `number`.
    ///
    /// # Errors
    ///
    /// Returns [`Unavailable`] when the table cannot be used.
    pub(crate) fn forget(&self, number: u64, lookups: u64) -> Result<(), Unavailable> {
        let mut table = self.lock()?;
        if let Some(node) = table.known.get_mut(&number) {
            node.lookups = node.lookups.saturating_sub(lookups);
        }
        table.drop_if_unused(number);
        Ok(())
    }

    /// Count an open of `number`, which truncates the file when `truncates`
    /// says so. A number that is not a node is not counted.
    ///
    /// # Errors
    ///
    /// Returns [`OpenRefusal`] when the open must be refused. It is then not
    /// counted.
    pub(crate) fn open(&self, number: u64, truncates: bool) -> Result<(), OpenRefusal> {
        let mut table = self
            .lock()
            .map_err(|Unavailable| OpenRefusal::Unavailable)?;
        if let Some(node) = table.known.get_mut(&number) {
            if truncates && node.opens > 0 {
                return Err(OpenRefusal::WouldTruncateShared);
            }
            if node.cut_short && !truncates {
                return Err(OpenRefusal::CutShort);
            }
            node.cut_short = truncates;
            node.opens += 1;
        }
        Ok(())
    }

    /// The open of `number` just counted has the write session `handle`.
    ///
    /// # Errors
    ///
    /// Returns [`Unavailable`] when the table cannot be used.
    pub(crate) fn writes_through(&self, number: u64, handle: u64) -> Result<(), Unavailable> {
        if let Some(node) = self.lock()?.known.get_mut(&number) {
            node.writers.push(handle);
        }
        Ok(())
    }

    /// A handle for an open that has no write session, never given before.
    ///
    /// # Errors
    ///
    /// Returns [`Unavailable`] when the table cannot be used or has given
    /// out every handle.
    pub(crate) fn name_reader(&self) -> Result<u64, Unavailable> {
        let mut table = self.lock()?;
        let handle = table.next_reader;
        table.next_reader = handle.checked_add(1).ok_or(Unavailable)?;
        Ok(handle)
    }

    /// An open of `number` with the handle `handle` was released.
    ///
    /// # Errors
    ///
    /// Returns [`Unavailable`] when the table cannot be used.
    pub(crate) fn release(&self, number: u64, handle: u64) -> Result<(), Unavailable> {
        let mut table = self.lock()?;
        if let Some(node) = table.known.get_mut(&number) {
            node.opens = node.opens.saturating_sub(1);
            node.writers.retain(|&writer| writer != handle);
        }
        table.drop_if_unused(number);
        Ok(())
    }

    /// The length to tell the kernel for `number`, when the open it asks
    /// about holds `length` bytes and the file is saved with `saved`. A
    /// number that is not a node gets `length`.
    ///
    /// While a node is open more than once this is never less than `saved`.
    /// The answer and the note that the kernel was given a short length are
    /// made under one lock, so an open that follows sees the note.
    ///
    /// # Errors
    ///
    /// Returns [`Unavailable`] when the table cannot be used.
    pub(crate) fn tell(&self, number: u64, length: u64, saved: u64) -> Result<u64, Unavailable> {
        let mut table = self.lock()?;
        let Some(node) = table.known.get_mut(&number) else {
            return Ok(length);
        };
        let told = if node.opens > 1 {
            length.max(saved)
        } else {
            length
        };
        // Without a writer both lengths are the saved one, asked for twice. A
        // generated file can have grown in between.
        node.cut_short = told < saved && !node.writers.is_empty();
        Ok(told)
    }

    /// The write session of `number` when its one open has one. A question
    /// about such a node that names no handle can only be about that open.
    ///
    /// # Errors
    ///
    /// Returns [`Unavailable`] when the table cannot be used.
    pub(crate) fn sole_writer(&self, number: u64) -> Result<Option<u64>, Unavailable> {
        Ok(self
            .lock()?
            .known
            .get(&number)
            .filter(|node| node.opens == 1)
            .and_then(|node| node.writers.first().copied()))
    }

    /// How many nodes the kernel still knows.
    ///
    /// # Errors
    ///
    /// Returns [`Unavailable`] when the table cannot be used.
    pub(crate) fn count(&self) -> Result<usize, Unavailable> {
        Ok(self.lock()?.known.len())
    }
}

impl Table {
    /// Drop `number` once nothing in the kernel can name it.
    fn drop_if_unused(&mut self, number: u64) {
        if self
            .known
            .get(&number)
            .is_some_and(|node| node.lookups == 0 && node.opens == 0)
        {
            self.known.remove(&number);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{FIRST_NODE, Nodes, OpenRefusal, Unavailable};
    use warp_drive_core::Ino;

    const README: Ino = Ino(2);

    #[test]
    fn every_lookup_is_a_new_node_of_the_same_file() -> Result<(), Unavailable> {
        let nodes = Nodes::new();
        let (first, second) = (nodes.look_up(README)?, nodes.look_up(README)?);

        assert_ne!(first, second);
        assert_eq!(nodes.file(first)?, Some(README));
        assert_eq!(nodes.file(second)?, Some(README));
        assert_eq!(nodes.file(README.0)?, None);
        assert!(first >= FIRST_NODE);
        Ok(())
    }

    #[test]
    fn a_node_lives_until_it_is_forgotten_and_released_in_either_order() -> Result<(), Unavailable>
    {
        for forget_first in [true, false] {
            let nodes = Nodes::new();
            let node = nodes.look_up(README)?;
            assert_eq!(nodes.open(node, false), Ok(()));
            if forget_first {
                nodes.forget(node, 1)?;
            } else {
                nodes.release(node, 0)?;
            }
            assert_eq!(nodes.count()?, 1, "forget first: {forget_first}");
            if forget_first {
                nodes.release(node, 0)?;
            } else {
                nodes.forget(node, 1)?;
            }
            assert_eq!(nodes.count()?, 0, "forget first: {forget_first}");
            assert_eq!(nodes.file(node)?, None);
        }
        Ok(())
    }

    #[test]
    fn a_truncating_open_is_refused_only_while_the_node_is_open() -> Result<(), Unavailable> {
        let nodes = Nodes::new();
        let node = nodes.look_up(README)?;

        assert_eq!(nodes.open(node, true), Ok(()));
        assert_eq!(
            nodes.open(node, true),
            Err(OpenRefusal::WouldTruncateShared)
        );
        assert_eq!(
            nodes.tell(node, 0, 9)?,
            0,
            "the refused open is not counted"
        );
        nodes.release(node, 1)?;
        assert_eq!(nodes.open(node, true), Ok(()));
        Ok(())
    }

    #[test]
    fn a_node_the_kernel_holds_short_is_not_opened_again() -> Result<(), Unavailable> {
        let nodes = Nodes::new();
        let by_reply = nodes.look_up(README)?;
        assert_eq!(nodes.open(by_reply, false), Ok(()));
        nodes.writes_through(by_reply, 7)?;
        assert_eq!(nodes.tell(by_reply, 3, 9)?, 3);
        let by_open = nodes.look_up(README)?;
        assert_eq!(nodes.open(by_open, true), Ok(()));

        for node in [by_reply, by_open] {
            assert_eq!(nodes.open(node, false), Err(OpenRefusal::CutShort));
            assert_eq!(nodes.tell(node, 9, 9)?, 9);
            assert_eq!(nodes.open(node, false), Ok(()));
            assert_eq!(nodes.tell(node, 3, 9)?, 9, "it is shared now");
        }
        Ok(())
    }

    #[test]
    fn whichever_writer_is_left_is_the_sole_writer() -> Result<(), Unavailable> {
        for (leaves, left) in [(7, 8), (8, 7)] {
            let nodes = Nodes::new();
            let node = nodes.look_up(README)?;
            for writer in [7, 8] {
                assert_eq!(nodes.open(node, false), Ok(()));
                nodes.writes_through(node, writer)?;
            }
            assert_eq!(nodes.sole_writer(node)?, None);
            nodes.release(node, leaves)?;
            assert_eq!(nodes.sole_writer(node)?, Some(left));
        }
        Ok(())
    }

    #[test]
    fn a_node_has_a_sole_writer_only_while_one_open_has_it() -> Result<(), Unavailable> {
        let nodes = Nodes::new();
        let node = nodes.look_up(README)?;
        assert_eq!(nodes.open(node, false), Ok(()));
        nodes.writes_through(node, 7)?;
        assert_eq!(nodes.sole_writer(node)?, Some(7));

        assert_eq!(nodes.open(node, false), Ok(()));
        assert_eq!(nodes.tell(node, 0, 9)?, 9, "the node is shared");
        assert_eq!(nodes.sole_writer(node)?, None);

        nodes.release(node, 7)?;
        assert_eq!(nodes.sole_writer(node)?, None, "a reader is left");
        Ok(())
    }
}
