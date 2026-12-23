//! The theme: whether the console's background is dark or light, and the colours for each.
//!
//! Every colour in the code is the dark theme's. The writes to the console (`term::raw`,
//! `term::say`) swap each for its light one on a light background, and for one of the
//! terminal's own 16 where the background isn't known, so the logs hold one set of colours
//! whatever console wrote them.

use std::borrow::Cow;
use std::sync::Once;
use std::sync::atomic::{AtomicU8, Ordering};
use std::time::{Duration, Instant};

/// Set to `light` or `dark`, it decides without asking the console.
pub const ENV: &str = "UPDATE_THEME";

/// The colours written to the console.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Theme {
    /// The terminal's own 16 colours, which suit its background: that isn't known.
    Plain,
    Dark,
    Light,
}

static THEME: AtomicU8 = AtomicU8::new(Theme::Plain as u8);

pub fn theme() -> Theme {
    match THEME.load(Ordering::Relaxed) {
        1 => Theme::Dark,
        2 => Theme::Light,
        _ => Theme::Plain,
    }
}

fn set(t: Theme) {
    THEME.store(t as u8, Ordering::Relaxed);
}

/// The word for this process's theme. An install's child gets it as an argument, not in its
/// environment: a program the install starts would keep a variable, and never ask its console.
pub fn name() -> &'static str {
    word(theme())
}

fn word(t: Theme) -> &'static str {
    match t {
        Theme::Plain => "plain",
        Theme::Dark => "dark",
        Theme::Light => "light",
    }
}

/// Takes the theme a parent's `name` gave.
pub fn take(name: &str) {
    set(named(name));
}

fn named(name: &str) -> Theme {
    match name {
        "light" => Theme::Light,
        "dark" => Theme::Dark,
        _ => Theme::Plain,
    }
}

/// The menu's selected row and its panel are backgrounds of their own, which the terminal's 16
/// colours can't give: there, and in a run it starts, a background that isn't known is dark.
pub fn for_menu() {
    if theme() == Theme::Plain {
        set(Theme::Dark);
    }
}

/// Each dark colour and its light one, as the `r;g;b` of a colour code: the menu's palette
/// (`menu::screen::pal`) in its order, then `term::TRACK`.
pub(crate) const PAIRS: [(&str, &str); 12] = [
    ("240;246;252", "31;35;40"),
    ("201;209;217", "50;56;63"),
    ("139;148;158", "87;96;106"),
    ("125;133;144", "101;109;118"),
    ("126;231;135", "26;127;55"),
    ("242;204;96", "154;103;0"),
    ("255;123;114", "207;34;46"),
    ("121;192;255", "9;105;218"),
    ("13;17;23", "255;255;255"),
    ("28;42;64", "221;244;255"),
    ("22;27;34", "246;248;250"),
    ("48;54;61", "208;215;222"),
];

/// `text` with each 24-bit colour code (`ESC[38;2;r;g;bm`, 48 for a background, `1;` before it
/// for bold) written again by `put`, which gets the result so far, the `1;` or nothing, whether
/// it is a background, and the `r;g;b`. One pass and at most one new string: this runs on every
/// write to a console that isn't dark.
fn recolour(text: &str, put: impl Fn(&mut String, &str, bool, &str)) -> Cow<'_, str> {
    let (mut out, mut done, mut from) = (None::<String>, 0, 0);
    while let Some(i) = text[from..].find("\x1b[") {
        let start = from + i;
        from = start + 2;
        let rest = &text[from..];
        let (bold, rest) = rest.strip_prefix("1;").map_or(("", rest), |r| ("1;", r));
        let (background, rest) = match (rest.strip_prefix("38;2;"), rest.strip_prefix("48;2;")) {
            (Some(r), _) => (false, r),
            (_, Some(r)) => (true, r),
            _ => continue,
        };
        let Some(len) = rgb_len(rest).filter(|&len| rest.as_bytes().get(len) == Some(&b'm')) else { continue };
        let out = out.get_or_insert_with(|| String::with_capacity(text.len() + 16));
        out.push_str(&text[done..start]);
        put(out, bold, background, &rest[..len]);
        done = text.len() - rest.len() + len + 1;
        from = done;
    }
    match out {
        Some(mut out) => {
            out.push_str(&text[done..]);
            Cow::Owned(out)
        }
        None => Cow::Borrowed(text),
    }
}

