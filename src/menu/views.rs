//! The menu's four screens: the list with its details panel, a row's versions, a row's copies,
//! and the disabled rows.

use super::*;

/// "2.47.1 → 2.56.1.2" when there is an update, else the installed version. A row of several
/// programs gives counts instead ("16 packages", "10 newer"): it shows only the newer count.
pub(super) fn version_text(c: &Check) -> String {
    version_parts(c, pal::DIM).iter().map(|p| p.t.as_str()).collect()
}

/// The version in its colours: the version there is dim, the newer one bold. A version with
/// nothing newer is in `plain`.
fn version_parts(c: &Check, plain: &'static str) -> Vec<Seg> {
    let have = installed(c);
    match (&c.latest, c.update) {
        (Some(l), true) if c.counts => vec![bold(l.clone(), check_color(c))],
        (Some(l), true) => vec![seg(format!("{have} → "), pal::DIM), bold(l.clone(), check_color(c))],
        _ => vec![seg(have, plain)],
    }
}

/// The panel's version line: all that the list's two columns show for the row.
pub(super) fn panel_version(c: &Check) -> Vec<Seg> {
    let have = installed(c);
    match (c.latest.as_deref().filter(|l| !l.is_empty()), c.state()) {
        (Some(l), State::Update) if c.counts => vec![seg(format!("{have}, "), pal::DIM), bold(l, check_color(c))],
        (Some(l), State::NotInstalled) => vec![seg(format!("{have} → "), pal::DIM), seg(l, pal::TEXT)],
        _ => version_parts(c, pal::TEXT),
    }
}

/// The version there is now, or a dash for a program that isn't installed.
fn installed(c: &Check) -> String {
    c.installed_text().unwrap_or_else(|| "-".into())
}

/// What the AVAILABLE column holds: the newer version, or the one an install would bring.
fn available(c: &Check) -> &str {
    match c.state() {
        State::Update | State::NotInstalled => c.latest.as_deref().unwrap_or(""),
        State::CheckFailed | State::Unknown | State::Current => "",
    }
}

/// Whether the `a` key leaves this row's update out: a new major version.
fn held(c: &Check) -> bool {
    c.state() == State::Update && !c.select
}

pub(super) fn state_color(s: State) -> &'static str {
    match s {
        State::CheckFailed => pal::RED,
        State::Update => pal::GREEN,
        State::NotInstalled | State::Unknown | State::Current => pal::DIM,
    }
}

/// The colour of a check's state: an update the a key leaves out is amber, not green.
fn check_color(c: &Check) -> &'static str {
    if held(c) { pal::AMBER } else { state_color(c.state()) }
}

/// The row's short status; the details panel has the long one.
pub(super) fn short_status(c: &Check) -> (&'static str, &'static str) {
    let word = match c.state() {
        State::CheckFailed => "failed",
        State::Update if held(c) => "major update",
        State::Update => "update",
        State::NotInstalled => "not installed",
        State::Unknown => "unknown",
        State::Current => "current",
    };
    (word, if c.state() == State::Current { pal::FAINT } else { check_color(c) })
}

pub(super) fn long_status(c: &Check) -> (String, &'static str) {
    (c.state_text(), check_color(c))
}

/// How the list shows versions. Two columns need the most room; a narrow window shows none,
/// and the details panel still has them.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Versions {
    /// INSTALLED and AVAILABLE, with their widths.
    Two(usize, usize),
    /// One "a → b" column.
    One(usize),
    None,
}

/// The widest status with its warning mark ("not installed !").
const STATUS_W: usize = 15;

