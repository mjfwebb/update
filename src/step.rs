//! Steps of an install: `step` prints ● while one runs, then ✓ or ✗. Inside a step, a tool's
//! output, a download's megabytes and the elapsed time redraw under the step's name.

use crate::term::{self, DIM, GREEN, RED, RESET, TRACK, YELLOW};
use anyhow::Result;
use std::fmt;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

/// An error with lines to show dimmed under the reason (a log path).
#[derive(Debug)]
pub struct Detailed {
    pub msg: String,
    pub detail: Vec<String>,
}

impl fmt::Display for Detailed {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str(&self.msg)
    }
}
impl std::error::Error for Detailed {}

pub fn fail_detail(msg: impl Into<String>, detail: Vec<String>) -> anyhow::Error {
    Detailed { msg: msg.into(), detail }.into()
}

/// A caught panic's message.
pub fn panic_text(payload: &(dyn std::any::Any + Send)) -> String {
    let msg = payload.downcast_ref::<&str>().map(|s| s.to_string()).or_else(|| payload.downcast_ref::<String>().cloned());
    term::sanitize(&msg.unwrap_or_else(|| "no message".into()))
}

/// An error as one line, safe to print (it can hold a tool's output).
pub fn reason(e: &anyhow::Error) -> String {
    term::sanitize(&format!("{e:#}"))
}

#[derive(Debug, Clone)]
pub struct Progress {
    pub start: Instant,
    pub done: Option<u64>,
    pub total: Option<u64>,
    pub unit: Option<String>,
    pub text: String,
    /// How many lines the last frame drew; the cursor is on the last.
    pub lines: usize,
}

impl Progress {
    pub fn new() -> Self {
        Progress { start: Instant::now(), done: None, total: None, unit: None, text: String::new(), lines: 1 }
    }
}

impl Default for Progress {
    fn default() -> Self {
        Self::new()
    }
}

struct Current {
    name: String,
    notes: Vec<String>,
    p: Progress,
}

fn current() -> &'static Mutex<Option<Current>> {
    static C: OnceLock<Mutex<Option<Current>>> = OnceLock::new();
    C.get_or_init(|| Mutex::new(None))
}

/// Whether a step is running (so a tool run with no time limit shows its output live).
pub fn active() -> bool {
    current().lock().unwrap().is_some()
}

/// Held by a test that runs steps: the step being shown is one for the whole process, as a run
/// has one at a time, so tests running in parallel would take each other's.
#[cfg(test)]
pub fn test_lock() -> std::sync::MutexGuard<'static, ()> {
    static LOCK: Mutex<()> = Mutex::new(());
    LOCK.lock().unwrap_or_else(|e| e.into_inner())
}

/// Runs one named step. Call `note` inside it to print a detail after its ✓, or under its ✗
/// when it fails.
/// The step's name and notes can hold tool output or a version from the web, so they are
/// sanitized like any outside text.
pub fn step<T>(name: &str, body: impl FnOnce() -> Result<T>) -> Result<T> {
    let name = &term::sanitize(name);
    let tty = term::is_tty();
    let mut first = Current { name: name.to_string(), notes: Vec::new(), p: Progress::new() };
    redraw(&mut first);
    *current().lock().unwrap() = Some(first);
    let out = body();
    let cur = current().lock().unwrap().take().unwrap();
    if tty {
        term::raw(&clear_frame(cur.p.lines));
    }
    let lines = match &out {
        Ok(_) => {
            let parts: Vec<String> = cur.notes.iter().map(|n| term::path_links(n)).chain([term::elapsed(cur.p.start.elapsed())]).collect();
            vec![format!("  {GREEN}✓{RESET} {name}  {DIM}{}{RESET}", parts.join(" · "))]
        }
        Err(e) => failed_lines(name, e, &cur.notes),
    };
    for l in &lines {
        term::say(l);
    }
    #[cfg(test)]
    SAID.with(|s| s.borrow_mut().extend(lines));
    out
}

