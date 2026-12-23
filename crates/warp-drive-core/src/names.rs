// SPDX-License-Identifier: Apache-2.0
// © James Ross Ω FLYING•ROBOTS <https://github.com/flyingrobots>

//! Which file keeps a document's identity when names in a workspace change.
//!
//! A document's identity is its *site*. A workspace can move files about
//! before any of it is admitted, and some sequences leave two files that
//! could each be the document: the original, moved away, and a new file under
//! the name it left. [`WorkspaceNames`] decides between them by the rule in
//! `docs/design/workspace-namespace.md`, and by nothing else. An equal name or
//! equal bytes prove nothing.
//!
//! It is a model of names. It knows no bytes, no directories and no system
//! calls, and no mount uses it yet.
//!
//! **Layer:** core (no FUSE types, no Echo types, no clock).

use std::collections::{BTreeMap, BTreeSet};
use std::error::Error;
use std::fmt;

/// One file object of a workspace, for as long as it has a name there.
///
/// It is not an inode number, and it says nothing about which document the
/// file is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct FileObject(u64);

/// Why a change of names was refused. Nothing changed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NameError {
    /// No file has the name.
    NoSuchFile,
    /// A file has the name already.
    NameTaken,
    /// The file is no document yet, so nothing about it can have been
    /// admitted.
    NoSite,
    /// The document still has a file here, or was never known here.
    NotRemoved,
}

impl fmt::Display for NameError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::NoSuchFile => "no file has the name",
            Self::NameTaken => "a file has the name already",
            Self::NoSite => "the file has no site",
            Self::NotRemoved => "the site was not removed here",
        })
    }
}

impl Error for NameError {}

/// Something a workspace saw happen to its names, in order.
///
/// It is evidence for a report. The rule never reads it back.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NameEvent<N, S> {
    /// A program made a file.
    Created {
        /// Its name.
        name: N,
    },
    /// A program renamed a file.
    Renamed {
        /// The name it had.
        from: N,
        /// The name it has.
        to: N,
        /// Whether another file had that name, and lost it.
        replaced: bool,
    },
    /// A program removed a file.
    Removed {
        /// The name it had.
        name: N,
    },
    /// The rule gave a site to the file that arrived at a name it had left.
    SiteReturned {
        /// The site.
        site: S,
        /// The name it returned to.
        name: N,
        /// The name of the file that had it until then, if that file is
        /// still there. It is a new file now.
        from: Option<N>,
    },
    /// Somebody asked for a file to be a new document.
    NewIdentity {
        /// The file's name.
        name: N,
        /// Each site this moved, in the order of the sites, with the name of the file
        /// that has it now. `None` when it is removed here.
        moved: Vec<(S, Option<N>)>,
    },
    /// A save of a site's content was admitted.
    SaveAdmitted {
        /// The site.
        site: S,
    },
    /// A rename of a site was admitted.
    RenameAdmitted {
        /// The site.
        site: S,
        /// Its admitted name from now on.
        name: N,
        /// The site that had the name, and ended with this.
        ended: Option<S>,
    },
    /// A removal of a site was admitted. The site has ended.
    RemovalAdmitted {
        /// The site.
        site: S,
    },
}

/// A file object that has a name.
#[derive(Debug, Clone)]
struct File<N, S> {
    name: N,
    /// The site this file had, or was made from, before the rule gave that
    /// site to another file.
    derived_from: Option<S>,
}

/// One time the rule gave a site to a file.
#[derive(Debug, Clone)]
struct Return<N> {
    /// Which call it was part of.
    call: usize,
    file: FileObject,
    name: N,
}

/// One admitted document.
#[derive(Debug, Clone)]
struct Site<N> {
    admitted_name: N,
    /// The one file that is this document here. There is one place to write
    /// it, so a site cannot be on two files.
    file: Option<FileObject>,
    /// The names it left with nothing admitted since, each with when.
    left: BTreeMap<N, u64>,
    /// The times it returned to a name with nothing admitted since, the
    /// oldest first.
    returns: Vec<Return<N>>,
}

/// A call that was not refused.
#[derive(Debug, Clone)]
enum Call<N, S> {
    Create(N),
    Rename { from: N, to: N },
    Remove(N),
    MakeNew(N),
    SaveAdmitted { name: N, site: S },
    RenameAdmitted { name: N, site: S },
    RemovalAdmitted(S),
}

