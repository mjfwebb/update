//! Terminal output: colours, the run log, hyperlinks and text helpers.

use std::fs::{File, OpenOptions};
use std::io::{IsTerminal, Write};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

pub const RESET: &str = "\x1b[0m";
// The menu's colours (`menu::screen::pal`) and TRACK, each style as one code: `fit` starts a
// line it wraps with the one code that was on.
pub const BOLD: &str = "\x1b[1;38;2;240;246;252m";
pub const RED: &str = "\x1b[38;2;255;123;114m";
pub const GREEN: &str = "\x1b[38;2;126;231;135m";
pub const GREEN_BOLD: &str = "\x1b[1;38;2;126;231;135m";
pub const YELLOW: &str = "\x1b[38;2;242;204;96m";
pub const DIM: &str = "\x1b[38;2;139;148;158m";
pub const FAINT: &str = "\x1b[38;2;125;133;144m";
pub const ACCENT_BOLD: &str = "\x1b[1;38;2;121;192;255m";
/// The part of a bar not done yet.
pub const TRACK: &str = "\x1b[38;2;48;54;61m";

/// The console's settings before `setup_console`, which the shell gets back at exit. Only what
/// this process changed: a child of it finds the settings made and so puts nothing back.
struct ConsoleBefore {
    cp: Option<u32>,
    mode: Option<u32>,
}

static BEFORE: std::sync::OnceLock<ConsoleBefore> = std::sync::OnceLock::new();

/// Turns on escape sequences and UTF-8 output for this console, so the programs we start (which
/// share it) print UTF-8 too. Does nothing without a console. The console is shared with the
/// shell, so `restore_console` puts it back: at exit, after a panic's message, and on Ctrl+C or
/// a closed window.
pub fn setup_console() {
    // SAFETY: console calls on this process's own std handle; `mode` is a local it writes; the
    // handler is a plain function that lives as long as the process.
    unsafe {
        use windows_sys::Win32::System::Console::*;
        let cp = GetConsoleOutputCP();
        let cp = (cp != 0 && cp != 65001).then_some(cp);
        let h = GetStdHandle(STD_OUTPUT_HANDLE);
        let mut mode = 0;
        let want = ENABLE_VIRTUAL_TERMINAL_PROCESSING | ENABLE_PROCESSED_OUTPUT;
        let before = (GetConsoleMode(h, &mut mode) != 0 && mode & want != want).then_some(mode);
        if BEFORE.set(ConsoleBefore { cp, mode: before }).is_err() {
            return;
        }
        SetConsoleOutputCP(65001);
        if let Some(m) = before {
            SetConsoleMode(h, m | want);
        }
        SetConsoleCtrlHandler(Some(on_ctrl), 1);
    }
}

/// Ctrl+C, Ctrl+Break or a closed window: the console goes back, then Windows ends the process
/// as it would have.
unsafe extern "system" fn on_ctrl(_event: u32) -> windows_sys::core::BOOL {
    restore_console();
    0
}

/// Puts back what `setup_console` changed. Safe to call more than once.
pub fn restore_console() {
    let Some(b) = BEFORE.get() else { return };
    // SAFETY: as in setup_console.
    unsafe {
        use windows_sys::Win32::System::Console::*;
        if let Some(cp) = b.cp {
            SetConsoleOutputCP(cp);
        }
        if let Some(m) = b.mode {
            SetConsoleMode(GetStdHandle(STD_OUTPUT_HANDLE), m);
        }
    }
}

/// Whether stdout is a Windows console. `is_tty` is also true for a Git Bash window's pipe,
/// where what the terminal answers to a question goes to the shell and not to this program.
pub fn real_console() -> bool {
    // SAFETY: a console call on this process's own std handle; `mode` is a local it writes.
    unsafe {
        use windows_sys::Win32::System::Console::*;
        let mut mode = 0;
        GetConsoleMode(GetStdHandle(STD_OUTPUT_HANDLE), &mut mode) != 0
    }
}

/// Whether the console holds input that nobody read yet.
pub fn input_waits() -> bool {
    // SAFETY: a console call on this process's own std handle; `n` is a local it writes.
    unsafe {
        use windows_sys::Win32::System::Console::*;
        let mut n = 0;
        GetNumberOfConsoleInputEvents(GetStdHandle(STD_INPUT_HANDLE), &mut n) != 0 && n > 0
    }
}

