//! A program installed more than once under one winget id: what to say about it, what the menu's
//! u key and `update --clean-up` can do, and doing it.
//!
//! Copies in folders of their own are told apart by version, so the old one goes alone. Copies
//! that share a folder (7-Zip's MSI over its .exe setup) are one program with several entries in
//! Windows' list: removing one entry deletes the files of all, so all go and it is installed once.

use crate::winget::Package;
use crate::{step, sys};
use anyhow::{Result, bail};
use serde::{Deserialize, Serialize};
use std::path::Path;
use std::time::Duration;

/// What a check says about a program with several copies.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase", default)]
pub struct Copies {
    /// "Audacity 3.0.2 is also installed, in a folder of its own".
    pub text: String,
    /// The list has `copies = "keep"`: no warning, but the u key still offers the choices.
    pub quiet: bool,
    pub choices: Vec<Choice>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct Choice {
    /// "Remove 3.0.2".
    pub text: String,
    /// What it does, in a sentence.
    pub detail: String,
    pub removal: Removal,
    /// What update would do: it leaves the newest copy alone in its place.
    pub fix: bool,
    /// The menu asks for a y first, as it removes something that isn't put back.
    pub ask: bool,
}

/// What an uninstall removes when there are several copies.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Removal {
    /// Every entry, and then one install, of this version.
    CleanUp {
        version: String,
    },
    /// The copy of one version; `left` is the newest that stays. `repair` installs that one
    /// over itself after: the two can share shortcuts and file types, which the uninstaller of one
    /// takes from both.
    One {
        version: String,
        left: String,
        repair: Option<Repair>,
    },
    All,
}

impl Removal {
    /// Whether the program is there after it.
    pub fn leaves_one(&self) -> bool {
        *self != Removal::All
    }

    /// Whether it installs, and so can change what an install changes.
    pub fn installs(&self) -> bool {
        matches!(self, Removal::CleanUp { .. } | Removal::One { repair: Some(_), .. })
    }
}

impl Copies {
    pub fn fix(&self) -> Option<&Choice> {
        self.choices.iter().find(|c| c.fix)
    }

    pub fn sanitized(mut self) -> Copies {
        let s = crate::term::sanitize;
        self.text = s(&self.text);
        for c in &mut self.choices {
            (c.text, c.detail) = (s(&c.text), s(&c.detail));
        }
        self
    }
}

/// The install that puts a copy back over itself: the same version, kind of setup, architecture
/// and scope, or it would be another copy.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Repair {
    /// As winget names it.
    pub version: String,
    /// What `winget install` needs to pick that one.
    pub args: Vec<String>,
}

/// One copy: a row of `winget list`, and the folder it is in.
#[derive(Debug, Clone, PartialEq)]
pub struct Copy {
    pub name: String,
    pub version: String,
    /// None when Windows doesn't say, or says several.
    pub folder: Option<String>,
    /// Its entry's place in the registry, and whether it is this user's alone. None when no one
    /// entry fits.
    pub entry: Option<(String, bool)>,
}

/// The copies of `id` in winget's table, or none when there are fewer than two.
pub fn of(rows: &[Package], id: &str) -> Vec<Copy> {
    if rows.iter().filter(|p| p.id.eq_ignore_ascii_case(id)).count() < 2 { Vec::new() } else { installed(rows, id) }
}

/// Every install of `id` in winget's table, a single one too.
pub fn installed(rows: &[Package], id: &str) -> Vec<Copy> {
    let mine: Vec<&Package> = rows.iter().filter(|p| p.id.eq_ignore_ascii_case(id)).collect();
    if mine.is_empty() {
        return Vec::new();
    }
    located(&mine, &sys::uninstall_entries(true, true), &sys::entry_folder)
}

/// Each row with its entry in Windows' list. A row that no entry or several entries fit, or two
/// rows that fit one entry, get none, and no folder.
fn located(mine: &[&Package], entries: &[sys::UninstallEntry], folder: &dyn Fn(&sys::UninstallEntry) -> Option<String>) -> Vec<Copy> {
    let found: Vec<Option<usize>> = mine.iter().map(|p| entry_of(p, entries)).collect();
    let copy = |(p, i): (&&Package, &Option<usize>)| {
        let e = i.filter(|_| found.iter().filter(|f| *f == i).count() == 1).map(|i| &entries[i]);
        Copy { name: p.name.clone(), version: p.version.clone(), folder: e.and_then(folder), entry: e.map(|e| (e.place.clone(), e.user)) }
    };
    mine.iter().zip(&found).map(copy).collect()
}

/// Whether an entry has the name winget shows, which it cuts with … when long.
fn fits(shown: &str, entry: &sys::UninstallEntry) -> bool {
    let name = crate::term::sanitize(entry.name.trim());
    shown.strip_suffix('…').map_or(name == shown, |start| name.starts_with(start.trim_end()))
}

/// Whether Windows still lists one of the copies.
pub fn any_listed(copies: &[Copy], entries: &[sys::UninstallEntry]) -> bool {
    copies.iter().filter_map(|c| c.entry.as_ref()).any(|(place, _)| entries.iter().any(|e| e.place == *place))
}

