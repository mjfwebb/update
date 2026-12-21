//! The menu's three screens: the list with its details panel, a row's versions, and the
//! disabled rows.

use super::*;

/// "2.47.1 → 2.56.1.2" when there is an update, else the installed version. A row of several
/// programs gives counts instead ("16 packages", "10 newer"): it shows only the newer count.
pub(super) fn version_text(c: &Check) -> String {
    let have = c.installed_text().unwrap_or_else(|| "-".into());
    match (&c.latest, c.update) {
        (Some(l), true) if c.counts => l.clone(),
        (Some(l), true) => format!("{have} → {l}"),
        _ => have.to_string(),
    }
}

pub(super) fn state_color(s: State) -> &'static str {
    match s {
        State::CheckFailed => pal::RED,
        State::Update => pal::GREEN,
        State::NotInstalled | State::Unknown | State::Current => pal::DIM,
    }
}

/// The row's one-word status; the details panel has the long one.
pub(super) fn short_status(c: &Check) -> (&'static str, &'static str) {
    let s = c.state();
    let word = match s {
        State::CheckFailed => "failed",
        State::Update => "update",
        State::NotInstalled => "not installed",
        State::Unknown => "unknown",
        State::Current => "current",
    };
    (word, state_color(s))
}

pub(super) fn long_status(c: &Check) -> (String, &'static str) {
    (c.state_text(), state_color(c.state()))
}