pub fn is_tty() -> bool {
    std::io::stdout().is_terminal()
}

/// The menu and the runs are never wider than this; a wider window centres them.
pub const MAX_W: usize = 100;

fn window_width() -> usize {
    crossterm::terminal::size().map(|(w, _)| w as usize).unwrap_or(120).max(20)
}

/// The width to lay output out in: the window's, up to MAX_W.
pub fn width() -> usize {
    window_width().min(MAX_W)
}

static CENTRED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Centres what follows (a run from the menu). The install's child process learns it from an
/// argument.
pub fn set_centred(on: bool) {
    CENTRED.store(on, std::sync::atomic::Ordering::Relaxed);
}

pub fn centred() -> bool {
    CENTRED.load(std::sync::atomic::Ordering::Relaxed)
}

/// Spaces before each line on a console wider than MAX_W, when centred, so the output sits in
/// the middle like the menu. The install's child process writes to the same console, so it
/// works out the same margin.
pub fn margin() -> String {
    if !is_tty() || !centred() {
        return String::new();
    }
    " ".repeat(window_width().saturating_sub(MAX_W) / 2)
}

/// The run's log, and its coloured copy beside it.
type Logs = (File, Option<File>);
static LOG: OnceLock<Mutex<Option<Logs>>> = OnceLock::new();

/// The coloured copy of a log, which the menu's l shows. The log itself has no colours, since
/// it is pasted into issues.
pub fn coloured_log(path: &Path) -> PathBuf {
    path.with_extension("ansi")
}

/// Appends what `say` prints to this file, without colours, and to its coloured copy, from now
/// on.
pub fn open_log(path: &Path) -> std::io::Result<()> {
    let open = |p: &Path| OpenOptions::new().create(true).append(true).open(p);
    let f = open(path)?;
    *LOG.get_or_init(|| Mutex::new(None)).lock().unwrap() = Some((f, open(&coloured_log(path)).ok()));
    Ok(())
}

pub fn close_log() {
    if let Some(m) = LOG.get() {
        *m.lock().unwrap() = None;
    }
}

/// Prints a line and appends it to the run's log. A line wider than the output wraps at a space,
/// its next lines two spaces further in than its own indent, so the console's own wrap never
/// starts one at the window's edge.
pub fn say(line: &str) {
    say_hanging(line, None);
}

/// `say`, with the wrapped lines indented by `hang` columns.
pub fn say_hanging(line: &str, hang: Option<usize>) {
    let mut out = std::io::stdout().lock();
    let pad = margin();
    // A line that first wipes the current one ("\r\x1b[2K") gets its margin after the wipe, in
    // the same write, so a redraw from the install can't land between the two.
    const WIPE: &str = "\r\x1b[2K";
    let (wipe, line) = line.strip_prefix(WIPE).map_or(("", line), |rest| (WIPE, rest));
    if is_tty() {
        let room = width().saturating_sub(1).max(20);
        let lines: Vec<String> = line.split('\n').flat_map(|l| fit(l, room, hang)).collect();
        let _ = writeln!(out, "{wipe}{pad}{}", crate::theme::themed(&lines.join(&format!("\n{pad}"))));
    } else {
        // A pipe or a file: colours and links would arrive as stray text.
        let _ = writeln!(out, "{}", strip_ansi(line));
    }
    let _ = out.flush();
    if let Some(m) = LOG.get()
        && let Some((f, coloured)) = m.lock().unwrap().as_mut()
    {
        let home = crate::sys::home();
        let _ = writeln!(f, "{}", tilde(&strip_ansi(line), &home.to_string_lossy()));
        if let Some(c) = coloured {
            let _ = writeln!(c, "{}", tilde(&only_colours(line), &home.to_string_lossy()));
        }
    }
}

