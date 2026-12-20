//! The saved version lists behind `update --versions <name>`. winget takes about 250 ms to list
//! versions, so a saved list prints at once and a background `update __versions <name>` brings it
//! up to date for the next time. A run through update keeps the saved installed version right.

use crate::providers::{self, P};
use crate::state;
use anyhow::Result;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

/// An older list is fetched again before it prints.
const MAX_AGE_SECS: u64 = 24 * 3600;

#[derive(Serialize, Deserialize, Clone, Default)]
pub struct Saved {
    pub at: u64,
    pub list: Vec<String>,
    pub installed: Option<String>,
    /// When a run last set `installed`: a refresh that started before it keeps that mark.
    #[serde(default)]
    pub marked: u64,
}

fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

/// The saved lists; a file that won't parse reads as none, and the next save rebuilds it.
fn read(path: &Path) -> BTreeMap<String, Saved> {
    state::read_json(path).ok().flatten().unwrap_or_default()
}

/// Under the file's lock, so a refresh in another process can't drop this change or its own.
fn change(path: &Path, name: &str, f: impl FnOnce(&mut Saved)) {
    let _ = state::change_cache::<BTreeMap<String, Saved>>(path, |all| f(all.entry(name.to_string()).or_default()));
}

/// Saves a fetched list. The installed version comes from a check made at `started`; a run that
/// marked the row since then knows better.
fn save_fetched(path: &Path, name: &str, fetched: Saved, started: u64) {
    change(path, name, |e| {
        let keep = (e.marked >= started).then(|| (e.installed.take(), e.marked));
        *e = fetched;
        if let Some((installed, marked)) = keep {
            e.installed = installed;
            e.marked = marked;
        }
    });
}

fn mark_installed(path: &Path, name: &str, version: Option<String>) {
    let _ = state::change_cache::<BTreeMap<String, Saved>>(path, |all| {
        if let Some(e) = all.get_mut(name) {
            e.installed = version;
            e.marked = now();
        }
    });
}

/// Lists the versions and checks the installed one side by side, and saves both.
pub fn fetch(p: &P) -> Result<Saved> {
    let started = now();
    let (check, list) = std::thread::scope(|s| {
        let list = s.spawn(|| providers::lookup(|| p.versions()));
        (providers::run_checks(std::slice::from_ref(p)).remove(0), list.join().unwrap())
    });
    let saved = Saved { at: now(), list: list?, installed: check.installed, marked: 0 };
    save_fetched(&state::versions(), &p.meta().name, saved.clone(), started);
    Ok(read(&state::versions()).remove(&p.meta().name).unwrap_or(saved))
}

/// The saved list when it is young enough, else a fresh one. `fresh` says which it was.
pub fn get(p: &P) -> Result<(Saved, bool)> {
    match read(&state::versions()).remove(&p.meta().name) {
        Some(s) if !s.list.is_empty() && now().saturating_sub(s.at) < MAX_AGE_SECS => Ok((s, false)),
        _ => Ok((fetch(p)?, true)),
    }
}

/// Starts `update __versions <name>` on its own, to bring the saved list up to date after this
/// process has printed and exited.
pub fn refresh_later(name: &str) {
    use std::os::windows::process::CommandExt;
    // For tests, whose folder goes as soon as the command returns.
    if std::env::var_os("UPDATE_NO_REFRESH").is_some() {
        return;
    }
    // A hidden console, which winget then shares. With none at all (DETACHED_PROCESS), each
    // console program it starts would open a window of its own.
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    // A child inherits every inheritable handle, so it would hold this process's stdout pipe
    // open and a reader of the pipe would wait for the refresh too.
    // SAFETY: only flags on this process's own std handles change; an invalid one is ignored.
    unsafe {
        use windows_sys::Win32::Foundation::{HANDLE_FLAG_INHERIT, SetHandleInformation};
        use windows_sys::Win32::System::Console::{GetStdHandle, STD_ERROR_HANDLE, STD_INPUT_HANDLE, STD_OUTPUT_HANDLE};
        for h in [STD_INPUT_HANDLE, STD_OUTPUT_HANDLE, STD_ERROR_HANDLE] {
            SetHandleInformation(GetStdHandle(h), HANDLE_FLAG_INHERIT, 0);
        }
    }
    if let Ok(exe) = std::env::current_exe() {
        let _ = std::process::Command::new(exe)
            .args(["__versions", name])
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .creation_flags(CREATE_NO_WINDOW)
            .spawn(); // allowed: the background refresh outlives this process on purpose
    }
}

/// After a run: the version now installed, or None after an uninstall.
pub fn installed_now(path: &Path, name: &str, version: Option<String>) {
    mark_installed(path, name, version);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_refresh_that_started_before_a_run_keeps_the_runs_installed_mark() {
        let d = std::env::temp_dir().join(format!("update-versions-{}", std::process::id()));
        let f = d.join("versions.json");
        let list = |v: &str| Saved { at: 1, list: vec![v.into()], installed: Some("1.0".into()), marked: 0 };
        save_fetched(&f, "a", list("1.0"), 0);
        // The refresh checks (installed 1.0), a run installs 2.0 meanwhile, then the refresh saves.
        let started = now();
        mark_installed(&f, "a", Some("2.0".into()));
        save_fetched(&f, "a", list("2.0"), started);
        let a = read(&f).remove("a").unwrap();
        assert_eq!((a.installed.as_deref(), a.list), (Some("2.0"), vec!["2.0".to_string()]));
        // A refresh that starts after the mark takes its own check.
        save_fetched(&f, "a", list("2.0"), now() + 1);
        assert_eq!(read(&f).remove("a").unwrap().installed.as_deref(), Some("1.0"));
        let _ = std::fs::remove_dir_all(&d);
    }
}
