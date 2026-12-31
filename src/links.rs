//! Commands update adds for portable winget packages whose own name isn't found as one (see
//! portable.rs). Each is a hard link beside the program, whose folder is on PATH already. winget
//! knows nothing of it: after an upgrade it is still the old program, and after an uninstall it is
//! still there. So update remembers each one it made, and mends it after an install or uninstall
//! and at the start of a command, for what winget did by itself.

use crate::portable::{self, Link};
use crate::term::{self, RESET, YELLOW};
use crate::{state, step, sys, tool};
use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// What is kept between runs.
#[derive(Debug, Default, Serialize, Deserialize)]
struct Links {
    #[serde(default)]
    made: Vec<Made>,
    /// Links to an old program that still ran, moved out of the way until it ends.
    #[serde(default)]
    aside: Vec<Aside>,
}

/// A link update made.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct Made {
    /// The winget package.
    id: String,
    command: String,
    link: PathBuf,
    target: PathBuf,
    /// The file the link was made to, by `sys::file_id`. Only a link that still is that file is
    /// ever removed: another was put there by someone else.
    file: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct Aside {
    path: PathBuf,
    /// As in `Made`.
    file: String,
}

/// Brings the links up to date with what winget did, and says on the console what couldn't be
/// done. A run with admin rights leaves them alone: anything this user runs can write the files
/// that say where they are.
pub fn repair() {
    if sys::is_elevated() {
        return;
    }
    let keys = std::cell::OnceCell::new();
    if let Err(e) = repair_in(&state::links(), &|id| portable::recorded(keys.get_or_init(portable::user_keys), id)) {
        warn(&step::reason(&e));
    }
}

fn warn(text: &str) {
    term::say(&format!("  {YELLOW}! {}{RESET}", term::sanitize(text)));
}

fn repair_in(file: &Path, recorded: &dyn Fn(&str) -> Option<Vec<Link>>) -> Result<()> {
    // Most have none, and then Windows' list of programs isn't read.
    if state::read_json::<Links>(file)?.is_none_or(|l| l.made.is_empty() && l.aside.is_empty()) {
        return Ok(());
    }
    let mut failed = Vec::new();
    state::change_json::<Links>(file, |links| {
        links.aside.retain(still_aside);
        let aside = &mut links.aside;
        links.made = std::mem::take(&mut links.made)
            .into_iter()
            .filter_map(|m| {
                let found = recorded(&m.id);
                mended(&m, found.as_deref(), aside).unwrap_or_else(|e| {
                    failed.push(format!("the command {} couldn't be brought up to date: {}", m.command, step::reason(&e)));
                    Some(m)
                })
            })
            .collect();
    })?;
    failed.iter().for_each(|f| warn(f));
    Ok(())
}

/// Deletes an old program moved aside, and says whether it must be kept for a later run.
fn still_aside(a: &Aside) -> bool {
    match sys::file_id(&a.path) {
        // Another program can have it open just now.
        None => a.path.exists(),
        Some(f) => f == a.file && remove(&a.path).is_err(),
    }
}

