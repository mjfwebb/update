//! Running the installs. Each runs in a child process of this program (`update __install`), so
//! Esc twice can kill it and everything it started.

use crate::check::{Check, Place};
use crate::copies::Removal;
use crate::providers::{self, P};
use crate::state;
use crate::step;
use crate::sys;
use crate::term::{self, ACCENT_BOLD, BOLD, DIM, FAINT, GREEN, GREEN_BOLD, RED, RESET, YELLOW};
use anyhow::{Context, Result, anyhow};
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

const KEEP_LOGS: usize = 30;

pub struct Outcome {
    /// Nothing failed.
    pub ok: bool,
    /// The user stopped it.
    pub cancelled: bool,
    /// Each provider's name and how it ended.
    pub results: Vec<(String, Ended)>,
    /// The run's log.
    pub log: PathBuf,
    /// When the run read its last stop key: the screen after the run drops one that comes within
    /// 5 s of it, which was meant for the run.
    pub stop_at: Option<Instant>,
}

/// How one row of a run ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Ended {
    Updated,
    Uninstalled,
    /// A copy of several was removed, or all were and it was installed once.
    CleanedUp,
    UpToDate,
    NotInstalled,
    CheckFailed,
    Failed(String),
    Cancelled,
    /// A row after a cancel doesn't run.
    Skipped,
}

impl Ended {
    /// The install child's result: "updated", "uninstalled", "cleaned up" or "failed: <reason>".
    fn from_child(text: &str) -> Ended {
        match text.trim() {
            "updated" => Ended::Updated,
            "uninstalled" => Ended::Uninstalled,
            "cleaned up" => Ended::CleanedUp,
            // Read from the child: shown as text, whatever it holds.
            t => Ended::Failed(term::sanitize(t.strip_prefix("failed: ").unwrap_or(t))),
        }
    }

    pub fn failed(&self) -> bool {
        matches!(self, Ended::Failed(_) | Ended::CheckFailed)
    }

    fn color(&self) -> &'static str {
        match self {
            Ended::Updated | Ended::Uninstalled | Ended::CleanedUp => GREEN,
            Ended::Failed(_) | Ended::CheckFailed => RED,
            Ended::Cancelled | Ended::Skipped => YELLOW,
            Ended::UpToDate | Ended::NotInstalled => FAINT,
        }
    }
}

impl std::fmt::Display for Ended {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        match self {
            Ended::Updated => f.write_str("updated"),
            Ended::Uninstalled => f.write_str("uninstalled"),
            Ended::CleanedUp => f.write_str("cleaned up"),
            Ended::UpToDate => f.write_str("up to date"),
            Ended::NotInstalled => f.write_str("not installed"),
            Ended::CheckFailed => f.write_str("check failed"),
            Ended::Failed(why) => write!(f, "failed: {why}"),
            Ended::Cancelled => f.write_str("cancelled"),
            Ended::Skipped => f.write_str("skipped (cancelled)"),
        }
    }
}

/// What a run needs besides the providers.
#[derive(Clone)]
pub struct Opts {
    /// Install even when current.
    pub force: bool,
    /// This program, which runs each install as `update __install`.
    pub exe: PathBuf,
    /// The providers.toml the installs read.
    pub config: PathBuf,
    /// Where the run's log goes; the last 30 are kept.
    pub log_dir: PathBuf,
    /// The saved version lists, whose installed version a run keeps right.
    pub versions: PathBuf,
    /// The saved `winget list`, which a run that didn't end well drops.
    pub winget_list: PathBuf,
    /// Turn back off what an update turned on at sign-in. Off in tests, which must not change
    /// this machine's startup list.
    pub keep_startup: bool,
    /// The desktops an install adds no icon to. None leaves its icons.
    pub desktop: Option<crate::desktop::Desktop>,
    /// The file with the commands update added: a run then offers one for a program that is found
    /// only under another name. None asks nothing.
    pub links: Option<PathBuf>,
    /// Started from the menu, which comes back after: the output is centred like the menu, and
    /// Esc says it goes back there. From a shell prompt it starts at the left edge.
    pub from_menu: bool,
}

pub fn log_dir() -> PathBuf {
    sys::local_dir().join("logs")
}

