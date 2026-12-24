//! The picker of `update --discover`: rows the list could gain, none selected; Enter adds the
//! selected ones, or the one under the cursor when none is. `update --install` uses it to pick
//! the one program a word means.

use super::*;
use crate::discover::Candidate;

/// How many rows a picker gives.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pick {
    /// Any number of rows, to add to the list.
    Many,
    /// One program, to install: nothing is selected, and Enter takes the row under the cursor.
    One,
}

/// The rows picked, or None when the user cancelled.
pub fn pick(cands: &[Candidate], mut io: Io, config: &Path, how: Pick) -> Option<Vec<usize>> {
    let many = how == Pick::Many;
    let mut sel = vec![false; cands.len()];
    let (mut cursor, mut top) = (0usize, 0usize);
    (io.write)("\x1b[?25l");
    let out = loop {
        let (w, h) = (io.size)();
        let s = Screen::new(w, h);
        (io.write)(&frame(&s, cands, &sel, cursor, &mut top, config, how));
        let Some(k) = (io.next_key)(Duration::from_millis(250)) else { continue };
        let n = cands.len();
        match k.code {
            KeyCode::Up | KeyCode::Char('k') => cursor = cursor.checked_sub(1).unwrap_or(n - 1),
            KeyCode::Down | KeyCode::Char('j') => cursor = (cursor + 1) % n,
            KeyCode::Char(' ') if many => sel[cursor] = !sel[cursor],
            KeyCode::Char('a') if many => sel.iter_mut().for_each(|x| *x = true),
            KeyCode::Char('n') if many => sel.iter_mut().for_each(|x| *x = false),
            KeyCode::Enter => {
                let picked: Vec<usize> = (0..n).filter(|&i| sel[i]).collect();
                break Some(if picked.is_empty() { vec![cursor] } else { picked });
            }
            KeyCode::Esc | KeyCode::Char('q') => break None,
            KeyCode::Char('c') if k.modifiers.contains(KeyModifiers::CONTROL) => break None,
            _ => {}
        }
    };
    (io.write)("\x1b[?25h");
    out
}

fn frame(s: &Screen, cands: &[Candidate], sel: &[bool], cursor: usize, top: &mut usize, config: &Path, how: Pick) -> String {
    let n = cands.len();
    let many = how == Pick::Many;
    let picked = sel.iter().filter(|x| **x).count();
    let title = if many { "  add programs to your list" } else { "  install a program" };
    let mut lines = s.head(if s.w < NARROW { "" } else { title }, &[seg(format!("{n} found"), pal::DIM)]);
    let name_w = name_width(cands.iter().map(|c| &c.name));
    lines.push(s.line(&[seg(format!("{}{}PROGRAM", " ".repeat(PREFIX), cell("NAME", name_w)), pal::FAINT)], None, 0));

    // The details panel: what the row is, and the exact text it adds.
    let c = &cands[cursor];
    // A row with no text to add is one the list already has.
    let adds = match (many, c.toml.is_empty()) {
        (true, _) => "ADDS",
        (false, false) => "INSTALLS AND ADDS",
        (false, true) => "INSTALLS, IN YOUR LIST AS",
    };
    let mut panel: Vec<Vec<Seg>> = vec![vec![seg("", pal::TEXT)], vec![seg(format!("  {adds} · {}", c.name), pal::DIM)]];
    panel.push(vec![seg("  ", pal::TEXT), bold(c.title.clone(), pal::WHITE), seg(format!("  {}", c.detail), pal::DIM)]);
    panel.extend(c.toml.lines().map(|l| vec![seg(format!("  {l}"), pal::TEXT)]));
    panel.push(vec![seg("", pal::TEXT)]);

    // The name of a row the list has is not the program's, so installing names no row.
    let enter = match (many, picked) {
        (false, _) => "install".to_string(),
        (true, 0) => format!("add {}", c.name),
        (true, n) => format!("add {n} selected"),
    };
    let mut keys = vec![(Key::Main, "enter", enter)];
    if many {
        keys.extend([(Key::Strong, "space", "select".into()), (Key::Strong, "a", "all".into()), (Key::Strong, "n", "none".into())]);
    }
    keys.extend([(Key::Strong, "↑↓", "move".into()), (Key::Strong, "esc", if many { "add nothing" } else { "install nothing" }.into())]);
    let footer = s.key_bar(&keys);

    let fixed = lines.len() + 2 + panel.len() + footer.len();
    let visible = s.rows_that_fit(fixed, n);
    *top = scroll(*top, cursor, visible, n);
    for (i, c) in cands.iter().enumerate().skip(*top).take(visible) {
        let here = i == cursor;
        let segs = vec![
            seg(" ", pal::TEXT),
            bold(if here { "❯" } else { " " }, pal::ACCENT),
            seg(" ", pal::TEXT),
            if sel[i] { seg("✓", pal::GREEN) } else { seg(if many { "·" } else { " " }, pal::FAINT) },
            seg("  ", pal::TEXT),
            bold(cell(&c.name, name_w), pal::WHITE),
            seg(c.title.clone(), pal::TEXT),
        ];
        lines.push(s.line(&segs, here.then_some(pal::ROW_BG), 0));
    }
    let below = n.saturating_sub(*top + visible);
    let more = match (*top, below) {
        (0, 0) if many => format!("added to the end of {}", config.display()),
        (0, 0) if c.toml.is_empty() => "installed; your list has it already".to_string(),
        (0, 0) => format!("installed, and added to the end of {}", config.display()),
        (0, b) => format!("↓ {b} more"),
        (a, 0) => format!("↑ {a} more"),
        (a, b) => format!("↑ {a} more · ↓ {b} more"),
    };
    lines.push(s.line(&[seg(format!("{}{more}", " ".repeat(PREFIX)), pal::FAINT)], None, 0));
    lines.push(String::new());
    for p in &panel {
        lines.push(s.line(p, Some(pal::PANEL_BG), 2));
    }
    s.frame(lines, &footer)
}