/// The entry with the row's name, and with its version when several have that name.
fn entry_of(p: &Package, entries: &[sys::UninstallEntry]) -> Option<usize> {
    let named: Vec<usize> = (0..entries.len()).filter(|&i| fits(&p.name, &entries[i])).collect();
    if let [i] = named[..] {
        return Some(i);
    }
    let same: Vec<usize> = named.into_iter().filter(|&i| entries[i].version.trim() == p.version).collect();
    if let [i] = same[..] { Some(i) } else { None }
}

/// A plain dotted version as its numbers, without the zeros at its end: "26.06" and
/// "26.06.00.0" are one version, and winget's --version may take either for the other.
fn numbers(v: &str) -> Option<Vec<u64>> {
    let mut n = v.split('.').map(|p| p.parse().ok()).collect::<Option<Vec<u64>>>()?;
    while n.last() == Some(&0) {
        n.pop();
    }
    Some(n)
}

/// How two copies' folders lie to one another.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Lie {
    Same,
    Apart,
    /// Not known, or one inside the other: removing one copy may or may not harm the other.
    Unclear,
}

fn lie(a: &Copy, b: &Copy) -> Lie {
    let slashed = |c: &Copy| c.folder.as_ref().map(|f| format!("{}\\", sys::normalize(Path::new(f))));
    match (slashed(a), slashed(b)) {
        (Some(x), Some(y)) if x == y => Lie::Same,
        (Some(x), Some(y)) if !x.starts_with(&y) && !y.starts_with(&x) => Lie::Apart,
        _ => Lie::Unclear,
    }
}

/// The words all the names start with, without a version or what follows it: "7-Zip" of
/// "7-Zip 26.06 (x64)" and "7-Zip 26.06 (x64 edition)".
fn common_name(copies: &[Copy], id: &str) -> String {
    let mut words: Vec<&str> = copies[0].name.split_whitespace().collect();
    for c in &copies[1..] {
        let same = words.iter().zip(c.name.split_whitespace()).take_while(|(a, b)| **a == *b).count();
        words.truncate(same);
    }
    let version = |w: &&str| w.starts_with(|c: char| c.is_ascii_digit() || c == '(');
    let end = words.iter().skip(1).position(version).map_or(words.len(), |i| i + 1);
    words.truncate(end);
    if words.is_empty() { id.to_string() } else { words.join(" ") }
}

/// What to say and offer about two or more copies. `latest` is what an install would bring, and
/// `repair` gives the repair of a copy: it is asked only when one would be offered.
pub fn plan(mut copies: Vec<Copy>, id: &str, latest: &str, repair: &dyn Fn(&Copy) -> Option<Repair>) -> Option<Copies> {
    if copies.len() < 2 {
        return None;
    }
    let name = common_name(&copies, id);
    let (times, both) = if copies.len() == 2 { ("twice".to_string(), "both") } else { (format!("{} times", copies.len()), "all") };
    let all = Choice {
        text: format!("Uninstall {name} completely"),
        detail: format!("Uninstalls {both} copies and installs nothing."),
        removal: Removal::All,
        fix: false,
        ask: true,
    };
    let made = |text: String, choices: Vec<Choice>| Some(Copies { text, quiet: false, choices });

    let pairs: Vec<(usize, usize)> = (0..copies.len()).flat_map(|i| (i + 1..copies.len()).map(move |j| (i, j))).collect();
    let have = copies.iter().map(|c| c.version.as_str()).collect::<Vec<_>>().join(", ");
    let lies: Vec<Lie> = pairs.iter().map(|&(i, j)| lie(&copies[i], &copies[j])).collect();
    if !lies.iter().all(|l| *l == lies[0]) || lies[0] == Lie::Unclear {
        return made(format!("{name} is installed {times} ({have}), and update can't tell which copies share files"), vec![all]);
    }
    if lies[0] == Lie::Same {
        let fix = Choice {
            text: format!("Clean up: uninstall {both}, then install {} once", shortest(latest, &copies)),
            detail: format!("The copies share their files, so removing one would break the other. {name} is gone until the install at the end."),
            removal: Removal::CleanUp { version: latest.to_string() },
            fix: true,
            ask: false,
        };
        return made(format!("{name} is installed {times} in the same folder"), vec![fix, all]);
    }
    let numbered: Option<Vec<Vec<u64>>> = copies.iter().map(|c| numbers(&c.version)).collect();
    if numbered.is_none_or(|n| pairs.iter().any(|&(i, j)| n[i] == n[j])) {
        return made(format!("{name} is installed {times} ({have}), and winget can't tell the copies apart by version"), vec![all]);
    }
    let shown = |c: &Copy| c.folder.clone().unwrap_or_default();
    // Oldest first, as the one to remove is.
    copies.sort_by_key(|c| numbers(&c.version));
    let newest = copies.len() - 1;
    let mut choices: Vec<Choice> = (0..copies.len())
        .map(|i| {
            let left = if i == newest { &copies[newest - 1] } else { &copies[newest] };
            let (gone, stays) = (&copies[i].version, &left.version);
            // Of three or more, which to keep is for the user to say.
            let fix = i == 0 && copies.len() == 2;
            let repair = if fix { repair(left) } else { None };
            let (text, after) = match &repair {
                Some(_) => (
                    format!("Remove {gone}, then repair {stays}"),
                    "is then installed over itself, as the two can share shortcuts and file types, which go with the first",
                ),
                None => (format!("Remove {gone}"), "stays, but shortcuts and file types that the copies share can go, and update doesn't put them back"),
            };
            Choice {
                text,
                detail: format!("Uninstalls the copy in {}. {stays}, in {}, {after}.", shown(&copies[i]), shown(left)),
                fix,
                ask: repair.is_none(),
                removal: Removal::One { version: gone.clone(), left: stays.clone(), repair },
            }
        })
        .collect();
    choices.push(all);
    let older: Vec<&str> = copies[..newest].iter().map(|c| c.version.as_str()).collect();
    let is = if older.len() == 1 { "is also installed, in a folder of its own" } else { "are also installed, in folders of their own" };
    made(format!("{name} {} {is}", older.join(", ")), choices)
}

