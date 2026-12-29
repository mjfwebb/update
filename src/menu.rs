//! The full-screen menu. Checks run in threads while the menu is up, and each row fills in as
//! its check finishes. Until then a row shows the result saved at the end of the last run,
//! dimmed. A row with a fresh check from earlier in the session (see `Session`) isn't checked
//! again.

use crate::check::{Action, Check, Place, State};
use crate::copies::{Choice, Copies, Removal};
use crate::providers::{self, P};
use anyhow::Result;
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::{Duration, Instant};

mod checks;
mod screen;
mod views;
use crate::state::{read_disabled, set_disabled};
use screen::*;

/// How long a check stays good between runs: rows a run didn't touch keep theirs.
const FRESH_FOR: Duration = Duration::from_secs(10 * 60);

/// A check's result with the ticket of the row that asked for it.
type Ticketed = (u64, Check);

/// What the menu keeps from one showing to the next in a session: each row's fresh check, so
/// after a run only the rows that ran are checked again, and a line to show at the top.
#[derive(Default)]
pub struct Session {
    fresh: BTreeMap<String, (Check, Instant)>,
    checked_at: Option<String>,
    /// Shown in the title line when the menu comes back (the last run's results).
    pub flash: Option<String>,
    /// The last run's log, which the l key shows.
    pub last_log: Option<PathBuf>,
    /// Set when the menu ended on the + key: the caller opens the discover picker.
    pub discover: bool,
    /// Why each row failed in its last run, kept on its next checks as a warning: a failed
    /// install can leave a row that looks current, such as a group whose failed package is no
    /// longer installed.
    pub failed: BTreeMap<String, String>,
    /// The check threads' channel and the checks still running, by row, so a check that runs
    /// while the menu is away comes back to it, and no row is checked twice at once.
    channel: Option<(mpsc::Sender<Ticketed>, mpsc::Receiver<Ticketed>)>,
    running: BTreeMap<String, u64>,
    next_ticket: u64,
}

impl Session {
    /// Keeps each row's failure from a run, until a later run of the row ends well. A row that
    /// didn't run to an end (skipped, cancelled, not installed) keeps what it had.
    pub fn record(&mut self, results: &[(String, crate::run::Ended)]) {
        use crate::run::Ended;
        for (name, r) in results {
            match r {
                Ended::Failed(why) => {
                    self.failed.insert(name.clone(), why.clone());
                }
                Ended::Updated | Ended::Uninstalled | Ended::CleanedUp | Ended::UpToDate => {
                    self.failed.remove(name);
                }
                Ended::NotInstalled | Ended::CheckFailed | Ended::Cancelled | Ended::Skipped => {}
            }
        }
    }

    /// Drops the checks of rows whose state just changed (they ran).
    pub fn forget(&mut self, names: &[String]) {
        for n in names {
            self.fresh.remove(n);
            // A check from before the run would come back with the old state.
            self.running.remove(n);
        }
        self.checked_at = None;
    }
}

/// Opens a URL in the browser.
pub type Opener<'a> = Box<dyn FnMut(&str) -> Result<()> + 'a>;

/// What the menu reads keys from and draws to; tests pass their own.
pub struct Io<'a> {
    /// The next key, waiting at most the given time for one.
    pub next_key: Box<dyn FnMut(Duration) -> Option<KeyEvent> + 'a>,
    pub write: Box<dyn FnMut(&str) + 'a>,
    /// (width, height); height 0 means: don't pin the key bar to the bottom.
    pub size: Box<dyn FnMut() -> (usize, usize) + 'a>,
    pub open: Opener<'a>,
}

impl Io<'static> {
    pub fn console() -> Self {
        Io {
            next_key: Box::new(|wait| {
                use crossterm::event::{Event, KeyEventKind, poll, read};
                // Waiting on the console answers a key as soon as it comes.
                let mut wait = wait;
                while poll(wait).unwrap_or(false) {
                    wait = Duration::ZERO;
                    if let Ok(Event::Key(k)) = read()
                        && k.kind != KeyEventKind::Release
                    {
                        return Some(k);
                    }
                }
                None
            }),
            write: Box::new(crate::term::raw),
            size: Box::new(|| crossterm::terminal::size().map(|(w, h)| (w as usize, h as usize)).unwrap_or((120, 30))),
            open: Box::new(crate::sys::open_url),
        }
    }
}