/// The files of a workspace and which document each is, at one moment.
#[derive(Debug, Clone)]
struct State<N, S> {
    names: BTreeMap<N, FileObject>,
    files: BTreeMap<FileObject, File<N, S>>,
    sites: BTreeMap<S, Site<N>>,
    next_file: u64,
    /// Counts departures, to tell which site left a name last.
    departures: u64,
}

/// A site that returned to a name, and the file it was taken from.
type Returned<N, S> = (S, N, Option<N>);

/// Returns that do not happen: in which call, and to which file.
type Refused = BTreeSet<(usize, FileObject)>;

/// The names of one workspace, and which document each file is.
///
/// `N` is a name and `S` identifies a site. A site is on one file at most,
/// and a file has one site at most, after any sequence of calls.
///
/// A decision has to be reported before the names it was about change again.
/// Whoever proposes a change holds the names still until it knows.
#[derive(Debug, Clone)]
pub struct WorkspaceNames<N, S> {
    /// What it was before the first call.
    start: State<N, S>,
    now: State<N, S>,
    /// Every call that was not refused, in order. Nothing bounds it.
    calls: Vec<Call<N, S>>,
    /// The returns somebody has said are none: which call, and which file.
    refused_returns: Refused,
    /// Every change, decision and admission, in order. Nothing bounds it.
    events: Vec<NameEvent<N, S>>,
}

impl<N: Clone + Ord, S: Clone + Ord> WorkspaceNames<N, S> {
    /// A workspace in which nothing changed yet.
    ///
    /// `admitted` has each name of the admitted namespace with its site. When
    /// it gives one name or one site twice, the first counts.
    pub fn new(admitted: impl IntoIterator<Item = (N, S)>) -> Self {
        let start = State::new(admitted);
        Self {
            now: start.clone(),
            start,
            calls: Vec::new(),
            refused_returns: BTreeSet::new(),
            events: Vec::new(),
        }
    }

    /// The file under `name`.
    #[must_use]
    pub fn file_at(&self, name: &N) -> Option<FileObject> {
        self.now.file_at(name)
    }

    /// The document the file under `name` is. `None` for a new file, and
    /// when there is no file.
    #[must_use]
    pub fn site_at(&self, name: &N) -> Option<&S> {
        self.now.site_of(self.file_at(name)?)
    }

    /// The site the file under `name` had until the rule gave that site to
    /// another file. `None` for every other file, and so for one that
    /// replaced a derived file.
    #[must_use]
    pub fn derived_from(&self, name: &N) -> Option<&S> {
        let file = self.now.files.get(&self.file_at(name)?)?;
        file.derived_from.as_ref()
    }

    /// What happened to the names, oldest first.
    #[must_use]
    pub fn events(&self) -> &[NameEvent<N, S>] {
        &self.events
    }

    /// A program makes a file under a free name.
    ///
    /// # Errors
    ///
    /// [`NameError::NameTaken`] when a file has the name.
    pub fn create(&mut self, name: N) -> Result<FileObject, NameError> {
        if self.file_at(&name).is_some() {
            return Err(NameError::NameTaken);
        }
        let file = FileObject(self.now.next_file);
        self.make(Call::Create(name.clone()), NameEvent::Created { name });
        Ok(file)
    }

    /// A program renames a file. A file that had the new name loses it.
    ///
    /// # Errors
    ///
    /// [`NameError::NoSuchFile`] when no file has the name `from`.
    pub fn rename(&mut self, from: &N, to: N) -> Result<(), NameError> {
        self.file_at(from).ok_or(NameError::NoSuchFile)?;
        if *from == to {
            return Ok(());
        }
        let event = NameEvent::Renamed {
            from: from.clone(),
            to: to.clone(),
            replaced: self.file_at(&to).is_some(),
        };
        let from = from.clone();
        self.make(Call::Rename { from, to }, event);
        Ok(())
    }

    /// A program removes a file.
    ///
    /// # Errors
    ///
    /// [`NameError::NoSuchFile`] when no file has the name.
    pub fn remove(&mut self, name: &N) -> Result<(), NameError> {
        self.file_at(name).ok_or(NameError::NoSuchFile)?;
        let event = NameEvent::Removed { name: name.clone() };
        self.make(Call::Remove(name.clone()), event);
        Ok(())
    }

