//! Drawing: the palette, line segments, wrapping and the screen frame.

use super::*;

/// The spinner of a row being checked, a frame every 100 ms.
pub(super) fn spinner(start: Instant) -> &'static str {
    const F: [&str; 10] = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];
    F[(start.elapsed().as_millis() / 100) as usize % F.len()]
}

/// The menu's colours, as hex RGB.
pub(super) mod pal {
    pub const WHITE: &str = "F0F6FC";
    pub const TEXT: &str = "C9D1D9";
    pub const DIM: &str = "8B949E";
    pub const FAINT: &str = "7D8590";
    pub const GREEN: &str = "7EE787";
    pub const AMBER: &str = "F2CC60";
    pub const RED: &str = "FF7B72";
    /// The program's name, the cursor and the key Enter.
    pub const ACCENT: &str = "79C0FF";
    /// Text on a filled key.
    pub const ON_KEY: &str = "0D1117";
    pub const ROW_BG: &str = "1C2A40";
    pub const PANEL_BG: &str = "161B22";
}

/// The columns before a row's name: the cursor and the selected mark.
pub(super) const PREFIX: usize = 6;
/// Below this width the version columns go, and the title line loses its count of rows.
pub(super) const NARROW: usize = 60;
/// The name column's cap: a longer name ends in …, and the details panel has it whole.
pub(super) const NAME_MAX: usize = 20;
/// The name column for these names: the longest, up to NAME_MAX, and a gap of 2.
pub(super) fn name_width<'a>(names: impl Iterator<Item = &'a String>) -> usize {
    names.map(|n| crate::term::cols(n)).max().unwrap_or(4).clamp(4, NAME_MAX) + 2
}

/// The details panel's label column.
pub(super) const LABEL: &str = "Version   ";

/// The first row of a scrolled list, moved as little as it takes to keep `cursor` in view.
pub(super) fn scroll(top: usize, cursor: usize, visible: usize, n: usize) -> usize {
    let top = top.min(cursor);
    let top = if cursor >= top + visible { cursor + 1 - visible } else { top };
    top.min(n.saturating_sub(visible))
}

/// A segment of a screen line: text, colour, bold, and a background of its own for a filled key.
#[derive(Clone)]
pub(super) struct Seg {
    pub(super) t: String,
    pub(super) c: &'static str,
    pub(super) b: bool,
    pub(super) bg: Option<&'static str>,
}

pub(super) fn seg(t: impl Into<String>, c: &'static str) -> Seg {
    Seg { t: t.into(), c, b: false, bg: None }
}
pub(super) fn bold(t: impl Into<String>, c: &'static str) -> Seg {
    Seg { t: t.into(), c, b: true, bg: None }
}
/// A key as a filled block of colour `bg`.
pub(super) fn filled(key: &str, bg: &'static str) -> Seg {
    Seg { t: format!(" {key} "), c: pal::ON_KEY, b: true, bg: Some(bg) }
}

/// How a key shows in the key bar.
#[derive(Clone, Copy, PartialEq)]
pub(super) enum Key {
    /// What Enter does: a filled key and bold text.
    Main,
    /// Enter when it would do nothing.
    Off,
    /// A key of the list: bold, its text dim.
    Strong,
    /// A key used less often: all dim.
    Quiet,
}

pub(super) fn rgb(hex: &str, layer: u8) -> String {
    let n = |i: usize| u8::from_str_radix(&hex[i..i + 2], 16).unwrap_or(0);
    format!("\x1b[{layer};2;{};{};{}m", n(0), n(2), n(4))
}

pub(super) fn cell(text: &str, size: usize) -> String {
    if size < 2 {
        return " ".repeat(size);
    }
    let t = crate::term::cut(text, size - 1); // allowed: a table cell; the details panel shows the whole value
    let pad = size - crate::term::cols(&t);
    format!("{t}{}", " ".repeat(pad))
}

/// One table cell of `size` columns from parts of different colours, cut as `cell` cuts.
pub(super) fn cells(parts: &[Seg], size: usize) -> Vec<Seg> {
    let whole: String = parts.iter().map(|p| p.t.as_str()).collect();
    let text = cell(&whole, size);
    let mut chars = text.chars();
    // `cell` cut the text in columns; each part gets its own characters back.
    let own = |p: &Seg| p.t.chars().count(); // allowed: a count of characters to hand back, not a width
    let mut out: Vec<Seg> = parts.iter().map(|p| Seg { t: chars.by_ref().take(own(p)).collect(), ..p.clone() }).collect();
    // The padding, and all of it when there are no parts.
    out.push(seg(chars.collect::<String>(), pal::TEXT));
    out
}