/// Brings one link up to date with the links winget has recorded for its package, None when the
/// package isn't installed. The link to remember, or None when there is none any more.
fn mended(m: &Made, recorded: Option<&[Link]>, aside: &mut Vec<Aside>) -> Result<Option<Made>> {
    let there = sys::file_id(&m.link);
    // Another program has it open just now, so whose it is isn't known.
    if there.is_none() && m.link.exists() {
        return Ok(Some(m.clone()));
    }
    let ours = there.is_some_and(|f| f == m.file);
    let mut take = || if ours { take_away(m, aside) } else { Ok(()) };
    let Some(links) = recorded else {
        // With the program still there, the list of programs is what is wrong.
        if m.target.exists() {
            return Ok(Some(m.clone()));
        }
        take()?;
        return Ok(None);
    };
    // The record can't be read.
    if links.is_empty() {
        return Ok(Some(m.clone()));
    }
    // The program itself has the link's place now, so what is there isn't update's.
    if links.iter().any(|l| sys::normalize(&l.target) == sys::normalize(&m.link)) {
        return Ok(None);
    }
    let Some(l) = links.iter().find(|l| l.command().is_some_and(|c| c.eq_ignore_ascii_case(&m.command))) else {
        // The package no longer has the command.
        take()?;
        return Ok(None);
    };
    let Some(now) = sys::file_id(&l.target) else { return Ok(Some(m.clone())) };
    let (command, link) = l.beside().context("the program has no name")?;
    // The program has the command's name itself, or winget could make its own link this time.
    if sys::normalize(&link) == sys::normalize(&l.target) || l.link.exists() {
        take()?;
        return Ok(None);
    }
    if now == m.file {
        // With the program as it was, one that isn't there was removed by the user.
        return Ok(ours.then(|| m.clone()));
    }
    // Mended before, by a run that couldn't save it.
    if sys::file_id(&link).as_ref() == Some(&now) {
        return Ok(Some(Made { id: m.id.clone(), command, link, target: l.target.clone(), file: now }));
    }
    take()?;
    make(&m.id, l)
}

/// Removes a link that is update's, and its folder when that leaves it empty: winget leaves a
/// package's folder when a file is still in it. Windows doesn't delete a program that runs, but it
/// does rename one, which is then left for a later repair.
fn take_away(m: &Made, aside: &mut Vec<Aside>) -> Result<()> {
    if let Err(e) = remove(&m.link) {
        let free = (0..100).map(|n| m.link.with_extension(format!("{n}.old"))).find(|p| !p.exists());
        let path = free.filter(|p| std::fs::rename(&m.link, p).is_ok()).ok_or(e)?;
        aside.push(Aside { path, file: m.file.clone() });
        return Ok(());
    }
    Ok(())
}

fn remove(link: &Path) -> Result<()> {
    std::fs::remove_file(link).with_context(|| format!("couldn't remove {}", link.display()))?;
    let _ = link.parent().map(std::fs::remove_dir);
    Ok(())
}

/// Makes the link beside the program. None when a file has its name already.
fn make(id: &str, l: &Link) -> Result<Option<Made>> {
    let (command, link) = l.beside().context("the program has no name")?;
    // A link is the same file. Read before there is one, so none is made that can't be remembered.
    let file = sys::file_id(&l.target).with_context(|| format!("couldn't read {}", l.target.display()))?;
    match std::fs::hard_link(&l.target, &link) {
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => return Ok(None),
        made => made.with_context(|| format!("couldn't make {}", link.display()))?,
    }
    Ok(Some(Made { id: id.into(), command, link, target: l.target.clone(), file }))
}

/// `update --add-command <name>`: makes `name` run the program that winget left under another name.
pub fn add_command(name: &str) -> Result<i32> {
    if sys::is_elevated() {
        bail!("run --add-command in a terminal without admin rights: the command is for this user only");
    }
    let name = command_name(name)?;
    repair();
    tool::refresh_path();
    let shown = term::sanitize(name);
    if let Some(at) = tool::which(name) {
        term::say(&format!("{shown} is a command already: {}", term::sanitize(&at.to_string_lossy())));
        return Ok(0);
    }
    add_from(&state::links(), &portable::all_misnamed(), name)?;
    term::say(&format!("Added: {shown} runs in a new terminal."));
    Ok(0)
}

/// The command a word names: "codex.exe" is codex.
fn command_name(word: &str) -> Result<&str> {
    if word.contains(['\\', '/', ':']) {
        bail!("{word} is a path: --add-command takes the name of a command, such as codex");
    }
    let end = word.len().saturating_sub(4);
    Ok(word.get(end..).filter(|e| end > 0 && e.eq_ignore_ascii_case(".exe")).map_or(word, |_| &word[..end]))
}