pub struct Paths {
    /// The last run's results ('None' to neither read nor save them).
    pub cache: Option<PathBuf>,
    /// The saved `winget list`, which r drops ('None' to leave it).
    pub winget_list: Option<PathBuf>,
    /// The disabled providers.
    pub disabled: Option<PathBuf>,
    /// Where providers are added, for the line under the rows.
    pub config: PathBuf,
}

struct Row {
    p: P,
    name: String,
    check: Option<Check>,
    cached: Option<Check>,
    /// The check thread's ticket while one runs; a result with another ticket is dropped.
    ticket: Option<u64>,
    /// When `check` came back.
    checked: Option<Instant>,
    selected: bool,
}

impl Row {
    fn shown(&self) -> Option<&Check> {
        self.check.as_ref().or(self.cached.as_ref())
    }
}

struct VersionPick {
    row: usize,
    list: Vec<String>,
    cursor: usize,
    top: usize,
    page: usize,
}

/// What to do with a program's several copies (the u key on such a row).
struct CopyPick {
    row: usize,
    copies: Copies,
    cursor: usize,
}

struct Menu<'a> {
    io: Io<'a>,
    paths: &'a Paths,
    rows: Vec<Row>,
    hidden: Vec<Row>,
    cursor: usize,
    top: usize,
    /// How many rows the last frame had room for: PgUp and PgDn move by this.
    page: usize,
    flash: Option<String>,
    vpick: Option<VersionPick>,
    /// The disabled list (e key) is open, with its cursor.
    epick: Option<usize>,
    cpick: Option<CopyPick>,
    /// The row waiting for y to uninstall (u key), and which of its copies when it has several.
    confirm: Option<(usize, Option<Choice>)>,
    checked_at: Option<String>,
    saved: BTreeMap<String, serde_json::Value>,
    tx: mpsc::Sender<(u64, Check)>,
    rx: mpsc::Receiver<(u64, Check)>,
    next_ticket: u64,
    scr: Screen,
    /// When the menu opened, for the spinner.
    born: Instant,
    /// The last run's log, for l.
    last_log: Option<PathBuf>,
    discover: bool,
    /// The rows shown are those whose name or title holds this (the / key).
    filter: String,
    /// Keys go into `filter` until Enter or Esc.
    typing: bool,
    /// See `Session::failed`.
    failed: BTreeMap<String, String>,
}

