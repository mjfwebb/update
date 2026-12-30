//! Commands update adds for portable winget packages whose own name isn't found as one (see
//! portable.rs). Each is a hard link beside the program, whose folder is on PATH already. winget
//! knows nothing of it: after an upgrade it is still the old program, and after an uninstall it is
//! still there. So update remembers each one it made, and mends it after an install or uninstall
//! and at the start of a command, for what winget did by itself.

use crate::portable::{self, Link};
use crate::term::{self, DIM, RESET, YELLOW};
use crate::{state, step, sys};
use anyhow::{Context, Result};
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// What is kept between runs.
#[derive(Debug, Default, Serialize, Deserialize)]
struct Links {
    #[serde(default)]
    made: Vec<Made>,
    /// Links to an old program that still ran, moved out of the way until it ends.
    #[serde(default)]
    aside: Vec<Aside>,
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

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct Aside {
    path: PathBuf,
    /// As in `Made`.
    file: String,
}

#[derive(Debug, PartialEq, Serialize, Deserialize)]
struct Declined {
    id: String,
    command: String,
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

/// Deletes an old program moved aside. Whether it is still there, and update's.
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

/// How long a question waits. A run in a console nobody looks at must end.
const WAIT: Duration = Duration::from_secs(60);

/// Goes to the start of the line and clears it.
const WIPE: &str = "\r\x1b[2K";

/// What a run needs to offer commands.
#[derive(Clone)]
pub struct Offers {
    /// Holds the links.
    pub file: PathBuf,
    /// The commands of these packages that aren't found, with each one's package.
    pub find: fn(&[String]) -> Vec<(String, Link)>,
}

impl Offers {
    pub fn of_this_user() -> Offers {
        Offers { file: state::links(), find: missing }
    }
}

/// None with admin rights, as for `repair`.
fn missing(ids: &[String]) -> Vec<(String, Link)> {
    if ids.is_empty() || sys::is_elevated() {
        return Vec::new();
    }
    portable::misnamed_of(ids)
}

/// Offers a command for each program of the packages `ids` that runs only under another name.
/// Returns when a key that stops a run was last read here: it can have been meant for the run, and
/// so can the next one.
pub fn offer(o: &Offers, ids: &[String], next_key: &mut dyn FnMut() -> Option<KeyEvent>) -> Option<Instant> {
    let found = (o.find)(ids);
    if found.is_empty() {
        return None;
    }
    offer_noting_stops(&o.file, &found, next_key, WAIT)
}

fn offer_noting_stops(file: &Path, found: &[(String, Link)], next_key: &mut dyn FnMut() -> Option<KeyEvent>, wait: Duration) -> Option<Instant> {
    let mut stop_at = None;
    let mut noting = || {
        let k = next_key();
        if k.as_ref().is_some_and(crate::run::is_stop) {
            stop_at = Some(Instant::now());
        }
        k
    };
    if let Err(e) = offer_in(file, found, &mut noting, wait) {
        warn(&step::reason(&e));
    }
    stop_at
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
        drop_typed(next_key);
        term::say("");
        term::say(&format!(
            "Add the command {command}? It makes {} beside {}. Type y and Enter to add it, or n and Enter to never be asked again. Esc asks another time.",
            name(&link),
            name(&l.target)
        ));
        let said = answer(next_key, wait);
        term::raw(WIPE);
        match said {
            Some(true) => match add(file, id, l) {
                Ok(()) => term::say(&format!("  {DIM}added: {command} runs in a new terminal{RESET}")),
                Err(e) => warn(&step::reason(&e)),
            },
            Some(false) => {
                state::change_json::<Links>(file, |s| s.declined.push(no))?;
                term::say(&format!("  {DIM}not added, and update won't ask again{RESET}"));
            }
            None => {
                term::say(&format!("  {DIM}not added this time{RESET}"));
                return Ok(());
            }
        }
    }
    Ok(())
}

fn add(file: &Path, id: &str, l: &Link) -> Result<()> {
    let made = make(id, l)?.context("a file has that name already")?;
    let link = made.link.clone();
    // One that isn't remembered would never be mended.
    state::change_json::<Links>(file, |s| s.made.push(made)).or_else(|e| remove(&link).and(Err(e)))
}

/// Reads the keys typed before a question, which answer nothing. At most 10,000, whatever comes.
fn drop_typed(next_key: &mut dyn FnMut() -> Option<KeyEvent>) {
    for _ in 0..10_000 {
        if next_key().is_none() {
            return;
        }
    }
}

/// The answer: a line typed and ended with Enter, as one key alone can be a stray one or still
/// held down from before, and a no is for good. None for a key that stops a run, which can have
/// been meant for the install that has just ended, and when there is no answer in time.
fn answer(next_key: &mut dyn FnMut() -> Option<KeyEvent>, wait: Duration) -> Option<bool> {
    let end = Instant::now() + wait;
    let mut line = String::new();
    show(&line);
    while Instant::now() < end {
        let Some(k) = next_key() else {
            std::thread::sleep(Duration::from_millis(20));
            continue;
        };
        if crate::run::is_stop(&k) {
            return None;
        }
        if !(k.modifiers - KeyModifiers::SHIFT).is_empty() {
            continue;
        }
        match k.code {
            KeyCode::Enter => {
                let said = meaning(&line);
                if said.is_some() {
                    return said;
                }
                line.clear();
            }
            KeyCode::Backspace => _ = line.pop(),
            KeyCode::Char(c) => line.push(c),
            _ => continue,
        }
        show(&line);
    }
    None
}

/// What a line says. A key held a moment too long makes several of its letter.
fn meaning(line: &str) -> Option<bool> {
    let line = line.trim().to_lowercase();
    let only = |c| !line.is_empty() && line.chars().all(|l| l == c);
    if only('y') || line == "yes" {
        return Some(true);
    }
    (only('n') || line == "no").then_some(false)
}

/// Shows the line typed so far, in place of the one before.
fn show(line: &str) {
    let line = term::cut(&term::sanitize(line), 20); // allowed: an answer is short, and a key held down types on and on
    term::raw(&format!("{WIPE}{}  > {line}", term::margin()));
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
        fn ask(&self, keys: &str) -> Option<Instant> {
            self.ask_after("", keys)
        }
        /// `typed` is there before the question.
        fn ask_after(&self, typed: &str, keys: &str) -> Option<Instant> {
            let mut keys = typed.chars().map(Some).chain([None]).chain(keys.chars().map(Some));
            let key = |c| match c {
                '\x1b' => KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE),
                '\x03' => KeyEvent::new(KeyCode::Char('C'), KeyModifiers::CONTROL),
                '\x18' => KeyEvent::new(KeyCode::Up, KeyModifiers::NONE),
                '\x0e' => KeyEvent::new(KeyCode::Char('n'), KeyModifiers::ALT),
                '\r' => KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
                '\x08' => KeyEvent::new(KeyCode::Backspace, KeyModifiers::NONE),
                c => KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE),
            };
            let mut next = || keys.next().flatten().map(key);
            offer_noting_stops(&self.file(), &[("Acme.Tool".into(), self.link.clone())], &mut next, Duration::from_millis(50))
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
            p.ask("y\r");
            assert_eq!(p.runs().as_deref(), Some("1"));
            p
        }
    }

    #[test]
    fn a_y_adds_the_command_and_a_no_is_remembered() {
        let p = Package::new();
        // No answer, and a y typed before the question, add nothing and are asked again.
        assert_eq!(p.ask(""), None);
        assert_eq!(p.ask_after("y\ry\rn\r", ""), None);
        // Nor do the keys that were to stop the install. '\x03' is Ctrl+C with Caps Lock on.
        assert!(p.ask("\x1by\r").is_some(), "the next Esc is then the run's too");
        assert!(p.ask_after("\x1b", "").is_some());
        p.ask("y\x03\r");
        // Nor does a key without Enter, another line, or Alt+N ('\x0e').
        for keys in ["y", "nnn", "\r\r", "npm i\r", "any\r", "yn\r", "x\r", "\x0e\r", "n\x08\r"] {
            p.ask(keys);
        }
        assert_eq!((p.runs(), p.links().declined.len()), (None, 0));
        p.ask("n\r");
        p.ask("y\r");
        assert_eq!((p.runs(), p.links().made.len()), (None, 0), "a no is for good");

        let p = Package::new();
        // A line that is no answer goes, and the wheel ('\x18' is Up) changes nothing.
        p.ask("npm\rY\x18E\x08es\r");
        assert_eq!((p.runs().as_deref(), p.links().made.len()), (Some("1"), 1));
        // A file that is there is neither asked about nor written over.
        let p = Package::new();
        std::fs::write(p.command(), "mine").unwrap();
        p.ask("y\r");
        assert_eq!((p.runs().as_deref(), p.links().made.len()), (Some("mine"), 0));
    }

    #[test]
    fn a_key_held_down_answers_one_question_at_most() {
        let ask = |keys: &str| {
            let (a, b) = (Package::new(), Package::new());
            let found = [&a, &b].map(|p| ("Acme.Tool".to_string(), p.link.clone()));
            // '.' is a look that finds nothing.
            let code = |c| if c == '\r' { KeyCode::Enter } else { KeyCode::Char(c) };
            let mut keys = keys.chars().map(|c| (c != '.').then(|| KeyEvent::new(code(c), KeyModifiers::NONE)));
            offer_noting_stops(&a.file(), &found, &mut || keys.next().flatten(), Duration::from_millis(50));
            (a.runs().is_some(), b.runs().is_some(), a.links().declined.len())
        };
        for held in ["y", "\r", "y\r"] {
            assert_eq!(ask(&format!(".yyy\r{held}{held}.{}", held[..1].repeat(9))), (true, false, 0), "{held:?}");
        }
        assert_eq!(ask(".n\r\rn.nnn"), (false, false, 1));
        assert_eq!(ask(".y\r.y\r"), (true, true, 0));
        assert_eq!(ask("nnn.nnn"), (false, false, 0), "held since before the first");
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
        p.ask("y\r");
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
        let key = |c| Some(KeyEvent::new(c, KeyModifiers::NONE));
        let keys = &mut [None, key(KeyCode::Char('y')), key(KeyCode::Enter)].into_iter();
        // It is read as none there, and then a folder is in its way.
        let mut next = || {
            let key = keys.next().flatten();
            if key.is_some_and(|k| k.code == KeyCode::Enter) {
                std::fs::create_dir(p.file()).unwrap();
            }
            key
        };
        offer_in(&p.file(), &[("Acme.Tool".into(), p.link.clone())], &mut next, Duration::from_secs(1)).unwrap();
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