/// Runs the installs and prints a summary. `checks` are the menu's, or None to check first.
/// A cancel skips the providers after it.
pub fn run_updates(ps: &[P], checks: Option<Vec<Check>>, o: &Opts, next_key: &mut dyn FnMut() -> Option<KeyEvent>) -> Outcome {
    let log = o.log_dir.join(format!("{}.log", sys::local_stamp()));
    // With admin rights, a logs folder that is a link would send the log and the prune's deletes
    // somewhere else.
    let log_ok = state::refuse_links(&o.log_dir);
    if log_ok.is_ok() {
        let _ = std::fs::create_dir_all(&o.log_dir);
        let _ = term::open_log(&log);
    }
    term::set_centred(o.from_menu);
    if o.from_menu && term::is_tty() {
        // On the menu's screen, which it clears; the log keeps the run for the l key.
        term::raw("\x1b[2J\x1b[H");
    }
    if let Err(e) = &log_ok {
        term::say(&format!("{YELLOW}! no log kept: {}{RESET}", step::reason(e)));
    }
    let checks = checks.unwrap_or_else(|| {
        term::say("Checking...");
        providers::run_checks(ps)
    });
    // Once for the run, not under each program: it holds for every install.
    if term::is_tty() {
        let back = if o.from_menu { " and goes back to the menu" } else { "" };
        term::say(&format!("{ACCENT_BOLD}update{RESET}  {DIM}Esc twice cancels the install that is running{back}{RESET}"));
    }
    let mut results: Vec<(String, Ended)> = Vec::new();
    let mut cancelled = false;
    // One for the run: a second Esc cancels the install that runs then, also when the first
    // came during the program before it.
    let mut arm = Arm::default();
    let mut updated: Vec<String> = Vec::new();
    let desktop = o.desktop.as_ref().map(crate::desktop::Desktop::from_now);
    let n = ps.len();
    let mut order: Vec<_> = ps.iter().zip(checks).collect();
    // The self-update swaps the exe that every later install's child runs from, so it goes last.
    order.sort_by_key(|(p, _)| p.meta().name == providers::self_update::NAME);
    for (i, (p, c)) in order.into_iter().enumerate() {
        let name = p.meta().name.clone();
        if cancelled {
            results.push((name, Ended::Skipped));
            continue;
        }
        term::say("");
        term::say(&heading(&name, i + 1, n, &c));
        if let Some(e) = &c.error {
            term::say(&format!("  {RED}✗ check failed: {e}{RESET}")); // allowed: a Check's error, sanitized by run_check
            results.push((name, Ended::CheckFailed));
            continue;
        }
        if let Some(w) = c.warnings(Place::Run).filter(|_| !c.uninstalling()) {
            term::say(&format!("  {YELLOW}! {w}{RESET}"));
        }
        if !c.update && !o.force && c.version.is_none() && c.action.is_none() {
            if c.installed.is_none() {
                term::say("  not installed, skipped (--force installs it)");
                results.push((name, Ended::NotInstalled));
            } else {
                term::say("  up to date, skipped");
                results.push((name, Ended::UpToDate));
            }
            continue;
        }
        // An update keeps the user's start-at-sign-in choices; a first install keeps its own.
        let installs = !c.uninstalling() || c.removal.as_ref().is_some_and(Removal::installs);
        let startup = (o.keep_startup && c.installed.is_some() && installs).then(crate::startup::snapshot);
        let r = install_child(&name, &c, &log, &o.exe, &o.config, &mut arm, next_key).unwrap_or_else(|e| Ended::Failed(step::reason(&e)));
        if let Some(before) = startup {
            let (off, failed) = crate::startup::keep_choices(&before);
            if !off.is_empty() {
                term::say(&format!("  {DIM}kept off at sign-in: {}{RESET}", off.join(", ")));
            }
            if !failed.is_empty() {
                term::say(&format!("  {YELLOW}! the install turned on {} at sign-in; Task Manager's Startup apps turns it off{RESET}", failed.join(", ")));
            }
        }
        if let Some(desktop) = desktop.as_ref().filter(|_| installs) {
            let (gone, stayed) = desktop.remove_new();
            if let Some(l) = gone {
                term::say(&format!("  {DIM}{l}{RESET}"));
            }
            if let Some(l) = stayed {
                term::say(&format!("  {YELLOW}! {l}{RESET}"));
            }
        }
        cancelled = r == Ended::Cancelled;
        // What a failed or cancelled one did isn't known, and one that was ended can't drop the list.
        if r.failed() || cancelled {
            let _ = std::fs::remove_file(&o.winget_list);
        }
        match r {
            Ended::Updated => {
                updated.extend(p.winget_ids(&c));
                crate::versions::installed_now(&o.versions, &name, c.version.clone().or(c.latest.clone()));
            }
            Ended::Uninstalled => crate::versions::installed_now(&o.versions, &name, None),
            Ended::CleanedUp => {
                updated.extend(p.winget_ids(&c));
                let left = match &c.removal {
                    Some(Removal::One { left, .. }) => Some(left.clone()),
                    Some(Removal::CleanUp { version }) => Some(version.clone()),
                    Some(Removal::All) | None => None,
                };
                crate::versions::installed_now(&o.versions, &name, left);
            }
            _ => {}
        }
        results.push((name, r));
    }
    updated.sort();
    updated.dedup();
    if let Some(file) = o.links.as_ref().filter(|_| !cancelled) {
        arm.0 = crate::links::offer(file, &updated, next_key).or(arm.0);
    }
    term::say("");
    // A long result wraps under its own column, so the names stay a column of their own.
    for (name, r) in &results {
        term::say_hanging(&format!("{name:<20} {}{r}{RESET}", r.color()), Some(21));
    }
    term::say(&format!("{DIM}Log: {}{RESET}", term::path_links(&log.to_string_lossy())));
    term::close_log();
    if log_ok.is_ok() {
        prune_logs(&o.log_dir);
    }
    Outcome { ok: !results.iter().any(|(_, r)| r.failed()), cancelled, results, log, stop_at: arm.0 }
}