    /// Somebody says that the file under `name` is a new document, whatever
    /// the rule would say.
    ///
    /// The answer is as if the file had been new when it arrived, and every
    /// other file is what it would be then. When the site had returned to the
    /// same name several times in a row, all of those files count as new, as
    /// far as that leaves the site with a file.
    ///
    /// No site returns to the name it has now, unless it goes there and
    /// leaves again. So the next save of the new document leaves it new.
    ///
    /// A site the file had by an admission, or has had one for since, is
    /// removed here instead. What was admitted is not reconsidered.
    ///
    /// # Errors
    ///
    /// [`NameError::NoSuchFile`] when no file has the name.
    pub fn make_new(&mut self, name: &N) -> Result<(), NameError> {
        let file = self.file_at(name).ok_or(NameError::NoSuchFile)?;
        let before = self.now.clone();
        while let Some((refused, now)) = self.without_last_return(file) {
            self.refused_returns = refused;
            self.now = now;
        }
        self.apply(Call::MakeNew(name.clone()));
        let moved = before
            .sites
            .iter()
            .filter_map(|(site, was)| {
                let is = self.now.sites.get(site)?.file;
                (is != was.file).then(|| (site.clone(), is.and_then(|file| self.now.name_of(file))))
            })
            .collect();
        self.events.push(NameEvent::NewIdentity {
            name: name.clone(),
            moved,
        });
        Ok(())
    }

    /// A save of the file under `name` was admitted for its site. The
    /// document continues in this file, so no name it left calls it back.
    ///
    /// # Errors
    ///
    /// [`NameError::NoSuchFile`] when no file has the name, and
    /// [`NameError::NoSite`] when it is no document yet.
    pub fn save_admitted(&mut self, name: &N) -> Result<(), NameError> {
        let site = self.settled_site(name)?;
        let call = Call::SaveAdmitted {
            name: name.clone(),
            site: site.clone(),
        };
        self.make(call, NameEvent::SaveAdmitted { site });
        Ok(())
    }

    /// The name the file under `name` has was admitted for its site. The
    /// names it left are free. A site that had this name in the admitted
    /// namespace, and was replaced here, has ended.
    ///
    /// # Errors
    ///
    /// [`NameError::NoSuchFile`] when no file has the name,
    /// [`NameError::NoSite`] when it is no document yet, and
    /// [`NameError::NameTaken`] when the site that has this name in the
    /// admitted namespace is alive here under another one. Its rename comes
    /// first.
    pub fn rename_admitted(&mut self, name: &N) -> Result<(), NameError> {
        let site = self.settled_site(name)?;
        let ended = self.now.admitted_at(name, &site);
        if let Some(other) = ended.and_then(|other| self.now.sites.get(other))
            && other.file.is_some()
        {
            return Err(NameError::NameTaken);
        }
        let event = NameEvent::RenameAdmitted {
            site: site.clone(),
            name: name.clone(),
            ended: ended.cloned(),
        };
        let name = name.clone();
        self.make(Call::RenameAdmitted { name, site }, event);
        Ok(())
    }

    /// The removal of `site` was admitted. It has ended, and a file made
    /// under any of its names is a new one.
    ///
    /// # Errors
    ///
    /// [`NameError::NotRemoved`] when the site has a file here, or is not
    /// known here.
    pub fn removal_admitted(&mut self, site: &S) -> Result<(), NameError> {
        match self.now.sites.get(site) {
            Some(state) if state.file.is_none() => {}
            _ => return Err(NameError::NotRemoved),
        }
        let event = NameEvent::RemovalAdmitted { site: site.clone() };
        self.make(Call::RemovalAdmitted(site.clone()), event);
        Ok(())
    }

    /// Makes a call that was checked, and records what it did.
    fn make(&mut self, call: Call<N, S>, event: NameEvent<N, S>) {
        self.events.push(event);
        for (site, name, from) in self.apply(call) {
            self.events
                .push(NameEvent::SiteReturned { site, name, from });
        }
    }

    fn apply(&mut self, call: Call<N, S>) -> Vec<Returned<N, S>> {
        let number = self.calls.len();
        let returned = self.now.apply(number, &call, &self.refused_returns);
        self.calls.push(call);
        returned.unwrap_or_default()
    }

