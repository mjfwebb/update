//! Desktop icons: one that an install adds is removed after it, unless the list has
//! `desktop_icons = true`. Installers have no common switch for it, so the desktop is compared
//! before and after.

use std::path::{Path, PathBuf};

/// The desktops to keep as they were, and how an icon goes from them.
#[derive(Clone)]
pub struct Desktop {
    pub folders: Vec<PathBuf>,
    pub remove: fn(&Path) -> std::io::Result<()>,
}

/// The shortcuts of each desktop that could be read. One that couldn't is left out: all its
/// icons would look new later.
pub struct Before(Vec<(PathBuf, Vec<PathBuf>)>);

impl Desktop {
    /// This user's desktop and the one all users share. An icon goes to the Recycle Bin, as one
    /// the user makes during an install looks the same as the installer's.
    pub fn of_this_pc() -> Desktop {
        Desktop { folders: crate::sys::desktops(), remove: crate::sys::recycle }
    }

    pub fn before(&self) -> Before {
        Before(self.folders.iter().filter_map(|d| Some((d.clone(), shortcuts(d).ok()?))).collect())
    }

    /// Removes the icons that are new since `before`. Returns a line about those that went and
    /// one about those that couldn't be removed.
    pub fn remove_new(&self, before: &Before) -> (Option<String>, Option<String>) {
        let (gone, stayed): (Vec<_>, Vec<_>) = new_icons(before).into_iter().partition(|f| (self.remove)(f).is_ok());
        let names =
            |v: &[PathBuf]| v.iter().map(|f| crate::term::sanitize(&f.file_stem().unwrap_or_default().to_string_lossy())).collect::<Vec<_>>().join(", ");
        (
            (!gone.is_empty()).then(|| format!("removed from the desktop: {} (desktop_icons = true in your list keeps new icons)", names(&gone))),
            (!stayed.is_empty()).then(|| format!("the install put {} on the desktop, and it couldn't be removed", names(&stayed))),
        )
    }
}

/// The icons there are now and weren't before. None when one that was there is gone: the new one
/// is then that icon under another name ("App 3.1" to "App 3.2"), which the user has kept.
fn new_icons(before: &Before) -> Vec<PathBuf> {
    let mut new = Vec::new();
    for (dir, had) in &before.0 {
        let Ok(now) = shortcuts(dir) else { return Vec::new() };
        if had.iter().any(|f| !now.contains(f)) {
            return Vec::new();
        }
        new.extend(now.into_iter().filter(|f| !had.contains(f)));
    }
    new.sort();
    new
}

/// An error when any entry can't be read, so the list is never a part of what is there.
fn shortcuts(dir: &Path) -> std::io::Result<Vec<PathBuf>> {
    let mut found = Vec::new();
    for e in std::fs::read_dir(dir)? {
        let e = e?;
        // Never a folder, whatever its name: it would go with all it holds.
        if e.file_type()?.is_file() && e.path().extension().is_some_and(|x| x.eq_ignore_ascii_case("lnk")) {
            found.push(e.path());
        }
    }
    Ok(found)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Two desktops with the icon "Mine" on the first.
    fn desktops(tag: &str) -> (crate::sys::TempDir, Desktop) {
        let t = crate::sys::TempDir::new(tag).unwrap();
        let folders = vec![t.join("user"), t.join("public")];
        folders.iter().for_each(|f| std::fs::create_dir(f).unwrap());
        std::fs::write(folders[0].join("Mine.lnk"), "").unwrap();
        (t, Desktop { folders, remove: |f| std::fs::remove_file(f) })
    }

    fn left(d: &Desktop) -> Vec<String> {
        let mut v: Vec<String> =
            d.folders.iter().flat_map(|f| std::fs::read_dir(f).unwrap()).map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
        v.sort();
        v
    }

    #[test]
    fn only_shortcuts_that_are_new_go_from_both_desktops() {
        let (_t, d) = desktops("desktop-new");
        let before = d.before();
        std::fs::write(d.folders[0].join("App.LNK"), "").unwrap();
        std::fs::write(d.folders[0].join("notes.txt"), "").unwrap();
        std::fs::create_dir(d.folders[0].join("Folder.lnk")).unwrap();
        std::fs::write(d.folders[1].join("Shared.lnk"), "").unwrap();
        // An update that writes an icon again leaves it where the user has it.
        std::fs::write(d.folders[0].join("Mine.lnk"), "again").unwrap();
        let (gone, stayed) = d.remove_new(&before);
        assert!(gone.unwrap().starts_with("removed from the desktop: Shared, App ("));
        assert_eq!(stayed, None);
        assert_eq!(left(&d), ["Folder.lnk", "Mine.lnk", "notes.txt"]);
        assert_eq!(d.remove_new(&before), (None, None));
    }

    #[test]
    fn an_icon_that_takes_the_place_of_another_stays() {
        let (_t, d) = desktops("desktop-renamed");
        let before = d.before();
        std::fs::remove_file(d.folders[0].join("Mine.lnk")).unwrap();
        std::fs::write(d.folders[1].join("Mine 2.lnk"), "").unwrap();
        assert_eq!(d.remove_new(&before), (None, None));
        assert_eq!(left(&d), ["Mine 2.lnk"]);
    }

    #[test]
    fn a_desktop_that_couldnt_be_read_before_loses_nothing() {
        let (t, mut d) = desktops("desktop-unread");
        let late = t.join("late");
        d.folders.push(late.clone());
        let before = d.before();
        std::fs::create_dir(&late).unwrap();
        std::fs::write(late.join("Old.lnk"), "").unwrap();
        assert_eq!(d.remove_new(&before), (None, None));
        assert_eq!(left(&d), ["Mine.lnk", "Old.lnk"]);
    }

    #[test]
    fn an_icon_that_cant_be_removed_is_named() {
        let (_t, mut d) = desktops("desktop-stuck");
        d.remove = |_| Err(std::io::ErrorKind::PermissionDenied.into());
        let before = d.before();
        std::fs::write(d.folders[1].join("App.lnk"), "").unwrap();
        let (gone, stayed) = d.remove_new(&before);
        assert_eq!(gone, None);
        assert_eq!(stayed.unwrap(), "the install put App on the desktop, and it couldn't be removed");
    }

    #[test]
    #[ignore = "puts a file in the Recycle Bin"]
    fn a_recycled_file_is_gone_and_a_missing_one_is_an_error() {
        let t = crate::sys::TempDir::new("desktop-recycle").unwrap();
        let f = t.join("update-test.lnk");
        std::fs::write(&f, "").unwrap();
        crate::sys::recycle(&f).unwrap();
        assert!(!f.exists());
        assert!(crate::sys::recycle(&f).is_err());
    }

    #[test]
    fn this_pc_has_a_desktop() {
        assert!(crate::sys::desktops().iter().any(|d| d.is_dir()));
    }
}