/// `latest` as people write it: of entries that name that version in several ways
/// ("26.06.00.0" and "26.06"), the shortest.
fn shortest(latest: &str, copies: &[Copy]) -> String {
    let n = numbers(latest);
    let same = copies.iter().map(|c| c.version.as_str()).filter(|v| n.is_some() && numbers(v) == n);
    same.chain([latest]).min_by_key(|v| v.len()).unwrap_or(latest).to_string()
}

/// What a removal does to this PC; tests pass their own.
pub trait Pc {
    /// The copies there are now; none when there are fewer than two.
    fn copies(&self) -> Result<Vec<Copy>>;
    /// How many entries winget lists now, a single one included.
    fn count(&self) -> Result<usize>;
    /// The repair of a copy, or None when none is sure to be of that very copy.
    fn repair(&self, copy: &Copy) -> Option<Repair>;
    /// Fails when the program couldn't be installed again as it is, at version `latest`.
    fn ready(&self, copies: &[Copy], latest: &str) -> Result<()>;
    /// The copy of one version, or every copy.
    fn uninstall(&self, version: Option<&str>) -> Result<()>;
    /// Waits for uninstallers that go on after they returned.
    fn settle(&self, gone: &[Copy]);
    /// Whether the files are all as they were at `ready`.
    fn intact(&self, copies: &[Copy]) -> bool;
    /// `over`: an entry may still be listed, and the files are put back all the same.
    fn install(&self, over: bool) -> Result<()>;
    fn install_over(&self, repair: &Repair) -> Result<()>;
    /// The files in these folders that Windows deletes at its next start.
    fn doomed(&self, folders: &[String]) -> Vec<String>;
    /// Whether Windows still lists one of these.
    fn listed(&self, copies: &[Copy]) -> bool;
    /// Whether the one copy there is now is in this folder.
    fn is_in(&self, folder: &str) -> bool;
    /// The Start menu's shortcuts to programs in this folder.
    fn shortcuts(&self, folder: &str) -> Vec<String>;
}

/// Does `removal`, if a check made now would offer the very same: `latest` is the version that
/// check would name.
pub fn remove(pc: &dyn Pc, id: &str, removal: &Removal, latest: &str) -> Result<()> {
    let copies = pc.copies()?;
    if !plan(copies.clone(), id, latest, &|c| pc.repair(c)).is_some_and(|p| p.choices.iter().any(|c| c.removal == *removal)) {
        bail!("what can be done about the copies changed since you picked this (a copy, or what winget offers), so nothing was removed. Check again");
    }
    match removal {
        Removal::All => {
            let failed = pc.uninstall(None).err();
            pc.settle(&copies);
            match pc.count()? {
                0 => Ok(()),
                n => bail!("{n} of {} copies are still listed{}", copies.len(), because(&failed)),
            }
        }
        Removal::One { version, left, repair } => {
            let (gone, rest): (Vec<Copy>, Vec<Copy>) = copies.into_iter().partition(|c| c.version == *version);
            let shortcuts = |pc: &dyn Pc| rest.iter().filter_map(|c| c.folder.as_ref()).flat_map(|f| pc.shortcuts(f)).collect::<Vec<_>>();
            let before = shortcuts(pc);
            let failed = pc.uninstall(Some(version)).err();
            pc.settle(&gone);
            if pc.listed(&gone) {
                bail!("{version} is still listed{}", because(&failed));
            }
            if let Some(r) = repair
                && let Err(e) = pc.install_over(r)
            {
                bail!("{version} was removed, but {left} couldn't be repaired after it, so its shortcuts and file types may be gone: {}", step::reason(&e));
            }
            if let Some(c) = rest.iter().find(|c| !pc.listed(std::slice::from_ref(c))) {
                bail!("{version} was removed, but {} is no longer listed either", c.version);
            }
            let n = pc.count()?;
            if n != rest.len() {
                bail!("{version} was removed, but winget now lists the program {n} times, not {}", rest.len());
            }
            if let [Copy { folder: Some(f), .. }] = &rest[..]
                && !pc.is_in(f)
            {
                bail!("{version} was removed, but {left} is no longer in {f}");
            }
            let now = shortcuts(pc);
            let lost: Vec<String> = before.into_iter().filter(|s| !now.contains(s)).collect();
            if !lost.is_empty() {
                bail!("{version} was removed, and with it a Start menu shortcut of {left}: {}", lost.join(", "));
            }
            Ok(())
        }
        Removal::CleanUp { version } => clean_up(pc, &copies, version),
    }
}