/// The length of the `r;g;b` that `s` starts with: three numbers with a `;` between.
fn rgb_len(s: &str) -> Option<usize> {
    let (b, mut i) = (s.as_bytes(), 0);
    for part in 0..3 {
        let first = i;
        while b.get(i).is_some_and(u8::is_ascii_digit) {
            i += 1;
        }
        if i == first || (part < 2 && b.get(i) != Some(&b';')) {
            return None;
        }
        i += usize::from(part < 2);
    }
    Some(i)
}

/// `text` with each dark colour code as its light one. A code of another colour stays.
pub fn to_light(text: &str) -> Cow<'_, str> {
    recolour(text, |out, bold, background, rgb| {
        let rgb = PAIRS.iter().find(|(dark, _)| *dark == rgb).map_or(rgb, |(_, light)| light);
        for part in ["\x1b[", bold, if background { "48;2;" } else { "38;2;" }, rgb, "m"] {
            out.push_str(part);
        }
    })
}

/// `text` with each 24-bit colour code as one of the terminal's own 16: a background as the
/// terminal's, a text colour of no hue as the terminal's or its grey.
pub fn to_plain(text: &str) -> Cow<'_, str> {
    recolour(text, |out, bold, background, rgb| {
        let code = match rgb {
            _ if background => "49",
            "126;231;135" => "32",
            "242;204;96" => "33",
            "255;123;114" => "31",
            "121;192;255" => "36",
            "139;148;158" | "125;133;144" | "48;54;61" => "90",
            _ => "39",
        };
        for part in ["\x1b[", bold, code, "m"] {
            out.push_str(part);
        }
    })
}

/// `text` in this console's theme.
pub fn themed(text: &str) -> Cow<'_, str> {
    match theme() {
        Theme::Dark => Cow::Borrowed(text),
        Theme::Light => to_light(text),
        Theme::Plain => to_plain(text),
    }
}

/// Whether a console's answer to "what is your background colour" (`rgb:RRRR/GGGG/BBBB`, each
/// part 1 to 4 hex digits) names a light colour. None when `answer` holds no such colour.
pub fn is_light(answer: &str) -> Option<bool> {
    let mut parts = answer[answer.find("rgb:")? + 4..].splitn(3, '/');
    let mut level = || {
        let hex: String = parts.next()?.chars().take_while(char::is_ascii_hexdigit).take(4).collect();
        let max = (1u32 << (4 * hex.len() as u32)) - 1;
        Some(u32::from_str_radix(&hex, 16).ok()? as f64 / max as f64)
    };
    let (r, g, b) = (level()?, level()?, level()?);
    Some(0.2126 * r + 0.7152 * g + 0.0722 * b > 0.5)
}

/// The theme: what `env` says, else what the console answers, else the terminal's own colours.
pub fn detect(env: Option<&str>, ask: impl FnOnce() -> Option<String>) -> Theme {
    match env {
        Some("light") => Theme::Light,
        Some("dark") => Theme::Dark,
        _ => match ask().and_then(|a| is_light(&a)) {
            Some(true) => Theme::Light,
            Some(false) => Theme::Dark,
            None => Theme::Plain,
        },
    }
}

/// Takes the theme `ENV` names, at the program's start. Anything else leaves the terminal's
/// own colours until `ask_once`.
pub fn from_env() {
    set(detect(std::env::var(ENV).ok().as_deref(), || None));
}

/// Asks the console for the theme, once: as the menu opens, and at the start of a command that
/// may read keys later (a run, the picker), before its work. The answer arrives as keys, and
/// the keys typed until then are taken with it, so it is asked before there are any to lose. A
/// command that prints and ends never asks, and keeps the terminal's own colours, as a window
/// that can't be asked does (Git Bash's own, or no keyboard). Not when `ENV` names the theme.
pub fn ask_once() {
    use std::io::IsTerminal;
    static ASKED: Once = Once::new();
    ASKED.call_once(|| {
        let console = crate::term::real_console() && std::io::stdin().is_terminal();
        set(detect(std::env::var(ENV).ok().as_deref(), || console.then(ask_console)));
    });
}

/// How long the console gets to answer. One that knows neither question costs this once.
const WAIT: Duration = Duration::from_millis(200);
/// How long after the last key of an answer the rest of it may still come.
const QUIET: Duration = Duration::from_millis(40);
/// The most keys read for an answer, which has about 70, each pressed and let go.
const MOST: usize = 500;
/// The least wait for a key. With none, crossterm gives up at the first record that is no
/// event (a Shift going down), with the rest of an answer still there.
const MIN: Duration = Duration::from_millis(1);

