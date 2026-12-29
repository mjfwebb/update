//! A pretend program, for tests: its versions come from the entry, and its install and uninstall
//! append a line to the marker file.

use super::{Entry, Meta, Provider};
use crate::check::{self, Check, Found};
use crate::copies::{self, Copy, Removal};
use crate::step;
use anyhow::{Result, bail};
use std::io::Write;
use std::time::Duration;

/// How many checks each fake row has started, for tests that count them.
pub static CHECKS: std::sync::Mutex<std::collections::BTreeMap<String, usize>> = std::sync::Mutex::new(std::collections::BTreeMap::new());

pub struct Fake {
    meta: Meta,
    e: Entry,
}

impl Fake {
    pub fn new(e: &Entry) -> Self {
        Fake { meta: e.meta(Some("nowhere".into()), "pretends"), e: e.clone() }
    }

    fn mark(&self, text: &str) -> Result<()> {
        if let Some(m) = &self.e.marker {
            writeln!(std::fs::OpenOptions::new().create(true).append(true).open(m)?, "{text}")?;
        }
        Ok(())
    }
}

impl Provider for Fake {
    fn meta(&self) -> &Meta {
        &self.meta
    }

    fn check(&self) -> Result<Found> {
        // A test that panicked holding the lock must not fail every later check.
        *CHECKS.lock().unwrap_or_else(|e| e.into_inner()).entry(self.meta.name.clone()).or_default() += 1;
        if let Some(gate) = &self.e.gate {
            // Until the test says, however slow the machine: up to 5 s.
            let end = std::time::Instant::now() + Duration::from_secs(5);
            while !std::path::Path::new(gate).exists() && std::time::Instant::now() < end {
                std::thread::sleep(Duration::from_millis(10));
            }
        } else if let Some(ms) = self.e.sleep_ms {
            std::thread::sleep(Duration::from_millis(ms.min(500)));
        }
        if let Some(msg) = &self.e.fail_check {
            bail!("{msg}");
        }
        // The last version the marker says was installed, so a check after a run sees it.
        let prefix = format!("{}@", self.meta.name);
        let marked = self
            .e
            .marker
            .as_ref()
            .and_then(|m| std::fs::read_to_string(m).ok())
            .and_then(|t| t.lines().rev().find_map(|l| l.strip_prefix(&prefix).map(str::to_string)));
        let mut f = Found { installed: marked.or_else(|| self.e.installed.clone()), latest: self.e.latest.clone(), ..Default::default() };
        if let (Some(i), Some(l)) = (&f.installed, &f.latest) {
            f.update = check::newer(l, i);
        }
        f.hold_major(false);
        if let Some(how) = &self.e.twice {
            let copy =
                |version: &str, folder: &str| Copy { name: format!("Fake {version}"), version: version.into(), folder: Some(folder.into()), entry: None };
            let mut two = vec![copy("2.0", r"C:\Fake"), copy("1.0", if how == "shared" { r"C:\Fake" } else { r"C:\Old fake" })];
            if how == "unknown" {
                two[1].folder = None;
            }
            f.copies = copies::plan(two, "fake", f.latest.as_deref().unwrap_or_default(), &|c| {
                self.e.list.contains(&c.version).then(|| crate::copies::Repair { version: c.version.clone(), args: Vec::new() })
            });
        }
        Ok(f)
    }

    fn install(&self, c: &Check) -> Result<()> {
        step::step(&format!("install {}", self.meta.name), || {
            if let Some(ms) = self.e.sleep_ms {
                // A slow install says which process it is, so a test can check it was stopped.
                if self.e.orphan {
                    // A process whose parent has already exited, as an installer's helper can be:
                    // no process tree leads to it.
                    let (_, out) = crate::tool::run_command({
                        let mut c = std::process::Command::new(crate::sys::windows_powershell());
                        c.args(["-NoProfile", "-Command", "(Start-Process ping.exe -ArgumentList '-n','30','127.0.0.1' -WindowStyle Hidden -PassThru).Id"]);
                        c
                    })?;
                    self.mark(&format!("{}:orphan:{}", self.meta.name, out.join("").trim()))?;
                }
                self.mark(&format!("{}:pid:{}", self.meta.name, std::process::id()))?;
                // And the theme it got, which only its parent could ask the console for.
                self.mark(&format!("{}:theme:{}", self.meta.name, crate::theme::name()))?;
                // Whether it centres its lines, and whether its environment says so.
                self.mark(&format!("{}:centred:{}", self.meta.name, crate::term::centred()))?;
                self.mark(&format!("{}:centred-in-env:{}", self.meta.name, std::env::var_os("UPDATE_CENTRED").is_some()))?;
                // And the list its environment names, which what it starts would inherit.
                let list = std::env::var_os("UPDATE_CONFIG").unwrap_or_default();
                self.mark(&format!("{}:list-in-env:{}", self.meta.name, list.to_string_lossy()))?;
                let start = std::time::Instant::now();
                let total = Duration::from_millis(ms);
                while start.elapsed() < total {
                    std::thread::sleep(Duration::from_millis(50));
                    // The download takes the first 60% of the time, then the installer runs.
                    match self.e.download_mb {
                        Some(mb) if start.elapsed() < total * 6 / 10 => {
                            let done = mb * start.elapsed().as_millis() as u64 / (total.as_millis() as u64 * 6 / 10).max(1);
                            step::counts(done.min(mb), mb, Some("MB"));
                        }
                        Some(_) => {
                            step::clear_counts();
                            step::show("installing");
                        }
                        None => step::show(""),
                    }
                }
            }
            if let Some(msg) = &self.e.fail_install {
                bail!("{msg}");
            }
            if self.e.panic_install {
                panic!("fake panic in install");
            }
            self.mark(&format!("{}@{}", self.meta.name, c.version.as_deref().or(c.latest.as_deref()).unwrap_or("?")))
        })
    }

    fn has_notes(&self) -> bool {
        self.e.notes_url.is_some()
    }
    fn notes_url(&self, _c: &Check) -> Result<Option<String>> {
        Ok(self.e.notes_url.clone())
    }
    fn has_versions(&self) -> bool {
        !self.e.list.is_empty()
    }
    fn versions(&self) -> Result<Vec<String>> {
        Ok(self.e.list.clone())
    }
    fn has_uninstall(&self) -> bool {
        self.e.marker.is_some()
    }
    fn uninstall(&self, c: &Check) -> Result<()> {
        let what = match &c.removal {
            None => "uninstalled".to_string(),
            Some(Removal::CleanUp { version }) => format!("cleaned {version}"),
            Some(Removal::One { version, .. }) => format!("removed {version}"),
            Some(Removal::All) => "uninstalled all".into(),
        };
        step::step("remove", || self.mark(&format!("{}:{what}", self.meta.name)))
    }
}