/// After the uninstall of a program's only copy, waits until winget no longer lists it: a check
/// made while the uninstaller is still at work would keep the program in the cached list. `look`
/// gives the copies winget lists now, `listed` whether Windows lists one of them, and `pause`
/// waits, or says false when the time is up.
pub fn wait_gone(look: &dyn Fn() -> Result<Vec<Copy>>, listed: &dyn Fn(&[Copy]) -> bool, pause: &dyn Fn(Duration) -> bool) -> Result<()> {
    let mut failed = false;
    loop {
        let left = match look() {
            Ok(left) if left.is_empty() => return Ok(()),
            Ok(left) => left,
            // The uninstall itself went well, so a list that can't be read fails nothing: not the
            // second time, and not when the first took all the time there was.
            Err(_) if failed => return Ok(()),
            Err(_) => Vec::new(),
        };
        failed = left.is_empty();
        // Windows' list costs far less to read than winget's, so winget is asked again when the
        // entry is gone, or after a while when no entry is known.
        let entry = listed(&left);
        loop {
            if !pause(if entry { Duration::from_millis(500) } else { Duration::from_secs(3) }) {
                if failed {
                    return Ok(());
                }
                bail!("it is still listed, though the uninstaller said it worked. It may need a restart, or still be at work");
            }
            if !entry || !listed(&left) {
                break;
            }
        }
    }
}

/// ": <reason>" of what failed, or that nothing said so.
fn because(failed: &Option<anyhow::Error>) -> String {
    failed.as_ref().map_or(", though the uninstaller said it worked".into(), |e| format!(": {}", step::reason(e)))
}

fn clean_up(pc: &dyn Pc, copies: &[Copy], latest: &str) -> Result<()> {
    pc.ready(copies, latest)?;
    let failed = pc.uninstall(None).err();
    // Before anything is counted: an uninstaller can have returned and still be at work.
    pc.settle(copies);
    let listed = pc.count().unwrap_or(copies.len());
    if let Some(e) = &failed
        && listed >= copies.len()
        && pc.intact(copies)
    {
        bail!("{}. Nothing was removed", step::reason(e).trim_end_matches('.'));
    }
    // From here shared files may be gone, so the install runs whatever happened: it is what makes
    // the program work again.
    if let Err(e) = pc.install(listed > 0) {
        let what = if listed > 0 { "a copy was uninstalled, and with it files of the other" } else { "it was uninstalled" };
        bail!("{what}, but installing it again failed: {}", step::reason(&e));
    }
    // All in one folder, or no clean-up is offered.
    let folders: Vec<String> = copies.iter().filter_map(|c| c.folder.clone()).take(1).collect();
    let doomed = pc.doomed(&folders);
    if !doomed.is_empty() {
        bail!(
            "it was installed again, but Windows deletes {} at its next start. Restart, then put that back by picking its version with v in the menu",
            doomed.join(", ")
        );
    }
    match (pc.count()?, failed) {
        (1, _) => match folders.iter().find(|f| !pc.is_in(f)) {
            Some(f) => {
                bail!("it was installed again, but not in {f}, where it was. Shortcuts, PATH entries and file types that pointed there need setting again")
            }
            None => Ok(()),
        },
        (0, _) => bail!("the install ended well, but winget doesn't list the program"),
        (n, failed) => bail!("it was installed again, but is still listed {n} times{}", because(&failed)),
    }
}