    /// The workspace as it would be had the rule not given `file` the site it
    /// gave it last. `None` when it gave it none, or when something admitted
    /// since would then have been about another document.
    fn without_last_return(&self, file: FileObject) -> Option<(Refused, State<N, S>)> {
        let (site, at) = self
            .now
            .sites
            .iter()
            .filter_map(|(site, state)| {
                let at = state.returns.iter().rposition(|back| back.file == file)?;
                Some((state.returns.get(at)?.call, site, at))
            })
            .max_by_key(|(call, _, _)| *call)
            .map(|(_, site, at)| (site, at))?;
        let returns = &self.now.sites.get(site)?.returns;
        let name = &returns.get(at)?.name;
        let run = returns
            .iter()
            .take(at + 1)
            .rev()
            .take_while(|back| back.name == *name)
            .count();
        let without = |count: usize| {
            let mut refused = self.refused_returns.clone();
            let undone = returns.iter().take(at + 1).rev().take(count);
            refused.extend(undone.map(|back| (back.call, back.file)));
            let state = self.replay(&refused)?;
            Some((refused, state))
        };
        // The longest run that leaves the site a file, or else the last one.
        (1..=run)
            .rev()
            .filter_map(without)
            .find(|(_, state)| {
                state
                    .sites
                    .get(site)
                    .is_some_and(|site| site.file.is_some())
            })
            .or_else(|| without(1))
    }

    /// Makes every call again, with `refused` returns that do not happen.
    /// `None` when something admitted would be about another document.
    fn replay(&self, refused: &Refused) -> Option<State<N, S>> {
        let mut state = self.start.clone();
        for (number, call) in self.calls.iter().enumerate() {
            state.apply(number, call, refused)?;
        }
        Some(state)
    }

    /// The site of the file under `name`, for a decision Echo admitted.
    fn settled_site(&self, name: &N) -> Result<S, NameError> {
        let file = self.file_at(name).ok_or(NameError::NoSuchFile)?;
        self.now.site_of(file).cloned().ok_or(NameError::NoSite)
    }
}

impl<N: Clone + Ord, S: Clone + Ord> State<N, S> {
    fn new(admitted: impl IntoIterator<Item = (N, S)>) -> Self {
        let mut state = Self {
            names: BTreeMap::new(),
            files: BTreeMap::new(),
            sites: BTreeMap::new(),
            next_file: 0,
            departures: 0,
        };
        for (name, site) in admitted {
            if state.names.contains_key(&name) || state.sites.contains_key(&site) {
                continue;
            }
            let file = state.put_file(name.clone());
            state.sites.insert(
                site,
                Site {
                    admitted_name: name,
                    file: Some(file),
                    left: BTreeMap::new(),
                    returns: Vec::new(),
                },
            );
        }
        state
    }

    /// Makes call `number`. `None` when it is an admission, and the document
    /// it was about is not where it was.
    fn apply(
        &mut self,
        number: usize,
        call: &Call<N, S>,
        refused: &Refused,
    ) -> Option<Vec<Returned<N, S>>> {
        let arrived = match call {
            Call::Create(name) => self.put_file(name.clone()),
            Call::Rename { from, to } => self.move_file(from, to)?,
            Call::Remove(name) => {
                self.drop_file(name);
                return Some(Vec::new());
            }
            Call::MakeNew(name) => {
                self.free(name);
                return Some(Vec::new());
            }
            Call::SaveAdmitted { name, site } => {
                self.settle(name, site)?;
                return Some(Vec::new());
            }
            Call::RenameAdmitted { name, site } => {
                self.settle(name, site)?;
                if let Some(ended) = self.admitted_at(name, site).cloned() {
                    let ended = self.sites.remove(&ended)?;
                    if ended.file.is_some() {
                        return None;
                    }
                }
                self.sites.get_mut(site)?.admitted_name = name.clone();
                return Some(Vec::new());
            }
            Call::RemovalAdmitted(site) => {
                let ended = self.sites.remove(site)?;
                return ended.file.is_none().then(Vec::new);
            }
        };
        Some(self.arrive(number, arrived, refused))
    }