/// Keys and what they do, one after the other with a gap of 3, in lines of `room` columns. A
/// key that does not fit the line goes whole to the next one; one wider than a line wraps its
/// text under itself.
pub(super) fn flow(items: &[(Seg, Seg)], room: usize) -> Vec<Vec<Seg>> {
    const GAP: usize = 3;
    let mut lines: Vec<Vec<Seg>> = vec![Vec::new()];
    let mut used = 0;
    for (key, what) in items {
        let key_w = crate::term::cols(&key.t) + 1;
        // Nearly every key fits a line, and then nothing is wrapped.
        let text_room = room.saturating_sub(key_w).max(1);
        let mut parts = if crate::term::cols(&what.t) <= text_room { vec![what.t.clone()] } else { wrap_words(&what.t, text_room) }.into_iter();
        let first = parts.next().unwrap_or_default();
        let need = key_w + crate::term::cols(&first);
        if used > 0 && used + GAP + need > room {
            lines.push(Vec::new());
            used = 0;
        }
        let line = lines.last_mut().unwrap();
        if used > 0 {
            line.push(seg(" ".repeat(GAP), pal::DIM));
            used += GAP;
        }
        line.extend([key.clone(), Seg { t: format!(" {first}"), ..what.clone() }]);
        used += need;
        for rest in parts {
            lines.push(vec![Seg { t: format!("{}{rest}", " ".repeat(key_w)), ..what.clone() }]);
            // The next key starts a line of its own.
            used = room;
        }
    }
    lines
}

/// Splits "a, b, c" into lines of at most `size` columns, breaking after commas.
pub(super) fn wrap_commas(text: &str, size: usize) -> Vec<String> {
    wrap_at(text, size, ", ")
}

pub(super) fn wrap_words(text: &str, size: usize) -> Vec<String> {
    wrap_at(text, size, " ")
}

pub(super) fn wrap_at(text: &str, size: usize, sep: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut line = String::new();
    for part in text.split_inclusive(sep) {
        if !line.is_empty() && crate::term::cols(&line) + crate::term::cols(part) > size {
            out.push(line.trim_end().to_string());
            line.clear();
        }
        line += part;
    }
    if !line.is_empty() {
        out.push(line.trim_end().to_string());
    }
    // A part wider than the room on its own (a long link) breaks inside.
    out.iter().flat_map(|l| crate::term::fit(l, size, Some(0))).collect()
}

#[derive(Default)]
pub(super) struct Screen {
    pub(super) w: usize,
    pub(super) h: usize,
    /// Columns left of the layout, so it sits in the middle of a wider window.
    pub(super) left: usize,
}

impl Screen {
    /// The layout for a window `w` by `h`: at most MAX_W wide, centred in a wider window. A
    /// default Screen (0 by 0) matches no window, so the next frame is drawn whole.
    pub(super) fn new(w: usize, h: usize) -> Screen {
        use crate::term::MAX_W;
        Screen { w: w.clamp(20, MAX_W), h, left: w.saturating_sub(MAX_W) / 2 }
    }

    /// How many rows of a list of `n` fit beside `fixed` other lines: at least 3, and all of
    /// them when the height is unknown.
    pub(super) fn rows_that_fit(&self, fixed: usize, n: usize) -> usize {
        if self.h > 0 { self.h.saturating_sub(fixed).max(3) } else { n }
    }