/// Whether two versions are one, however many zeros end them.
pub fn same_version(a: &str, b: &str) -> bool {
    a == b || numbers(a).is_some_and(|n| numbers(b) == Some(n))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::{Cell, RefCell};

    fn copy(name: &str, version: &str, folder: &str) -> Copy {
        Copy { name: name.into(), version: version.into(), folder: (!folder.is_empty()).then(|| folder.to_string()), entry: None }
    }
    /// The plan when winget can install these versions.
    fn planned(copies: Vec<Copy>, id: &str, latest: &str, offered: &[&str]) -> Option<Copies> {
        plan(copies, id, latest, &|c| offered.contains(&c.version.as_str()).then(|| again(&c.version)))
    }
    /// As 7-Zip 26.06 is listed when its MSI is installed over its .exe setup.
    fn seven() -> Vec<Copy> {
        vec![copy("7-Zip 26.06 (x64 edition)", "26.06.00.0", r"C:\Program Files\7-Zip"), copy("7-Zip 26.06 (x64)", "26.06", r"c:\program files\7-zip\")]
    }
    fn clean() -> Removal {
        Removal::CleanUp { version: "26.06.00.0".into() }
    }
    fn again(version: &str) -> Repair {
        Repair { version: version.into(), args: vec!["--version".into(), version.into()] }
    }
    fn one(version: &str, left: &str, repair: Option<&str>) -> Removal {
        Removal::One { version: version.into(), left: left.into(), repair: repair.map(again) }
    }
    fn audacity() -> Vec<Copy> {
        vec![copy("Audacity 3.7.8 (64-bit)", "3.7.8", r"C:\Program Files\Audacity"), copy("Audacity 3.0.2", "3.0.2", r"C:\Program Files (x86)\Audacity")]
    }

    #[test]
    fn copies_in_one_folder_are_cleaned_up_together() {
        let p = planned(seven(), "7zip.7zip", "26.06.00.0", &[]).unwrap();
        assert_eq!(p.text, "7-Zip is installed twice in the same folder");
        assert_eq!(p.fix().unwrap().text, "Clean up: uninstall both, then install 26.06 once");
        let all: Vec<_> = p.choices.iter().map(|c| (c.removal.clone(), c.fix)).collect();
        assert_eq!(all, [(clean(), true), (Removal::All, false)], "no choice removes one of them");
    }

    #[test]
    fn copies_in_folders_of_their_own_go_one_by_one_the_old_one_first() {
        let p = planned(audacity(), "Audacity.Audacity", "4.0", &["3.0.2", "3.7.8"]).unwrap();
        assert_eq!(p.text, "Audacity 3.0.2 is also installed, in a folder of its own");
        let fix = p.fix().unwrap();
        assert_eq!(fix.removal, one("3.0.2", "3.7.8", Some("3.7.8")));
        assert!(!fix.ask && fix.text == "Remove 3.0.2, then repair 3.7.8", "{fix:?}");
        assert!(fix.detail.contains(r"C:\Program Files (x86)\Audacity."), "{}", fix.detail);
        assert_eq!(p.choices[1].removal, one("3.7.8", "3.0.2", None));
        assert!(p.choices[1].ask);
        // What the two share can't be put back, so it says so and asks.
        let p = planned(audacity(), "Audacity.Audacity", "4.0", &[]).unwrap();
        let fix = p.fix().unwrap();
        assert!(fix.ask && fix.detail.contains("doesn't put them back") && fix.text == "Remove 3.0.2", "{fix:?}");
        assert_eq!(p.choices.iter().filter(|c| c.fix).count(), 1);
        // By number, not by text.
        let p = planned(vec![copy("A", "1.10", r"C:\a"), copy("A", "1.9", r"C:\b")], "a.a", "", &[]).unwrap();
        assert_eq!(p.fix().unwrap().text, "Remove 1.9");
    }

    #[test]
    fn copies_that_cant_be_told_apart_offer_no_fix() {
        let none = |c: Vec<Copy>, why: &str| {
            let p = planned(c, "x.x", "1", &["1", "2"]).unwrap();
            assert!(p.fix().is_none() && p.text.contains(why), "{p:?}");
            assert_eq!(p.choices.iter().map(|c| c.removal.clone()).collect::<Vec<_>>(), [Removal::All]);
        };
        none(vec![copy("A", "1", r"C:\a"), copy("A", "2", "")], "can't tell which copies share");
        // One inside the other, as a vendor's folder that holds each of its programs.
        none(vec![copy("A", "1", r"C:\Vendor"), copy("A", "2", r"C:\Vendor\2")], "can't tell which copies share");
        for (a, b) in [("26.06", "26.06.00.0"), ("1.0", "1.0"), ("Unknown", "1.0"), ("< 3.2", "3.1")] {
            none(vec![copy("A", a, r"C:\a"), copy("A", b, r"C:\b")], "can't tell the copies apart");
        }
        assert!(planned(vec![copy("A", "1", "")], "x", "1", &[]).is_none());
        // A folder whose name starts like another's is not inside it.
        assert_eq!(lie(&copy("A", "1", r"C:\App"), &copy("A", "2", r"C:\App 2")), Lie::Apart);
    }

    #[test]
    fn a_row_finds_its_entry_by_name_then_version() {
        let row = |name: &str, version: &str| Package { id: "a.a".into(), name: name.into(), version: version.into(), ..Default::default() };
        let entry = |key: &str, name: &str, version: &str, folder: Option<&str>| sys::UninstallEntry {
            key: key.into(),
            place: format!("list/{key}"),
            user: key == "one",
            name: name.into(),
            version: version.into(),
            folder: folder.map(str::to_string),
            msi: folder.is_none(),
        };
        let msi = |e: &sys::UninstallEntry| Some(e.folder.clone().unwrap_or(format!("msi {}", e.key)));
        let firsts = |rows: &[&Package], e: &[sys::UninstallEntry]| -> Vec<String> {
            located(rows, e, &msi).into_iter().map(|c| c.folder.unwrap_or_default()).collect()
        };
        let e = [entry("one", "Tool 1 (long name)", "1", Some("one's")), entry("{two}", "Tool 2", "2.0.0", None)];
        assert_eq!(firsts(&[&row("Tool 1 (lo…", "1"), &row("Tool 2", "2")], &e), ["one's", "msi {two}"]);
        // A version winget maps to another one still has its entry, by which it is waited for.
        let got = located(&[&row("Tool 1 (lo…", "1"), &row("Tool 2", "2")], &e, &msi);
        assert_eq!(got[0].entry, Some(("list/one".into(), true)));
        assert!(any_listed(&got[1..], &e) && !any_listed(&got[1..], &e[..1]));
        // One name twice: the version decides, and two rows never take one entry.
        let e = [entry("x", "Tool", "1", Some("x's")), entry("y", "Tool", "2", Some("y's"))];
        assert_eq!(firsts(&[&row("Tool", "2"), &row("Tool", "1")], &e), ["y's", "x's"]);
        assert_eq!(firsts(&[&row("Tool", "2"), &row("Tool", "2")], &e), ["", ""]);
    }

    /// A PC that notes what is done to it.
    #[derive(Default)]
    struct FakePc {
        copies: Vec<Copy>,
        not_ready: bool,
        files_changed: bool,
        uninstall_fails: bool,
        install_fails: bool,
        doomed: Vec<String>,
        moved: bool,
        /// The versions whose entry stays in Windows' list.
        stay: Vec<&'static str>,
        /// The entries winget lists, at each time they are counted.
        counts: RefCell<Vec<usize>>,
        did: RefCell<Vec<String>>,
        settled: Cell<usize>,
        /// The Start menu's shortcuts before the uninstall, after it, and after a repair.
        shortcuts: [Vec<&'static str>; 3],
        offered: Vec<&'static str>,
    }
    impl Pc for FakePc {
        fn copies(&self) -> Result<Vec<Copy>> {
            Ok(self.copies.clone())
        }
        fn count(&self) -> Result<usize> {
            Ok(self.counts.borrow_mut().remove(0))
        }
        fn repair(&self, copy: &Copy) -> Option<Repair> {
            assert!(self.did.borrow().is_empty(), "looked at after something was removed");
            self.offered.contains(&copy.version.as_str()).then(|| again(&copy.version))
        }
        fn ready(&self, copies: &[Copy], version: &str) -> Result<()> {
            assert!(self.did.borrow().is_empty(), "looked at after something was removed");
            assert_eq!((copies.len(), version), (2, "26.06.00.0"));
            if self.not_ready { bail!("no installer") } else { Ok(()) }
        }
        fn uninstall(&self, version: Option<&str>) -> Result<()> {
            self.did.borrow_mut().push(format!("uninstall {}", version.unwrap_or("all")));
            if self.uninstall_fails { bail!("exit code 5") } else { Ok(()) }
        }
        fn settle(&self, gone: &[Copy]) {
            self.settled.set(gone.len());
        }
        fn intact(&self, _: &[Copy]) -> bool {
            assert!(self.settled.get() > 0, "looked at before the uninstaller ended");
            !self.files_changed
        }
        fn install_over(&self, repair: &Repair) -> Result<()> {
            self.did.borrow_mut().push(format!("repair {}", repair.version));
            if self.install_fails { bail!("no network") } else { Ok(()) }
        }
        fn install(&self, over: bool) -> Result<()> {
            self.did.borrow_mut().push(if over { "install over" } else { "install" }.into());
            if self.install_fails { bail!("no network") } else { Ok(()) }
        }
        fn doomed(&self, _: &[String]) -> Vec<String> {
            self.doomed.clone()
        }
        fn listed(&self, copies: &[Copy]) -> bool {
            assert!(self.settled.get() > 0, "looked at before the uninstaller ended");
            copies.iter().any(|c| self.stay.contains(&c.version.as_str()))
        }
        fn shortcuts(&self, folder: &str) -> Vec<String> {
            assert_eq!(folder, r"C:\Program Files\Audacity");
            self.shortcuts[self.did.borrow().len()].iter().map(|s| s.to_string()).collect()
        }
        fn is_in(&self, folder: &str) -> bool {
            let of = if self.copies[0].name.starts_with('7') { r"C:\Program Files\7-Zip" } else { r"C:\Program Files\Audacity" };
            assert_eq!(folder, of);
            !self.moved
        }
    }
    fn run(pc: &FakePc, r: &Removal) -> (Vec<String>, String) {
        let out = remove(pc, "x.x", r, "26.06.00.0");
        (pc.did.borrow().clone(), out.err().map(|e| e.to_string()).unwrap_or_default())
    }
    fn pc(copies: Vec<Copy>, counts: &[usize]) -> FakePc {
        FakePc { copies, counts: RefCell::new(counts.to_vec()), ..Default::default() }
    }

    #[test]
    fn a_clean_up_uninstalls_all_and_installs_once() {
        let p = pc(seven(), &[0, 1]);
        assert_eq!(run(&p, &clean()), (vec!["uninstall all".into(), "install".into()], String::new()));
        assert_eq!(p.settled.get(), 2);
        // An uninstaller that says it worked and leaves its entry: the shared files went with the
        // other, so they are put back over it, and never taken for being there.
        let (did, e) = run(&pc(seven(), &[1, 2]), &clean());
        assert_eq!(did, ["uninstall all", "install over"]);
        assert!(e.contains("still listed 2 times"), "{e}");
    }

    #[test]
    fn a_clean_up_that_cant_install_again_removes_nothing() {
        let (did, e) = run(&FakePc { not_ready: true, ..pc(seven(), &[]) }, &clean());
        assert!(did.is_empty() && e == "no installer", "{did:?} {e}");
    }

    #[test]
    fn a_clean_up_that_removed_something_always_installs() {
        let failing = |counts: &[usize]| FakePc { uninstall_fails: true, ..pc(seven(), counts) };
        // Nothing went: the program is left alone.
        let (did, e) = run(&failing(&[2]), &clean());
        assert_eq!(did, ["uninstall all"]);
        assert!(e.ends_with("Nothing was removed"), "{e}");
        // Both are still listed, but files went.
        let (did, _) = run(&FakePc { files_changed: true, ..failing(&[2, 2]) }, &clean());
        assert_eq!(did, ["uninstall all", "install over"]);
        // One went, and the shared files with it.
        let (did, e) = run(&failing(&[1, 2]), &clean());
        assert_eq!(did, ["uninstall all", "install over"]);
        assert!(e.ends_with("still listed 2 times: exit code 5"), "{e}");
        // Both went, whatever the exit code said (an MSI that wants a restart).
        assert_eq!(run(&failing(&[0, 1]), &clean()), (vec!["uninstall all".into(), "install".into()], String::new()));
        let (_, e) = run(&FakePc { install_fails: true, ..pc(seven(), &[0]) }, &clean());
        assert!(e.contains("installing it again failed") && e.ends_with("no network"), "{e}");
        let (_, e) = run(&FakePc { doomed: vec!["7-zip.dll".into()], ..pc(seven(), &[0, 1]) }, &clean());
        assert!(e.contains("deletes 7-zip.dll at its next start"), "{e}");
        let (_, e) = run(&FakePc { moved: true, ..pc(seven(), &[0, 1]) }, &clean());
        assert!(e.contains(r"but not in C:\Program Files\7-Zip, where it was"), "{e}");
    }

    #[test]
    fn three_copies_have_a_fix_only_when_all_share_a_folder() {
        let three = |folders: [&str; 3]| {
            let copies = (0..3).map(|i| copy("A", &format!("{}", i + 1), folders[i])).collect();
            planned(copies, "a.a", "3", &["1", "2", "3"]).unwrap()
        };
        let removals = |p: &Copies| p.choices.iter().map(|c| (c.removal.clone(), c.fix)).collect::<Vec<_>>();
        let p = three([r"C:\a", r"C:\a", r"C:\a"]);
        assert_eq!(removals(&p), [(Removal::CleanUp { version: "3".into() }, true), (Removal::All, false)]);
        assert_eq!(p.text, "A is installed 3 times in the same folder");
        // The third has nothing to do with the other two, and no one Enter takes it.
        let p = three([r"C:\a", r"C:\a", r"C:\b"]);
        assert_eq!(removals(&p), [(Removal::All, false)]);
        assert!(p.text.contains("can't tell which"), "{}", p.text);
        let p = three([r"C:\a", r"C:\b", r"C:\c"]);
        assert!(p.fix().is_none() && p.choices.len() == 4 && p.choices.iter().all(|c| c.ask), "{p:?}");
        assert_eq!(p.text, "A 1, 2 are also installed, in folders of their own");
    }

    #[test]
    fn one_copy_goes_by_its_version_and_the_other_must_stay() {
        let old = one("3.0.2", "3.7.8", None);
        let left = |stay: &[&'static str], fails: bool| FakePc { stay: stay.to_vec(), uninstall_fails: fails, ..pc(audacity(), &[1]) };
        let p = left(&["3.7.8"], false);
        assert_eq!(run(&p, &old), (vec!["uninstall 3.0.2".into()], String::new()));
        assert_eq!(p.settled.get(), 1, "only the copy that goes is waited for");
        // Gone is gone, whatever the exit code said (an MSI that wants a restart).
        assert_eq!(run(&left(&["3.7.8"], true), &old).1, "");
        assert!(run(&left(&["3.7.8", "3.0.2"], true), &old).1.ends_with("3.0.2 is still listed: exit code 5"));
        assert!(run(&left(&["3.7.8", "3.0.2"], false), &old).1.contains("though the uninstaller said"));
        assert!(run(&left(&[], false), &old).1.contains("3.7.8 is no longer listed either"));
    }

    #[test]
    fn the_copy_that_stays_is_repaired_and_keeps_its_shortcuts() {
        let with = |repair: Option<&str>, shortcuts: [Vec<&'static str>; 3]| {
            let p = FakePc { stay: vec!["3.7.8"], offered: repair.map(|_| "3.7.8").into_iter().collect(), shortcuts, ..pc(audacity(), &[1]) };
            (p, one("3.0.2", "3.7.8", repair))
        };
        let link = || vec!["Audacity"];
        // As on the PC this was found on: the old uninstaller takes the one shortcut of both.
        let (p, r) = with(Some("3.7.8"), [link(), vec![], link()]);
        assert_eq!(run(&p, &r), (vec!["uninstall 3.0.2".into(), "repair 3.7.8".into()], String::new()));
        let (p, r) = with(Some("3.7.8"), [link(), vec![], vec![]]);
        assert!(run(&p, &r).1.contains("a Start menu shortcut of 3.7.8: Audacity"));
        let (p, r) = with(None, [link(), vec![], vec![]]);
        assert!(run(&p, &r).1.contains("a Start menu shortcut of 3.7.8: Audacity"));
        let (p, r) = with(Some("3.7.8"), [link(), vec![], vec![]]);
        let (_, e) = run(&FakePc { install_fails: true, ..p }, &r);
        assert!(e.contains("couldn't be repaired") && e.ends_with("no network"), "{e}");
        let (p, r) = with(Some("3.7.8"), [link(), link(), link()]);
        // The repair was another kind of setup, and so a second copy.
        let (_, e) = run(&FakePc { counts: RefCell::new(vec![2]), ..p }, &r);
        assert!(e.contains("lists the program 2 times, not 1"), "{e}");
        let (p, r) = with(Some("3.7.8"), [link(), link(), link()]);
        let (_, e) = run(&FakePc { moved: true, ..p }, &r);
        assert!(e.contains(r"3.7.8 is no longer in C:\Program Files\Audacity"), "{e}");
    }

    #[test]
    fn all_copies_are_gone_only_when_none_is_listed() {
        assert_eq!(run(&pc(audacity(), &[0]), &Removal::All), (vec!["uninstall all".into()], String::new()));
        assert!(run(&pc(audacity(), &[1]), &Removal::All).1.starts_with("1 of 2 copies are still listed"));
    }

    #[test]
    fn a_program_is_waited_for_until_it_is_no_longer_listed() {
        /// Runs it with what winget lists at each look (None: it fails), how many times Windows
        /// still lists the entry, and how many pauses there is time for. Returns the pauses made
        /// in ms, the looks left, and the error.
        fn after(looks: &[Option<usize>], entry: usize, time: usize) -> (Vec<u128>, usize, String) {
            let (looks, entry, pauses) = (RefCell::new(looks.to_vec()), Cell::new(entry), RefCell::new(Vec::new()));
            let look = || match looks.borrow_mut().remove(0) {
                Some(n) => Ok(audacity()[..n].to_vec()),
                None => bail!("no list"),
            };
            let listed = |c: &[Copy]| {
                let on = !c.is_empty() && entry.get() > 0;
                entry.set(entry.get().saturating_sub(1));
                on
            };
            let pause = |d: Duration| {
                let left = pauses.borrow().len() < time;
                if left {
                    pauses.borrow_mut().push(d.as_millis());
                }
                left
            };
            let e = wait_gone(&look, &listed, &pause).err().map(|e| e.to_string()).unwrap_or_default();
            (pauses.take(), looks.borrow().len(), e)
        }
        let ok = String::new;
        assert_eq!(after(&[Some(0), Some(9)], 0, 9), (vec![], 1, ok()), "gone at once");
        assert_eq!(after(&[Some(1), Some(0)], 3, 9), (vec![500; 3], 0, ok()), "winget is asked again when the entry is gone");
        assert_eq!(after(&[Some(1), Some(1), Some(0)], 0, 9), (vec![3000; 2], 0, ok()), "no entry is known");
        assert_eq!(after(&[None, Some(1), Some(0)], 0, 9), (vec![3000; 2], 0, ok()), "a list that fails is read again");
        assert_eq!(after(&[None, None], 0, 9), (vec![3000], 0, ok()));
        assert_eq!(after(&[None], 0, 0), (vec![], 0, ok()), "a list that took all the time says nothing");
        for entry in [0, 99] {
            let (pauses, _, e) = after(&[Some(1); 5], entry, 4);
            assert!(pauses.len() == 4 && e.starts_with("it is still listed"), "{pauses:?} {e}");
        }
    }

    #[test]
    fn a_removal_is_done_only_as_it_was_picked() {
        let old = one("3.0.2", "3.7.8", None);
        // Now one copy, or copies that share a folder; winget has a newer version by now, or no
        // longer the one to repair with.
        let newer = Removal::CleanUp { version: "26.05".into() };
        let repair = one("3.0.2", "3.7.8", Some("3.7.8"));
        for (copies, r) in [(Vec::new(), &old), (seven(), &old), (Vec::new(), &Removal::All), (seven(), &newer), (audacity(), &repair)] {
            let (did, e) = run(&pc(copies, &[]), r);
            assert!(did.is_empty() && e.contains("nothing was removed"), "{did:?} {e}");
        }
    }
}
