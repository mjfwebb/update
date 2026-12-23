//! The light theme: whether the console's background is light, and the colours for it.
//!
//! Every colour in the code is the dark theme's. On a light background the writes to the console
//! (`term::raw`, `term::say`) swap each for its light one, so the logs hold one set of colours
//! whatever console wrote them.

use std::borrow::Cow;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Once, OnceLock};
use std::time::{Duration, Instant};

/// Set to `light` or `dark`, it decides without asking the console. An install's child gets it
/// from its parent, which holds the keys the console's answer would arrive on.
pub const ENV: &str = "UPDATE_THEME";

static LIGHT: AtomicBool = AtomicBool::new(false);

pub fn light() -> bool {
    LIGHT.load(Ordering::Relaxed)
}

/// What `ENV` holds for this process's theme.
pub fn name() -> &'static str {
    if light() { "light" } else { "dark" }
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

/// `text` with each dark colour code as its light one. A code of another colour stays.
pub fn to_light(text: &str) -> Cow<'_, str> {
    static RE: OnceLock<regex::Regex> = OnceLock::new();
    let re = RE.get_or_init(|| regex::Regex::new(r"(\x1b\[(?:1;)?[34]8;2;)(\d+;\d+;\d+)m").unwrap());
    re.replace_all(text, |c: &regex::Captures| {
        let rgb = PAIRS.iter().find(|(dark, _)| *dark == &c[2]).map_or(&c[2], |(_, light)| light);
        format!("{}{rgb}m", &c[1])
    })
}

/// `text` in this console's theme.
pub fn themed(text: &str) -> Cow<'_, str> {
    if light() { to_light(text) } else { Cow::Borrowed(text) }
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

/// Whether the theme is light: what `env` says, else what the console answers, else dark.
pub fn detect(env: Option<&str>, ask: impl FnOnce() -> Option<String>) -> bool {
    match env {
        Some("light") => true,
        Some("dark") => false,
        _ => ask().and_then(|a| is_light(&a)).unwrap_or(false),
    }
}

/// Takes the theme `ENV` names, at the program's start. Anything else leaves it dark until
/// `ask_once`.
pub fn from_env() {
    LIGHT.store(detect(std::env::var(ENV).ok().as_deref(), || None), Ordering::Relaxed);
}

/// Asks the console for the theme, the first time a screen that reads keys opens (the menu, a
/// run, the picker): the answer arrives as keys, so nothing else may ask. Not when `ENV` names
/// the theme, and only on a Windows console with a keyboard.
pub fn ask_once() {
    use std::io::IsTerminal;
    static ASKED: Once = Once::new();
    ASKED.call_once(|| {
        let console = crate::term::real_console() && std::io::stdin().is_terminal();
        LIGHT.store(detect(std::env::var(ENV).ok().as_deref(), || console.then(ask_console)), Ordering::Relaxed);
    });
}

/// How long the console gets to answer. One that knows neither question costs this once.
const WAIT: Duration = Duration::from_millis(200);
/// How long after the last key of an answer the rest of it may still come.
const QUIET: Duration = Duration::from_millis(40);

/// Asks the console for its background colour, and then what kind of console it is. Consoles
/// answer the second, so that answer ends the wait where the first isn't known. Then every key
/// that still comes within QUIET is taken too: one left behind would be typed into the menu.
/// The text of the keys that came.
fn ask_console() -> String {
    use crossterm::event::{Event, KeyCode, KeyEventKind, KeyModifiers, poll, read};
    let was_raw = crossterm::terminal::is_raw_mode_enabled().unwrap_or(false);
    let _ = crossterm::terminal::enable_raw_mode();
    crate::term::raw("\x1b]11;?\x1b\\\x1b[c");
    let (end, mut got) = (Instant::now() + WAIT, String::new());
    loop {
        let left = if answered(&got) { QUIET } else { end.saturating_duration_since(Instant::now()) };
        if !poll(left).unwrap_or(false) {
            break;
        }
        if let Ok(Event::Key(k)) = read()
            && k.kind == KeyEventKind::Press
            && !k.modifiers.contains(KeyModifiers::CONTROL)
            && let KeyCode::Char(c) = k.code
        {
            got.push(c);
        }
    }
    if !was_raw {
        let _ = crossterm::terminal::disable_raw_mode();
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
    fn the_setting_wins_then_the_console_then_dark() {
        let never = || -> Option<String> { panic!("asked the console") };
        assert!(detect(Some("light"), never));
        assert!(!detect(Some("dark"), never));
        assert!(detect(None, || Some("]11;rgb:ffff/ffff/ffff[?61c".into())));
        assert!(detect(Some("auto"), || Some("]11;rgb:ffff/ffff/ffff[?61c".into())));
        assert!(!detect(None, || None));
        assert!(!detect(None, || Some("[?61c".into())));
    }

    #[test]
    fn the_wait_ends_with_the_consoles_kind() {
        assert!(answered("]11;rgb:0c0c/0c0c/0c0c\\[?61;4;6c"));
        assert!(answered("[?1;2c"));
        // A colour's own c is not the end.
        assert!(!answered("]11;rgb:0c0c/0c0c/0c0c"));
        assert!(!answered("]11;rgb:0c0c/0c0c/0c0c\\[?61;4"));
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