/// The line above a program's steps: its name, its place in the run, and its version with
/// what the run brings in the colour of that.
fn heading(name: &str, i: usize, n: usize, c: &Check) -> String {
    let to = if c.uninstalling() {
        let what = match &c.removal {
            Some(Removal::CleanUp { .. }) => "clean up".to_string(),
            Some(Removal::One { version, .. }) => format!("remove {version}"),
            Some(Removal::All) | None => "uninstall".to_string(),
        };
        format!(" → {RESET}{YELLOW}{what}")
    } else if let Some(v) = &c.version {
        format!(" → {RESET}{GREEN_BOLD}{v}{RESET}{DIM} (picked)")
    } else {
        // A current program shows its one version, not "1.8.2 → 1.8.2".
        c.latest.as_deref().filter(|_| c.update || c.installed.is_none()).map(|l| format!(" → {RESET}{GREEN_BOLD}{l}")).unwrap_or_default()
    };
    format!("{BOLD}{name}{RESET} {DIM}· {i} of {n} · {}{to}{RESET}", c.installed_text().unwrap_or_else(|| "not installed".into()))
}

fn prune_logs(dir: &Path) {
    let Ok(dir) = std::fs::read_dir(dir) else { return };
    let mut logs: Vec<PathBuf> = dir.flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|e| e == "log")).collect();
    logs.sort();
    logs.reverse();
    for old in logs.into_iter().skip(KEEP_LOGS) {
        let _ = std::fs::remove_file(term::coloured_log(&old));
        let _ = std::fs::remove_file(old);
    }
}

/// Esc and Ctrl+C both stop an install.
pub fn is_stop(k: &KeyEvent) -> bool {
    k.code == KeyCode::Esc || is_ctrl_c(k)
}

/// Ctrl+C, which comes as a capital with Caps Lock on.
pub fn is_ctrl_c(k: &KeyEvent) -> bool {
    matches!(k.code, KeyCode::Char('c' | 'C')) && k.modifiers.contains(KeyModifiers::CONTROL)
}

/// How long after a stop key a second one cancels.
const ARMED: Duration = Duration::from_secs(5);

/// Whether `k` is a stop key within the 5 s of one pressed at `first`: after a run has ended,
/// one that was meant to cancel it.
pub fn late_stop(k: &KeyEvent, first: Option<Instant>, now: Instant) -> bool {
    is_stop(k) && first.is_some_and(|t| now.duration_since(t) < ARMED)
}

/// A second stop key within 5 s of the first cancels; a later one starts the 5 s again.
#[derive(Default)]
struct Arm(Option<Instant>);

impl Arm {
    /// True when this press cancels.
    fn press(&mut self, now: Instant) -> bool {
        let cancels = self.0.is_some_and(|t| now.duration_since(t) < ARMED);
        // Also for the press that cancels: one more after it is still meant for the run.
        self.0 = Some(now);
        cancels
    }
}

/// The most of a result the parent keeps; the child's reason is cut well below this.
const MAX_RESULT: usize = 64 * 1024;

