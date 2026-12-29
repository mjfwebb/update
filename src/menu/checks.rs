//! The menu's checks: one thread each, their results coming back over a channel, and the
//! cache of the last results.

use super::*;

impl Menu<'_> {
    pub(super) fn start_check(&mut self, i: usize) {
        self.next_ticket += 1;
        let t = self.next_ticket;
        let r = &mut self.rows[i];
        if let Some(c) = r.check.take() {
            r.cached = Some(c);
        }
        r.ticket = Some(t);
        let p = r.p.clone();
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let _ = tx.send((t, providers::run_check(p.as_ref())));
        });
    }

    /// Checks every row again; a row whose check is still running keeps that one. The checks ask
    /// winget afresh: an uninstaller can have ended since the list was saved.
    pub(super) fn start_all(&mut self) {
        crate::tool::refresh_path();
        // Not while every row is checking: those checks share the list one of them saved.
        if self.rows.iter().any(|r| r.ticket.is_none())
            && let Some(f) = &self.paths.winget_list
        {
            let _ = std::fs::remove_file(f);
        }
        self.checked_at = None;
        for i in 0..self.rows.len() {
            if self.rows[i].ticket.is_none() {
                self.start_check(i);
            }
        }
    }

    /// Checks the rows that have no fresh check and none running; the others keep theirs.
    pub(super) fn start_missing(&mut self) {
        let missing: Vec<usize> = (0..self.rows.len()).filter(|&i| self.rows[i].check.is_none() && self.rows[i].ticket.is_none()).collect();
        if missing.is_empty() {
            return;
        }
        crate::tool::refresh_path();
        self.checked_at = None;
        for i in missing {
            self.start_check(i);
        }
    }

    pub(super) fn checking(&self) -> bool {
        self.rows.iter().any(|r| r.ticket.is_some())
    }

    /// Takes in the checks that came back, for shown and disabled rows; true when any did.
    pub(super) fn receive(&mut self) -> bool {
        let mut got = false;
        while let Ok((t, mut c)) = self.rx.try_recv() {
            if let Some(r) = self.rows.iter_mut().chain(&mut self.hidden).find(|r| r.ticket == Some(t)) {
                if let Some(why) = self.failed.get(&r.name).filter(|_| c.error.is_none()) {
                    c.warning = with_failure(c.warning.take(), why);
                }
                r.check = Some(c);
                r.checked = Some(Instant::now());
                r.ticket = None;
                got = true;
            }
        }
        self.mark_done();
        got
    }

    /// When no shown row is still checking, the title gets the time, and the results are saved.
    pub(super) fn mark_done(&mut self) {
        if !self.checking() && self.checked_at.is_none() {
            self.checked_at = Some(crate::sys::local_hhmm());
            self.save_checks();
        }
    }

    /// Waits until these rows have their fresh checks; false when Esc stopped the wait.
    /// Says which, with the spinner moving, so Enter never looks like it did nothing.
    pub(super) fn wait_for(&mut self, idx: &[usize]) -> bool {
        loop {
            let waiting: Vec<String> = idx.iter().filter(|&&i| self.rows[i].ticket.is_some()).map(|&i| self.rows[i].name.clone()).collect();
            if waiting.is_empty() {
                break;
            }
            self.flash = Some(format!("{} waiting for the check of {}… (Esc stops)", spinner(self.born), waiting.join(", ")));
            self.draw();
            if let Some(k) = (self.io.next_key)(Duration::from_millis(100))
                && k.code == KeyCode::Esc
            {
                return false;
            }
            self.receive();
        }
        self.flash = None;
        true
    }

    /// Keeps each row's result for the next start, merged under the file's lock into what other
    /// menus saved since. Data stays out: it is only for install, which always gets a fresh check.
    pub(super) fn save_checks(&mut self) {
        let Some(path) = &self.paths.cache else { return };
        let mine: Vec<(String, serde_json::Value)> = self
            .rows
            .iter()
            .filter_map(|r| {
                let mut c = r.check.clone()?;
                c.data = serde_json::Value::Null;
                // The failure is this session's, not the check's: a later start shows the check alone.
                if let Some(why) = self.failed.get(&r.name) {
                    c.warning = without_failure(c.warning.take(), why);
                }
                Some((r.name.clone(), serde_json::to_value(c).unwrap()))
            })
            .collect();
        self.saved.extend(mine.clone());
        let _ = crate::state::change_cache::<std::collections::BTreeMap<String, serde_json::Value>>(path, |all| all.extend(mine));
    }
}

/// A check's warning with the row's failure from the last run after it.
fn with_failure(warning: Option<String>, why: &str) -> Option<String> {
    let w = format!("the last run failed: {why}");
    Some(match warning {
        Some(old) => format!("{old}; {w}"),
        None => w,
    })
}

/// The warning as the check gave it, without what `with_failure` added.
fn without_failure(warning: Option<String>, why: &str) -> Option<String> {
    let w = warning?;
    let added = format!("the last run failed: {why}");
    match w.strip_suffix(&added) {
        Some("") => None,
        Some(rest) => Some(rest.strip_suffix("; ").unwrap_or(rest).to_string()),
        None => Some(w),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_failure_goes_after_the_checks_warning_and_comes_off_again() {
        let some = |s: &str| Some(s.to_string());
        assert_eq!(with_failure(None, "boom"), some("the last run failed: boom"));
        assert_eq!(with_failure(some("pinned"), "boom"), some("pinned; the last run failed: boom"));
        for w in [None, some("pinned")] {
            assert_eq!(without_failure(with_failure(w.clone(), "boom"), "boom"), w);
        }
        assert_eq!(without_failure(some("pinned"), "boom"), some("pinned"), "a check without it is kept");
    }
}