#[cfg(test)]
thread_local! {
    /// The lines `step` printed on this thread, for a test to read.
    static SAID: std::cell::RefCell<Vec<String>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// What a failed step prints: its name, the reason, the notes it set before it failed, then the
/// error's detail lines.
fn failed_lines(name: &str, e: &anyhow::Error, notes: &[String]) -> Vec<String> {
    let mut out = vec![format!("  {RED}✗{RESET} {name}"), format!("    {RED}{}{RESET}", reason(e))];
    out.extend(notes.iter().map(|n| format!("    {DIM}{}{RESET}", term::path_links(n))));
    if let Some(d) = e.chain().find_map(|c| c.downcast_ref::<Detailed>()) {
        out.extend(d.detail.iter().map(|line| format!("    {DIM}{}{RESET}", term::path_links(&term::sanitize(line)))));
    }
    out
}

/// Adds a note to the running step. Notes add up, so one a helper sets (an offline signature
/// check) isn't replaced by the caller's own; an empty one or a repeat adds nothing.
pub fn note(text: impl Into<String>) {
    if let Some(c) = current().lock().unwrap().as_mut() {
        let n = term::sanitize(&text.into());
        if !n.is_empty() && !c.notes.contains(&n) {
            c.notes.push(n);
        }
    }
}

/// Takes one line a program printed and redraws the step. "" just moves the clock.
pub fn show(line: &str) {
    let mut g = current().lock().unwrap();
    let Some(c) = g.as_mut() else { return };
    update_progress(&mut c.p, line);
    redraw(c);
}

/// Sets the step's bar: `done` of `total`, with an optional unit (MB).
pub fn counts(done: u64, total: u64, unit: Option<&str>) {
    let mut g = current().lock().unwrap();
    let Some(c) = g.as_mut() else { return };
    c.p.done = Some(done);
    c.p.total = Some(total.max(1));
    c.p.unit = unit.map(str::to_string);
    redraw(c);
}

/// Takes the step's bar away.
pub fn clear_counts() {
    let mut g = current().lock().unwrap();
    let Some(c) = g.as_mut() else { return };
    c.p.done = None;
    c.p.total = None;
    redraw(c);
}

fn redraw(c: &mut Current) {
    if !term::is_tty() {
        return;
    }
    let pad = term::margin();
    let lines: Vec<String> = format_progress(&c.name, &c.p, term::width() - 1, c.p.start.elapsed()).into_iter().map(|l| format!("{pad}{l}")).collect();
    term::raw(&format_frame(&lines, c.p.lines));
    c.p.lines = lines.len();
}

/// Takes one line a program printed into `p`. A line can hold several redraws split by carriage
/// returns; cargo's "Building [===>  ] 12/47: ..." bar gives done and total, and the last other
/// piece of text becomes the text.
pub fn update_progress(p: &mut Progress, line: &str) {
    static RE: OnceLock<regex::Regex> = OnceLock::new();
    let re = RE.get_or_init(|| regex::Regex::new(r"^Building \[[^\]]*\] (\d+)/(\d+)").unwrap());
    for seg in line.split('\r') {
        let seg = term::sanitize(seg);
        let seg = seg.trim();
        if seg.is_empty() {
            continue;
        }
        if let Some(m) = re.captures(seg) {
            p.done = m[1].parse().ok();
            p.total = m[2].parse().ok();
        } else {
            // A table row's column gaps would take the room the words need.
            p.text = seg.split_whitespace().collect::<Vec<_>>().join(" ");
        }
    }
}

/// How many lines a program's latest output may take under the step. The frame is redrawn by
/// moving the cursor up, which can't reach a line the window has scrolled away, so it stays
/// short; the log has every line whole.
const TEXT_LINES: usize = 6;

/// The running step's lines: a bar when there is a total, the elapsed time, and the name
/// wrapped under itself; then the program's latest output wrapped to `width`, cut after
/// TEXT_LINES lines. No line is wider than `width`: one the console wraps itself leaves a copy
/// behind at every redraw.
pub fn format_progress(name: &str, p: &Progress, width: usize, elapsed: Duration) -> Vec<String> {
    let mut tail = String::new();
    if let (Some(done), Some(total)) = (p.done, p.total)
        && total > 0
    {
        // A program's own numbers: a count past its total shows a full bar, and the products
        // are taken in 128 bits so no u64 overflows.
        let n = 20u64;
        let part = |of: u64| (u128::from(of) * u128::from(done.min(total)) / u128::from(total)) as u64;
        let (fill, pct) = (part(n) as usize, part(100));
        let unit = p.unit.as_deref().map(|u| format!(" {u}")).unwrap_or_default();
        tail += &format!("{GREEN}{}{TRACK}{}{RESET} {pct}% {DIM}{done}/{total}{unit}{RESET}  ", "━".repeat(fill), "━".repeat(n as usize - fill));
    }
    tail += &format!("{DIM}{}{RESET}", term::elapsed(elapsed));
    // The bar and time first, so they stay in one place whatever the name's length.
    let lead = 6 + term::cols(&tail);
    let room = width.saturating_sub(lead).max(10);
    let mut name = term::fit(name, room, Some(0)).into_iter();
    let mut head = vec![format!("  {YELLOW}●{RESET} {tail}  {}", name.next().unwrap_or_default())];
    head.extend(name.map(|l| format!("{}{l}", " ".repeat(lead))));
    if p.text.is_empty() {
        return head;
    }
    let room = width.saturating_sub(4);
    let mut text = term::fit(&p.text, room, Some(0));
    if text.len() > TEXT_LINES {
        text.truncate(TEXT_LINES);
        let last = text.pop().unwrap_or_default();
        text.push(term::cut(&format!("{last} …"), room)); // allowed: the frame stays short so the redraw can reach it; the log has it whole
    }
    head.into_iter().chain(text.into_iter().map(|l| format!("    {DIM}{l}{RESET}"))).collect()
}

/// The escape sequence that replaces the `previous` lines drawn (cursor on the last) with
/// `lines`: text, then erase to the end of the line, as one synchronized write with the cursor
/// hidden. Writing before erasing keeps the line from blinking at each redraw.
pub fn format_frame(lines: &[String], previous: usize) -> String {
    let mut f = String::from("\x1b[?2026h\x1b[?25l\r");
    if previous > 1 {
        f += &format!("\x1b[{}A", previous - 1);
    }
    f += &lines.iter().map(|l| format!("{l}\x1b[K")).collect::<Vec<_>>().join("\n");
    let extra = previous.saturating_sub(lines.len());
    if extra > 0 {
        f += &"\n\x1b[2K".repeat(extra);
        f += &format!("\x1b[{extra}A");
    }
    f + "\x1b[?2026l"
}

/// Wipes the step's lines so the ✓ or ✗ line starts clean.
pub fn clear_frame(lines: usize) -> String {
    let mut s = String::from("\r\x1b[2K");
    s += &"\x1b[1A\r\x1b[2K".repeat(lines.saturating_sub(1));
    s + "\x1b[?25h"
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn notes_add_up_and_a_failed_step_shows_them() {
        let _steps = test_lock();
        SAID.with(|s| s.borrow_mut().clear());
        let said = || SAID.with(|s| s.borrow_mut().drain(..).map(|l| term::strip_ansi(&l).trim().to_string()).collect::<Vec<_>>());
        step("check", || {
            note("couldn't check whether the certificate was revoked (offline?)");
            note("couldn't check whether the certificate was revoked (offline?)");
            note("");
            note("signed by Acme");
            Ok(())
        })
        .unwrap();
        let ok = said();
        assert_eq!(ok.len(), 1, "{ok:?}");
        assert!(ok[0].starts_with("✓ check  couldn't check whether the certificate was revoked (offline?) · signed by Acme · "), "{ok:?}");
        let _ = step("stop", || -> Result<()> {
            note("stopped A");
            anyhow::bail!("B is still running")
        });
        assert_eq!(said(), ["✗ stop", "B is still running", "stopped A"]);
    }

    #[test]
    fn a_path_in_a_note_is_a_link_under_a_tick_or_a_cross() {
        let _steps = test_lock();
        SAID.with(|s| s.borrow_mut().clear());
        let link = "\x1b]8;;file:///C:/logs/x.log\x1b\\";
        step("ok", || {
            note(r"log: C:\logs\x.log");
            Ok(())
        })
        .unwrap();
        let _ = step("bad", || -> Result<()> {
            note(r"log: C:\logs\x.log");
            anyhow::bail!("failed")
        });
        let lines = SAID.with(|s| s.borrow_mut().drain(..).collect::<Vec<_>>());
        assert!(lines[0].contains(link), "{lines:?}");
        assert!(lines[3].contains(link), "{lines:?}");
    }

    #[test]
    fn cargo_bar_gives_counts_and_text() {
        let mut p = Progress::new();
        update_progress(&mut p, "   Compiling serde v1\r    Building [=====>   ] 12/47: serde, syn");
        assert_eq!((p.done, p.total), (Some(12), Some(47)));
        assert_eq!(p.text, "Compiling serde v1");
    }

    #[test]
    fn a_real_cargo_install_gives_the_overall_progress() {
        let mut p = Progress::new();
        for l in include_str!("../tests/fixtures/cargo-progress.txt").split('\n') {
            update_progress(&mut p, l);
        }
        assert_eq!((p.done, p.total), (Some(46), Some(47)));
        let lines = format_progress("cargo install acme-cli", &p, 100, Duration::from_secs(75));
        assert_eq!(lines.len(), 2);
        assert!(term::strip_ansi(&lines[0]).contains("97% 46/47  1m15s"), "{}", lines[0]);
    }

    #[test]
    fn a_count_past_its_total_shows_a_full_bar() {
        let p = Progress { done: Some(u64::MAX), total: Some(1), ..Progress::new() };
        let lines = format_progress("x", &p, 100, Duration::ZERO);
        assert!(term::strip_ansi(&lines[0]).contains(&format!("100% {}/1", u64::MAX)), "{}", lines[0]);
        let p = Progress { done: Some(u64::MAX / 2), total: Some(u64::MAX), ..Progress::new() };
        let lines = format_progress("x", &p, 100, Duration::ZERO);
        assert!(lines[0].contains(&format!("{GREEN}{}{TRACK}{}{RESET} 49% {DIM}", "━".repeat(9), "━".repeat(11))), "{}", lines[0]);
    }

    #[test]
    fn output_goes_on_its_own_lines_and_wraps() {
        let mut p = Progress::new();
        p.text = "A newer package version is available in a configured source, but it does not apply to your system or requirements.".into();
        let lines: Vec<String> = format_progress("step", &p, 60, Duration::from_secs(3)).iter().map(|l| term::strip_ansi(l)).collect();
        assert!(lines.len() > 2, "{lines:?}");
        assert!(lines.iter().all(|l| term::chars(l) <= 60), "{lines:?}");
        let text: Vec<&str> = lines[1..].iter().map(|l| l.trim()).collect();
        assert_eq!(text.join(" "), p.text);
    }

    #[test]
    fn very_long_output_is_cut_after_text_lines() {
        let mut p = Progress::new();
        p.text = "x".repeat(500);
        let lines = format_progress("step", &p, 60, Duration::from_secs(3));
        assert_eq!(lines.len(), 1 + TEXT_LINES);
        let last = term::strip_ansi(&lines[TEXT_LINES]);
        assert_eq!(term::chars(&last), 60);
        assert!(last.ends_with('…'), "{last}");
    }

    #[test]
    fn a_long_name_wraps_under_itself_beside_the_bar() {
        let mut p = Progress::new();
        (p.done, p.total, p.unit) = (Some(23), Some(23), Some("MB".into()));
        let name = "winget upgrade FabrikamFoundation.FabrikamImageWriterPro (accept a UAC prompt if one comes)";
        let lines: Vec<String> = format_progress(name, &p, 99, Duration::from_secs(4)).iter().map(|l| term::strip_ansi(l)).collect();
        assert!(lines.len() > 1 && lines.iter().all(|l| term::cols(l) <= 99), "{lines:#?}");
        let head = &lines[0];
        assert!(head.contains("100% 23/23 MB") && head.find("100%") < head.find("winget"), "the bar comes first: {head}");
        let at = term::cols(&head[..head.find("winget").unwrap()]);
        assert!(lines[1..].iter().all(|l| l.chars().take(at).all(|c| c == ' ')), "the rest lines up under the name: {lines:#?}");
        let words: Vec<String> = lines.iter().map(|l| l.chars().skip(at).collect::<String>().trim().to_string()).collect();
        assert_eq!(words.join(" "), name, "nothing is cut");
    }

    #[test]
    fn bar_shows_percent_and_unit() {
        let mut p = Progress::new();
        p.done = Some(5);
        p.total = Some(20);
        p.unit = Some("MB".into());
        let head = term::strip_ansi(&format_progress("download", &p, 80, Duration::ZERO)[0]);
        assert!(head.contains("25% 5/20 MB"), "{head}");
    }

    /// A small terminal: autowrap at `width`, LF returns the carriage, and only the codes the
    /// frames use. Returns the non-empty rows.
    fn screen(width: usize, out: &str) -> Vec<String> {
        let mut rows: Vec<Vec<char>> = vec![vec![]];
        let (mut r, mut c, mut pending) = (0usize, 0usize, false);
        let mut it = out.chars().peekable();
        while let Some(ch) = it.next() {
            match ch {
                '\r' => (c, pending) = (0, false),
                '\n' => {
                    (r, c, pending) = (r + 1, 0, false);
                    if rows.len() <= r {
                        rows.push(vec![]);
                    }
                }
                '\x1b' => {
                    assert_eq!(it.next(), Some('['));
                    let mut arg = String::new();
                    let cmd = loop {
                        let x = it.next().unwrap();
                        if x.is_ascii_alphabetic() {
                            break x;
                        }
                        arg.push(x);
                    };
                    let row = &mut rows[r];
                    match (cmd, arg.as_str()) {
                        ('A', n) => (r, pending) = (r.saturating_sub(n.parse().unwrap_or(1)), false),
                        ('K', "") => row.truncate(c),
                        ('K', "2") => row.clear(),
                        _ => {}
                    }
                }
                _ => {
                    if pending {
                        (r, c, pending) = (r + 1, 0, false);
                        if rows.len() <= r {
                            rows.push(vec![]);
                        }
                    }
                    let row = &mut rows[r];
                    let w = if ch == '\t' { 8 - c % 8 } else { term::col_width(ch) };
                    for _ in 0..w.min(width - c) {
                        if row.len() <= c {
                            row.resize(c + 1, ' ');
                        }
                        row[c] = if ch == '\t' { ' ' } else { ch };
                        c += 1;
                    }
                    if c >= width {
                        (c, pending) = (width - 1, true);
                    }
                }
            }
        }
        rows.into_iter().map(|r| r.into_iter().collect::<String>()).filter(|r| !r.trim().is_empty()).collect()
    }

    #[test]
    fn redraws_leave_only_the_last_frame_on_screen() {
        // One column of slack past the layout, so any line that overflows the room wraps.
        let window = term::MAX_W + 1;
        let pad = " ".repeat((window - term::MAX_W) / 2);
        // Rows shaped like `winget list`'s: wider than the window, with long gaps and wide names.
        let row = format!(
            "{:<60}{:<50}{:<30}{:<30}winget",
            "Microsoft Visual C++ 2015-2022 Redistributable (x64)", "Microsoft.VCRedist.2015+.x64", "14.40.33810.0", "14.42.34433.0"
        );
        let wide = format!("{:<40}{:<50}{:<20}", "八荒谷鬼 八荒谷鬼 八荒谷鬼 八荒谷鬼 八荒谷鬼 八荒谷鬼", "Steam App 1234567", "1.0");
        let texts = [
            "",
            "-",
            "\\",
            "A newer package version is available in a configured source, but it does not apply to your system or requirements.",
            "|",
            "  ██████████▒▒▒▒▒▒  1.2 MB / 10 MB",
            "a\tb\tc",
            &"word ".repeat(80),
            &row,
            &wide,
            &"-".repeat(206),
            "-",
        ];
        let (mut out, mut previous, mut p) = (String::new(), 1, Progress::new());
        for t in texts {
            update_progress(&mut p, t);
            let lines: Vec<String> =
                format_progress("winget upgrade MongoDB.Compass.Full (accept a UAC prompt if one comes)", &p, term::MAX_W - 1, Duration::from_secs(1))
                    .into_iter()
                    .map(|l| format!("{pad}{l}"))
                    .collect();
            out += &format_frame(&lines, previous);
            previous = lines.len();
            let shown = screen(window, &out);
            assert_eq!(shown.len(), lines.len(), "after {t:?}: {shown:#?}");
        }
    }

    #[test]
    fn fit_keeps_gaps_and_wide_names_inside_the_room() {
        let row = format!("{:<60}{:<50}八荒谷鬼八荒谷鬼八荒谷鬼八荒谷鬼八荒谷鬼八荒谷鬼八荒谷鬼八荒谷鬼{:>60}", "Some Program", "Some.Id", "1.0");
        for room in [20, 37, 56, 95] {
            for l in term::fit(&row, room, Some(0)) {
                assert!(term::cols(&l) <= room, "room {room}: {l:?} takes {}", term::cols(&l));
            }
        }
        assert!(term::cols(&term::cut(&"八".repeat(50), 9)) <= 9);
    }

    #[test]
    fn frame_overwrites_in_place() {
        let f = format_frame(&["a".into(), "b".into()], 2);
        assert!(f.starts_with("\x1b[?2026h\x1b[?25l\r\x1b[1A"));
        // Never erase a whole line before writing it: that blinks.
        assert!(!f.contains("\x1b[2K"));
        assert!(f.contains("a\x1b[K\nb\x1b[K"));
        let down = format_frame(&["a".into()], 2);
        assert!(down.contains("a\x1b[K\n\x1b[2K\x1b[1A"));
        // From four lines to two: up three, write two, wipe the two left below, come back up.
        let shrink = format_frame(&["a".into(), "b".into()], 4);
        assert!(shrink.starts_with("\x1b[?2026h\x1b[?25l\r\x1b[3A"), "{shrink:?}");
        assert!(shrink.contains("b\x1b[K\n\x1b[2K\n\x1b[2K\x1b[2A"), "{shrink:?}");
        assert_eq!(clear_frame(3), "\r\x1b[2K\x1b[1A\r\x1b[2K\x1b[1A\r\x1b[2K\x1b[?25h");
    }
}
