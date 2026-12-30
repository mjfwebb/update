//! Commands update adds for portable winget packages whose own name isn't found as one (see
//! portable.rs). Each is a hard link beside the program, whose folder is on PATH already. winget
//! knows nothing of it: after an upgrade it is still the old program, and after an uninstall it is
//! still there. So update remembers each one it made, and mends it after an install or uninstall
//! and at the start of a command, for what winget did by itself.

use crate::portable::{self, Link};
use crate::term::{self, DIM, RESET, YELLOW};
use crate::{state, step, sys};
use anyhow::{Context, Result};
use crossterm::event::{KeyCode, KeyEvent};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// What is kept between runs.
#[derive(Debug, Default, Serialize, Deserialize)]
struct Links {
    #[serde(default)]
    made: Vec<Made>,
    /// Commands the user didn't want.
    #[serde(default)]
    declined: Vec<Declined>,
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

#[derive(Debug, PartialEq, Serialize, Deserialize)]
struct Declined {
    id: String,
    command: String,
}

/// The links as they should be now, and what couldn't be done. A run with admin rights leaves
/// them alone: anything this user runs can write the files that say where they are.
pub fn repair() {
    if sys::is_elevated() {
        return;
    }
    if let Err(e) = repair_in(&state::links(), &portable::recorded) {
        warn(&step::reason(&e));
    }
}

fn warn(text: &str) {
    term::say(&format!("  {YELLOW}! {}{RESET}", term::sanitize(text)));
}

fn repair_in(file: &Path, recorded: &dyn Fn(&str) -> Option<Vec<Link>>) -> Result<()> {
    // Most have none, and then Windows' list of programs isn't read.
    if state::read_json::<Links>(file)?.is_none_or(|l| l.made.is_empty()) {
        return Ok(());
    }
    let mut failed = Vec::new();
    state::change_json::<Links>(file, |links| {
        links.made = std::mem::take(&mut links.made)
            .into_iter()
            .filter_map(|m| {
                let found = recorded(&m.id);
                mended(&m, found.as_deref()).unwrap_or_else(|e| {
                    failed.push(format!("the command {} couldn't be brought up to date: {}", m.command, step::reason(&e)));
                    Some(m)
                })
            })
            .collect();
    })?;
    failed.iter().for_each(|f| warn(f));
    Ok(())
}

/// Brings one link up to date with the links winget has recorded for its package, None when the
/// package isn't installed. The link to remember, or None when there is none any more.
fn mended(m: &Made, recorded: Option<&[Link]>) -> Result<Option<Made>> {
    let ours = sys::file_id(&m.link).is_some_and(|f| f == m.file);
    let Some(links) = recorded else {
        // With the program still there, the list of programs is what is wrong.
        if m.target.exists() {
            return Ok(Some(m.clone()));
        }
        if ours {
            remove(&m.link)?;
            // winget leaves the package's folder when a file is still in it. One that isn't empty stays.
            let _ = m.link.parent().map(std::fs::remove_dir);
        }
        return Ok(None);
    };
    // No such link: the record can't be read, or the package has changed.
    let Some(l) = links.iter().find(|l| l.command().is_some_and(|c| c.eq_ignore_ascii_case(&m.command))) else { return Ok(Some(m.clone())) };
    let Some(now) = sys::file_id(&l.target) else { return Ok(Some(m.clone())) };
    // winget could make its own this time.
    if l.link.exists() {
        if ours {
            remove(&m.link)?;
        }
        return Ok(None);
    }
    // Mended before, by a run that couldn't save it.
    if let Some((command, link)) = l.beside()
        && now != m.file
        && sys::file_id(&link).as_ref() == Some(&now)
    {
        return Ok(Some(Made { id: m.id.clone(), command, link, target: l.target.clone(), file: now }));
    }
    if now == m.file {
        // One that isn't there was removed by the user.
        return Ok(ours.then(|| m.clone()));
    }
    if ours {
        remove(&m.link)?;
    }
    make(&m.id, l)
}

fn remove(link: &Path) -> Result<()> {
    std::fs::remove_file(link).with_context(|| format!("couldn't remove {}", link.display()))
}

/// Makes the link beside the program. None when a file has its name already.
fn make(id: &str, l: &Link) -> Result<Option<Made>> {
    let (command, link) = l.beside().context("the program has no name")?;
    match std::fs::hard_link(&l.target, &link) {
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => return Ok(None),
        made => made.with_context(|| format!("couldn't make {}", link.display()))?,
    }
    let file = sys::file_id(&link).with_context(|| format!("couldn't read {}", link.display()))?;
    Ok(Some(Made { id: id.into(), command, link, target: l.target.clone(), file }))
}

/// How long a question waits. A run in a console nobody looks at must end.
const WAIT: Duration = Duration::from_secs(60);

/// Offers a command for each program of the packages `ids` that runs only under another name.
/// `file` holds the links. A no is remembered, and no answer isn't.
pub fn offer(file: &Path, ids: &[String], next_key: &mut dyn FnMut() -> Option<KeyEvent>) {
    if ids.is_empty() || sys::is_elevated() {
        return;
    }
    let found = portable::misnamed_of(ids);
    if let Err(e) = offer_in(file, &found, next_key, WAIT) {
        warn(&step::reason(&e));
    }
}

fn offer_in(file: &Path, found: &[(String, Link)], next_key: &mut dyn FnMut() -> Option<KeyEvent>, wait: Duration) -> Result<()> {
    let declined = state::read_json::<Links>(file)?.unwrap_or_default().declined;
    for (id, l) in found {
        let Some((command, link)) = l.beside() else { continue };
        let no = Declined { id: id.clone(), command };
        if link.exists() || declined.contains(&no) {
            continue;
        }
        let name = |p: &Path| term::sanitize(&p.file_name().unwrap_or_default().to_string_lossy());
        let command = term::sanitize(&no.command);
        term::say("");
        term::say(&format!("Add the command {command}? It makes {} beside {}. y adds it, any other key doesn't.", name(&link), name(&l.target)));
        match answer(next_key, wait) {
            Some(true) => {
                let made = make(id, l)?.with_context(|| format!("{} is there already", link.display()))?;
                // One that isn't remembered would never be mended.
                if let Err(e) = state::change_json::<Links>(file, |s| s.made.push(made)) {
                    remove(&link)?;
                    return Err(e);
                }
                term::say(&format!("  {DIM}added: {command} runs in a new terminal{RESET}"));
            }
            Some(false) => {
                state::change_json::<Links>(file, |s| s.declined.push(no))?;
                term::say(&format!("  {DIM}not added, and update won't ask again{RESET}"));
            }
            None => term::say(&format!("  {DIM}no answer, so it isn't added{RESET}")),
        }
    }
    Ok(())
}

/// Whether the next key is a y, or None when there is none in time.
fn answer(next_key: &mut dyn FnMut() -> Option<KeyEvent>, wait: Duration) -> Option<bool> {
    // Keys typed during the run answer nothing.
    while next_key().is_some() {}
    let end = Instant::now() + wait;
    while Instant::now() < end {
        if let Some(k) = next_key() {
            return Some(k.code == KeyCode::Char('y') && k.modifiers.is_empty());
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crossterm::event::KeyModifiers;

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
        fn ask(&self, keys: &[Option<char>]) {
            let mut keys = keys.iter();
            let mut next = || keys.next().copied().flatten().map(|c| KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE));
            offer_in(&self.file(), &[("Acme.Tool".into(), self.link.clone())], &mut next, Duration::from_millis(50)).unwrap();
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
            p.ask(&[None, Some('y')]);
            assert_eq!(p.runs().as_deref(), Some("1"));
            p
        }
    }

    #[test]
    fn a_y_adds_the_command_and_a_no_is_remembered() {
        let p = Package::new();
        // No answer, and a y typed before the question, add nothing and are asked again.
        p.ask(&[]);
        p.ask(&[Some('y'), None]);
        assert_eq!((p.runs(), p.links().declined.len()), (None, 0));
        p.ask(&[None, Some('n')]);
        p.ask(&[None, Some('y')]);
        assert_eq!((p.runs(), p.links().made.len()), (None, 0), "a no is for good");

        let p = Package::added();
        assert_eq!(p.links().made.len(), 1);
        // A file that is there is neither asked about nor written over.
        let p = Package::new();
        std::fs::write(p.command(), "mine").unwrap();
        p.ask(&[None, Some('y')]);
        assert_eq!((p.runs().as_deref(), p.links().made.len()), (Some("mine"), 0));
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
        assert_eq!(p.runs(), None, "the old folder keeps none");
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
        // One the user removed stays away.
        let p = Package::added();
        std::fs::remove_file(p.command()).unwrap();
        p.repair(Some(vec![p.link.clone()]));
        assert_eq!((p.runs(), p.links().made.len()), (None, 0));
    }

    #[test]
    fn a_state_that_cant_be_saved_leaves_no_link_unknown() {
        let p = Package::new();
        let keys = &mut [None, Some(KeyEvent::new(KeyCode::Char('y'), KeyModifiers::NONE))].into_iter();
        // It is read as none there, and then a folder is in its way.
        let mut next = || {
            let key = keys.next().flatten();
            if key.is_some() {
                std::fs::create_dir(p.file()).unwrap();
            }
            key
        };
        assert!(offer_in(&p.file(), &[("Acme.Tool".into(), p.link.clone())], &mut next, Duration::from_secs(1)).is_err());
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