impl Versions {
    /// The widest layout that fits `w` columns beside a name column of `name_w`.
    pub(super) fn pick<'a>(checks: impl Iterator<Item = &'a Check> + Clone, name_w: usize, w: usize) -> Versions {
        if w < NARROW {
            return Versions::None;
        }
        let widest = |cols: &dyn Fn(&Check) -> usize, head: &str| checks.clone().map(cols).max().unwrap_or(0).max(head.len()) + 2;
        let installed_w = widest(&|c| crate::term::cols(&installed(c)), "INSTALLED");
        let newer = widest(&|c| crate::term::cols(available(c)), "AVAILABLE");
        if PREFIX + name_w + installed_w + newer + STATUS_W <= w {
            return Versions::Two(installed_w, newer);
        }
        // The one column takes what the name and the status leave.
        let room = w.saturating_sub(PREFIX + name_w + STATUS_W).max(9);
        Versions::One(widest(&|c| crate::term::cols(&version_text(c)), "VERSION").min(room))
    }

    fn heads(self) -> String {
        match self {
            Versions::Two(a, b) => cell("INSTALLED", a) + &cell("AVAILABLE", b),
            Versions::One(a) => cell("VERSION", a),
            Versions::None => String::new(),
        }
    }

    /// A row's version cells. `fresh` is false for the last run's result, which is all faint.
    pub(super) fn cells(self, c: Option<&Check>, fresh: bool) -> Vec<Seg> {
        let (a, b) = match self {
            Versions::Two(a, b) => (a, b),
            Versions::One(a) => (a, 0),
            Versions::None => return Vec::new(),
        };
        let Some(c) = c else { return vec![seg(cell("…", a + b), pal::FAINT)] };
        let mut out = match self {
            Versions::Two(..) => {
                let newer = cell(available(c), b);
                let newer = if c.update { bold(newer, check_color(c)) } else { seg(newer, pal::TEXT) };
                vec![seg(cell(&installed(c), a), pal::DIM), newer]
            }
            _ => cells(&version_parts(c, pal::DIM), a),
        };
        if !fresh {
            out.iter_mut().for_each(|s| (s.c, s.b) = (pal::FAINT, false));
        }
        out
    }
}

/// The columns a details panel loses to its margin and its indent, on both sides.
const PANEL_PAD: usize = 8;