    /// One screen line from segments, filled to the width, on an optional background, with
    /// `margin` plain columns each side. Text past the width is cut with …. Every segment is
    /// sanitized here, so no text the menu shows (a flash, a cached check, a version) can
    /// carry an escape sequence to the console.
    pub(super) fn line(&self, segs: &[Seg], bg: Option<&str>, margin: usize) -> String {
        let inner = self.w.saturating_sub(2 * margin);
        let mut s = " ".repeat(margin);
        if let Some(bg) = bg {
            s += &rgb(bg, 48);
        }
        let mut used = 0;
        for Seg { t, c, b, bg: own } in segs {
            if t.is_empty() {
                continue;
            }
            let mut t = crate::term::sanitize(t);
            if used + crate::term::cols(&t) > inner {
                t = if inner - used > 1 { crate::term::cut(&t, inner - used) } else { String::new() }; // allowed: the last stop for a line that must fit; text that matters comes wrapped
            }
            // Out of room: nothing after this fits either.
            if t.is_empty() {
                break;
            }
            s += &rgb(c, 38);
            s += if *b { "\x1b[1m" } else { "\x1b[22m" };
            used += crate::term::cols(&t);
            match own {
                // A filled key, then back to the line's own background.
                Some(own) => s += &format!("{}{t}{}", rgb(own, 48), bg.map_or("\x1b[49m".to_string(), |bg| rgb(bg, 48))),
                None => s += &t,
            }
        }
        s += &" ".repeat(inner - used);
        s += "\x1b[0m";
        s += &" ".repeat(margin);
        s
    }

    /// The key bar: each key and what it does, one after the other, with the indent kept free at
    /// both ends. `flow` gives a narrower window more lines, and cuts nothing.
    pub(super) fn key_bar(&self, keys: &[(Key, &str, String)]) -> Vec<String> {
        const INDENT: usize = 2;
        let items: Vec<(Seg, Seg)> = keys
            .iter()
            .map(|(kind, k, what)| match kind {
                Key::Main => (filled(k, pal::ACCENT), bold(what.as_str(), pal::WHITE)),
                Key::Off => (filled(k, pal::FAINT), seg(what.as_str(), pal::DIM)),
                Key::Strong => (bold(*k, pal::WHITE), seg(what.as_str(), pal::DIM)),
                Key::Quiet => (seg(*k, pal::DIM), seg(what.as_str(), pal::DIM)),
            })
            .collect();
        flow(&items, self.w.saturating_sub(2 * INDENT))
            .into_iter()
            .map(|mut row| {
                row.insert(0, seg(" ".repeat(INDENT), pal::DIM));
                self.line(&row, None, 0)
            })
            .collect()
    }

    /// The top of a screen: a blank line, "update" and `what`, with `right` (a count, or a
    /// message) at the right end, and a blank line. A `right` too long for the title line goes
    /// on lines of its own below it, wrapped, never cut.
    pub(super) fn head(&self, what: &str, right: &[Seg]) -> Vec<String> {
        let room = self.w.saturating_sub(4);
        let left = "update".len() + crate::term::cols(what);
        let text: String = right.iter().map(|r| r.t.as_str()).collect();
        let mut title = vec![bold("update", pal::ACCENT), seg(what, pal::DIM)];
        let mut lines = vec![String::new()];
        if left + 1 + crate::term::cols(&text) <= room {
            title.push(seg(" ".repeat(room - left - crate::term::cols(&text)), pal::DIM));
            title.extend(right.iter().cloned());
            lines.push(self.line(&title, None, 2));
        } else {
            lines.push(self.line(&title, None, 2));
            lines.extend(crate::term::fit(&text, room, Some(0)).iter().map(|l| self.line(&[seg(l.as_str(), pal::DIM)], None, 2)));
        }
        lines.push(String::new());
        lines
    }

    /// The whole frame, the key bar pinned to the bottom, as one synchronized write.
    pub(super) fn frame(&self, mut lines: Vec<String>, footer: &[String]) -> String {
        // A window wider than the layout centres it.
        let pad = " ".repeat(self.left);
        let bar = footer.iter().map(|l| format!("{pad}{l}\x1b[K")).collect::<Vec<_>>().join("\n");
        let body = if self.h > 0 {
            let top = self.h.saturating_sub(footer.len());
            lines.resize(top.max(lines.len()), String::new());
            lines.truncate(top);
            format!("\x1b[H{}\n{bar}", lines.iter().map(|l| format!("{pad}{l}\x1b[K")).collect::<Vec<_>>().join("\n"))
        } else {
            format!("\x1b[H{}\n{bar}\x1b[J", lines.iter().map(|l| format!("{pad}{l}\x1b[K")).collect::<Vec<_>>().join("\n"))
        };
        format!("\x1b[?2026h{body}\x1b[?2026l")
    }
}
