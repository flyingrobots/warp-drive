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

use std::collections::BTreeMap;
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
        /// The site it had, if it had one.
        site: Option<S>,
        /// The name of the file that got the site back, if one did.
        returned_to: Option<N>,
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

/// One admitted document.
#[derive(Debug, Clone)]
struct Site<N> {
    admitted_name: N,
    /// The one file that is this document here. There is one place to write
    /// it, so a site cannot be on two files.
    file: Option<FileObject>,
    /// The names it left with nothing admitted since, each with when.
    left: BTreeMap<N, u64>,
    /// The file it was when something about it was last admitted. That file
    /// may be gone. `None` when somebody said the file is a new document.
    original: Option<FileObject>,
}

/// The names of one workspace, and which document each file is.
///
/// `N` is a name and `S` identifies a site. A site is on one file at most,
/// and a file has one site at most, after any sequence of calls.
///
/// A decision has to be reported before the names it was about change again.
/// Whoever proposes a change holds the names still until it knows.
#[derive(Debug, Clone)]
pub struct WorkspaceNames<N, S> {
    names: BTreeMap<N, FileObject>,
    files: BTreeMap<FileObject, File<N, S>>,
    sites: BTreeMap<S, Site<N>>,
    /// Every change, decision and admission, in order. Nothing bounds it.
    events: Vec<NameEvent<N, S>>,
    next_file: u64,
    /// Counts departures, to tell which site left a name last.
    departures: u64,
}

impl<N: Clone + Ord, S: Clone + Ord> WorkspaceNames<N, S> {
    /// A workspace in which nothing changed yet.
    ///
    /// `admitted` has each name of the admitted namespace with its site. When
    /// it gives one name or one site twice, the first counts.
    pub fn new(admitted: impl IntoIterator<Item = (N, S)>) -> Self {
        let mut names = Self {
            names: BTreeMap::new(),
            files: BTreeMap::new(),
            sites: BTreeMap::new(),
            events: Vec::new(),
            next_file: 0,
            departures: 0,
        };
        for (name, site) in admitted {
            if names.names.contains_key(&name) || names.sites.contains_key(&site) {
                continue;
            }
            let file = names.put_file(name.clone());
            names.sites.insert(
                site,
                Site {
                    admitted_name: name,
                    file: Some(file),
                    left: BTreeMap::new(),
                    original: Some(file),
                },
            );
        }
        names
    }

    /// The file under `name`.
    #[must_use]
    pub fn file_at(&self, name: &N) -> Option<FileObject> {
        self.names.get(name).copied()
    }

    /// The document the file under `name` is. `None` for a new file, and
    /// when there is no file.
    #[must_use]
    pub fn site_at(&self, name: &N) -> Option<&S> {
        self.site_of(self.file_at(name)?)
    }

    /// The site the file under `name` had until the rule gave that site to
    /// another file. `None` for every other file, and so for one that
    /// replaced a derived file.
    #[must_use]
    pub fn derived_from(&self, name: &N) -> Option<&S> {
        self.files.get(&self.file_at(name)?)?.derived_from.as_ref()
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
        if self.names.contains_key(&name) {
            return Err(NameError::NameTaken);
        }
        let file = self.put_file(name.clone());
        self.events.push(NameEvent::Created { name });
        self.arrive(file);
        Ok(file)
    }

    /// A program renames a file. A file that had the new name loses it.
    ///
    /// # Errors
    ///
    /// [`NameError::NoSuchFile`] when no file has the name `from`.
    pub fn rename(&mut self, from: &N, to: N) -> Result<(), NameError> {
        let file = self.file_at(from).ok_or(NameError::NoSuchFile)?;
        if *from == to {
            return Ok(());
        }
        let replaced = self.drop_file(&to);
        self.depart(file, from);
        self.names.remove(from);
        self.names.insert(to.clone(), file);
        if let Some(moved) = self.files.get_mut(&file) {
            moved.name = to.clone();
        }
        if let Some(site) = self.site_of(file).cloned() {
            self.reach(&site, &to);
        }
        self.events.push(NameEvent::Renamed {
            from: from.clone(),
            to,
            replaced,
        });
        self.arrive(file);
        Ok(())
    }

    /// A program removes a file.
    ///
    /// # Errors
    ///
    /// [`NameError::NoSuchFile`] when no file has the name.
    pub fn remove(&mut self, name: &N) -> Result<(), NameError> {
        if !self.drop_file(name) {
            return Err(NameError::NoSuchFile);
        }
        self.events.push(NameEvent::Removed { name: name.clone() });
        Ok(())
    }

