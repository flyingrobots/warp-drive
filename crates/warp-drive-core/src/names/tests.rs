// SPDX-License-Identifier: Apache-2.0
// © James Ross Ω FLYING•ROBOTS <https://github.com/flyingrobots>

//! The sequences of `docs/design/workspace-namespace.md`, one test for each
//! row that decides something, and a search for a sequence that breaks the
//! invariants.

use std::collections::BTreeSet;

use super::{NameError, NameEvent, WorkspaceNames};

type Names = WorkspaceNames<&'static str, char>;
type TestResult = Result<(), NameError>;

/// `X` is the document admitted as `x`, `B` the one admitted as `b`.
fn admitted() -> Names {
    WorkspaceNames::new([("x", 'X'), ("b", 'B')])
}

/// The site at each of `names`.
fn sites<const K: usize>(names: &Names, at: [&'static str; K]) -> [Option<char>; K] {
    at.map(|name| names.site_at(&name).copied())
}

/// What Vim does to save `name` with its default settings on Linux: the
/// original is moved to `backup`, and a new file is written.
fn vim_writes(names: &mut Names, name: &'static str, backup: &'static str) -> TestResult {
    names.rename(&name, backup)?;
    names.create(name)?;
    Ok(())
}

/// Golden: Vim's save. The new file is the document before Vim removes the
/// backup, because that is when its content is proposed.
#[test]
fn a_save_in_vim_leaves_the_site_with_the_new_file_under_the_name() -> TestResult {
    let mut names = admitted();
    let original = names.file_at(&"x");
    vim_writes(&mut names, "x", "x~")?;
    assert_eq!(sites(&names, ["x", "x~"]), [Some('X'), None]);
    assert_eq!(names.derived_from(&"x~"), Some(&'X'));
    assert_ne!(names.file_at(&"x"), original);
    assert_eq!(names.file_at(&"x~"), original);

    names.save_admitted(&"x")?;
    names.remove(&"x~")?;
    assert_eq!(sites(&names, ["x", "x~"]), [Some('X'), None]);
    // The next save goes the same way.
    vim_writes(&mut names, "x", "x~")?;
    assert_eq!(sites(&names, ["x", "x~"]), [Some('X'), None]);
    Ok(())
}

/// Edge: the backup's name is an admitted file's. Each name keeps its own
/// site, whatever object is under it.
#[test]
fn a_backup_over_an_admitted_file_leaves_each_name_its_site() -> TestResult {
    let mut names = admitted();
    vim_writes(&mut names, "x", "b")?;
    assert_eq!(sites(&names, ["x", "b"]), [Some('X'), Some('B')]);
    assert_eq!(names.derived_from(&"b"), None);
    Ok(())
}

/// Golden: `sed -i` and `sed -i.bak`. The temporary file has no site until it
/// is renamed over the document.
#[test]
fn sed_leaves_the_site_with_the_file_it_renamed_over_the_name() -> TestResult {
    for backup in [None, Some("x.bak")] {
        let mut names = admitted();
        let temporary = names.create("sedA")?;
        assert_eq!(sites(&names, ["x", "sedA"]), [Some('X'), None]);
        if let Some(backup) = backup {
            names.rename(&"x", backup)?;
        }
        names.rename(&"sedA", "x")?;
        assert_eq!(names.file_at(&"x"), Some(temporary));
        assert_eq!(
            sites(&names, ["x", "sedA", "x.bak"]),
            [Some('X'), None, None]
        );
    }
    Ok(())
}

/// Golden: `git checkout`, which removes the file and makes it again.
#[test]
fn a_file_removed_and_made_again_has_the_site() -> TestResult {
    let mut names = admitted();
    names.remove(&"x")?;
    assert_eq!(names.site_at(&"x"), None);
    names.create("x")?;
    assert_eq!(names.site_at(&"x"), Some(&'X'));
    Ok(())
}

/// Golden: an ordinary rename takes the site along, and so does one over
/// another document.
#[test]
fn a_rename_takes_the_site_along() -> TestResult {
    let mut names = admitted();
    names.rename(&"x", "y")?;
    assert_eq!(sites(&names, ["x", "y"]), [None, Some('X')]);
    names.rename(&"y", "b")?;
    assert_eq!(sites(&names, ["y", "b"]), [None, Some('X')]);
    Ok(())
}

/// Edge: two documents swap names. Neither is new.
#[test]
fn two_files_that_swap_names_each_keep_their_site() -> TestResult {
    let mut names = admitted();
    names.rename(&"x", "t")?;
    names.rename(&"b", "x")?;
    names.rename(&"t", "b")?;
    assert_eq!(sites(&names, ["x", "b"]), [Some('B'), Some('X')]);
    Ok(())
}

/// A removal that was admitted ended the site. A file made afterwards is new.
#[test]
fn a_file_made_after_an_admitted_removal_is_new() -> TestResult {
    let mut names = admitted();
    assert_eq!(names.removal_admitted(&'X'), Err(NameError::NotRemoved));
    names.remove(&"x")?;
    names.removal_admitted(&'X')?;
    names.create("x")?;
    assert_eq!(names.site_at(&"x"), None);
    assert_eq!(names.derived_from(&"x"), None);
    assert_eq!(names.save_admitted(&"x"), Err(NameError::NoSite));
    Ok(())
}

/// A rename that was admitted frees the old name.
#[test]
fn a_file_made_after_an_admitted_rename_is_new() -> TestResult {
    let mut names = admitted();
    names.rename(&"x", "y")?;
    names.rename_admitted(&"y")?;
    names.create("x")?;
    assert_eq!(sites(&names, ["x", "y"]), [None, Some('X')]);
    // `y` is the admitted name now: back there, nothing is pending, and a
    // name it passed through does not call it.
    names.rename(&"y", "m")?;
    names.rename(&"m", "y")?;
    names.create("m")?;
    assert_eq!(sites(&names, ["m", "y"]), [None, Some('X')]);
    Ok(())
}

/// A rename over another document that was admitted ended that document too.
/// Its name is free once the renamed one has left it.
#[test]
fn an_admitted_rename_over_a_document_ends_the_replaced_one() -> TestResult {
    let mut names = admitted();
    names.rename(&"x", "b")?;
    names.rename_admitted(&"b")?;
    assert_eq!(names.removal_admitted(&'B'), Err(NameError::NotRemoved));
    names.rename(&"b", "c")?;
    names.rename_admitted(&"c")?;
    names.create("b")?;
    assert_eq!(sites(&names, ["b", "c"]), [None, Some('X')]);
    Ok(())
}

/// Edge: the document that has the name in the admitted namespace is alive
/// here under another one. Nobody can have admitted the rename.
#[test]
fn a_rename_to_a_name_another_live_document_has_was_not_admitted() -> TestResult {
    let mut names = admitted();
    names.rename(&"b", "q")?;
    names.rename(&"x", "b")?;
    assert_eq!(names.rename_admitted(&"b"), Err(NameError::NameTaken));
    names.rename_admitted(&"q")?;
    assert_eq!(names.rename_admitted(&"b"), Ok(()));
    Ok(())
}

/// The ambiguous case. The original was renamed, a new file took its name,
/// and both are there. The name wins, and the original is a new file that
/// says where it came from.
#[test]
fn when_the_original_and_its_replacement_both_survive_the_name_wins() -> TestResult {
    let mut names = admitted();
    names.rename(&"x", "y")?;
    names.create("x")?;
    assert_eq!(sites(&names, ["x", "y"]), [Some('X'), None]);
    assert_eq!(names.derived_from(&"y"), Some(&'X'));
    assert_eq!(
        names.events().last(),
        Some(&NameEvent::SiteReturned {
            site: 'X',
            name: "x",
            from: Some("y"),
        })
    );
    Ok(())
}

/// The ambiguous case after a save of the moved file. The history went on
/// under the new name, so the new file under the old one is another document.
#[test]
fn a_moved_file_that_was_saved_keeps_the_site() -> TestResult {
    let mut names = admitted();
    names.rename(&"x", "y")?;
    names.save_admitted(&"y")?;
    names.create("x")?;
    assert_eq!(sites(&names, ["x", "y"]), [None, Some('X')]);
    assert_eq!(names.derived_from(&"x"), None);
    Ok(())
}

/// Edge: a file is renamed and then saved in Vim, under a name that was never
/// admitted.
#[test]
fn a_save_in_vim_under_a_name_that_was_never_admitted_keeps_the_site() -> TestResult {
    let mut names = admitted();
    names.rename(&"x", "y")?;
    vim_writes(&mut names, "y", "y~")?;
    assert_eq!(sites(&names, ["y", "y~"]), [Some('X'), None]);
    Ok(())
}

/// Competing replacements: two files are put under the name in turn. The last
/// one is the document, whether the first was replaced or moved away.
#[test]
fn of_two_replacements_the_last_has_the_site() -> TestResult {
    for move_the_first_away in [false, true] {
        let mut names = admitted();
        names.create("one")?;
        let last = names.create("two")?;
        names.rename(&"one", "x")?;
        if move_the_first_away {
            names.rename(&"x", "first")?;
        }
        names.rename(&"two", "x")?;
        assert_eq!(names.file_at(&"x"), Some(last));
        assert_eq!(sites(&names, ["x", "first"]), [Some('X'), None]);
    }
    Ok(())
}

/// A name no site has left gives nothing to anybody.
#[test]
fn a_name_no_site_has_left_makes_no_document() -> TestResult {
    let mut names = admitted();
    names.create("n")?;
    names.create("m")?;
    names.rename(&"m", "n")?;
    assert_eq!(names.site_at(&"n"), None);
    assert_eq!(sites(&names, ["x", "b"]), [Some('X'), Some('B')]);
    Ok(())
}

/// Two sites left one name. The one that left last returns, and the other
/// keeps its file.
#[test]
fn of_two_sites_that_left_a_name_the_last_to_leave_returns() -> TestResult {
    let mut names = admitted();
    names.rename(&"x", "t")?;
    names.rename(&"b", "x")?;
    names.rename(&"x", "q")?;
    names.create("x")?;
    assert_eq!(sites(&names, ["x", "q", "t"]), [Some('B'), None, Some('X')]);

    // That site is spent here, and the next to arrive gets the other one.
    names.save_admitted(&"x")?;
    names.rename(&"x", "r")?;
    names.save_admitted(&"r")?;
    names.create("x")?;
    assert_eq!(sites(&names, ["x", "r", "t"]), [Some('X'), Some('B'), None]);
    Ok(())
}

/// A site that passed through a name and is home again stays there.
#[test]
fn a_site_back_at_its_admitted_name_is_not_called_away() -> TestResult {
    let mut names = admitted();
    names.rename(&"x", "t")?;
    names.rename(&"b", "x")?;
    names.rename(&"x", "b")?;
    names.create("x")?;
    assert_eq!(sites(&names, ["x", "b", "t"]), [Some('X'), Some('B'), None]);
    Ok(())
}

/// Somebody who meant two documents says so, and the original gets its site
/// back. The next save of the new one, by any editor, does not take it again.
#[test]
fn a_file_declared_new_has_no_site_and_the_original_gets_it_back() -> TestResult {
    let mut names = admitted();
    names.rename(&"x", "y")?;
    names.create("x")?;
    names.make_new(&"x")?;
    assert_eq!(sites(&names, ["x", "y"]), [None, Some('X')]);
    assert_eq!(names.derived_from(&"y"), None);
    assert_eq!(
        names.events().last(),
        Some(&NameEvent::NewIdentity {
            name: "x",
            moved: vec![('X', Some("y"))],
        })
    );

    vim_writes(&mut names, "x", "x~")?;
    assert_eq!(sites(&names, ["x", "x~", "y"]), [None, None, Some('X')]);
    names.create("t")?;
    names.rename(&"t", "x")?;
    assert_eq!(sites(&names, ["x", "y"]), [None, Some('X')]);
    // The original is saved like any document.
    vim_writes(&mut names, "y", "y~")?;
    assert_eq!(sites(&names, ["y", "y~"]), [Some('X'), None]);
    Ok(())
}

/// The original gets its site back however many replacements there were.
#[test]
fn the_original_gets_its_site_back_after_several_replacements() -> TestResult {
    let replacements: [fn(&mut Names) -> TestResult; 3] = [
        |names| {
            names.create("t")?;
            names.rename(&"t", "x")
        },
        |names| {
            names.remove(&"x")?;
            names.create("x").map(|_| ())
        },
        |names| vim_writes(names, "x", "x~"),
    ];
    for replace in replacements {
        let mut names = admitted();
        names.rename(&"x", "y")?;
        names.create("x")?;
        replace(&mut names)?;
        names.make_new(&"x")?;
        assert_eq!(sites(&names, ["x", "x~", "y"]), [None, None, Some('X')]);
    }
    Ok(())
}

/// Edge: the original was moved over another document. As if the new file
/// had been new from the start, the original is the document it was and the
/// other one is removed here. After a save of the other one it is too late.
#[test]
fn an_original_moved_over_another_document_gets_its_site_back() -> TestResult {
    let mut names = admitted();
    names.rename(&"x", "b")?;
    names.create("x")?;
    assert_eq!(sites(&names, ["x", "b"]), [Some('X'), Some('B')]);
    let mut saved = names.clone();

    names.make_new(&"x")?;
    assert_eq!(sites(&names, ["x", "b"]), [None, Some('X')]);
    // `B` left the name `b`, as after any rename over it.
    names.rename(&"b", "c")?;
    names.save_admitted(&"c")?;
    names.create("b")?;
    assert_eq!(sites(&names, ["b", "c"]), [Some('B'), Some('X')]);

    saved.save_admitted(&"b")?;
    saved.make_new(&"x")?;
    assert_eq!(sites(&saved, ["x", "b"]), [None, Some('B')]);
    Ok(())
}

/// Edge: giving one site back takes a file from another site, whose own file
/// is still there. Each goes back to its own.
#[test]
fn sites_that_were_moved_along_all_go_back() -> TestResult {
    let mut half_swapped = admitted();
    half_swapped.rename(&"x", "t")?;
    half_swapped.rename(&"b", "x")?;
    half_swapped.create("b")?;
    half_swapped.make_new(&"b")?;
    assert_eq!(
        sites(&half_swapped, ["x", "t", "b"]),
        [Some('B'), Some('X'), None]
    );
    assert_eq!(
        half_swapped.events().last(),
        Some(&NameEvent::NewIdentity {
            name: "b",
            moved: vec![('B', Some("x")), ('X', Some("t"))],
        })
    );

    let mut shifted = admitted();
    shifted.rename(&"b", "c")?;
    shifted.rename(&"x", "b")?;
    shifted.create("x")?;
    shifted.make_new(&"x")?;
    assert_eq!(
        sites(&shifted, ["b", "c", "x"]),
        [Some('X'), Some('B'), None]
    );
    Ok(())
}

/// Edge: a new file was moved on to a name that another site had left. As a
/// new file it would have been that document, and it is not that one either.
#[test]
fn a_file_declared_new_takes_no_other_site_instead() -> TestResult {
    let mut names = admitted();
    names.rename(&"b", "c")?;
    names.rename(&"x", "y")?;
    names.create("x")?;
    names.rename(&"x", "b")?;
    names.make_new(&"b")?;
    assert_eq!(sites(&names, ["b", "c", "y"]), [None, Some('B'), Some('X')]);
    Ok(())
}

/// Edge: the new file was moved on, and what came after it is not disturbed.
/// A site that is on another file stays there.
#[test]
fn a_new_identity_leaves_the_files_that_came_after_as_they_are() -> TestResult {
    let mut names = admitted();
    names.rename(&"b", "x")?;
    names.create("b")?;
    names.rename(&"b", "q")?;
    names.rename(&"x", "b")?;
    assert_eq!(sites(&names, ["b", "q"]), [Some('X'), Some('B')]);
    names.make_new(&"b")?;
    assert_eq!(sites(&names, ["b", "q"]), [None, Some('B')]);

    let mut names = admitted();
    names.rename(&"x", "b")?;
    names.create("x")?;
    names.rename(&"x", "p")?;
    names.rename(&"b", "x")?;
    assert_eq!(sites(&names, ["x", "p"]), [Some('B'), Some('X')]);
    names.make_new(&"x")?;
    assert_eq!(sites(&names, ["x", "p"]), [None, Some('X')]);
    Ok(())
}

/// Edge: two files were declared new, the first when it was no document. The
/// second answer does not make the first file one.
#[test]
fn a_later_new_identity_respects_an_earlier_one() -> TestResult {
    let mut names = admitted();
    names.rename(&"x", "y")?;
    names.create("x")?;
    names.rename(&"y", "z")?;
    names.create("y")?;
    names.make_new(&"y")?;
    names.make_new(&"x")?;
    assert_eq!(sites(&names, ["x", "y", "z"]), [None, None, Some('X')]);
    Ok(())
}

/// Edge: the new document's own backup was moved over another document since.
/// It counts as new only until its replacement arrived, and keeps that site.
#[test]
fn a_backup_of_the_new_file_keeps_a_site_it_was_given_since() -> TestResult {
    let mut names = admitted();
    names.rename(&"x", "y")?;
    names.create("x")?;
    vim_writes(&mut names, "x", "x~")?;
    names.rename(&"x~", "b")?;
    assert_eq!(sites(&names, ["x", "b", "y"]), [Some('X'), Some('B'), None]);
    names.make_new(&"x")?;
    assert_eq!(sites(&names, ["x", "b", "y"]), [None, Some('B'), Some('X')]);
    Ok(())
}

/// Edge: a document that was removed by a move stays removed.
#[test]
fn a_new_identity_brings_back_no_document_that_was_replaced() -> TestResult {
    let mut names = admitted();
    names.rename(&"b", "p")?;
    names.create("b")?;
    names.remove(&"x")?;
    names.create("x")?;
    names.rename(&"x", "b")?;
    names.make_new(&"b")?;
    assert_eq!(sites(&names, ["b", "p"]), [None, None]);
    assert_eq!(names.derived_from(&"p"), Some(&'B'));
    Ok(())
}

/// Edge: the document was replaced once, then moved, then replaced again. Its
/// first file is gone, and the moved one gets the site back.
#[test]
fn the_oldest_file_that_is_still_there_gets_the_site_back() -> TestResult {
    let mut names = admitted();
    names.create("t")?;
    names.rename(&"t", "x")?;
    names.rename(&"x", "y")?;
    names.create("x")?;
    names.make_new(&"x")?;
    assert_eq!(sites(&names, ["x", "y"]), [None, Some('X')]);
    Ok(())
}

/// The answer is about one name. Another name the site left still calls it.
#[test]
fn a_new_identity_leaves_the_other_names_as_they_were() -> TestResult {
    let mut names = admitted();
    names.rename(&"x", "y")?;
    names.make_new(&"y")?;
    names.create("x")?;
    assert_eq!(sites(&names, ["x", "y"]), [Some('X'), None]);
    Ok(())
}

/// Edge: an admission in between settled who the document is, a rename as
/// much as a save. The original does not get it back.
#[test]
fn an_original_gets_nothing_back_after_an_admission() -> TestResult {
    let mut names = admitted();
    names.rename(&"x", "y")?;
    names.create("x")?;
    names.rename(&"x", "z")?;
    names.rename_admitted(&"z")?;
    names.make_new(&"z")?;
    assert_eq!(sites(&names, ["y", "z"]), [None, None]);
    Ok(())
}

/// Edge: the moved original is declared new. The replacement keeps the site,
/// and the original no longer counts as made from it.
#[test]
fn an_original_declared_new_is_not_derived_from_anything() -> TestResult {
    let mut names = admitted();
    names.rename(&"x", "y")?;
    names.create("x")?;
    names.make_new(&"y")?;
    assert_eq!(sites(&names, ["x", "y"]), [Some('X'), None]);
    assert_eq!(names.derived_from(&"y"), None);
    // It said it is not the document, so it does not get the site later.
    names.make_new(&"x")?;
    assert_eq!(sites(&names, ["x", "y"]), [None, None]);
    Ok(())
}

/// Edge: two sites left the name. The file declared new is neither, and the
/// next file there is neither too.
#[test]
fn a_name_declared_new_calls_back_no_site_at_all() -> TestResult {
    let mut names = admitted();
    names.rename(&"x", "t")?;
    names.rename(&"b", "x")?;
    names.rename(&"x", "q")?;
    names.create("x")?;
    names.make_new(&"x")?;
    names.remove(&"x")?;
    names.create("x")?;
    assert_eq!(sites(&names, ["x", "q", "t"]), [None, Some('B'), Some('X')]);
    Ok(())
}

/// The evidence has every change in order, and what the rule decided.
#[test]
fn the_events_name_every_change_in_order() -> TestResult {
    let mut names = admitted();
    names.create("t")?;
    names.rename(&"t", "x")?;
    names.save_admitted(&"x")?;
    names.rename(&"x", "y")?;
    names.rename_admitted(&"y")?;
    names.remove(&"y")?;
    names.removal_admitted(&'X')?;
    let site = 'X';
    assert_eq!(
        names.events(),
        [
            NameEvent::Created { name: "t" },
            NameEvent::Renamed {
                from: "t",
                to: "x",
                replaced: true,
            },
            NameEvent::SiteReturned {
                site,
                name: "x",
                from: None,
            },
            NameEvent::SaveAdmitted { site },
            NameEvent::Renamed {
                from: "x",
                to: "y",
                replaced: false,
            },
            NameEvent::RenameAdmitted {
                site,
                name: "y",
                ended: None,
            },
            NameEvent::Removed { name: "y" },
            NameEvent::RemovalAdmitted { site },
        ]
    );
    Ok(())
}

/// Edge: an admitted namespace has a name and a site once. A second mention
/// changes nothing.
#[test]
fn a_name_or_a_site_given_twice_counts_once() {
    let names = WorkspaceNames::new([("x", 'X'), ("x", 'B'), ("y", 'X')]);
    assert_eq!(sites(&names, ["x", "y"]), [Some('X'), None]);
    assert_eq!(names.file_at(&"y"), None);
}

/// Edge: there is nobody to give the site back to. The site is then removed
/// here, and not on some other file.
#[test]
fn a_file_declared_new_leaves_a_site_without_an_original_removed() -> TestResult {
    let mut replaced = admitted();
    vim_writes(&mut replaced, "x", "x~")?;
    replaced.remove(&"x~")?;
    let mut saved = admitted();
    vim_writes(&mut saved, "x", "x~")?;
    saved.save_admitted(&"x")?;
    for mut names in [admitted(), replaced, saved] {
        names.make_new(&"x")?;
        assert_eq!(sites(&names, ["x", "x~"]), [None, None]);
        names.removal_admitted(&'X')?;
    }
    Ok(())
}

/// A refused call changes nothing, and is not evidence of a change.
#[test]
fn a_refused_change_changes_nothing() {
    let mut names = admitted();
    assert_eq!(names.create("x"), Err(NameError::NameTaken));
    assert_eq!(names.rename(&"no", "x"), Err(NameError::NoSuchFile));
    assert_eq!(names.remove(&"no"), Err(NameError::NoSuchFile));
    assert_eq!(names.make_new(&"no"), Err(NameError::NoSuchFile));
    assert_eq!(names.rename(&"x", "x"), Ok(()));
    assert_eq!(sites(&names, ["x", "b"]), [Some('X'), Some('B')]);
    assert!(names.events().is_empty());
}

const NAMES: [&str; 4] = ["x", "b", "p", "q"];
/// How many different calls [`call`] makes.
const CALLS: usize = 4 * 9 + 2;

/// Makes the call numbered `number`. One that is refused is a call too.
fn call(names: &mut Names, number: usize) {
    let _ = match number {
        36 => names.removal_admitted(&'X'),
        37 => names.removal_admitted(&'B'),
        _ => {
            let name = NAMES[number / 9];
            match number % 9 {
                0 => names.create(name).map(|_| ()),
                1 => names.remove(&name),
                2 => names.save_admitted(&name),
                3 => names.rename_admitted(&name),
                4 => names.make_new(&name),
                to => names.rename(&name, NAMES[to - 5]),
            }
        }
    };
}

/// NS-01, and what the model's own bookkeeping needs.
fn assert_sound(names: &Names, calls: &[usize]) {
    let now = &names.now;
    for (name, file) in &now.names {
        assert_eq!(
            now.files.get(file).map(|f| f.name),
            Some(*name),
            "{calls:?}"
        );
        let held: Vec<_> = now
            .sites
            .iter()
            .filter(|(_, state)| state.file == Some(*file))
            .map(|(site, _)| *site)
            .collect();
        assert!(held.len() <= 1, "{name} is {held:?} after {calls:?}");
        // A file that is a document is not also derived from one.
        assert!(
            held.is_empty() || names.derived_from(name).is_none(),
            "{name} after {calls:?}"
        );
    }
    assert_eq!(now.names.len(), now.files.len(), "{calls:?}");
    let admitted: BTreeSet<_> = now.sites.values().map(|s| s.admitted_name).collect();
    assert_eq!(admitted.len(), now.sites.len(), "{calls:?}");
    for (site, state) in &now.sites {
        let on: Vec<_> = NAMES
            .iter()
            .filter(|name| names.site_at(name) == Some(site))
            .collect();
        assert!(on.len() <= 1, "{site} is on {on:?} after {calls:?}");
        // A site has a file that is there, or none.
        assert_eq!(on.is_empty(), state.file.is_none(), "{calls:?}");
        // It has not left the name it is at.
        assert!(
            on.iter().all(|name| !state.left.contains_key(**name)),
            "{calls:?}"
        );
    }
}

/// The next number of a fixed sequence (xorshift), so a failure repeats.
fn next(state: &mut u64) -> usize {
    *state ^= *state << 13;
    *state ^= *state >> 7;
    *state ^= *state << 17;
    usize::try_from(*state % CALLS as u64).unwrap_or(0)
}

/// Stress: a file is made anywhere and declared new. Every other name is what
/// it was before, and calls back what it did before.
///
/// When the site had returned to that name already, the answer is about those
/// files too, so what was there before is not what is wanted.
/// `the_original_gets_its_site_back_after_several_replacements` is about that.
#[test]
fn declaring_a_file_new_is_as_if_it_had_been_new_when_it_arrived() {
    let mut state = 0xD1B5_4A32_D192_ED03_u64;
    let mut compared = 0;
    for _ in 0..2_000 {
        let mut before = admitted();
        let mut calls = Vec::new();
        for _ in 0..12 {
            let number = next(&mut state);
            calls.push(number);
            call(&mut before, number);
            for new in NAMES {
                let mut after = before.clone();
                if after.create(new).is_err() {
                    continue;
                }
                let returned_before = after
                    .site_at(&new)
                    .and_then(|site| before.now.sites.get(site)?.returns.last())
                    .is_some_and(|last| last.name == new);
                if returned_before {
                    continue;
                }
                assert_eq!(after.make_new(&new), Ok(()));
                assert_sound(&after, &calls);
                assert_eq!(after.site_at(&new), None, "{new} after {calls:?}");
                for other in NAMES.into_iter().filter(|name| *name != new) {
                    assert_eq!(
                        after.site_at(&other),
                        before.site_at(&other),
                        "{other} when {new} is new after {calls:?}"
                    );
                    let (mut then, mut now) = (before.clone(), after.clone());
                    if then.create(other).is_ok() {
                        assert_eq!(now.create(other).map(|_| ()), Ok(()));
                        assert_eq!(
                            now.site_at(&other),
                            then.site_at(&other),
                            "a file made at {other} when {new} is new after {calls:?}"
                        );
                        compared += 1;
                    }
                }
            }
        }
    }
    assert!(compared > 10_000, "{compared}");
}

/// Stress: a file is made, moved about among others, and declared new only
/// then. The answer is what it would be had no site ever returned to it.
#[test]
fn a_file_declared_new_late_is_as_if_no_site_had_returned_to_it() {
    let mut state = 0xA076_1D64_78BD_642F_u64;
    let mut compared = 0;
    for _ in 0..20_000 {
        let mut late = admitted();
        let mut calls = Vec::new();
        for _ in 0..5 {
            calls.push(next(&mut state));
        }
        for number in &calls {
            call(&mut late, *number);
        }
        let new = NAMES[next(&mut state) % NAMES.len()];
        let mut never_returned = late.clone();
        never_returned
            .declared
            .insert(super::FileObject(late.now.next_file), usize::MAX);
        let Ok(file) = late.create(new) else { continue };
        assert_eq!(never_returned.create(new), Ok(file));
        for _ in 0..4 {
            let number = next(&mut state);
            // Program calls only: an admission would settle what the file is.
            if number < 36 && matches!(number % 9, 0 | 1 | 5..) {
                calls.push(number);
                call(&mut late, number);
                call(&mut never_returned, number);
            }
        }
        let Some(at) = NAMES
            .into_iter()
            .find(|name| late.file_at(name) == Some(file))
        else {
            continue;
        };
        // Then the answer is about several files, see above.
        let several = [&late, &never_returned].into_iter().any(|names| {
            names.now.sites.values().any(|site| {
                let returns = &site.returns;
                returns.iter().enumerate().any(|(index, back)| {
                    back.file == file && index > 0 && returns[index - 1].name == back.name
                })
            })
        });
        if several {
            continue;
        }
        assert_eq!(late.make_new(&at), Ok(()));
        assert_eq!(never_returned.make_new(&at), Ok(()));
        assert_sound(&late, &calls);
        assert_eq!(
            sites(&late, NAMES),
            sites(&never_returned, NAMES),
            "{new} made, then declared new at {at}: {calls:?}"
        );
        compared += 1;
    }
    assert!(compared > 2_000, "{compared}");
}

/// Stress: every sequence of three calls, and long generated ones. After each
/// call no site is on two files and no file is two documents. The test ending
/// is the evidence that the rule does.
#[test]
fn no_sequence_of_calls_leaves_one_site_on_two_files() {
    for first in 0..CALLS {
        for second in 0..CALLS {
            for third in 0..CALLS {
                let calls = [first, second, third];
                let mut names = admitted();
                for number in calls {
                    call(&mut names, number);
                }
                assert_sound(&names, &calls);
            }
        }
    }

    let mut state = 0x9E37_79B9_7F4A_7C15_u64;
    for _ in 0..2_000 {
        let mut names = admitted();
        let mut calls = Vec::new();
        for _ in 0..40 {
            let number = next(&mut state);
            calls.push(number);
            call(&mut names, number);
            assert_sound(&names, &calls);
        }
    }
}