/// A details panel starts with the row's title, and its name at the right end when the two
/// differ and both fit on the line. When they don't, the name goes below the title: the list
/// cuts a long name, so the panel is where it shows whole.
pub(super) fn panel_title(s: &Screen, title: &str, name: &str) -> Vec<Vec<Seg>> {
    let inner = s.w.saturating_sub(PANEL_PAD).max(1);
    let lines = |text: &str, part: fn(String, &'static str) -> Seg, color: &'static str| -> Vec<Vec<Seg>> {
        wrap_words(text, inner).into_iter().map(|l| vec![seg("  ", pal::TEXT), part(l, color)]).collect()
    };
    if title == name {
        return lines(title, bold, pal::WHITE);
    }
    match inner.checked_sub(crate::term::cols(title) + crate::term::cols(name)).filter(|gap| *gap >= 2) {
        Some(gap) => vec![vec![seg("  ", pal::TEXT), bold(title, pal::WHITE), seg(" ".repeat(gap), pal::TEXT), seg(name, pal::FAINT)]],
        None => lines(title, bold, pal::WHITE).into_iter().chain(lines(name, seg, pal::FAINT)).collect(),
    }
}

impl Menu<'_> {
    pub(super) fn main_screen(&mut self) -> String {
        self.keep_cursor_shown();
        let shown = self.shown_rows();
        let s = &self.scr;
        let n = self.rows.len();
        let narrow = s.w < NARROW;
        let done = self.rows.iter().filter(|r| r.check.is_some()).count();
        let updates = self.rows.iter().filter(|r| r.check.as_ref().is_some_and(|c| c.state() == State::Update)).count();
        let right = match &self.flash {
            Some(f) => vec![seg(f.clone(), pal::DIM)],
            None if done < n => vec![seg(format!("{} checking {done} of {n}…", spinner(self.born)), pal::DIM)],
            None => vec![
                match updates {
                    0 => seg("no updates", pal::DIM),
                    1 => bold("1 update", pal::GREEN),
                    _ => bold(format!("{updates} updates"), pal::GREEN),
                },
                seg(format!(" · checked {}", self.checked_at.as_deref().unwrap_or("")), pal::DIM),
            ],
        };
        let what = if narrow { String::new() } else { format!("  {n} {}", if n == 1 { "provider" } else { "providers" }) };
        let mut lines = s.head(&what, &right);

        // Columns as wide as their longest value, up to the room left.
        let name_w = name_width(self.rows.iter().map(|r| &r.name));
        let versions = Versions::pick(self.rows.iter().filter_map(Row::shown), name_w, s.w);
        lines.push(s.line(&[seg(format!("{}{}{}STATUS", " ".repeat(PREFIX), cell("NAME", name_w), versions.heads()), pal::FAINT)], None, 0));

        let cur = &self.rows[self.cursor];
        // The panel's margin and indent on both sides, and the label column.
        let wrap_w = s.w.saturating_sub(PANEL_PAD + LABEL.len()).max(1);
        let label = |text: &str, color: &'static str| seg(format!("  {:<w$}", text, w = LABEL.len()), color);
        let labelled = |name: &str, label_color: &'static str, text: &str, color: &'static str, wrap: fn(&str, usize) -> Vec<String>| -> Vec<Vec<Seg>> {
            wrap(text, wrap_w).into_iter().enumerate().map(|(i, part)| vec![label(if i == 0 { name } else { "" }, label_color), seg(part, color)]).collect()
        };
        let mut panel: Vec<Vec<Seg>> = vec![vec![seg("", pal::TEXT)]];
        match cur.shown() {
            _ if shown.is_empty() => panel.push(vec![seg(format!("  no program matches \"{}\"", self.filter), pal::DIM)]),
            Some(c) => {
                panel.extend(panel_title(s, c.title.as_deref().unwrap_or(&cur.name), &cur.name));
                let parts = panel_version(c);
                let version: String = parts.iter().map(|p| p.t.as_str()).collect();
                if crate::term::cols(&version) <= wrap_w {
                    let mut line = vec![label("Version", pal::DIM)];
                    line.extend(parts);
                    panel.push(line);
                } else {
                    panel.extend(labelled("Version", pal::DIM, &version, if c.update { check_color(c) } else { pal::TEXT }, wrap_words));
                }
                let (status, color) = long_status(c);
                let status = if cur.check.is_none() { format!("{status} (last run, checking again…)") } else { status };
                panel.extend(labelled("Status", pal::DIM, &status, color, wrap_words));
                if let Some(w) = &c.warnings(Place::Menu) {
                    panel.extend(labelled("!", pal::AMBER, w, pal::AMBER, wrap_words));
                }
                if let Some(d) = c.detail.as_deref().filter(|d| !d.is_empty()) {
                    panel.extend(labelled("Details", pal::DIM, d, pal::TEXT, wrap_commas));
                }
                if let Some(x) = &c.source {
                    panel.extend(labelled("Source", pal::DIM, x, pal::TEXT, wrap_words));
                }
                if let Some(x) = &c.steps {
                    panel.extend(labelled("Install", pal::DIM, x, pal::TEXT, wrap_words));
                }
                // The keys that act on this row live here, by what they do, so the key bar
                // keeps only the menu's own keys.
                let mut keys = Vec::new();
                if cur.p.has_notes() {
                    keys.push(("o", "release notes"));
                }
                if cur.p.has_versions() {
                    keys.push(("v", "pick a version"));
                }
                if cur.p.has_uninstall() && c.installed.is_some() {
                    keys.push(("u", if c.copies.as_ref().is_some_and(|c| c.fix().is_some()) { "clean up or uninstall" } else { "uninstall" }));
                }
                let keys: Vec<(Seg, Seg)> = keys.into_iter().map(|(k, what)| (bold(k, pal::WHITE), seg(what, pal::DIM))).collect();
                for (i, mut line) in flow(&keys, wrap_w).into_iter().filter(|l| !l.is_empty()).enumerate() {
                    line.insert(0, label(if i == 0 { "Keys" } else { "" }, pal::DIM));
                    panel.push(line);
                }
            }
            None => {
                panel.extend(panel_title(s, &cur.name, &cur.name));
                panel.push(vec![seg(format!("  {} checking…", spinner(self.born)), pal::FAINT)]);
            }
        }
        panel.push(vec![seg("", pal::TEXT)]);

        // The enter label says what Enter will update, so it is never a surprise.
        let sel = self.rows.iter().filter(|r| r.selected).count();
        let enter = match sel {
            0 if shown.is_empty() => (Key::Off, "nothing matches".into()),
            0 if cur.shown().is_some_and(|c| c.installed.is_none() && c.error.is_none()) => (Key::Main, format!("install {}", cur.name)),
            0 => (Key::Main, format!("update {}", cur.name)),
            _ => (Key::Main, format!("update {sel} selected")),
        };
        let footer = match &self.confirm {
            None if self.typing => s.key_bar(&[
                (Key::Strong, "type", "filter by name".into()),
                (Key::Strong, "↑↓", "move".into()),
                (Key::Strong, "enter", "keep the filter".into()),
                (Key::Strong, "esc", "clear it".into()),
            ]),
            // Asking before an uninstall: the bar says exactly what y does.
            Some((i, choice)) => {
                let r = &self.rows[*i];
                let have = r.shown().and_then(Check::installed_text).unwrap_or_default();
                let what = match choice.as_ref().map(|c| &c.removal) {
                    Some(Removal::One { version, .. }) => version.clone(),
                    Some(_) => "completely".into(),
                    None => have,
                };
                vec![s.line(
                    &[
                        bold(format!("  uninstall {} {what}?  ", r.name), pal::RED),
                        filled("y", pal::RED),
                        seg(" uninstall", pal::DIM),
                        bold("   any other key", pal::WHITE),
                        seg(" keeps it", pal::DIM),
                    ],
                    None,
                    0,
                )]
            }
            None => s.key_bar(&[
                (enter.0, "enter", enter.1),
                (Key::Strong, "space", "select".into()),
                (Key::Strong, "a", "all updates".into()),
                (Key::Strong, "n", "none".into()),
                (Key::Strong, "↑↓", "move".into()),
                (Key::Strong, "/", "filter".into()),
                (Key::Quiet, "d", "disable".into()),
                (Key::Quiet, "e", format!("enable ({} off)", self.hidden.len())),
                (Key::Quiet, "r", "recheck".into()),
                (Key::Quiet, "l", "last run".into()),
                (Key::Quiet, "+", "add programs".into()),
                (Key::Quiet, "q", "quit".into()),
            ]),
        };

        // Rows that don't fit scroll; the cursor stays in view.
        let fixed = lines.len() + 2 + panel.len() + footer.len();
        let m = shown.len();
        let visible = s.rows_that_fit(fixed, m);
        let at = shown.iter().position(|&i| i == self.cursor).unwrap_or(0);
        self.top = scroll(self.top, at, visible, m);
        self.page = visible.max(1);
        for &i in &shown[self.top.min(m)..m.min(self.top + visible)] {
            let r = &self.rows[i];
            let here = i == self.cursor;
            // A row with something to do stands out; the others stay quiet.
            let name = cell(&r.name, name_w);
            let name = match &r.check {
                Some(c) if matches!(c.state(), State::Update | State::CheckFailed) => bold(name, pal::WHITE),
                Some(_) => seg(name, pal::TEXT),
                None => seg(name, pal::FAINT),
            };
            let mut segs = vec![
                seg(" ", pal::TEXT),
                bold(if here { "❯" } else { " " }, pal::ACCENT),
                seg(" ", pal::TEXT),
                if r.selected { seg("✓", pal::GREEN) } else { seg("·", pal::FAINT) },
                seg("  ", pal::TEXT),
                name,
            ];
            segs.extend(versions.cells(r.shown(), r.check.is_some()));
            match (&r.check, &r.cached) {
                (None, None) => segs.push(seg(format!("{} checking…", spinner(self.born)), pal::FAINT)),
                (None, Some(o)) => {
                    // Last run's result, all in the faint colour until the fresh one comes back.
                    let spin = if r.ticket.is_some() { format!("{} ", spinner(self.born)) } else { String::new() };
                    segs.push(seg(spin + short_status(o).0, pal::FAINT));
                    if o.warnings(Place::Menu).is_some() {
                        segs.push(seg(" !", pal::FAINT));
                    }
                }
                (Some(c), _) => {
                    let (st, color) = short_status(c);
                    segs.push(seg(st, color));
                    if c.warnings(Place::Menu).is_some() {
                        segs.push(bold(" !", pal::AMBER));
                    }
                }
            }
            lines.push(s.line(&segs, here.then_some(pal::ROW_BG), 0));
        }
        let above = self.top;
        let below = m.saturating_sub(self.top + visible);
        let filtering = self.typing || !self.filter.is_empty();
        let more = match (above, below) {
            (0, 0) if filtering => format!("{m} of {n} shown"),
            // As `~\...`: the profile folder holds the user's name, and the menu ends up in screenshots.
            (0, 0) => format!("list: {}", crate::term::tilde(&self.paths.config.display().to_string(), &crate::sys::home().to_string_lossy())),
            (0, b) => format!("↓ {b} more"),
            (a, 0) => format!("↑ {a} more"),
            (a, b) => format!("↑ {a} more · ↓ {b} more"),
        };
        let mut segs = vec![seg(" ".repeat(PREFIX), pal::FAINT)];
        if filtering {
            segs.push(bold(format!("/ {}{}  ", self.filter, if self.typing { "▏" } else { "" }), pal::WHITE));
        }
        segs.push(seg(more, pal::FAINT));
        lines.push(s.line(&segs, None, 0));
        lines.push(String::new());
        for p in &panel {
            lines.push(s.line(p, Some(pal::PANEL_BG), 2));
        }
        s.frame(lines, &footer)
    }

    /// The version list of one row (the v key): newest first, Enter installs the one under the
    /// cursor.
    pub(super) fn version_screen(&mut self) -> String {
        let s = &self.scr;
        let v = self.vpick.as_mut().unwrap();
        let r = &self.rows[v.row];
        let c = r.shown().cloned().unwrap_or_default();
        let right = self.flash.clone().unwrap_or_else(|| format!("{} versions", v.list.len()));
        let mut lines = s.head(&format!("  pick a version of {}", r.name), &[seg(right, pal::DIM)]);
        lines.push(s.line(&[seg(format!("    {}", cell("VERSION", 28)), pal::FAINT)], None, 1));
        let mut panel: Vec<Vec<Seg>> = vec![vec![seg("", pal::TEXT)]];
        panel.extend(panel_title(s, c.title.as_deref().unwrap_or(&r.name), &r.name));
        panel.extend([
            vec![
                seg("  Installed  ", pal::DIM),
                seg(c.installed_text().unwrap_or_else(|| "not installed".into()), pal::TEXT),
                seg("   Latest  ", pal::DIM),
                seg(c.latest.clone().unwrap_or_else(|| "?".into()), pal::TEXT),
            ],
            vec![seg("  Enter installs the version under the cursor, once: the next check offers the newest again.", pal::DIM)],
            vec![seg("", pal::TEXT)],
        ]);
        let footer = s.key_bar(&[
            (Key::Main, "enter", format!("install {} {}", r.name, v.list[v.cursor])),
            (Key::Strong, "↑↓", "move".into()),
            (Key::Strong, "esc", "back".into()),
        ]);
        let n = v.list.len();
        let visible = s.rows_that_fit(lines.len() + 2 + panel.len() + footer.len(), n);
        v.top = scroll(v.top, v.cursor, visible, n);
        v.page = visible;
        for i in v.top..n.min(v.top + visible) {
            let ver = &v.list[i];
            let here = i == v.cursor;
            let mut notes = Vec::new();
            if i == 0 {
                notes.push("latest");
            }
            if c.installed.as_deref() == Some(ver.as_str()) {
                notes.push("installed");
            }
            lines.push(s.line(
                &[
                    seg(" ", pal::TEXT),
                    bold(if here { "❯" } else { " " }, pal::ACCENT),
                    seg("  ", pal::TEXT),
                    if here { bold(cell(ver, 28), pal::WHITE) } else { seg(cell(ver, 28), pal::TEXT) },
                    seg(notes.join(" · "), if notes.contains(&"installed") { pal::GREEN } else { pal::DIM }),
                ],
                here.then_some(pal::ROW_BG),
                1,
            ));
        }
        let (above, below) = (v.top, n.saturating_sub(v.top + visible));
        let more = if above > 0 || below > 0 { format!("↑ {above} more above · ↓ {below} more below") } else { String::new() };
        lines.push(s.line(&[seg(format!("    {more}"), pal::FAINT)], None, 1));
        lines.push(String::new());
        for p in &panel {
            lines.push(s.line(p, Some(pal::PANEL_BG), 2));
        }
        s.frame(lines, &footer)
    }

    /// What to do with a row's several copies (the u key): the safe fix comes first, and the
    /// panel says what the choice under the cursor does.
    pub(super) fn copies_screen(&mut self) -> String {
        let s = &self.scr;
        let v = self.cpick.as_ref().unwrap();
        let r = &self.rows[v.row];
        let title = r.shown().and_then(|c| c.title.as_deref()).unwrap_or(&r.name);
        let right = self.flash.clone().unwrap_or_default();
        let mut lines = s.head(&format!("  copies of {}", r.name), &[seg(right, pal::DIM)]);
        for (i, c) in v.copies.choices.iter().enumerate() {
            let here = i == v.cursor;
            for (j, part) in wrap_words(&c.text, s.w.saturating_sub(PANEL_PAD).max(1)).into_iter().enumerate() {
                let text = if here { bold(part, pal::WHITE) } else { seg(part, pal::TEXT) };
                let mark = bold(if here && j == 0 { "❯" } else { " " }, pal::ACCENT);
                lines.push(s.line(&[seg(" ", pal::TEXT), mark, seg("  ", pal::TEXT), text], here.then_some(pal::ROW_BG), 1));
            }
        }
        lines.push(String::new());
        let mut panel: Vec<Vec<Seg>> = vec![vec![seg("", pal::TEXT)]];
        panel.extend(panel_title(s, title, &r.name));
        for (text, color) in [(&v.copies.text, pal::AMBER), (&v.copies.choices[v.cursor].detail, pal::TEXT)] {
            panel.extend(wrap_words(text, s.w.saturating_sub(PANEL_PAD).max(1)).into_iter().map(|l| vec![seg("  ", pal::TEXT), seg(l, color)]));
        }
        panel.push(vec![seg("", pal::TEXT)]);
        for p in &panel {
            lines.push(s.line(p, Some(pal::PANEL_BG), 2));
        }
        let enter = match &v.copies.choices[v.cursor].removal {
            Removal::CleanUp { .. } => "clean up",
            Removal::One { repair, .. } => {
                if repair.is_some() {
                    "remove and repair"
                } else {
                    "remove it"
                }
            }
            Removal::All => "uninstall",
        };
        let footer = s.key_bar(&[(Key::Main, "enter", enter.into()), (Key::Strong, "↑↓", "move".into()), (Key::Strong, "esc", "back".into())]);
        s.frame(lines, &footer)
    }

    /// The disabled rows (the e key): Enter turns the one under the cursor back on.
    pub(super) fn enable_screen(&mut self) -> String {
        let s = &self.scr;
        let cur = self.epick.unwrap();
        let right = self.flash.clone().unwrap_or_else(|| format!("{} disabled", self.hidden.len()));
        let mut lines = s.head("  disabled providers", &[seg(right, pal::DIM)]);
        let name_w = name_width(self.hidden.iter().map(|r| &r.name));
        lines.push(s.line(&[seg(format!("    {}TITLE", cell("NAME", name_w)), pal::FAINT)], None, 1));
        for (i, r) in self.hidden.iter().enumerate() {
            let here = i == cur;
            let title = r.cached.as_ref().and_then(|c| c.title.clone()).unwrap_or_else(|| r.p.meta().title.clone());
            lines.push(s.line(
                &[
                    seg(" ", pal::TEXT),
                    bold(if here { "❯" } else { " " }, pal::ACCENT),
                    seg("  ", pal::TEXT),
                    bold(cell(&r.name, name_w), if here { pal::WHITE } else { pal::TEXT }),
                    seg(title, pal::DIM),
                ],
                here.then_some(pal::ROW_BG),
                1,
            ));
        }
        lines.push(String::new());
        for p in [
            vec![seg("", pal::TEXT)],
            vec![seg("  Disabled rows are not checked and stay out of the menu and `update --list`.", pal::DIM)],
            vec![seg("  Enter turns the row under the cursor back on, and checks it.", pal::DIM)],
            vec![seg("", pal::TEXT)],
        ] {
            lines.push(s.line(&p, Some(pal::PANEL_BG), 2));
        }
        let footer = s.key_bar(&[
            (Key::Main, "enter", format!("enable {}", self.hidden[cur].name)),
            (Key::Strong, "↑↓", "move".into()),
            (Key::Strong, "esc", "back".into()),
        ]);
        s.frame(lines, &footer)
    }
}