    /// The rule. `file` has just arrived at its name. If it has no site, the
    /// site that left the name last returns to it. The file that loses the
    /// site counts as having just arrived too.
    ///
    /// It ends, because each turn uses up a name some site left and none
    /// adds one.
    fn arrive(
        &mut self,
        call: usize,
        mut file: FileObject,
        refused: &Refused,
    ) -> Vec<Returned<N, S>> {
        let mut returned = Vec::new();
        while !refused.contains(&(call, file))
            && let Some((site, name)) = self.returning_to(file)
            && let Some(state) = self.sites.get_mut(&site)
        {
            let loser = state.file.replace(file);
            state.returns.push(Return {
                call,
                file,
                name: name.clone(),
            });
            self.reach(&site, &name);
            if let Some(winner) = self.files.get_mut(&file) {
                winner.derived_from = None;
            }
            if let Some(lost) = loser.and_then(|loser| self.files.get_mut(&loser)) {
                lost.derived_from = Some(site.clone());
            }
            returned.push((site, name, loser.and_then(|loser| self.name_of(loser))));
            let Some(loser) = loser else { break };
            file = loser;
        }
        returned
    }

    /// The site that returns to `file` at the name it has, with that name.
    fn returning_to(&self, file: FileObject) -> Option<(S, N)> {
        if self.site_of(file).is_some() {
            return None;
        }
        let name = self.name_of(file)?;
        self.sites
            .iter()
            .filter_map(|(site, state)| Some((state.left.get(&name)?, site)))
            .max_by_key(|(when, _)| *when)
            .map(|(_, site)| (site.clone(), name))
    }

    /// Records that `site` is at `name`. It has not left that name any more,
    /// and at its admitted name nothing about its name is pending.
    fn reach(&mut self, site: &S, name: &N) {
        if let Some(state) = self.sites.get_mut(site) {
            state.left.remove(name);
            if state.admitted_name == *name {
                state.left.clear();
            }
        }
    }

    /// Records that `file`'s site, if it has one, leaves `name`.
    fn depart(&mut self, file: FileObject, name: &N) {
        if let Some(site) = self.site_of(file).cloned()
            && let Some(state) = self.sites.get_mut(&site)
        {
            self.departures += 1;
            state.left.insert(name.clone(), self.departures);
        }
    }

    /// Records that something was admitted for `site` in the file under
    /// `name`. `None` when that file is not the site.
    fn settle(&mut self, name: &N, site: &S) -> Option<()> {
        let file = self.file_at(name)?;
        let state = self.sites.get_mut(site)?;
        if state.file != Some(file) {
            return None;
        }
        state.left.clear();
        state.returns.clear();
        Some(())
    }

    /// Frees `name` of every site that left it. The file under it loses its
    /// site too, if it has one.
    fn free(&mut self, name: &N) {
        let file = self.file_at(name);
        for state in self.sites.values_mut() {
            if state.file == file {
                state.file = None;
            }
            state.left.remove(name);
        }
        if let Some(file) = file.and_then(|file| self.files.get_mut(&file)) {
            file.derived_from = None;
        }
    }

    fn move_file(&mut self, from: &N, to: &N) -> Option<FileObject> {
        let file = self.file_at(from)?;
        self.drop_file(to);
        self.depart(file, from);
        self.names.remove(from);
        self.names.insert(to.clone(), file);
        self.files.get_mut(&file)?.name = to.clone();
        if let Some(site) = self.site_of(file).cloned() {
            self.reach(&site, to);
        }
        Some(file)
    }

    /// Takes the file under `name` away, if there is one. Its site stays,
    /// with no file.
    fn drop_file(&mut self, name: &N) {
        let Some(file) = self.file_at(name) else {
            return;
        };
        self.depart(file, name);
        for state in self.sites.values_mut() {
            if state.file == Some(file) {
                state.file = None;
            }
        }
        self.names.remove(name);
        self.files.remove(&file);
    }

    fn put_file(&mut self, name: N) -> FileObject {
        let file = FileObject(self.next_file);
        self.next_file += 1;
        self.names.insert(name.clone(), file);
        self.files.insert(
            file,
            File {
                name,
                derived_from: None,
            },
        );
        file
    }

    fn file_at(&self, name: &N) -> Option<FileObject> {
        self.names.get(name).copied()
    }

    fn name_of(&self, file: FileObject) -> Option<N> {
        Some(self.files.get(&file)?.name.clone())
    }

    fn site_of(&self, file: FileObject) -> Option<&S> {
        self.sites
            .iter()
            .find(|(_, state)| state.file == Some(file))
            .map(|(site, _)| site)
    }

    /// The site other than `site` that has `name` in the admitted namespace.
    fn admitted_at(&self, name: &N, site: &S) -> Option<&S> {
        self.sites
            .iter()
            .find(|(other, state)| *other != site && state.admitted_name == *name)
            .map(|(other, _)| other)
    }
}

#[cfg(test)]
mod tests;
