//! The picker of `update --discover`: rows the list could gain, none selected; Enter adds the
//! selected ones, or the one under the cursor when none is.

use super::*;
use crate::discover::Candidate;

/// The rows to add, or None when the user cancelled.
pub fn pick(cands: &[Candidate], mut io: Io, config: &Path) -> Option<Vec<usize>> {
    let mut sel = vec![false; cands.len()];
    let (mut cursor, mut top) = (0usize, 0usize);
    (io.write)("\x1b[?25l");
    let out = loop {
        let (w, h) = (io.size)();
        let s = Screen::new(w, h);
        (io.write)(&frame(&s, cands, &sel, cursor, &mut top, config));
        let Some(k) = (io.next_key)(Duration::from_millis(250)) else { continue };
        let n = cands.len();
        match k.code {
            KeyCode::Up | KeyCode::Char('k') => cursor = cursor.checked_sub(1).unwrap_or(n - 1),
            KeyCode::Down | KeyCode::Char('j') => cursor = (cursor + 1) % n,
            KeyCode::Char(' ') => sel[cursor] = !sel[cursor],
            KeyCode::Char('a') => sel.iter_mut().for_each(|x| *x = true),
            KeyCode::Char('n') => sel.iter_mut().for_each(|x| *x = false),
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

fn frame(s: &Screen, cands: &[Candidate], sel: &[bool], cursor: usize, top: &mut usize, config: &Path) -> String {
    let n = cands.len();
    let picked = sel.iter().filter(|x| **x).count();
    let mut lines = s.head(if s.w < NARROW { "" } else { "  add programs to your list" }, &[seg(format!("{n} found"), pal::DIM)]);
    let name_w = name_width(cands.iter().map(|c| &c.name));
    lines.push(s.line(&[seg(format!("{}{}PROGRAM", " ".repeat(PREFIX), cell("NAME", name_w)), pal::FAINT)], None, 0));

    // The details panel: what the row is, and the exact text it adds.
    let c = &cands[cursor];
    let mut panel: Vec<Vec<Seg>> = vec![vec![seg("", pal::TEXT)], vec![seg(format!("  ADDS · {}", c.name), pal::DIM)]];
    panel.push(vec![seg("  ", pal::TEXT), bold(c.title.clone(), pal::WHITE), seg(format!("  {}", c.detail), pal::DIM)]);
    panel.extend(c.toml.lines().map(|l| vec![seg(format!("  {l}"), pal::TEXT)]));
    panel.push(vec![seg("", pal::TEXT)]);

    let enter = if picked > 0 { format!("add {picked} selected") } else { format!("add {}", c.name) };
    let footer = s.key_bar(&[
        (Key::Main, "enter", enter),
        (Key::Strong, "space", "select".into()),
        (Key::Strong, "a", "all".into()),
        (Key::Strong, "n", "none".into()),
        (Key::Strong, "↑↓", "move".into()),
        (Key::Strong, "esc", "add nothing".into()),
    ]);

    let fixed = lines.len() + 2 + panel.len() + footer.len();
    let visible = s.rows_that_fit(fixed, n);
    *top = scroll(*top, cursor, visible, n);
    for (i, c) in cands.iter().enumerate().skip(*top).take(visible) {
        let here = i == cursor;
        let segs = vec![
            seg(" ", pal::TEXT),
            bold(if here { "❯" } else { " " }, pal::ACCENT),
            seg(" ", pal::TEXT),
            if sel[i] { seg("✓", pal::GREEN) } else { seg("·", pal::FAINT) },
            seg("  ", pal::TEXT),
            bold(cell(&c.name, name_w), pal::WHITE),
            seg(c.title.clone(), pal::TEXT),
        ];
        lines.push(s.line(&segs, here.then_some(pal::ROW_BG), 0));
    }
    let below = n.saturating_sub(*top + visible);
    let more = match (*top, below) {
        (0, 0) => format!("added to the end of {}", config.display()),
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