/// Adds the command `name`, one of the commands in `found`. `file` holds the links.
fn add_from(file: &Path, found: &[(String, Link)], name: &str) -> Result<()> {
    let named: Vec<_> = found.iter().filter(|(_, l)| l.command().is_some_and(|c| c.eq_ignore_ascii_case(name))).collect();
    match named[..] {
        [] => bail!("no program that winget installed for this user has {name} as a command it left out"),
        [(id, l)] => add(file, id, l),
        _ => bail!("more than one program has the command {name}: {}", named.iter().map(|(id, _)| id.as_str()).collect::<Vec<_>>().join(", ")),
    }
}

fn add(file: &Path, id: &str, l: &Link) -> Result<()> {
    let made = make(id, l)?.context("a file has that name already")?;
    let link = made.link.clone();
    // One that isn't remembered would never be mended.
    state::change_json::<Links>(file, |s| s.made.push(made)).or_else(|e| remove(&link).and(Err(e)))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A package folder with a program, and winget's record of the link it couldn't make.
    struct Package {
        t: sys::TempDir,
        link: Link,
    }

    impl Package {
        fn new() -> Package {
            let t = sys::TempDir::new("links").unwrap();
            std::fs::create_dir(t.join("p")).unwrap();
            let link = Link { link: t.join(r"Links\tool.exe"), target: t.join(r"p\tool-x64.exe") };
            let p = Package { t, link };
            p.install("1");
            p
        }
        /// As winget does it: the old file goes and a new one comes.
        fn install(&self, text: &str) {
            let _ = std::fs::remove_file(&self.link.target);
            std::fs::write(&self.link.target, text).unwrap();
        }
        fn file(&self) -> PathBuf {
            self.t.join("links.json")
        }
        fn command(&self) -> PathBuf {
            self.t.join(r"p\tool.exe")
        }
        /// What the command runs.
        fn runs(&self) -> Option<String> {
            std::fs::read_to_string(self.command()).ok()
        }
        fn add(&self) -> Result<()> {
            add_from(&self.file(), &[("Acme.Tool".into(), self.link.clone())], "TOOL")
        }
        fn repair(&self, recorded: Option<Vec<Link>>) {
            let find = |id: &str| {
                assert_eq!(id, "Acme.Tool");
                recorded.clone()
            };
            repair_in(&self.file(), &find).unwrap();
        }
        fn links(&self) -> Links {
            state::read_json(&self.file()).unwrap().unwrap_or_default()
        }
        /// With its command added.
        fn added() -> Package {
            let p = Package::new();
            p.add().unwrap();
            assert_eq!(p.runs().as_deref(), Some("1"));
            p
        }
    }

    #[test]
    fn a_command_is_named_with_or_without_its_exe_and_never_by_a_path() {
        for (word, name) in [("codex", "codex"), ("codex.EXE", "codex"), (".exe", ".exe"), ("a.b", "a.b"), ("é.x", "é.x"), ("", "")] {
            assert_eq!(command_name(word).unwrap(), name);
        }
        for path in [r"C:\p\codex.exe", "p/codex", "C:codex"] {
            assert!(command_name(path).is_err(), "{path}");
        }
    }

    #[test]
    fn only_the_command_asked_for_is_added_and_nothing_is_written_over() {
        let p = Package::new();
        let one = ("Acme.Tool".to_string(), p.link.clone());
        assert!(add_from(&p.file(), &[], "tool").is_err());
        assert!(add_from(&p.file(), std::slice::from_ref(&one), "tool-x64").is_err());
        let two = [one.clone(), ("Acme.Other".into(), p.link.clone())];
        assert!(add_from(&p.file(), &two, "tool").unwrap_err().to_string().ends_with("Acme.Tool, Acme.Other"));
        std::fs::write(p.command(), "mine").unwrap();
        assert!(p.add().is_err());
        assert_eq!((p.runs().as_deref(), p.links().made.len()), (Some("mine"), 0));
        std::fs::remove_file(p.command()).unwrap();
        p.add().unwrap();
        assert_eq!((p.runs().as_deref(), p.links().made.len()), (Some("1"), 1));
    }

    #[test]
    fn an_upgrade_is_followed_also_to_another_folder() {
        let p = Package::added();
        p.install("2");
        assert_eq!(p.runs().as_deref(), Some("1"), "the link is the old program");
        p.repair(Some(vec![p.link.clone()]));
        assert_eq!(p.runs().as_deref(), Some("2"));
        p.install("3");
        p.repair(Some(vec![p.link.clone()]));
        assert_eq!(p.runs().as_deref(), Some("3"), "what was made anew is remembered");

        let moved = Link { target: p.t.join(r"q\tool-x64.exe"), ..p.link.clone() };
        std::fs::create_dir(p.t.join("q")).unwrap();
        std::fs::write(&moved.target, "4").unwrap();
        p.repair(Some(vec![moved]));
        assert!(!p.command().exists(), "the old folder keeps none");
        assert_eq!(std::fs::read_to_string(p.t.join(r"q\tool.exe")).unwrap(), "4");
    }

    #[test]
    fn an_uninstall_takes_the_command_and_its_empty_folder() {
        let p = Package::added();
        // Not listed, but the program is there.
        p.repair(None);
        assert_eq!(p.runs().as_deref(), Some("1"));
        std::fs::remove_file(&p.link.target).unwrap();
        p.repair(None);
        assert!(!p.t.join("p").exists());
        assert!(p.links().made.is_empty());

        let p = Package::added();
        std::fs::remove_file(&p.link.target).unwrap();
        std::fs::write(p.t.join(r"p\settings"), "").unwrap();
        p.repair(None);
        assert!(p.runs().is_none() && p.t.join(r"p\settings").exists());
    }

    #[test]
    fn a_program_that_runs_through_an_upgrade_and_an_uninstall_ends_as_it_likes() {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let p = Package::new();
        std::fs::copy(sys::system_exe("ping.exe"), &p.link.target).unwrap();
        p.add().unwrap();
        let start = || {
            let mut c = std::process::Command::new(p.command());
            c.args(["-n", "30", "127.0.0.1"]).stdout(std::process::Stdio::null()).creation_flags(CREATE_NO_WINDOW).spawn().unwrap()
        };
        let mut old = start();
        // The old program goes, and then only the link has it.
        let _ = std::fs::remove_file(&p.link.target);
        std::fs::copy(sys::system_exe("ping.exe"), &p.link.target).unwrap();
        p.repair(Some(vec![p.link.clone()]));
        assert_eq!(sys::file_id(&p.command()), sys::file_id(&p.link.target), "the command is the new program at once");
        assert_eq!(p.links().aside.len(), 1);

        let mut new = start();
        let _ = std::fs::remove_file(&p.link.target);
        p.repair(None);
        assert!(!p.command().exists());
        assert_eq!((p.links().made.len(), p.links().aside.len()), (0, 2));
        for c in [&mut old, &mut new] {
            c.kill().unwrap();
            c.wait().unwrap();
        }
        p.repair(None);
        assert!(!p.t.join("p").exists() && p.links().aside.is_empty());
    }

    #[test]
    fn a_package_that_changes_its_names_takes_the_link_along_or_away() {
        // The program itself gets the command's name, written into the link, which so stays the
        // same file: it is never taken for the link. Nor with a link of winget's own, or when the
        // command is another now.
        for (command, made) in [("tool", false), ("tool", true), ("tool2", false)] {
            let p = Package::added();
            std::fs::remove_file(&p.link.target).unwrap();
            std::fs::write(p.command(), "2").unwrap();
            let own = p.t.join(format!(r"Links\{command}.exe"));
            if made {
                std::fs::create_dir(p.t.join("Links")).unwrap();
                std::fs::write(&own, "2").unwrap();
            }
            p.repair(Some(vec![Link { link: own, target: p.command() }]));
            assert_eq!((p.runs().as_deref(), p.links().made.len()), (Some("2"), 0));
        }
        // It gets that name in another folder.
        let p = Package::added();
        std::fs::create_dir(p.t.join("q")).unwrap();
        std::fs::write(p.t.join(r"q\tool.exe"), "2").unwrap();
        p.repair(Some(vec![Link { target: p.t.join(r"q\tool.exe"), ..p.link.clone() }]));
        assert_eq!((p.runs(), p.links().made.len()), (None, 0));
        assert!(p.t.join(r"q\tool.exe").exists());

        // The command gets another name.
        let p = Package::added();
        p.install("2");
        p.repair(Some(vec![Link { link: p.t.join(r"Links\tool2.exe"), ..p.link.clone() }]));
        assert_eq!((p.runs(), p.links().made.len()), (None, 0));
    }

    #[test]
    fn only_a_link_update_made_is_touched() {
        // Someone else's file in its place, through an upgrade and an uninstall.
        for recorded in [true, false] {
            let p = Package::added();
            std::fs::remove_file(p.command()).unwrap();
            std::fs::write(p.command(), "mine").unwrap();
            p.install("2");
            if !recorded {
                std::fs::remove_file(&p.link.target).unwrap();
            }
            p.repair(recorded.then(|| vec![p.link.clone()]));
            assert_eq!(p.runs().as_deref(), Some("mine"));
            assert!(p.links().made.is_empty());
        }
        // One that can't be read now is still known later.
        use std::os::windows::fs::OpenOptionsExt;
        let p = Package::added();
        p.install("2");
        let held = std::fs::OpenOptions::new().read(true).share_mode(0).open(p.command()).unwrap();
        p.repair(Some(vec![p.link.clone()]));
        drop(held);
        p.repair(Some(vec![p.link.clone()]));
        assert_eq!(p.runs().as_deref(), Some("2"));
        // Nor is an old program moved aside forgotten.
        let old = p.t.join(r"p\tool.0.old");
        std::fs::write(&old, "1").unwrap();
        let aside = Aside { path: old.clone(), file: sys::file_id(&old).unwrap() };
        state::change_json::<Links>(&p.file(), |s| s.aside.push(aside)).unwrap();
        let held = std::fs::OpenOptions::new().read(true).share_mode(0).open(&old).unwrap();
        p.repair(Some(vec![p.link.clone()]));
        drop(held);
        p.repair(Some(vec![p.link.clone()]));
        assert!(!old.exists() && p.links().aside.is_empty());
        // One the user removed stays away.
        let p = Package::added();
        std::fs::remove_file(p.command()).unwrap();
        p.repair(Some(vec![p.link.clone()]));
        assert_eq!((p.runs(), p.links().made.len()), (None, 0));
    }

    #[test]
    fn a_state_that_cant_be_saved_leaves_no_link_unknown() {
        let p = Package::new();
        // A folder is in its way.
        std::fs::create_dir(p.file()).unwrap();
        assert!(p.add().is_err());
        assert_eq!(p.runs(), None);

        // Mended, but the file still says what was before.
        let p = Package::added();
        let before = std::fs::read(p.file()).unwrap();
        p.install("2");
        p.repair(Some(vec![p.link.clone()]));
        std::fs::write(p.file(), before).unwrap();
        p.repair(Some(vec![p.link.clone()]));
        p.install("3");
        p.repair(Some(vec![p.link.clone()]));
        assert_eq!(p.runs().as_deref(), Some("3"));
    }

    #[test]
    fn it_goes_when_winget_makes_its_own_and_stays_when_nothing_is_known() {
        let p = Package::added();
        p.install("2");
        p.repair(Some(vec![]));
        assert_eq!((p.runs().as_deref(), p.links().made.len()), (Some("1"), 1), "a record that can't be read");
        std::fs::create_dir(p.t.join("Links")).unwrap();
        std::fs::write(&p.link.link, "2").unwrap();
        p.repair(Some(vec![p.link.clone()]));
        assert_eq!((p.runs(), p.links().made.len()), (None, 0));
    }
}