/// Asks the console for its background colour, and then what kind of console it is. The text
/// of the keys that came.
fn ask_console() -> String {
    use crossterm::event::{Event, KeyCode, KeyEventKind, KeyModifiers, poll, read};
    let was_raw = crossterm::terminal::is_raw_mode_enabled().unwrap_or(false);
    let _ = crossterm::terminal::enable_raw_mode();
    crate::term::raw("\x1b]11;?\x1b\\\x1b[c");
    let start = Instant::now();
    let got = collect(
        |wait| {
            poll(wait).unwrap_or(false).then(|| match read() {
                Ok(Event::Key(k)) if k.kind == KeyEventKind::Press && !k.modifiers.contains(KeyModifiers::CONTROL) => match k.code {
                    KeyCode::Char(c) => Some(c),
                    _ => None,
                },
                _ => None,
            })
        },
        || start.elapsed(),
    );
    if !was_raw {
        let _ = crossterm::terminal::disable_raw_mode();
    }
    got
}

/// The text of an answer. `next` waits that long for a key: None when none came, Some(None) for
/// a key that is no text. Consoles answer the second question, so that answer ends the wait
/// where the first isn't known. Then every key that still comes within QUIET is taken too, for
/// QUIET more in all: one left behind would be typed into the menu. Past a limit each wait is
/// MIN, so the keys that are ready are still taken and an answer is not cut in two; MOST keys
/// end it whatever comes.
fn collect(mut next: impl FnMut(Duration) -> Option<Option<char>>, elapsed: impl Fn() -> Duration) -> String {
    let (mut got, mut answered_at) = (String::new(), None);
    for _ in 0..MOST {
        let now = elapsed();
        if answered_at.is_none() && answered(&got) {
            answered_at = Some(now);
        }
        let left = match answered_at {
            Some(at) => (at + QUIET).saturating_sub(now),
            None => WAIT.saturating_sub(now),
        };
        match next(left.max(MIN)) {
            Some(c) => got.extend(c),
            None => break,
        }
    }
    got
}