/// `text` with the profile folder written as `~`: a log is pasted into public issues, and the
/// folder carries the user's name. Windows paths ignore case.
pub fn tilde(text: &str, home: &str) -> String {
    let home = home.trim_end_matches(['\\', '/']);
    // Not a profile folder: "." when USERPROFILE is unset, or a drive root.
    if home.len() < 4 {
        return text.to_string();
    }
    // ASCII lowercasing keeps every byte offset.
    let (lower_text, lower_home) = (text.to_ascii_lowercase(), home.to_ascii_lowercase());
    let mut out = String::with_capacity(text.len());
    let mut at = 0;
    while let Some(i) = lower_text[at..].find(&lower_home) {
        let end = at + i + home.len();
        // "C:\Users\me" must not match inside "C:\Users\mem".
        let whole = !lower_text[end..].chars().next().is_some_and(|c| c.is_alphanumeric() || c == '_' || c == '-' || c == '.');
        out.push_str(&text[at..at + i]);
        out.push_str(if whole { "~" } else { &text[at + i..end] });
        at = end;
    }
    out.push_str(&text[at..]);
    out
}

/// Writes straight to the console, past the log (progress frames), in the console's theme.
pub fn raw(text: &str) {
    let mut out = std::io::stdout().lock();
    let _ = out.write_all(crate::theme::themed(text).as_bytes());
    let _ = out.flush();
}

/// Raw keys, and the alternate screen when asked, for as long as it lives. Its drop puts the
/// console back on every way out: a return, a `?`, or a panic's unwind.
pub struct Console {
    alt: bool,
}

impl Console {
    /// Raw keys only (a run reads Esc while the screen scrolls on).
    pub fn raw_keys() -> Self {
        let _ = crossterm::terminal::enable_raw_mode();
        crate::theme::ask_once();
        Console { alt: false }
    }

    /// Raw keys on the alternate screen, so the shell's history is untouched after.
    pub fn alt_screen() -> Self {
        let _ = crossterm::terminal::enable_raw_mode();
        crate::theme::ask_once();
        crate::theme::for_menu();
        raw("\x1b[?1049h");
        Console { alt: true }
    }
}

impl Drop for Console {
    fn drop(&mut self) {
        if self.alt {
            raw("\x1b[?1049l");
        }
        restore();
    }
}

/// Ends a half-drawn frame, shows the cursor and turns raw keys off. Safe to call twice.
pub fn restore() {
    if is_tty() {
        raw("\x1b[?2026l\x1b[?25h\x1b[0m");
    }
    let _ = crossterm::terminal::disable_raw_mode();
}

/// A panic leaves the alternate screen and restores the console before its message prints, so
/// the message stays on screen and the shell works after.
pub fn restore_on_panic() {
    let default = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        // Only the main thread owns the screen; a check thread's panic is caught and becomes
        // its row's error while the menu stays up.
        if std::thread::current().name() == Some("main") {
            if is_tty() {
                raw("\x1b[?1049l\r\n");
            }
            restore();
        }
        default(info);
        if std::thread::current().name() == Some("main") {
            restore_console();
        }
    }));
}

/// Text from outside (tool output, web pages, cached checks) made safe to print: colour codes
/// go, and so does every other control character but tab, so nothing it holds can retitle the
/// window, write the clipboard or move the cursor. Invisible format characters go too (bidi
/// overrides, zero widths), so a version or a link can't be shown as other text.
pub fn sanitize(s: &str) -> String {
    let format = |c: char| matches!(c, '\u{200B}'..='\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2060}'..='\u{2069}' | '\u{FEFF}');
    strip_ansi(s).chars().filter(|&c| c == '\t' || !(c.is_control() || format(c))).collect()
}

/// `s` with its colour codes kept, and every other control code, link and format character
/// dropped. A coloured log read back goes through it, so a changed file can't drive the console.
pub fn only_colours(s: &str) -> String {
    static RE: OnceLock<regex::Regex> = OnceLock::new();
    static OSC: OnceLock<regex::Regex> = OnceLock::new();
    let re = RE.get_or_init(|| regex::Regex::new(r"\x1b\[[0-9;]*m").unwrap());
    // A title or link code goes whole, its text with it.
    let s = &*OSC.get_or_init(|| regex::Regex::new(r"\x1b\][^\x07\x1b]*(\x07|\x1b\\)?").unwrap()).replace_all(s, "");
    let mut out = String::new();
    let mut at = 0;
    for m in re.find_iter(s) {
        out.push_str(&sanitize(&s[at..m.start()]));
        out.push_str(m.as_str());
        at = m.end();
    }
    out.push_str(&sanitize(&s[at..]));
    out
}