/// Shows the menu. Returns the picked providers with their fresh checks (a picked version or an
/// uninstall rides on the check), or None on quit. Rows with a check in `session` younger than
/// FRESH_FOR show it without checking again.
pub fn show(ps: &[P], io: Io, paths: &Paths, session: &mut Session) -> Option<Vec<(P, Check)>> {
    let (tx, rx) = session.channel.take().unwrap_or_else(mpsc::channel);
    let saved: BTreeMap<String, serde_json::Value> = paths.cache.as_ref().and_then(|p| crate::state::read_json(p).ok().flatten()).unwrap_or_default();
    let (off, off_error) = match read_disabled(paths.disabled.as_deref()) {
        Ok(v) => (v, None),
        Err(e) => (Vec::new(), Some(format!("disabled.json {}: fix or delete it to use d and e", disabled_problem(&e)))),
    };
    let mut rows = Vec::new();
    let mut hidden = Vec::new();
    for p in ps {
        let name = p.meta().name.clone();
        // Nothing starts selected, so Enter updates only the row under the cursor until a row is
        // picked.
        let cached = saved.get(&name).and_then(|v| serde_json::from_value::<Check>(v.clone()).ok());
        // A check still running is newer than any kept one, so it wins.
        let ticket = session.running.get(&name).copied();
        let (check, checked) = match session.fresh.get(&name) {
            Some((c, at)) if ticket.is_none() && at.elapsed() < FRESH_FOR => (Some(c.clone()), Some(*at)),
            _ => (None, None),
        };
        let r = Row { p: p.clone(), name, check, cached, ticket, checked, selected: false };
        if off.contains(&r.name) { hidden.push(r) } else { rows.push(r) }
    }
    if rows.is_empty() {
        rows = std::mem::take(&mut hidden);
    }
    let mut m = Menu {
        io,
        paths,
        rows,
        hidden,
        cursor: 0,
        top: 0,
        page: 10,
        flash: off_error.or_else(|| session.flash.take()),
        vpick: None,
        epick: None,
        cpick: None,
        confirm: None,
        checked_at: session.checked_at.clone(),
        saved,
        tx,
        rx,
        next_ticket: session.next_ticket,
        scr: Screen::default(),
        born: Instant::now(),
        last_log: session.last_log.clone(),
        discover: false,
        filter: String::new(),
        typing: false,
        failed: session.failed.clone(),
    };
    // The caller keeps the terminal on its alternate screen around this, and the runs in
    // between happen there too, so nothing is left in the shell's history.
    (m.io.write)("\x1b[?25l");
    let r = m.run();
    (m.io.write)("\x1b[?25h");
    for row in m.rows.iter().chain(&m.hidden) {
        match (&row.check, row.checked) {
            (Some(c), Some(at)) => {
                session.fresh.insert(row.name.clone(), (c.clone(), at));
            }
            // Checking again (r): the kept check is older than the one on its way.
            _ if row.ticket.is_some() => {
                session.fresh.remove(&row.name);
            }
            _ => {}
        }
    }
    session.running = m.rows.iter().chain(&m.hidden).filter_map(|r| Some((r.name.clone(), r.ticket?))).collect();
    session.checked_at = m.checked_at.clone();
    session.discover = m.discover;
    session.next_ticket = m.next_ticket;
    session.channel = Some((m.tx, m.rx));
    r
}