/// Whether `got` holds the whole answer to "what kind of console are you": `[?`, numbers, `c`.
fn answered(got: &str) -> bool {
    got.rfind("[?").is_some_and(|at| got[at..].ends_with('c'))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_bright_background_is_light() {
        assert_eq!(is_light("]11;rgb:ffff/ffff/ffff"), Some(true));
        assert_eq!(is_light("]11;rgb:0c0c/0c0c/0c0c"), Some(false));
        // Two digits a part, and the next answer straight after with no end mark between.
        assert_eq!(is_light("]11;rgb:fa/fb/fc[?61;4c"), Some(true));
        assert_eq!(is_light("]11;rgb:1e1e/1e1e/2e2e\\[?61c"), Some(false));
        // Green counts most: a pure blue is dark, a pure green light.
        assert_eq!(is_light("rgb:0000/0000/ffff"), Some(false));
        assert_eq!(is_light("rgb:0000/ffff/0000"), Some(true));
        for none in ["", "[?61;4c", "]11;rgb:ffff/ffff", "]11;rgb:/ffff/ffff", "rgb:zz/ff/ff"] {
            assert_eq!(is_light(none), None, "{none}");
        }
    }

    #[test]
    fn the_setting_wins_then_the_console_then_the_terminals_own() {
        let never = || -> Option<String> { panic!("asked the console") };
        assert_eq!(detect(Some("light"), never), Theme::Light);
        assert_eq!(detect(Some("dark"), never), Theme::Dark);
        assert_eq!(detect(None, || Some("]11;rgb:ffff/ffff/ffff[?61c".into())), Theme::Light);
        assert_eq!(detect(Some("auto"), || Some("]11;rgb:0c0c/0c0c/0c0c[?61c".into())), Theme::Dark);
        // Not asked, or no colour in the answer: the background isn't known.
        assert_eq!(detect(None, || None), Theme::Plain);
        assert_eq!(detect(None, || Some("[?61c".into())), Theme::Plain);
    }

    /// The scan against the pattern it stands for, on lines made of pieces of codes from a seed.
    #[test]
    fn the_scan_finds_what_the_pattern_finds() {
        let re = regex::Regex::new(r"\x1b\[(1;)?([34])8;2;([0-9]+;[0-9]+;[0-9]+)m").unwrap();
        let by_pattern =
            |text: &str| re.replace_all(text, |c: &regex::Captures| format!("<{}{}{}>", c.get(1).map_or("", |m| m.as_str()), &c[2], &c[3])).into_owned();
        let by_scan =
            |text: &str| recolour(text, |out, bold, background, rgb| out.push_str(&format!("<{bold}{}{rgb}>", if background { 4 } else { 3 }))).into_owned();
        let pieces = [
            "\x1b[",
            "\x1b",
            "[",
            "1;",
            "38;2;",
            "48;2;",
            "38;5;",
            "126;231;135",
            "1;2;3",
            "0",
            ";",
            "m",
            "é",
            " x ",
            "\x1b[0m",
            "\x1b[2J",
            "\x1b[38;2;",
            "\x1b[1;48;2;",
            "1;2;3m",
            "13;17;23m",
        ];
        let mut seed = 0x2545_f491_4f6c_dd1du64;
        let mut next = |n: usize| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            (seed % n as u64) as usize
        };
        let mut found = 0;
        for case in 0..4000 {
            let text: String = (0..1 + next(12)).map(|_| pieces[next(pieces.len())]).collect();
            assert_eq!(by_scan(&text), by_pattern(&text), "case {case}: {text:?}");
            found += usize::from(by_scan(&text) != text);
        }
        assert!(found > 50, "only {found} lines held a code");
    }

    #[test]
    fn a_child_takes_the_theme_its_parent_named() {
        for t in [Theme::Plain, Theme::Dark, Theme::Light] {
            assert_eq!(named(word(t)), t);
        }
        assert_eq!((word(Theme::Dark), word(Theme::Light)), ("dark", "light"));
        assert_eq!(named("another word"), Theme::Plain);
    }

    #[test]
    fn a_colour_becomes_one_of_the_terminals_own() {
        use crate::term::*;
        let line = format!("{BOLD}git{RESET} {GREEN}ok{RESET} {YELLOW}!{RESET} {RED}x{RESET} {DIM}4s{RESET} {FAINT}-{RESET} {TRACK}━{RESET}");
        let plain = "\x1b[1;39mgit\x1b[0m \x1b[32mok\x1b[0m \x1b[33m!\x1b[0m \x1b[31mx\x1b[0m \x1b[90m4s\x1b[0m \x1b[90m-\x1b[0m \x1b[90m━\x1b[0m";
        assert_eq!(to_plain(&line), plain);
        assert_eq!(to_plain(&format!("{GREEN_BOLD}1.2{RESET}{ACCENT_BOLD}update")), "\x1b[1;32m1.2\x1b[0m\x1b[1;36mupdate");
        // A background is the terminal's, and no 24-bit code is left, whatever its colour.
        assert_eq!(to_plain("\x1b[48;2;28;42;64m row \x1b[38;2;1;2;3mx"), "\x1b[49m row \x1b[39mx");
        for same in ["\x1b[31mx\x1b[0m", "38;2;126;231;135m", "plain"] {
            assert_eq!(to_plain(same), same);
        }
        // Codes cut short, or with a part missing, stay as they are, and so does what follows.
        for same in [
            "\x1b[38;2;1;2m",
            "\x1b[38;2;1;2;3",
            "\x1b[38;2;;2;3m",
            "\x1b[38;5;1;2;3m",
            "\x1b[",
            "\x1b[1;",
            "é\x1b[2Jé",
            "\x1b[38;2;1m2m3m",
            "\x1b[38;2;1 2 3m",
            "\x1b[1;1;38;2;1;2;3m",
        ] {
            assert_eq!((to_plain(same), to_light(same)), (same.into(), same.into()), "{same:?}");
        }
        assert_eq!(to_plain("\x1b[38;2;1;2m\x1b[38;2;126;231;135mé"), "\x1b[38;2;1;2m\x1b[32mé");
        // Text with no code costs no new string.
        assert!(matches!(to_plain("é\x1b[0m"), Cow::Borrowed(_)) && matches!(to_light("\x1b[38;2;1;2m"), Cow::Borrowed(_)));
    }

    #[test]
    fn the_wait_ends_with_the_consoles_kind() {
        assert!(answered("]11;rgb:0c0c/0c0c/0c0c\\[?61;4;6c"));
        assert!(answered("[?1;2c"));
        // A colour's own c is not the end.
        assert!(!answered("]11;rgb:0c0c/0c0c/0c0c"));
        assert!(!answered("]11;rgb:0c0c/0c0c/0c0c\\[?61;4"));
    }

    /// `collect` over `keys`, each with the time it takes to come; None is a key that is no
    /// text. What it took, and what was left in the console.
    fn collected(keys: &[(u64, Option<char>)]) -> (String, usize) {
        let now = std::cell::Cell::new(Duration::ZERO);
        let mut at = 0;
        let got = collect(
            |wait| {
                assert!(!wait.is_zero(), "a wait of zero, which the console ends early");
                let (ms, c) = *keys.get(at)?;
                if Duration::from_millis(ms) > wait {
                    now.set(now.get() + wait);
                    return None;
                }
                now.set(now.get() + Duration::from_millis(ms));
                at += 1;
                Some(c)
            },
            || now.get(),
        );
        (got, keys.len() - at)
    }

    fn typed(text: &str, first: u64) -> Vec<(u64, Option<char>)> {
        text.chars().enumerate().map(|(i, c)| (if i == 0 { first } else { 0 }, Some(c))).collect()
    }

    #[test]
    fn the_wait_takes_a_late_colour_and_leaves_nothing_behind() {
        let (colour, kind) = ("]11;rgb:ffff/ffff/ffff", "[?61;4c");
        // In order, at once.
        assert_eq!(collected(&typed(&format!("{colour}{kind}"), 5)), (format!("{colour}{kind}"), 0));
        // The kind first, the colour 30 ms after it: still taken, and still read as light.
        let late: Vec<_> = typed(kind, 5).into_iter().chain(typed(colour, 30)).collect();
        let (got, left) = collected(&late);
        assert_eq!((is_light(&got), left), (Some(true), 0));
        // A console that knows only the second question costs no more than QUIET after it.
        assert_eq!(collected(&typed(kind, 5)), (kind.to_string(), 0));
        // One that answers nothing: the wait ends, and a key typed after it is not taken.
        assert_eq!(collected(&[]), (String::new(), 0));
        assert_eq!(collected(&[(WAIT.as_millis() as u64 + 1, Some('q'))]), (String::new(), 1));
        // Keys that are no text, one every 30 ms after the answer, don't hold the wait open.
        let held: Vec<_> = typed(kind, 5).into_iter().chain((0..10).map(|_| (30, None))).collect();
        assert!(collected(&held).1 >= 8, "{:?}", collected(&held));
        // An answer that starts as a limit passes is still read whole: its keys are all ready.
        let whole = format!("{colour}{kind}");
        assert_eq!(collected(&typed(&whole, WAIT.as_millis() as u64)), (whole.clone(), 0));
        let at_quiet: Vec<_> = typed(kind, 5).into_iter().chain(typed(colour, QUIET.as_millis() as u64)).collect();
        assert_eq!(collected(&at_quiet), (format!("{kind}{colour}"), 0));
        // Keys that never stop coming end it all the same.
        let flood: Vec<_> = (0..MOST * 2).map(|_| (0, Some('x'))).collect();
        assert_eq!(collected(&flood).1, MOST);
    }

    #[test]
    fn a_dark_code_becomes_its_light_one_and_others_stay() {
        assert_eq!(to_light("\x1b[38;2;126;231;135mok\x1b[0m"), "\x1b[38;2;26;127;55mok\x1b[0m");
        assert_eq!(to_light("\x1b[1;38;2;240;246;252mname"), "\x1b[1;38;2;31;35;40mname");
        assert_eq!(to_light("\x1b[48;2;28;42;64m row "), "\x1b[48;2;221;244;255m row ");
        // Another colour, a 16-colour code, and the same numbers as plain text.
        for same in ["\x1b[38;2;1;2;3mx", "\x1b[31mx\x1b[0m", "38;2;126;231;135m", "plain"] {
            assert_eq!(to_light(same), same);
        }
    }

    /// The light colours are for a white background: text dark enough to read on it, and the
    /// two backgrounds light enough to hold that text.
    #[test]
    fn each_light_colour_suits_a_light_background() {
        let level = |rgb: &str| {
            let n: Vec<f64> = rgb.split(';').map(|p| p.parse::<f64>().unwrap() / 255.0).collect();
            0.2126 * n[0] + 0.7152 * n[1] + 0.0722 * n[2]
        };
        for (i, (dark, light)) in PAIRS.iter().enumerate() {
            // The text on a filled key, the two backgrounds and the bar's track are the light ones.
            let pale = [8, 9, 10, 11].contains(&i);
            assert_eq!(level(light) > 0.6, pale, "{dark} -> {light}");
            assert_ne!(level(dark) > 0.5, level(light) > 0.5, "{dark} and {light} sit on the same side");
        }
    }
}
