//! Download progress for winget, which prints none when its output goes to a pipe. winget
//! downloads through Windows' Delivery Optimization, whose jobs (bytes so far and file size) any
//! user can read from WMI. A PowerShell child polls them and the step's bar follows.

use crate::{step, tool};
use std::collections::HashSet;
use std::process::{Child, Command, Stdio};
use std::thread::JoinHandle;

/// Prints the unfinished jobs winget started, one "id done total" line each, then ".", about
/// every 700 ms.
const POLL: &str = "$ns = 'root/Microsoft/Windows/DeliveryOptimization'
while ($true) {
  Get-CimInstance -Namespace $ns -ClassName MSFT_DeliveryOptimizationFile -ErrorAction SilentlyContinue |
    Where-Object { $_.PredefinedCallerApplication -eq 'Windows Package Manager' -and $_.Status -ne 'Complete' } |
    ForEach-Object { '{0} {1} {2}' -f $_.FileId, $_.TotalBytesDownloaded, $_.FileSize }
  '.'
  [Console]::Out.Flush()
  Start-Sleep -Milliseconds 700
}";

/// Shows winget's downloads in the running step's bar until dropped.
pub struct Watch {
    child: Child,
    thread: Option<JoinHandle<()>>,
}

impl Watch {
    /// None when there is no step to show it in, or PowerShell won't start.
    pub fn start() -> Option<Watch> {
        if !step::active() {
            return None;
        }
        let mut child = Command::new(crate::sys::windows_powershell())
            .args(["-NoProfile", "-NonInteractive", "-Command", POLL])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn() // allowed: a poller for the whole step, ended in Drop and by the process-wide job
            .ok()?;
        // Ended with the install process even when it dies before Drop runs.
        crate::sys::add_to_job(&child);
        let out = child.stdout.take()?;
        let thread = std::thread::spawn(move || {
            let mut poll = Poll::default();
            tool::read_lines(out, |l| match poll.line(&l) {
                Some(Some((done, total))) => step::counts(done, total, Some("MB")),
                Some(None) => step::clear_counts(),
                None => {}
            });
        });
        Some(Watch { child, thread: Some(thread) })
    }
}

impl Drop for Watch {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

/// Reads the poller's lines. Jobs already unfinished at the first poll are left out: they belong
/// to an earlier, cancelled run, not to this download.
#[derive(Default)]
pub struct Poll {
    first: bool,
    old: HashSet<String>,
    jobs: Vec<(u64, u64)>,
    showing: bool,
}

impl Poll {
    /// At the end of each poll ("."), what the bar should show: Some(Some((done, total))) in MB,
    /// Some(None) to take the bar away once a download ended, None for no change.
    pub fn line(&mut self, line: &str) -> Option<Option<(u64, u64)>> {
        let line = line.trim();
        if line != "." {
            let mut p = line.split_whitespace();
            if let (Some(id), Some(done), Some(total)) = (p.next(), p.next(), p.next()) {
                if !self.first {
                    self.old.insert(id.to_string());
                } else if !self.old.contains(id)
                    && let (Ok(d), Ok(t)) = (done.parse(), total.parse())
                {
                    self.jobs.push((d, t));
                }
            }
            return None;
        }
        self.first = true;
        let (done, total) = self.jobs.drain(..).fold((0u64, 0u64), |(d, t), (jd, jt)| (d.saturating_add(jd), t.saturating_add(jt)));
        if total > 0 {
            self.showing = true;
            let mb = |b: u64| b / 1_000_000;
            Some(Some((mb(done), mb(total).max(1))))
        } else if self.showing {
            self.showing = false;
            Some(None)
        } else {
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_bar_follows_new_jobs_and_goes_when_they_end() {
        let mut p = Poll::default();
        let mut feed = |lines: &[&str]| lines.iter().map(|l| p.line(l)).last().unwrap();
        assert_eq!(feed(&["stale 5 900000000", "."]), None, "a job from before is not this download");
        assert_eq!(feed(&["stale 5 900000000", "."]), None);
        assert_eq!(feed(&["stale 5 900000000", "new 0 137094240", "."]), Some(Some((0, 137))));
        assert_eq!(feed(&["new 52159584 137094240", "."]), Some(Some((52, 137))));
        assert_eq!(feed(&["."]), Some(None), "the download ended");
        assert_eq!(feed(&["."]), None);
    }

    #[test]
    fn sizes_too_big_to_add_stop_at_the_largest() {
        let mut p = Poll::default();
        let max = u64::MAX.to_string();
        assert_eq!(p.line("."), None);
        p.line(&format!("a 1 {max}"));
        p.line(&format!("b 1 {max}"));
        assert_eq!(p.line("."), Some(Some((0, u64::MAX / 1_000_000))));
    }
}
