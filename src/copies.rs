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
    /// It leaves one working copy fewer and the newest in place: the menu runs it without a
    /// second question.
    pub fix: bool,
}

/// What an uninstall removes when there are several copies.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Removal {
    /// Every entry, and then one install.
    CleanUp,
    /// The copy of one version; `left` is the newest that stays.
    One {
        version: String,
        left: String,
    },
    All,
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

/// One copy: a row of `winget list`, and the folders its files are in.
#[derive(Debug, Clone, PartialEq)]
pub struct Copy {
    pub name: String,
    pub version: String,
    /// Empty when Windows doesn't say.
    pub folders: Vec<String>,
}

/// The copies of `id` in winget's table, or none when there are fewer than two.
pub fn of(rows: &[Package], id: &str) -> Vec<Copy> {
    let mine: Vec<&Package> = rows.iter().filter(|p| p.id.eq_ignore_ascii_case(id)).collect();
    if mine.len() < 2 {
        return Vec::new();
    }
    located(&mine, &sys::uninstall_entries(true, true), &sys::msi_folders)
}

/// Each row with the folders of its entry in Windows' list. A row that no entry or several
/// entries fit, or two rows that fit one entry, get no folders.
fn located(mine: &[&Package], entries: &[sys::UninstallEntry], msi_folders: &dyn Fn(&str) -> Vec<String>) -> Vec<Copy> {
    let found: Vec<Option<usize>> = mine.iter().map(|p| entry_of(p, entries)).collect();
    let folders = |i: Option<usize>| -> Vec<String> {
        let Some(i) = i.filter(|i| found.iter().filter(|f| **f == Some(*i)).count() == 1) else { return Vec::new() };
        let e = &entries[i];
        match &e.folder {
            Some(f) => vec![f.clone()],
            None if e.msi => msi_folders(&e.key),
            None => Vec::new(),
        }
    };
    mine.iter().zip(&found).map(|(p, i)| Copy { name: p.name.clone(), version: p.version.clone(), folders: folders(*i) }).collect()
}

/// Whether an entry has the name winget shows, which it cuts with … when long.
fn fits(shown: &str, entry: &sys::UninstallEntry) -> bool {
    let name = crate::term::sanitize(entry.name.trim());
    shown.strip_suffix('…').map_or(name == shown, |start| name.starts_with(start.trim_end()))
}