/// The result pipe has no name and no path, so no other process can read it or write to it
/// without duplicating the handle out of this process. Only the child is meant to inherit it.
fn set_inherit(h: std::os::windows::io::RawHandle, on: bool) -> bool {
    use windows_sys::Win32::Foundation::{HANDLE_FLAG_INHERIT, SetHandleInformation};
    // SAFETY: `h` is a live handle this process owns; the call only changes its flags.
    unsafe { SetHandleInformation(h as _, HANDLE_FLAG_INHERIT, if on { HANDLE_FLAG_INHERIT } else { 0 }) != 0 }
}

/// Collects what the child writes to its result pipe. The thread ends at end of file, which comes
/// when the child exits: nothing else holds the write end, because the child makes it
/// non-inheritable before it starts anything.
struct ResultPipe {
    got: std::sync::Arc<std::sync::Mutex<Vec<u8>>>,
    thread: std::thread::JoinHandle<()>,
}

impl ResultPipe {
    fn new(mut from: impl std::io::Read + Send + 'static) -> ResultPipe {
        let got = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let sink = got.clone();
        let thread = std::thread::spawn(move || {
            let mut chunk = [0u8; 4096];
            // Keeps reading past the cap, so a child writing more never blocks on a full pipe.
            while let Ok(n) = from.read(&mut chunk)
                && n > 0
            {
                let mut v = sink.lock().unwrap_or_else(|e| e.into_inner());
                let room = MAX_RESULT.saturating_sub(v.len()).min(n);
                v.extend_from_slice(&chunk[..room]);
            }
        });
        ResultPipe { got, thread }
    }

    /// What the child wrote, once it has exited. Waits a moment for the last bytes.
    fn text(self) -> String {
        let end = Instant::now() + Duration::from_secs(2);
        while !self.thread.is_finished() && Instant::now() < end {
            std::thread::sleep(Duration::from_millis(5));
        }
        let v = self.got.lock().unwrap_or_else(|e| e.into_inner());
        String::from_utf8_lossy(&v).into_owned()
    }
}

/// Runs one install in a child process. The check goes to the child's stdin and the result comes
/// back on a pipe whose handle number is the child's argument; nothing is written to a file that
/// another process of the user could change.
fn install_child(name: &str, c: &Check, log: &Path, exe: &Path, config: &Path, arm: &mut Arm, next_key: &mut dyn FnMut() -> Option<KeyEvent>) -> Result<Ended> {
    use std::os::windows::io::AsRawHandle;
    let check = serde_json::to_vec(c)?;
    let (reader, writer) = std::io::pipe().context("couldn't make a pipe for the install's result")?;
    let handle = writer.as_raw_handle();
    if !set_inherit(handle, true) {
        return Err(anyhow!("couldn't share a pipe with the install process"));
    }
    let tty = term::is_tty();
    let spawned = Command::new(exe)
        .args(["__install", name])
        .arg((handle as usize).to_string())
        .arg(log)
        .arg(crate::theme::name())
        // The list too is an argument and not in the environment: a program the install leaves
        // running would keep a variable, and a list in temp is gone by then.
        .arg(config)
        // And whether the run is centred, which a later run from that program would take as its own.
        .arg(if term::centred() { "1" } else { "0" })
        .env("PATH", crate::tool::path())
        .stdin(Stdio::piped())
        .spawn(); // allowed: the install child, in a job of its own that a cancel ends
    // The child has its copy; this one closed, the pipe ends when the child's does.
    drop(writer);
    let mut child = spawned.with_context(|| format!("couldn't start {}", exe.display()))?;
    if let Some(mut stdin) = child.stdin.take() {
        // On a thread: a check bigger than the pipe's buffer must not stall the Esc keys.
        std::thread::spawn(move || {
            use std::io::Write;
            let _ = stdin.write_all(&check);
        });
    }
    let result = ResultPipe::new(reader);
    // Not ended when it closes: an installer may start the program it installed, and that stays.
    let job = sys::Job::new(false).filter(|j| j.add(&child));
    let out = loop {
        if let Some(status) = child.try_wait()? {
            let r = result.text();
            break if r.trim().is_empty() {
                Ended::Failed(format!("the install process exited with code {}", status.code().unwrap_or(-1)))
            } else {
                Ended::from_child(&r)
            };
        }
        let Some(k) = next_key() else {
            std::thread::sleep(Duration::from_millis(50));
            continue;
        };
        if !is_stop(&k) {
            continue;
        }
        if arm.press(Instant::now()) {
            match &job {
                Some(j) => j.end(),
                None => sys::kill_tree(child.id()),
            }
            let _ = child.wait();
            // Ended mid-step, the child deleted none of its own folders (a part download).
            sys::remove_temp_dirs_of(child.id());
            term::say(&format!("\r\x1b[2K  {YELLOW}■ cancelled (an installer that asked for admin rights keeps running){RESET}"));
            break Ended::Cancelled;
        }
        term::say(&format!("\r\x1b[2K  {YELLOW}! press Esc again within 5 s to cancel: it stops mid-step{RESET}"));
    };
    // A child killed mid-redraw leaves the cursor hidden and the frame unfinished.
    if tty {
        term::raw("\x1b[?2026l\x1b[?25h");
    }
    Ok(out)
}