pub fn strip_ansi(s: &str) -> String {
    static RE: OnceLock<regex::Regex> = OnceLock::new();
    let re = RE.get_or_init(|| regex::Regex::new(r"\x1b\[[0-9;?]*[A-Za-z]|\x1b\]8;;[^\x1b]*\x1b\\").unwrap());
    re.replace_all(s, "").into_owned()
}

/// Makes each Windows file path in `text` a terminal hyperlink (OSC 8), which Windows Terminal
/// opens on Ctrl+click. The path stays the visible text. A path a log wrote as `~\...` links to
/// the profile folder.
pub fn path_links(text: &str) -> String {
    static RE: OnceLock<regex::Regex> = OnceLock::new();
    let re = RE.get_or_init(|| regex::Regex::new(r#"(?:[A-Za-z]:|\B~)\\[^\s"<>|\x1b]+"#).unwrap());
    let home = std::env::var("USERPROFILE").unwrap_or_default();
    re.replace_all(text, |c: &regex::Captures| {
        let p = &c[0];
        let target = match p.strip_prefix('~') {
            Some(rest) if home.len() >= 4 => format!("{}{rest}", home.trim_end_matches('\\')),
            Some(_) => return p.to_string(),
            None => p.to_string(),
        };
        format!("\x1b]8;;{}\x1b\\{p}\x1b]8;;\x1b\\", file_uri(&target))
    })
    .into_owned()
}

pub fn file_uri(path: &str) -> String {
    let mut s = String::from("file:///");
    for b in path.replace('\\', "/").bytes() {
        if b.is_ascii_alphanumeric() || b"/:-._~".contains(&b) {
            s.push(b as char);
        } else {
            s.push_str(&format!("%{b:02X}"));
        }
    }
    s
}

pub fn elapsed(t: Duration) -> String {
    let s = t.as_secs();
    if s >= 60 {
        format!("{}m{:02}s", s / 60, s % 60)
    } else if t < Duration::from_secs(1) {
        "<1s".into()
    } else {
        format!("{s}s")
    }
}

pub fn chars(s: &str) -> usize {
    s.chars().count()
}

/// The columns `c` takes in the console: two for the wide East Asian and emoji blocks.
pub fn col_width(c: char) -> usize {
    match c as u32 {
        0x1100..=0x115F
        | 0x2E80..=0x303E
        | 0x3041..=0x33FF
        | 0x3400..=0x4DBF
        | 0x4E00..=0x9FFF
        | 0xA000..=0xA4CF
        | 0xAC00..=0xD7A3
        | 0xF900..=0xFAFF
        | 0xFE30..=0xFE4F
        | 0xFF00..=0xFF60
        | 0xFFE0..=0xFFE6
        | 0x1F300..=0x1F64F
        | 0x1F900..=0x1F9FF
        | 0x20000..=0x3FFFD => 2,
        _ => 1,
    }
}

/// The columns `s` takes, colour codes left out.
pub fn cols(s: &str) -> usize {
    strip_ansi(s).chars().map(col_width).sum()
}

/// `line` broken at spaces into lines of at most `room` visible columns. Colour codes take no
/// room, and a colour still on at a break is ended there and started again on the next line.
/// So is a link, or the next line's indent would be part of it and underlined.
/// The next lines are indented by `hang`, or by the line's own indent plus two.
pub fn fit(line: &str, room: usize, hang: Option<usize>) -> Vec<String> {
    if cols(line) <= room {
        return vec![line.to_string()];
    }
    static RE: OnceLock<regex::Regex> = OnceLock::new();
    let re = RE.get_or_init(|| regex::Regex::new(r"\x1b\[[0-9;?]*[A-Za-z]|\x1b\]8;;[^\x1b]*\x1b\\").unwrap());
    let body = line.trim_start_matches(' ');
    let lead = line.len() - body.len();
    let hang = hang.unwrap_or(lead + 2).min(room / 2);
    const LINK_END: &str = "\x1b]8;;\x1b\\";
    let (mut lines, mut cur, mut col, mut colour, mut link) = (Vec::new(), " ".repeat(lead), lead, String::new(), String::new());
    let mut brk = |cur: &mut String, col: &mut usize, colour: &str, link: &str| {
        if !link.is_empty() {
            cur.push_str(LINK_END);
        }
        if !colour.is_empty() {
            cur.push_str("\x1b[0m");
        }
        lines.push(std::mem::take(cur));
        *cur = format!("{}{colour}{link}", " ".repeat(hang));
        *col = hang;
    };
    for (i, word) in body.split(' ').enumerate() {
        let wlen = cols(word);
        if i > 0 {
            // A space never passes the room: a line the console wraps itself breaks a redraw.
            if col + 1 + wlen > room && col > hang {
                brk(&mut cur, &mut col, &colour, &link);
            } else {
                cur.push(' ');
                col += 1;
            }
        }
        let mut at = 0;
        for m in re.find_iter(word).map(|m| (m.start(), m.end())).chain([(word.len(), word.len())]) {
            for ch in word[at..m.0].chars() {
                if col + col_width(ch) > room {
                    brk(&mut cur, &mut col, &colour, &link);
                }
                cur.push(ch);
                col += col_width(ch);
            }
            let code = &word[m.0..m.1];
            if code.ends_with('m') && code.starts_with("\x1b[") {
                colour = if code == "\x1b[0m" { String::new() } else { code.to_string() };
            } else if code.starts_with("\x1b]8;;") {
                link = if code == LINK_END { String::new() } else { code.to_string() };
            }
            cur.push_str(code);
            at = m.1;
        }
    }
    lines.push(cur);
    lines
}

/// Word wrap to `room` characters; a word longer than that is split.
pub fn wrap(text: &str, room: usize) -> Vec<String> {
    // No room would split a word into nothing forever.
    let room = room.max(1);
    let mut lines = Vec::new();
    let mut line = String::new();
    for word in text.split_whitespace() {
        let mut word: Vec<char> = word.chars().collect();
        while word.len() > room {
            if !line.is_empty() {
                lines.push(std::mem::take(&mut line));
            }
            lines.push(word.drain(..room).collect());
        }
        let word: String = word.into_iter().collect();
        if !line.is_empty() && line.chars().count() + 1 + word.chars().count() > room {
            lines.push(std::mem::take(&mut line));
        }
        if !line.is_empty() {
            line.push(' ');
        }
        line.push_str(&word);
    }
    if !line.is_empty() {
        lines.push(line);
    }
    lines
}

/// `s` cut to `room` columns, ending in … when cut.
pub fn cut(s: &str, room: usize) -> String {
    if s.chars().map(col_width).sum::<usize>() <= room {
        return s.to_string();
    }
    let (mut t, mut used) = (String::new(), 0);
    for c in s.chars() {
        if used + col_width(c) > room.saturating_sub(1) {
            break;
        }
        used += col_width(c);
        t.push(c);
    }
    t.push('…');
    t
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn outside_text_loses_every_control_sequence() {
        // A clipboard write and a window title, both ended by BEL, and a DCS.
        assert_eq!(sanitize("\x1b]52;c;aGk=\x07x"), "]52;c;aGk=x");
        assert_eq!(sanitize("a\x1b]0;title\x07b\x1bPq\x1b\\c"), "a]0;titlebPq\\c");
        assert_eq!(sanitize("\x1b[31mred\x1b[0m\tok\u{9b}2J"), "red\tok2J");
        assert!(!sanitize("a\x1b]0;t\x07\x1bP\r\n\u{85}b").chars().any(|c| c.is_control()));
        assert_eq!(sanitize("1.0\u{202E}2\u{200B}\u{2066}\u{FEFF}"), "1.02");
    }

    #[test]
    fn a_wrapped_link_ends_at_each_lines_end_and_starts_again_after_the_indent() {
        let path = format!("C:\\logs\\{}.log", "x".repeat(60));
        let lines = fit(&format!("    {DIM}{}{RESET}", path_links(&path)), 40, None);
        assert!(lines.len() > 1, "{lines:?}");
        let start = format!("\x1b]8;;{}\x1b\\", file_uri(&path));
        for (i, l) in lines.iter().enumerate() {
            let text = l.trim_start_matches(' ');
            assert!(text.starts_with(&format!("{DIM}{start}")), "line {i} starts its colour, then the link: {l:?}");
            assert_eq!(l.matches(&start).count(), 1, "{l:?}");
            assert!(l.ends_with(&format!("\x1b]8;;\x1b\\{RESET}")), "line {i} ends the link: {l:?}");
        }
        assert_eq!(lines.iter().map(|l| strip_ansi(l).trim().to_string()).collect::<String>(), path);
    }

    #[test]
    fn links_keep_the_path_visible() {
        let t = path_links(r"Log: C:\Users\me\a b.log");
        assert!(t.contains("file:///C:/Users/me/a"));
        assert_eq!(strip_ansi(&t), r"Log: C:\Users\me\a b.log");
        // A log's `~` path links to the profile folder, and a colour after it isn't part of it.
        let home = std::env::var("USERPROFILE").unwrap();
        let t = path_links("\x1b[2mLog: ~\\AppData\\x.log\x1b[0m");
        assert!(t.contains(&format!("{}/AppData/x.log\x1b\\", file_uri(&home))), "{t:?}");
        assert_eq!(strip_ansi(&t), "Log: ~\\AppData\\x.log");
        assert!(!path_links("a~\\b").contains("\x1b]8"), "a ~ inside a word is not a path");
    }

    #[test]
    fn a_log_line_writes_the_profile_folder_as_a_tilde() {
        let home = r"C:\Users\Jo Smith";
        assert_eq!(tilde(r"Log: C:\Users\Jo Smith\AppData\Local\update\a.log", home), r"Log: ~\AppData\Local\update\a.log");
        assert_eq!(tilde(r"c:\users\jo smith\x and C:\Users\JO SMITH", &format!("{home}\\")), r"~\x and ~");
        // Another user's folder that starts the same, and no home at all, stay as they are.
        assert_eq!(tilde(r"C:\Users\Jo Smithers\x", home), r"C:\Users\Jo Smithers\x");
        assert_eq!(tilde(r"C:\Users\x", "."), r"C:\Users\x");
        assert_eq!(tilde("héllo C:\\Users\\Jo Smith", home), "héllo ~");
    }

    #[test]
    fn elapsed_text() {
        assert_eq!(elapsed(Duration::from_millis(300)), "<1s");
        assert_eq!(elapsed(Duration::from_secs(42)), "42s");
        assert_eq!(elapsed(Duration::from_secs(125)), "2m05s");
    }

    #[test]
    fn no_room_wraps_a_character_a_line_and_ends() {
        assert_eq!(wrap("ab cd", 0), ["a", "b", "c", "d"]);
    }

    #[test]
    fn a_long_line_wraps_at_spaces_and_keeps_its_colour_and_indent() {
        let reason = "winget lists 1.54.1.0 but won't install it over 1.49.9 on this PC: A newer package version is available in a configured source, but it does not apply to your system or requirements.";
        let line = format!("    {RED}{reason}{RESET}");
        let lines = fit(&line, 50, None);
        assert!(lines.len() > 3, "{lines:?}");
        for l in &lines {
            assert!(chars(&strip_ansi(l)) <= 50, "{l:?}");
            assert!(l.trim_start().starts_with(RED), "each line is red again: {l:?}");
        }
        assert!(lines[1..].iter().all(|l| strip_ansi(l).starts_with("      ") && !strip_ansi(l).starts_with("       ")), "{lines:?}");
        let words: Vec<String> = lines.iter().map(|l| strip_ansi(l).trim().to_string()).collect();
        assert_eq!(words.join(" "), reason);
        let row = fit(&format!("{:<20} {RED}failed: {reason}{RESET}", "mongodb-compass"), 60, Some(21));
        assert!(row[1..].iter().all(|l| strip_ansi(l).starts_with(&" ".repeat(21))), "{row:?}");
        assert_eq!(fit("short", 50, None), ["short"]);
    }

    #[test]
    fn only_colours_survive_a_coloured_log() {
        assert_eq!(only_colours("\x1b[31mred\x1b[0m"), "\x1b[31mred\x1b[0m");
        assert_eq!(only_colours("a\x1b]0;title\x07b\x1b[2Jc\u{202E}d"), "abcd");
        assert_eq!(only_colours("\x1b]8;;file:///x\x1b\\x\x1b]8;;\x1b\\"), "x");
    }
}