/// Whether Windows still lists one of the copies.
pub fn any_listed(copies: &[Copy], entries: &[sys::UninstallEntry]) -> bool {
    copies.iter().any(|c| entries.iter().any(|e| fits(&c.name, e) && e.version.trim() == c.version))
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

/// Whether a folder of `a` is, or is inside, or holds, one of `b`.
fn share_a_folder(a: &Copy, b: &Copy) -> bool {
    let slashed = |f: &String| format!("{}\\", sys::normalize(Path::new(f)));
    a.folders.iter().map(slashed).any(|x| b.folders.iter().map(slashed).any(|y| x.starts_with(&y) || y.starts_with(&x)))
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

/// What to say and offer about two or more copies. `latest` is what an install would bring.
pub fn plan(mut copies: Vec<Copy>, id: &str, latest: &str) -> Option<Copies> {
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
    };
    let made = |text: String, choices: Vec<Choice>| Some(Copies { text, quiet: false, choices });

    let pairs: Vec<(usize, usize)> = (0..copies.len()).flat_map(|i| (i + 1..copies.len()).map(move |j| (i, j))).collect();
    if pairs.iter().any(|&(i, j)| share_a_folder(&copies[i], &copies[j])) {
        let fix = Choice {
            text: format!("Clean up: uninstall {both}, then install {} once", shortest(latest, &copies)),
            detail: format!("The copies share their files, so removing one would break the other. {name} is gone until the install at the end."),
            removal: Removal::CleanUp,
            fix: true,
        };
        return made(format!("{name} is installed {times} in the same folder"), vec![fix, all]);
    }
    let versions = copies.iter().map(|c| c.version.as_str()).collect::<Vec<_>>().join(", ");
    if copies.iter().any(|c| c.folders.is_empty()) {
        return made(format!("{name} is installed {times} ({versions}), and Windows doesn't say whether the copies share files"), vec![all]);
    }
    let numbered: Option<Vec<Vec<u64>>> = copies.iter().map(|c| numbers(&c.version)).collect();
    if numbered.is_none_or(|n| pairs.iter().any(|&(i, j)| n[i] == n[j])) {
        return made(format!("{name} is installed {times} ({versions}), and winget can't tell the copies apart by version"), vec![all]);
    }
    // Oldest first, as the one to remove is.
    copies.sort_by_key(|c| numbers(&c.version));
    let newest = copies.len() - 1;
    let mut choices: Vec<Choice> = (0..copies.len())
        .map(|i| {
            let left = if i == newest { &copies[newest - 1] } else { &copies[newest] };
            Choice {
                text: format!("Remove {}", copies[i].version),
                detail: format!("Uninstalls the copy in {}. {} stays, in {}.", copies[i].folders[0], left.version, left.folders[0]),
                removal: Removal::One { version: copies[i].version.clone(), left: left.version.clone() },
                fix: i == 0,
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
    /// Fails when the program couldn't be installed again.
    fn ready(&self) -> Result<()>;
    /// The copy of one version, or every copy.
    fn uninstall(&self, version: Option<&str>) -> Result<()>;
    /// Waits for uninstallers that go on after they returned.
    fn settle(&self, gone: &[Copy]) -> Result<()>;
    /// `over`: an entry may still be listed, and the files are put back all the same.
    fn install(&self, over: bool) -> Result<()>;
    /// The files in these folders that Windows deletes at its next start.
    fn doomed(&self, folders: &[String]) -> Vec<String>;
}

/// Does `removal`, if what is installed now still offers it.
pub fn remove(pc: &dyn Pc, id: &str, removal: &Removal) -> Result<()> {
    let copies = pc.copies()?;
    if !plan(copies.clone(), id, "").is_some_and(|p| p.choices.iter().any(|c| c.removal == *removal)) {
        bail!("the copies changed since the check, so nothing was removed. Check again");
    }
    match removal {
        Removal::All => pc.uninstall(None),
        Removal::One { version, .. } => {
            pc.uninstall(Some(version))?;
            let gone: Vec<Copy> = copies.iter().filter(|c| c.version == *version).cloned().collect();
            pc.settle(&gone)?;
            match pc.count()? {
                0 => bail!("no copy is listed any more, so the program needs installing again"),
                n if n >= copies.len() => bail!("the uninstaller ran, but {version} is still listed"),
                _ => Ok(()),
            }
        }
        Removal::CleanUp => clean_up(pc, &copies),
    }
}

fn clean_up(pc: &dyn Pc, copies: &[Copy]) -> Result<()> {
    pc.ready()?;
    let failed = pc.uninstall(None).err();
    if let Some(e) = &failed
        && pc.count().is_ok_and(|n| n >= copies.len())
    {
        bail!("{}. Every copy is still listed", step::reason(e).trim_end_matches('.'));
    }
    // From here an entry is gone and the shared files with it, so the install runs whatever
    // happens: it is what makes the program work again.
    let _ = pc.settle(copies);
    if let Err(e) = pc.install(failed.is_some()) {
        bail!("it was uninstalled, but installing it again failed: {}", step::reason(&e));
    }
    let folders: Vec<String> = copies.iter().flat_map(|c| c.folders.clone()).collect();
    let doomed = pc.doomed(&folders);
    if !doomed.is_empty() {
        bail!("it was installed again, but Windows deletes {} at its next start. Restart, then put that back by picking a version with v", doomed.join(", "));
    }
    if let Some(e) = failed {
        bail!("a copy couldn't be uninstalled ({}), so the program was installed again over it", step::reason(&e));
    }
    match pc.count()? {
        1 => Ok(()),
        0 => bail!("the install ended well, but winget doesn't list the program"),
        n => bail!("it was installed again, but is still listed {n} times"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::{Cell, RefCell};

    fn copy(name: &str, version: &str, folders: &[&str]) -> Copy {
        Copy { name: name.into(), version: version.into(), folders: folders.iter().map(|f| f.to_string()).collect() }
    }
    /// As 7-Zip 26.06 is listed when its MSI is installed over its .exe setup.
    fn seven() -> Vec<Copy> {
        vec![
            copy("7-Zip 26.06 (x64 edition)", "26.06.00.0", &[r"C:\Program Files\7-Zip", r"C:\Program Files\7-Zip\Lang"]),
            copy("7-Zip 26.06 (x64)", "26.06", &[r"c:\program files\7-zip\"]),
        ]
    }
    fn audacity() -> Vec<Copy> {
        vec![
            copy("Audacity 3.7.8 (64-bit)", "3.7.8", &[r"C:\Program Files\Audacity\"]),
            copy("Audacity 3.0.2", "3.0.2", &[r"C:\Program Files (x86)\Audacity\"]),
        ]
    }

    #[test]
    fn copies_in_one_folder_are_cleaned_up_together() {
        let p = plan(seven(), "7zip.7zip", "26.06.00.0").unwrap();
        assert_eq!(p.text, "7-Zip is installed twice in the same folder");
        assert_eq!(p.fix().unwrap().text, "Clean up: uninstall both, then install 26.06 once");
        let all: Vec<_> = p.choices.iter().map(|c| (c.removal.clone(), c.fix)).collect();
        assert_eq!(all, [(Removal::CleanUp, true), (Removal::All, false)], "no choice removes one of them");
    }

    #[test]
    fn copies_in_folders_of_their_own_go_one_by_one_the_old_one_first() {
        let p = plan(audacity(), "Audacity.Audacity", "4.0").unwrap();
        assert_eq!(p.text, "Audacity 3.0.2 is also installed, in a folder of its own");
        let fix = p.fix().unwrap();
        assert_eq!(fix.removal, Removal::One { version: "3.0.2".into(), left: "3.7.8".into() });
        assert!(fix.detail.contains(r"C:\Program Files (x86)\Audacity\"), "{}", fix.detail);
        assert_eq!(p.choices[1].removal, Removal::One { version: "3.7.8".into(), left: "3.0.2".into() });
        assert_eq!(p.choices.iter().filter(|c| c.fix).count(), 1);
        // By number, not by text.
        let p = plan(vec![copy("A", "1.10", &[r"C:\a"]), copy("A", "1.9", &[r"C:\b"])], "a.a", "").unwrap();
        assert_eq!(p.fix().unwrap().text, "Remove 1.9");
    }

    #[test]
    fn copies_that_cant_be_told_apart_offer_no_fix() {
        let none = |c: Vec<Copy>, why: &str| {
            let p = plan(c, "x.x", "1").unwrap();
            assert!(p.fix().is_none() && p.text.contains(why), "{p:?}");
            assert_eq!(p.choices.iter().map(|c| c.removal.clone()).collect::<Vec<_>>(), [Removal::All]);
        };
        none(vec![copy("A", "1", &[r"C:\a"]), copy("A", "2", &[])], "doesn't say");
        for (a, b) in [("26.06", "26.06.00.0"), ("1.0", "1.0"), ("Unknown", "1.0"), ("< 3.2", "3.1")] {
            none(vec![copy("A", a, &[r"C:\a"]), copy("A", b, &[r"C:\b"])], "can't tell");
        }
        assert!(plan(vec![copy("A", "1", &[])], "x", "1").is_none());
        // A folder whose name starts like another's is not inside it.
        assert!(!share_a_folder(&copy("A", "1", &[r"C:\App"]), &copy("A", "2", &[r"C:\App 2"])));
    }

    #[test]
    fn a_row_finds_its_entry_by_name_then_version() {
        let row = |name: &str, version: &str| Package { id: "a.a".into(), name: name.into(), version: version.into(), ..Default::default() };
        let entry = |key: &str, name: &str, version: &str, folder: Option<&str>| sys::UninstallEntry {
            key: key.into(),
            name: name.into(),
            version: version.into(),
            folder: folder.map(str::to_string),
            msi: folder.is_none(),
        };
        let msi = |key: &str| vec![format!("msi {key}")];
        let firsts = |rows: &[&Package], e: &[sys::UninstallEntry]| -> Vec<String> {
            located(rows, e, &msi).into_iter().map(|c| c.folders.first().cloned().unwrap_or_default()).collect()
        };
        let e = [entry("one", "Tool 1 (long name)", "1", Some("one's")), entry("{two}", "Tool 2", "2.0.0", None)];
        assert_eq!(firsts(&[&row("Tool 1 (lo…", "1"), &row("Tool 2", "2")], &e), ["one's", "msi {two}"]);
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
        uninstall_fails: bool,
        install_fails: bool,
        doomed: Vec<String>,
        /// The entries listed, at each time they are counted.
        counts: RefCell<Vec<usize>>,
        did: RefCell<Vec<String>>,
        settled: Cell<usize>,
        never_settles: bool,
    }
    impl Pc for FakePc {
        fn copies(&self) -> Result<Vec<Copy>> {
            Ok(self.copies.clone())
        }
        fn count(&self) -> Result<usize> {
            Ok(self.counts.borrow_mut().remove(0))
        }
        fn ready(&self) -> Result<()> {
            if self.not_ready { bail!("no installer") } else { Ok(()) }
        }
        fn uninstall(&self, version: Option<&str>) -> Result<()> {
            self.did.borrow_mut().push(format!("uninstall {}", version.unwrap_or("all")));
            if self.uninstall_fails { bail!("exit code 5") } else { Ok(()) }
        }
        fn settle(&self, gone: &[Copy]) -> Result<()> {
            self.settled.set(gone.len());
            if self.never_settles { bail!("still busy") } else { Ok(()) }
        }
        fn install(&self, over: bool) -> Result<()> {
            self.did.borrow_mut().push(if over { "install over" } else { "install" }.into());
            if self.install_fails { bail!("no network") } else { Ok(()) }
        }
        fn doomed(&self, _: &[String]) -> Vec<String> {
            self.doomed.clone()
        }
    }
    fn run(pc: &FakePc, r: &Removal) -> (Vec<String>, String) {
        let out = remove(pc, "x.x", r);
        (pc.did.borrow().clone(), out.err().map(|e| e.to_string()).unwrap_or_default())
    }
    fn pc(copies: Vec<Copy>, counts: &[usize]) -> FakePc {
        FakePc { copies, counts: RefCell::new(counts.to_vec()), ..Default::default() }
    }

    #[test]
    fn a_clean_up_uninstalls_all_and_installs_once() {
        let p = pc(seven(), &[1]);
        assert_eq!(run(&p, &Removal::CleanUp), (vec!["uninstall all".into(), "install".into()], String::new()));
        assert_eq!(p.settled.get(), 2);
        // An uninstaller that never seems to end doesn't keep the program from coming back.
        let p = FakePc { never_settles: true, ..pc(seven(), &[1]) };
        assert_eq!(run(&p, &Removal::CleanUp).0, ["uninstall all", "install"]);
        let (_, e) = run(&pc(seven(), &[2]), &Removal::CleanUp);
        assert!(e.contains("still listed 2 times"), "{e}");
    }

    #[test]
    fn a_clean_up_that_cant_install_again_removes_nothing() {
        let (did, e) = run(&FakePc { not_ready: true, ..pc(seven(), &[]) }, &Removal::CleanUp);
        assert!(did.is_empty() && e == "no installer", "{did:?} {e}");
    }

    #[test]
    fn a_clean_up_that_removed_something_always_installs() {
        // Nothing went: the program is left alone.
        let (did, e) = run(&FakePc { uninstall_fails: true, ..pc(seven(), &[2]) }, &Removal::CleanUp);
        assert_eq!(did, ["uninstall all"]);
        assert!(e.ends_with("Every copy is still listed"), "{e}");
        // One went, and the shared files with it.
        let (did, e) = run(&FakePc { uninstall_fails: true, ..pc(seven(), &[1]) }, &Removal::CleanUp);
        assert_eq!(did, ["uninstall all", "install over"]);
        assert!(e.contains("couldn't be uninstalled"), "{e}");
        let (_, e) = run(&FakePc { install_fails: true, ..pc(seven(), &[]) }, &Removal::CleanUp);
        assert!(e.contains("installing it again failed") && e.ends_with("no network"), "{e}");
        let (_, e) = run(&FakePc { doomed: vec!["7-zip.dll".into()], ..pc(seven(), &[1]) }, &Removal::CleanUp);
        assert!(e.contains("deletes 7-zip.dll at its next start"), "{e}");
    }

    #[test]
    fn one_copy_goes_by_its_version_and_only_while_the_check_holds() {
        let old = Removal::One { version: "3.0.2".into(), left: "3.7.8".into() };
        let p = pc(audacity(), &[1]);
        assert_eq!(run(&p, &old), (vec!["uninstall 3.0.2".into()], String::new()));
        assert_eq!(p.settled.get(), 1, "only the copy that goes is waited for");
        for (left, why) in [(2, "still listed"), (0, "no copy is listed")] {
            let (_, e) = run(&pc(audacity(), &[left]), &old);
            assert!(e.contains(why), "{e}");
        }
        // The PC changed after the check: now one copy, or copies that share a folder.
        for copies in [Vec::new(), seven()] {
            let (did, e) = run(&pc(copies, &[]), &old);
            assert!(did.is_empty() && e.contains("nothing was removed"), "{did:?} {e}");
        }
    }
}