impl Menu<'_> {
    /// The indexes of the rows the filter lets through, in order.
    fn shown_rows(&self) -> Vec<usize> {
        let f = self.filter.to_lowercase();
        let hit = |r: &Row| r.name.to_lowercase().contains(&f) || r.shown().and_then(|c| c.title.as_deref()).is_some_and(|t| t.to_lowercase().contains(&f));
        (0..self.rows.len()).filter(|&i| f.is_empty() || hit(&self.rows[i])).collect()
    }

    /// Moves the cursor onto a row the filter shows, when its own row is filtered out.
    fn keep_cursor_shown(&mut self) {
        let shown = self.shown_rows();
        if !shown.contains(&self.cursor)
            && let Some(&first) = shown.first()
        {
            self.cursor = first;
        }
    }

    /// The rows to run, once their checks are in: what the key handler returns. None (back to
    /// the menu) when Esc stopped the wait.
    fn picked(&mut self, idx: Vec<usize>, change: impl Fn(&mut Check)) -> Option<Option<Vec<(P, Check)>>> {
        if !self.wait_for(&idx) {
            self.flash = Some("stopped waiting; nothing ran".into());
            return None;
        }
        Some(Some(
            idx.into_iter()
                .map(|i| {
                    // The picked version or uninstall rides on a copy, so the row keeps its own.
                    let mut c = self.rows[i].check.clone().unwrap();
                    change(&mut c);
                    (self.rows[i].p.clone(), c)
                })
                .collect(),
        ))
    }

    /// Ends the menu with the uninstall of a row, or of some of its copies.
    fn uninstall(&mut self, row: usize, removal: Option<Removal>) -> Option<Option<Vec<(P, Check)>>> {
        self.picked(vec![row], move |c| (c.action, c.removal) = (Some(Action::Uninstall), removal.clone()))
    }

    fn draw(&mut self) {
        let text = if self.vpick.is_some() {
            self.version_screen()
        } else if self.epick.is_some() {
            self.enable_screen()
        } else if self.cpick.is_some() {
            self.copies_screen()
        } else {
            self.main_screen()
        };
        // The checks run programs that rename the console (npm view does), and a second
        // `update` finds this menu's tab by its title, so the title is set again with each frame.
        (self.io.write)(&format!("\x1b]0;{}\x07", crate::tab::TITLE));
        (self.io.write)(&text);
    }

    /// The last run's log in place of the menu, from body line `top` (None: its end). Returns
    /// the top line drawn and the highest top there is.
    fn show_log(&mut self, text: &str, top: Option<usize>) -> (usize, usize) {
        let (w, h) = (self.io.size)();
        let s = Screen::new(w, h);
        let pad = " ".repeat(s.left);
        // Wrapped, not cut: the end of a long line is often the reason a step failed.
        let body: Vec<String> = text.lines().flat_map(|l| crate::term::fit(l, s.w.saturating_sub(3), None)).collect();
        let room = h.saturating_sub(4).max(1);
        let last = body.len().saturating_sub(room);
        let top = top.unwrap_or(last).min(last);
        let hint = if last > 0 { "↑↓ PgUp PgDn scroll · any other key goes back" } else { "any key goes back" };
        let mut lines = s.head("  last run", &[seg(hint, pal::DIM)]);
        lines.extend(body[top..(top + room).min(body.len())].iter().map(|l| format!("  {l}")));
        (self.io.write)(&format!("\x1b[H{}\x1b[J", lines.iter().map(|l| format!("{pad}{l}\x1b[K")).collect::<Vec<_>>().join("\n")));
        (top, last)
    }

    fn run(&mut self) -> Option<Vec<(P, Check)>> {
        self.start_missing();
        let mut dirty = true;
        let mut drawn = Instant::now();
        loop {
            if self.receive() {
                dirty = true;
            }
            // The spinner of rows still being checked moves every 100 ms.
            if self.checking() && drawn.elapsed() >= Duration::from_millis(100) {
                dirty = true;
            }
            let (w, h) = (self.io.size)();
            if (w, h) != (self.scr.w, self.scr.h) {
                self.scr = Screen::new(w, h);
                dirty = true;
            }
            if dirty {
                self.draw();
                drawn = Instant::now();
                dirty = false;
            }
            let wait = if self.checking() { Duration::from_millis(50) } else { Duration::from_millis(250) };
            let Some(k) = (self.io.next_key)(wait) else { continue };
            dirty = true;
            self.flash = None;
            if let Some(out) = self.key(k) {
                return out;
            }
        }
    }

    /// Handles a key; Some(result) ends the menu.
    fn key(&mut self, k: KeyEvent) -> Option<Option<Vec<(P, Check)>>> {
        let ch = match k.code {
            KeyCode::Char(c) if !k.modifiers.contains(KeyModifiers::CONTROL) => Some(c),
            _ => None,
        };
        // Ctrl+C quits from any screen of the menu, as it would end a program in the shell.
        if k.code == KeyCode::Char('c') && k.modifiers.contains(KeyModifiers::CONTROL) {
            return Some(None);
        }
        if let Some((i, choice)) = self.confirm.take() {
            if ch != Some('y') {
                self.flash = Some(format!("kept {}", self.rows[i].name));
                return None;
            }
            return self.uninstall(i, choice.map(|c| c.removal));
        }
        if let Some(v) = &mut self.cpick {
            let n = v.copies.choices.len();
            match (k.code, ch) {
                (KeyCode::Up, _) | (_, Some('k')) => v.cursor = v.cursor.saturating_sub(1),
                (KeyCode::Down, _) | (_, Some('j')) => v.cursor = (v.cursor + 1).min(n - 1),
                (KeyCode::Esc, _) | (_, Some('q')) => self.cpick = None,
                (KeyCode::Enter, _) => {
                    let (row, choice) = (v.row, v.copies.choices[v.cursor].clone());
                    self.cpick = None;
                    if !choice.ask {
                        return self.uninstall(row, Some(choice.removal));
                    }
                    // It removes something for good, so it is asked about as any uninstall is.
                    self.confirm = Some((row, Some(choice)));
                }
                _ => {}
            }
            return None;
        }
        if let Some(cur) = self.epick {
            let n = self.hidden.len();
            match (k.code, ch) {
                (KeyCode::Up, _) | (_, Some('k')) => self.epick = Some(cur.saturating_sub(1)),
                (KeyCode::Down, _) | (_, Some('j')) => self.epick = Some((cur + 1).min(n - 1)),
                (KeyCode::Esc, _) | (_, Some('q')) => self.epick = None,
                (KeyCode::Enter, _) | (_, Some(' ')) => {
                    // Back into the menu in name order, with a fresh check.
                    let r = self.hidden.remove(cur);
                    let name = r.name.clone();
                    self.rows.push(r);
                    self.rows.sort_by(|a, b| a.name.cmp(&b.name));
                    let i = self.rows.iter().position(|r| r.name == name).unwrap();
                    if self.rows[i].ticket.is_none() {
                        self.checked_at = None;
                        self.start_check(i);
                    }
                    self.cursor = i;
                    self.flash = Some(format!("enabled {name}"));
                    self.save_disabled(&name, false);
                    self.epick = if self.hidden.is_empty() { None } else { Some(cur.min(self.hidden.len() - 1)) };
                }
                _ => {}
            }
            return None;
        }
        if let Some(v) = &mut self.vpick {
            let n = v.list.len();
            let mut cur = v.cursor as isize;
            match (k.code, ch) {
                (KeyCode::Up, _) | (_, Some('k')) => cur -= 1,
                (KeyCode::Down, _) | (_, Some('j')) => cur += 1,
                (KeyCode::PageUp, _) => cur -= v.page as isize,
                (KeyCode::PageDown, _) => cur += v.page as isize,
                (KeyCode::Home, _) => cur = 0,
                (KeyCode::End, _) => cur = n as isize - 1,
                (KeyCode::Esc, _) | (_, Some('q')) => {
                    self.vpick = None;
                    return None;
                }
                (KeyCode::Enter, _) => {
                    let (row, version) = (v.row, v.list[v.cursor].clone());
                    return self.picked(vec![row], move |c| c.version = Some(version.clone()));
                }
                _ => {}
            }
            v.cursor = cur.clamp(0, n as isize - 1) as usize;
            return None;
        }
        let n = self.rows.len();
        let shown = self.shown_rows();
        // Up and Down go through the rows shown, wrapping round.
        let (now, at) = (self.cursor, shown.iter().position(|&i| i == self.cursor).unwrap_or(0));
        let step = |by: usize| shown.get((at + by) % shown.len().max(1)).copied().unwrap_or(now);
        let m = shown.len().max(1);
        // PgUp, PgDn, Home and End stop at the first and last row shown.
        let to = match k.code {
            KeyCode::PageUp => Some(at.saturating_sub(self.page)),
            KeyCode::PageDown => Some(at + self.page),
            KeyCode::Home => Some(0),
            KeyCode::End => Some(m - 1),
            _ => None,
        };
        if let Some(to) = to {
            self.cursor = shown.get(to.min(m - 1)).copied().unwrap_or(now);
            return None;
        }
        if self.typing {
            match k.code {
                KeyCode::Up => self.cursor = step(m - 1),
                KeyCode::Down => self.cursor = step(1),
                KeyCode::Enter => self.typing = false,
                KeyCode::Esc => (self.typing, self.filter) = (false, String::new()),
                KeyCode::Backspace => _ = self.filter.pop(),
                _ => {
                    if let Some(c) = ch {
                        self.filter.push(c);
                    }
                }
            }
            self.keep_cursor_shown();
            return None;
        }
        let none_shown = shown.is_empty() && !(k.code == KeyCode::Enter && self.rows.iter().any(|r| r.selected));
        match (k.code, ch) {
            (_, Some('/')) => self.typing = true,
            (KeyCode::Up, _) | (_, Some('k')) => self.cursor = step(m - 1),
            (KeyCode::Down, _) | (_, Some('j')) => self.cursor = step(1),
            // With no row shown, the keys that act on the row under the cursor do nothing.
            (_, Some(' ' | 'o' | 'v' | 'u' | 'd')) | (KeyCode::Enter, _) if none_shown => {
                self.flash = Some(format!("no program matches \"{}\" · Esc clears the filter", self.filter));
            }
            (_, Some(' ')) => self.rows[self.cursor].selected ^= true,
            (KeyCode::Esc, _) if !self.filter.is_empty() => {
                self.filter.clear();
                self.keep_cursor_shown();
            }
            (KeyCode::Esc, _) | (_, Some('q')) => return Some(None),
            (_, Some('+')) => {
                self.discover = true;
                return Some(None);
            }
            (KeyCode::Enter, _) => {
                let mut idx: Vec<usize> = (0..n).filter(|&i| self.rows[i].selected).collect();
                if idx.is_empty() {
                    // A run would only check it again and skip it.
                    let r = &self.rows[self.cursor];
                    if r.check.as_ref().is_some_and(|c| !c.update && c.installed.is_some()) {
                        let pick = if r.p.has_versions() { " · v picks a version" } else { "" };
                        self.flash = Some(format!("{} is up to date{pick}", r.name));
                        return None;
                    }
                    idx.push(self.cursor);
                }
                // A row picked here that isn't installed is installed: a run alone would skip it.
                return self.picked(idx, |c| {
                    if c.installed.is_none() && c.error.is_none() {
                        c.action = Some(Action::Install);
                    }
                });
            }
            // All with updates, except those whose check says not to (a new major version):
            // space adds one of those on purpose. With a filter, only the rows shown change.
            (_, Some('a')) => {
                for &i in &shown {
                    let r = &mut self.rows[i];
                    r.selected = r.shown().is_some_and(|c| c.update && c.select);
                }
            }
            (_, Some('n')) => self.rows.iter_mut().for_each(|r| r.selected = false),
            (_, Some('o')) => {
                let name = self.rows[self.cursor].name.clone();
                if !self.rows[self.cursor].p.has_notes() {
                    self.flash = Some(format!("{name} has no release notes link"));
                    return None;
                }
                // Finding the URL can take a second (winget show), so say so first.
                self.flash = Some(format!("opening {name} release notes…"));
                self.draw();
                let r = &self.rows[self.cursor];
                let c = r.shown().cloned().unwrap_or_default();
                self.flash = Some(match providers::lookup(|| r.p.notes_url(&c)) {
                    // Only a web link: a manifest's file: or share path would start a program. A
                    // plain http link opens as https, as the network can rewrite an http page.
                    Ok(Some(u)) if !u.starts_with("https://") && !u.starts_with("http://") => {
                        format!("{name}'s notes link isn't a web link: {}", crate::term::sanitize(&u))
                    }
                    Ok(Some(u)) => match (self.io.open)(&u.replacen("http://", "https://", 1)) {
                        Ok(()) => format!("opened {}", crate::term::sanitize(&u)),
                        Err(e) => crate::term::sanitize(&format!("{e}")),
                    },
                    Ok(None) => format!("{name} has no release notes link"),
                    Err(e) => format!("couldn't find {name} release notes: {}", crate::step::reason(&e)),
                });
            }
            (_, Some('v')) => {
                let r = &self.rows[self.cursor];
                let name = r.name.clone();
                if !r.p.has_versions() {
                    self.flash = Some(format!("{name} can't pick a version"));
                    return None;
                }
                // winget show --versions takes a second or two, so say so first.
                self.flash = Some(format!("listing {name} versions…"));
                self.draw();
                self.flash = None;
                let r = &self.rows[self.cursor];
                let c = r.shown().cloned().unwrap_or_default();
                match providers::lookup(|| r.p.versions()) {
                    Ok(list) if !list.is_empty() => {
                        let at = c.installed.as_ref().and_then(|i| list.iter().position(|v| v == i)).unwrap_or(0);
                        self.vpick = Some(VersionPick { row: self.cursor, list, cursor: at, top: 0, page: 10 });
                    }
                    Ok(_) => self.flash = Some(format!("{name} lists no versions")),
                    Err(e) => self.flash = Some(format!("couldn't list {name} versions: {}", crate::step::reason(&e))),
                }
            }
            (_, Some('u')) => {
                let r = &self.rows[self.cursor];
                if !r.p.has_uninstall() {
                    self.flash = Some(format!("{} can't be uninstalled from here", r.name));
                } else if r.shown().is_none_or(|c| c.installed.is_none()) {
                    self.flash = Some(format!("{} isn't installed", r.name));
                } else if let Some(copies) = r.shown().and_then(|c| c.copies.clone()).filter(|c| !c.choices.is_empty()) {
                    self.cpick = Some(CopyPick { row: self.cursor, copies, cursor: 0 });
                } else {
                    self.confirm = Some((self.cursor, None));
                }
            }
            (_, Some('d')) => {
                if n <= 1 {
                    self.flash = Some("can't disable the last provider".into());
                    return None;
                }
                // A running check goes on, so e brings the row back to it, not to a second one.
                let mut r = self.rows.remove(self.cursor);
                r.selected = false;
                let name = r.name.clone();
                self.hidden.push(r);
                self.hidden.sort_by(|a, b| a.name.cmp(&b.name));
                self.cursor = self.cursor.min(self.rows.len() - 1);
                self.keep_cursor_shown();
                self.flash = Some(format!("disabled {name} · e brings it back"));
                self.save_disabled(&name, true);
            }
            (_, Some('e')) => {
                if self.hidden.is_empty() {
                    self.flash = Some("no disabled providers".into());
                } else {
                    self.epick = Some(0);
                }
            }
            (_, Some('r')) => self.start_all(),
            // l shows the last run's log until a key.
            (_, Some('l')) => {
                let read = |p: &std::path::Path| crate::state::read_capped(p, crate::state::MAX_STATE).ok();
                // Only colours come back from the file, so its paths are linked again here.
                let coloured =
                    |p: &PathBuf| read(&crate::term::coloured_log(p)).map(|t| t.lines().map(crate::term::only_colours).collect::<Vec<_>>().join("\n"));
                let plain = |p: &PathBuf| read(p).map(|t| t.lines().map(crate::term::sanitize).collect::<Vec<_>>().join("\n"));
                let Some(text) = self.last_log.as_ref().and_then(|p| coloured(p).or_else(|| plain(p))).map(|t| crate::term::path_links(&t)) else {
                    self.flash = Some("no run yet in this session".into());
                    return None;
                };
                // The wheel comes as Up and Down: the alternate screen has no scrollback.
                let page = (self.io.size)().1.saturating_sub(5).max(1);
                let (mut top, mut last) = self.show_log(&text, None);
                loop {
                    let Some(k) = (self.io.next_key)(Duration::from_millis(250)) else { continue };
                    let want = match k.code {
                        KeyCode::Up => top.saturating_sub(1),
                        KeyCode::Down => top + 1,
                        KeyCode::PageUp => top.saturating_sub(page),
                        KeyCode::PageDown => top + page,
                        KeyCode::Home => 0,
                        KeyCode::End => last,
                        _ => break,
                    };
                    (top, last) = self.show_log(&text, Some(want));
                }
                self.scr = Screen::default();
            }
            _ => {}
        }
        None
    }

    fn save_disabled(&mut self, name: &str, off: bool) {
        if let Err(e) = set_disabled(self.paths.disabled.as_deref(), name, off) {
            self.flash = Some(format!("not saved: disabled.json {}", disabled_problem(&e)));
        }
    }
}

/// Why disabled.json can't be used, short enough for the flash line.
fn disabled_problem(e: &anyhow::Error) -> String {
    if e.chain().any(|c| c.is::<serde_json::Error>()) {
        "doesn't parse".into()
    } else {
        format!("can't be read ({})", crate::term::sanitize(&e.root_cause().to_string()))
    }
}

mod pick;
pub use pick::{Pick, pick};

#[cfg(test)]
mod tests;