    /// Somebody says that the file under `name` is a new document, whatever
    /// the rule would say.
    ///
    /// No site returns to that name any more, unless it goes there and leaves
    /// again. So the next save of the new document leaves it new.
    ///
    /// The site the file had goes back to its original: the file it was when
    /// something about it was last admitted. That holds also when the
    /// original has another site by now, which is then removed here, unless
    /// something was admitted for that site in this file. When the original
    /// is gone, or is the file declared new, the site is removed here.
    ///
    /// # Errors
    ///
    /// [`NameError::NoSuchFile`] when no file has the name.
    pub fn make_new(&mut self, name: &N) -> Result<(), NameError> {
        let file = self.file_at(name).ok_or(NameError::NoSuchFile)?;
        for state in self.sites.values_mut() {
            state.left.remove(name);
            if state.original == Some(file) {
                state.original = None;
            }
        }
        if let Some(new) = self.files.get_mut(&file) {
            new.derived_from = None;
        }
        let site = self.site_of(file).cloned();
        let returned_to = site.as_ref().and_then(|site| self.give_back(site));
        self.events.push(NameEvent::NewIdentity {
            name: name.clone(),
            site,
            returned_to,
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
        if let Some(state) = self.sites.get_mut(&site) {
            state.left.clear();
            state.original = state.file;
        }
        self.events.push(NameEvent::SaveAdmitted { site });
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
        let replaced = self
            .sites
            .iter()
            .find(|(other, state)| **other != site && state.admitted_name == *name)
            .map(|(other, state)| (other.clone(), state.file));
        match replaced {
            Some((_, Some(_))) => return Err(NameError::NameTaken),
            Some((ended, None)) => {
                self.sites.remove(&ended);
            }
            None => {}
        }
        if let Some(state) = self.sites.get_mut(&site) {
            state.admitted_name = name.clone();
            state.left.clear();
            state.original = state.file;
        }
        self.events.push(NameEvent::RenameAdmitted {
            site,
            name: name.clone(),
        });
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
        match self.sites.get(site) {
            Some(state) if state.file.is_none() => {}
            _ => return Err(NameError::NotRemoved),
        }
        self.sites.remove(site);
        self.events
            .push(NameEvent::RemovalAdmitted { site: site.clone() });
        Ok(())
    }

    /// The rule. `file` has just arrived at its name. If it has no site, the
    /// site that left the name last returns to it. The file that loses the
    /// site counts as having just arrived too.
    ///
    /// It ends, because each turn uses up a name some site left and none
    /// adds one.
    fn arrive(&mut self, mut file: FileObject) {
        while let Some((site, name)) = self.returning_to(file) {
            let Some(state) = self.sites.get_mut(&site) else {
                return;
            };
            let loser = state.file.replace(file);
            self.reach(&site, &name);
            if let Some(winner) = self.files.get_mut(&file) {
                winner.derived_from = None;
            }
            let lost = loser.and_then(|loser| self.files.get_mut(&loser));
            let from = lost.map(|lost| {
                lost.derived_from = Some(site.clone());
                lost.name.clone()
            });
            self.events
                .push(NameEvent::SiteReturned { site, name, from });
            let Some(loser) = loser else { return };
            file = loser;
        }
    }

    /// The site that returns to `file` at the name it has, with that name.
    fn returning_to(&self, file: FileObject) -> Option<(S, N)> {
        let arrived = self.files.get(&file)?;
        if self.site_of(file).is_some() {
            return None;
        }
        let name = &arrived.name;
        self.sites
            .iter()
            .filter_map(|(site, state)| Some((state.left.get(name)?, site)))
            .max_by_key(|(when, _)| *when)
            .map(|(_, site)| (site.clone(), name.clone()))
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
        if let Some(site) = self.site_of(file).cloned() {
            self.departures += 1;
            if let Some(state) = self.sites.get_mut(&site) {
                state.left.insert(name.clone(), self.departures);
            }
        }
    }

    /// Takes the file under `name` away, and says whether there was one. Its
    /// site stays, with no file.
    fn drop_file(&mut self, name: &N) -> bool {
        let Some(file) = self.file_at(name) else {
            return false;
        };
        self.depart(file, name);
        if let Some(site) = self.site_of(file).cloned()
            && let Some(state) = self.sites.get_mut(&site)
        {
            state.file = None;
        }
        self.names.remove(name);
        self.files.remove(&file);
        true
    }

    /// Takes `site` from the file it is on and returns it to its original,
    /// when that file is there and can have it. Says under what name.
    ///
    /// The site forgets every name it left. Somebody has said which file it
    /// is, so none of them calls it back.
    fn give_back(&mut self, site: &S) -> Option<N> {
        let state = self.sites.get_mut(site)?;
        state.file = None;
        state.left.clear();
        let original = state.original?;
        let name = self.files.get(&original)?.name.clone();
        if let Some(other) = self.site_of(original).cloned() {
            if self.sites.get(&other)?.original == Some(original) {
                return None;
            }
            self.depart(original, &name);
            self.sites.get_mut(&other)?.file = None;
        }
        self.sites.get_mut(site)?.file = Some(original);
        self.files.get_mut(&original)?.derived_from = None;
        Some(name)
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

    fn site_of(&self, file: FileObject) -> Option<&S> {
        self.sites
            .iter()
            .find(|(_, state)| state.file == Some(file))
            .map(|(site, _)| site)
    }

    /// The site of the file under `name`, for a decision Echo admitted.
    fn settled_site(&self, name: &N) -> Result<S, NameError> {
        let file = self.file_at(name).ok_or(NameError::NoSuchFile)?;
        self.site_of(file).cloned().ok_or(NameError::NoSite)
    }
}

#[cfg(test)]
mod tests;