impl Menu<'_> {
    pub(super) fn main_screen(&mut self) -> String {
        self.keep_cursor_shown();
        let shown = self.shown_rows();
        let s = &self.scr;
        let n = self.rows.len();
        let narrow = s.w < NARROW;
        let done = self.rows.iter().filter(|r| r.check.is_some()).count();
        let right = self.flash.clone().unwrap_or_else(|| match (done < n, narrow) {
            (true, _) => format!("{} checking {done} of {n}…", spinner(self.born)),
            (false, false) => format!("{n} providers · checked {}", self.checked_at.as_deref().unwrap_or("")),
            (false, true) => format!("checked {}", self.checked_at.as_deref().unwrap_or("")),
        });
        let mut lines = s.head(if narrow { "" } else { " · pick what to update" }, &right);

        // Columns as wide as their longest value, up to the room left; the version column goes when the
        // window is narrow (the details panel still has it).
        let name_w = name_width(self.rows.iter().map(|r| &r.name));
        // The version column takes what the name and the widest status ("not installed !") leave.
        let ver_room = s.w.saturating_sub(PREFIX + name_w + 15).max(9);
        let ver_w = if narrow {
            0
        } else {
            (self.rows.iter().filter_map(|r| r.shown().map(version_text)).map(|v| crate::term::cols(&v)).max().unwrap_or(7).max(7) + 2).min(ver_room)
        };
        lines.push(s.line(
            &[seg(format!("{}{}{}STATUS", " ".repeat(PREFIX), cell("NAME", name_w), cell(if narrow { "" } else { "VERSION" }, ver_w)), pal::DIM)],
            None,
            0,
        ));

        let cur = &self.rows[self.cursor];
        let wrap_w = s.w.saturating_sub(4 + LABEL.len()).max(10);
        let labelled = |label: &str, label_color: &'static str, text: &str, color: &'static str, wrap: fn(&str, usize) -> Vec<String>| -> Vec<Vec<Seg>> {
            wrap(text, wrap_w)
                .into_iter()
                .enumerate()
                .map(|(i, part)| vec![seg(format!("  {:<w$}", if i == 0 { label } else { "" }, w = LABEL.len()), label_color), seg(part, color)])
                .collect()
        };
        let mut panel: Vec<Vec<Seg>> = vec![vec![seg("", pal::TEXT)], vec![seg(format!("  DETAILS · {}", cur.name), pal::DIM)]];
        match cur.shown() {
            _ if shown.is_empty() => panel[1] = vec![seg(format!("  no program matches \"{}\"", self.filter), pal::DIM)],
            Some(c) => {
                panel.push(vec![seg("  ", pal::TEXT), bold(c.title.clone().unwrap_or_else(|| cur.name.clone()), pal::WHITE)]);
                panel.extend(labelled("Version:", pal::DIM, &version_text(c), if c.update { pal::GREEN } else { pal::TEXT }, wrap_words));
                let (status, color) = long_status(c);
                let status = if cur.check.is_none() { format!("{status} (last run, checking again…)") } else { status };
                panel.extend(labelled("Status:", pal::DIM, &status, color, wrap_words));
                if let Some(w) = &c.warning {
                    panel.extend(labelled("!", pal::AMBER, w, pal::AMBER, wrap_words));
                }
                if let Some(d) = c.detail.as_deref().filter(|d| !d.is_empty()) {
                    panel.extend(labelled("Details:", pal::DIM, d, pal::TEXT, wrap_commas));
                }
                if let Some(x) = &c.source {
                    panel.extend(labelled("Source:", pal::DIM, x, pal::TEXT, wrap_words));
                }
                if let Some(x) = &c.steps {
                    panel.extend(labelled("Install:", pal::DIM, x, pal::TEXT, wrap_words));
                }
                // The keys that act on this row live here, by what they do, so the key bar
                // keeps only the menu's own keys.
                let mut keys = Vec::new();
                if cur.p.has_notes() {
                    keys.push("o release notes");
                }
                if cur.p.has_versions() {
                    keys.push("v pick a version");
                }
                if cur.p.has_uninstall() && c.installed.is_some() {
                    keys.push("u uninstall");
                }
                if !keys.is_empty() {
                    panel.extend(labelled("Keys:", pal::DIM, &keys.join(" · "), pal::TEXT, wrap_dots));
                }
            }
            None => panel.push(vec![seg(format!("  {} checking…", spinner(self.born)), pal::FAINT)]),
        }
        panel.push(vec![seg("", pal::TEXT)]);

        // The enter label says what Enter will update, so it is never a surprise.
        let sel = self.rows.iter().filter(|r| r.selected).count();
        let enter = match sel {
            0 if shown.is_empty() => "nothing matches".into(),
            0 if cur.shown().is_some_and(|c| c.installed.is_none() && c.error.is_none()) => format!("install {}", cur.name),
            0 => format!("update {}", cur.name),
            _ => format!("update {sel} selected"),
        };
        let footer = match self.confirm {
            None if self.typing => {
                s.key_bar(&[("type", "filter by name".into()), ("↑↓", "move".into()), ("enter", "keep the filter".into()), ("esc", "clear it".into())])
            }
            // Asking before an uninstall: the bar says exactly what y does.
            Some(i) => {
                let r = &self.rows[i];
                let have = r.shown().and_then(Check::installed_text).unwrap_or_default();
                vec![s.line(
                    &[
                        bold(format!("  uninstall {} {have}? ", r.name), pal::RED),
                        bold("  y ", pal::WHITE),
                        seg("uninstall ", pal::DIM),
                        bold("  any other key ", pal::WHITE),
                        seg("keeps it ", pal::DIM),
                    ],
                    Some(pal::PANEL_BG),
                    0,
                )]
            }
            None => s.key_bar(&[
                ("enter", enter),
                ("space", "select".into()),
                ("a", "all updates".into()),
                ("n", "none".into()),
                ("↑↓", "move".into()),
                ("/", "filter".into()),
                ("d", "disable".into()),
                ("e", format!("enable ({} off)", self.hidden.len())),
                ("r", "recheck".into()),
                ("l", "last run".into()),
                ("+", "add programs".into()),
                ("q", "quit".into()),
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
            let mut segs = vec![
                seg(" ", pal::TEXT),
                bold(if here { "❯" } else { " " }, pal::GREEN),
                seg(" ", pal::TEXT),
                seg(if r.selected { "[x]" } else { "[ ]" }, if r.selected { pal::GREEN } else { pal::FAINT }),
                seg("  ", pal::TEXT),
                bold(cell(&r.name, name_w), pal::WHITE),
            ];
            match (&r.check, &r.cached) {
                (None, None) => {
                    segs.push(seg(cell("…", ver_w), pal::FAINT));
                    segs.push(seg(format!("{} checking…", spinner(self.born)), pal::FAINT));
                }
                (None, Some(o)) => {
                    // Last run's result, all in the faint colour until the fresh one comes back.
                    segs.push(seg(cell(&version_text(o), ver_w), pal::FAINT));
                    let spin = if r.ticket.is_some() { format!("{} ", spinner(self.born)) } else { String::new() };
                    segs.push(seg(spin + short_status(o).0, pal::FAINT));
                    if o.warning.is_some() {
                        segs.push(seg(" !", pal::FAINT));
                    }
                }
                (Some(c), _) => {
                    segs.push(seg(cell(&version_text(c), ver_w), if c.update { pal::GREEN } else { pal::TEXT }));
                    let (st, color) = short_status(c);
                    segs.push(seg(st, color));
                    if c.warning.is_some() {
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
            (0, 0) => format!(
                "+ adds programs found here · list: {}",
                crate::term::tilde(&self.paths.config.display().to_string(), &crate::sys::home().to_string_lossy())
            ),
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
        let mut lines = s.head(&format!(" · pick a version of {}", r.name), &right);
        lines.push(s.line(&[seg(format!("    {}", cell("VERSION", 28)), pal::DIM)], None, 1));
        let panel: Vec<Vec<Seg>> = vec![
            vec![seg("", pal::TEXT)],
            vec![seg(format!("  DETAILS · {}", r.name), pal::DIM)],
            vec![seg("  ", pal::TEXT), bold(c.title.clone().unwrap_or_else(|| r.name.clone()), pal::WHITE)],
            vec![
                seg("  Installed: ", pal::DIM),
                seg(c.installed_text().unwrap_or_else(|| "not installed".into()), pal::TEXT),
                seg("   Latest: ", pal::DIM),
                seg(c.latest.clone().unwrap_or_else(|| "?".into()), pal::TEXT),
            ],
            vec![seg("  Enter installs the version under the cursor, once: the next check offers the newest again.", pal::DIM)],
            vec![seg("", pal::TEXT)],
        ];
        let footer = s.key_bar(&[("↑↓", "move".into()), ("enter", format!("install {} {}", r.name, v.list[v.cursor])), ("esc", "back".into())]);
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
                    bold(if here { "❯" } else { " " }, pal::GREEN),
                    seg("  ", pal::TEXT),
                    (cell(ver, 28), if here { pal::WHITE } else { pal::TEXT }, here),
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

    /// The disabled rows (the e key): Enter turns the one under the cursor back on.
    pub(super) fn enable_screen(&mut self) -> String {
        let s = &self.scr;
        let cur = self.epick.unwrap();
        let right = self.flash.clone().unwrap_or_else(|| format!("{} disabled", self.hidden.len()));
        let mut lines = s.head(" · disabled providers", &right);
        let name_w = name_width(self.hidden.iter().map(|r| &r.name));
        lines.push(s.line(&[seg(format!("    {}TITLE", cell("NAME", name_w)), pal::DIM)], None, 1));
        for (i, r) in self.hidden.iter().enumerate() {
            let here = i == cur;
            let title = r.cached.as_ref().and_then(|c| c.title.clone()).unwrap_or_else(|| r.p.meta().title.clone());
            lines.push(s.line(
                &[
                    seg(" ", pal::TEXT),
                    bold(if here { "❯" } else { " " }, pal::GREEN),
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
        let footer = s.key_bar(&[("↑↓", "move".into()), ("enter", format!("enable {}", self.hidden[cur].name)), ("esc", "back".into())]);
        s.frame(lines, &footer)
    }
}