/// The list an install's child reads its row from: the one its parent names after the theme, or
/// the one the environment names. A parent from before a self-update, still running (a menu left
/// open), names it only there.
fn child_list(more: &[String], from_env: impl FnOnce() -> PathBuf) -> PathBuf {
    more.get(1).map_or_else(from_env, PathBuf::from)
}

/// Whether an install's child centres what it prints: what its parent says after the list, or
/// what the environment says, where a parent from before a self-update put it.
fn child_centred(more: &[String], from_env: impl FnOnce() -> Option<String>) -> bool {
    more.get(2).cloned().or_else(from_env).is_some_and(|v| v == "1")
}

/// The child's side: `update __install <name> <result handle> <log> [theme] [list] [centred]`,
/// with the check on stdin. A parent from before a self-update, still running, names fewer.
pub fn install_one(args: &[String]) -> Result<()> {
    use std::io::{Read, Write};
    use std::os::windows::io::FromRawHandle;
    let [name, handle, log, more @ ..] = args else { return Err(anyhow!("usage: update __install <name> <result handle> <log> [theme] [list] [centred]")) };
    if let Some(theme) = more.first() {
        crate::theme::take(theme);
    }
    let config = child_list(more, providers::config_path);
    term::set_centred(child_centred(more, || std::env::var("UPDATE_CENTRED").ok()));
    // Made non-inheritable first, so nothing the install starts keeps the pipe open.
    let handle = handle.parse::<usize>().context("the result handle isn't a number")? as std::os::windows::io::RawHandle;
    if !set_inherit(handle, false) {
        return Err(anyhow!("the result pipe isn't open"));
    }
    // SAFETY: the parent passed this handle for this process alone; nothing else in this process
    // owns it, and the call above showed it is a live handle.
    let mut result = unsafe { std::fs::File::from_raw_handle(handle) };
    if state::refuse_links(Path::new(log).parent().unwrap_or(Path::new("."))).is_ok() {
        let _ = term::open_log(Path::new(log));
    }
    // The parent owns the screen: a panic here only prints its message, and leaves the menu's
    // alternate screen and raw keys alone.
    let _ = std::panic::take_hook();
    let r = std::panic::catch_unwind(|| -> Result<&'static str> {
        let mut text = String::new();
        std::io::stdin().take(state::MAX_STATE).read_to_string(&mut text).context("couldn't read the check")?;
        let c: Check = serde_json::from_str(&text)?;
        let ps = providers::load(&config)?;
        let p = ps.iter().find(|p| &p.meta().name == name).ok_or_else(|| anyhow!("no provider named {name}"))?;
        if c.uninstalling() {
            p.uninstall(&c)?;
            Ok(if c.removal.as_ref().is_some_and(Removal::leaves_one) { "cleaned up" } else { "uninstalled" })
        } else {
            p.install(&c)?;
            Ok("updated")
        }
    });
    let text = match r {
        Ok(Ok(s)) => s.to_string(),
        Ok(Err(e)) => format!("failed: {}", step::reason(&e)),
        Err(p) => format!("failed: the install panicked: {}", step::panic_text(p.as_ref())),
    };
    // One write, cut to a size the parent keeps whole.
    let text = term::cut(&text, 8 * 1024); // allowed: a cap on what the child sends back; its log has it whole
    result.write_all(text.as_bytes())?;
    term::close_log();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_heading_names_the_program_and_colours_what_the_run_brings() {
        let c = |installed: Option<&str>, latest: Option<&str>, update| Check {
            installed: installed.map(Into::into),
            latest: latest.map(Into::into),
            update,
            ..Default::default()
        };
        let old = heading("fake-old", 2, 3, &c(Some("1.0"), Some("1.1"), true));
        assert_eq!(old, format!("{BOLD}fake-old{RESET} {DIM}· 2 of 3 · 1.0 → {RESET}{GREEN_BOLD}1.1{RESET}"));
        // A current program shows its one version.
        assert_eq!(term::strip_ansi(&heading("fake-current", 1, 1, &c(Some("2.0"), Some("2.0"), false))), "fake-current · 1 of 1 · 2.0");
        assert_eq!(term::strip_ansi(&heading("fake-missing", 1, 1, &c(None, Some("3.0"), false))), "fake-missing · 1 of 1 · not installed → 3.0");
        let picked = heading("fake-old", 1, 1, &Check { version: Some("0.9".into()), ..c(Some("1.0"), Some("1.1"), true) });
        assert!(picked.ends_with(&format!(" → {RESET}{GREEN_BOLD}0.9{RESET}{DIM} (picked){RESET}")), "{picked:?}");
        let gone = heading("fake-old", 1, 1, &Check { action: Some(crate::check::Action::Uninstall), ..c(Some("1.0"), Some("1.1"), true) });
        assert!(gone.ends_with(&format!(" → {RESET}{YELLOW}uninstall{RESET}")), "{gone:?}");
        // One code is on at a time, which is all `fit` carries over a line break.
        let codes = regex::Regex::new("\x1b\\[[0-9;]*m").unwrap();
        for h in [old, picked, gone] {
            let mut on = false;
            for code in codes.find_iter(&h) {
                assert!(code.as_str() == RESET || !on, "a second code without a reset between: {h:?}");
                on = code.as_str() != RESET;
            }
        }
    }

    #[test]
    fn the_child_reads_the_list_its_parent_names_or_the_environments() {
        let args = |words: &[&str]| words.iter().map(|w| w.to_string()).collect::<Vec<_>>();
        let env = || PathBuf::from(r"C:\env\providers.toml");
        assert_eq!(child_list(&args(&["dark", r"C:\a list\providers.toml"]), env), PathBuf::from(r"C:\a list\providers.toml"));
        // An older parent: a theme alone, or nothing.
        assert_eq!(child_list(&args(&["dark"]), env), env());
        assert_eq!(child_list(&[], env), env());
    }

    #[test]
    fn the_child_centres_as_its_parent_says_or_the_environment() {
        let args = |words: &[&str]| words.iter().map(|w| w.to_string()).collect::<Vec<_>>();
        let (on, off, none) = (|| Some("1".to_string()), || Some("0".to_string()), || None);
        assert!(child_centred(&args(&["dark", "list", "1"]), off));
        // What the parent says wins over a variable left in the environment.
        assert!(!child_centred(&args(&["dark", "list", "0"]), on));
        // An older parent says it in the environment alone.
        assert!(child_centred(&args(&["dark", "list"]), on));
        assert!(!child_centred(&args(&["dark"]), off));
        assert!(!child_centred(&[], none));
    }

    #[test]
    fn a_second_stop_within_5_s_cancels_and_a_late_one_rearms() {
        let t = Instant::now();
        let s = Duration::from_secs;
        let mut arm = Arm::default();
        assert!(!arm.press(t));
        assert!(!arm.press(t + s(6)), "too late: arms again");
        assert!(arm.press(t + s(10)));
        assert_eq!(arm.0, Some(t + s(10)), "the 5 s after a run count from the press that cancelled");
        // After the run: a stop key within the 5 s was for the run, a later one or another key not.
        let key = |code| KeyEvent::new(code, KeyModifiers::NONE);
        assert!(late_stop(&key(KeyCode::Esc), Some(t), t + s(4)));
        assert!(!late_stop(&key(KeyCode::Esc), Some(t), t + s(5)));
        assert!(!late_stop(&key(KeyCode::Esc), None, t));
        assert!(!late_stop(&key(KeyCode::Enter), Some(t), t + s(1)));
        let key = |code, m| KeyEvent::new(code, m);
        assert!(is_stop(&key(KeyCode::Esc, KeyModifiers::NONE)));
        assert!(is_stop(&key(KeyCode::Char('c'), KeyModifiers::CONTROL)));
        assert!(is_stop(&key(KeyCode::Char('C'), KeyModifiers::CONTROL)), "Caps Lock is on");
        assert!(!is_stop(&key(KeyCode::Char('c'), KeyModifiers::NONE)));
    }
}
