//! What a check finds, and comparing versions.

use crate::copies::{Copies, Removal};
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// What a provider's check returns.
#[derive(Debug, Clone, Default)]
pub struct Found {
    /// Version text, or None when not installed.
    pub installed: Option<String>,
    /// Version text, or None when it can't be told.
    pub latest: Option<String>,
    /// Whether install should run.
    pub update: bool,
    /// Text such as an expiry date.
    pub warning: Option<String>,
    /// For the menu's details panel, such as which tools are behind.
    pub detail: Option<String>,
    /// true makes the menu's a key (all with updates) skip the row.
    pub skip_select: bool,
    /// Plain data that install needs (a URL, a list of tools).
    pub data: Value,
    /// A row of several programs: installed and latest are counts ("16 tools", "3 newer").
    pub counts: bool,
    /// The program is installed more than once.
    pub copies: Option<Copies>,
}

impl Found {
    /// A row of several programs: `have` of them ("16 tools"), `newer` of which are behind.
    pub fn counted(have: String, newer: usize) -> Found {
        Found {
            installed: Some(have),
            latest: Some(if newer == 0 { "all current".into() } else { format!("{newer} newer") }),
            update: newer > 0,
            counts: true,
            ..Default::default()
        }
    }

    /// A new major version can break what uses the program, so it is offered, but the menu's a
    /// key skips it, unless `any_major` (a program numbered by year). The one place every kind
    /// applies this rule.
    pub fn hold_major(&mut self, any_major: bool) {
        if let (true, false, Some(i), Some(l)) = (self.update, any_major, &self.installed, &self.latest)
            && major(i) != major(l)
        {
            self.add_warning(major_warning(i, l));
            self.skip_select = true;
        }
    }

    pub fn add_warning(&mut self, w: impl Into<String>) {
        let w = w.into();
        self.warning = Some(match self.warning.take() {
            Some(old) if !old.is_empty() => format!("{old}; {w}"),
            _ => w,
        });
    }
}

/// A row's check as the menu, the cache and an install see it. The field names are PascalCase,
/// as the cache file stores them.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase", default)]
pub struct Check {
    pub name: String,
    pub title: Option<String>,
    pub source: Option<String>,
    pub steps: Option<String>,
    pub installed: Option<String>,
    pub latest: Option<String>,
    pub update: bool,
    pub warning: Option<String>,
    pub detail: Option<String>,
    #[serde(default = "yes")]
    pub select: bool,
    pub error: Option<String>,
    /// See `Found::counts`.
    pub counts: bool,
    #[serde(skip_serializing_if = "Value::is_null")]
    pub data: Value,
    /// A version picked with the menu's v key: installed even when current.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    /// Set by the menu's u key.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub action: Option<Action>,
    /// See `Found::copies`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub copies: Option<Copies>,
    /// Which copies an uninstall removes, picked from `copies`. None: the only one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub removal: Option<Removal>,
}

/// Where a warning is read, which decides how it names the fix for several copies.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Place {
    Menu,
    /// Text from the command line.
    Shell,
    /// The lines of a run, which already does something.
    Run,
}

/// What an install does instead of updating.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Action {
    Uninstall,
    /// A first install, picked in the menu: a run skips a program that isn't installed.
    Install,
}

/// Where a row stands. Every view (the menu's status word, its details panel, `update --list`)
/// maps this to its own text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    CheckFailed,
    Update,
    NotInstalled,
    /// Installed, but the latest version couldn't be told.
    Unknown,
    Current,
}

fn yes() -> bool {
    true
}

impl Check {
    /// The installed version as people read it. winget writes "< 3.21" when it can only tell
    /// that the version is older than 3.21, and "> 3.21" for newer.
    pub fn installed_text(&self) -> Option<String> {
        self.installed.as_deref().map(|v| match v.split_at_checked(2) {
            Some(("< ", rest)) => format!("{rest} or older"),
            Some(("> ", rest)) => format!("{rest} or newer"),
            _ => v.to_string(),
        })
    }

    pub fn state(&self) -> State {
        if self.error.is_some() {
            State::CheckFailed
        } else if self.update {
            State::Update
        } else if self.installed.is_none() {
            State::NotInstalled
        } else if self.latest.is_none() {
            State::Unknown
        } else {
            State::Current
        }
    }

    /// The state in words, with the check's error ("check failed: ...").
    pub fn state_text(&self) -> String {
        match self.state() {
            State::CheckFailed => format!("check failed: {}", self.error.as_deref().unwrap_or("")),
            State::Update => "update available".into(),
            State::NotInstalled => "not installed".into(),
            State::Unknown => "can't tell the latest".into(),
            State::Current => "up to date".into(),
        }
    }

    /// The check's warning, and the one about several copies with how to fix that.
    pub fn warnings(&self, place: Place) -> Option<String> {
        let copies = self.copies.as_ref().filter(|c| !c.quiet).map(|c| match (c.fix().is_some(), place) {
            (true, Place::Menu) => format!("{} · press u to fix", c.text),
            (true, Place::Shell) => format!("{} · update {} {} fixes it", c.text, crate::cli::long(crate::cli::Flag::CleanUp), self.name),
            _ => c.text.clone(),
        });
        let all: Vec<String> = self.warning.iter().filter(|w| !w.is_empty()).cloned().chain(copies).collect();
        (!all.is_empty()).then(|| all.join("; "))
    }

    /// The state in words, and the warnings after it.
    pub fn status(&self) -> String {
        let s = self.state_text();
        match self.warnings(Place::Shell) {
            Some(w) => format!("{s} · {w}"),
            None => s,
        }
    }

    pub fn uninstalling(&self) -> bool {
        self.action == Some(Action::Uninstall)
    }
}

/// The numbers of a dotted version, as .NET's Version reads one: 2 to 4 parts, each a number.
fn numbers(v: &str) -> Option<Vec<u64>> {
    let parts: Vec<&str> = v.split('.').collect();
    if !(2..=4).contains(&parts.len()) {
        return None;
    }
    parts.iter().map(|p| p.parse().ok()).collect()
}

/// Whether `latest` is newer than `installed` ("1.2.10" > "1.2.9"). Text that isn't a version
/// counts as newer when it differs. Go's pseudo-versions share their numbers
/// ("v0.0.0-20210616181959-e0d934b43647"), so when the numbers are equal, the 14-digit
/// timestamps decide.
pub fn newer(latest: &str, installed: &str) -> bool {
    let base = |s: &str| -> String {
        let s = s.trim_start_matches('v');
        s.split(['-', '+']).next().unwrap_or("").to_string()
    };
    if let (Some(a), Some(b)) = (numbers(&base(latest)), numbers(&base(installed))) {
        if a != b {
            return a > b;
        }
        static STAMP: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
        let re = STAMP.get_or_init(|| regex::Regex::new(r"-(\d{14})-").unwrap());
        let ta = re.captures(latest).map(|c| c[1].to_string());
        let tb = re.captures(installed).map(|c| c[1].to_string());
        return matches!((ta, tb), (Some(a), Some(b)) if a > b);
    }
    latest != installed
}

/// Whether `latest` is strictly newer than `installed` by semver, pre-release included: a
/// release candidate is older than its release, and build metadata after `+` never counts.
/// Text that isn't a version is never newer, which the self-update wants: it must not move to
/// a tag it can't rank.
pub fn strictly_newer(latest: &str, installed: &str) -> bool {
    fn parse(v: &str) -> Option<(Vec<u64>, Option<Vec<&str>>)> {
        let v = v.trim_start_matches('v').split('+').next()?;
        let (core, pre) = match v.split_once('-') {
            Some((c, p)) => (c, Some(p.split('.').collect())),
            None => (v, None),
        };
        let mut n = numbers(core)?;
        while n.len() > 3 && n.last() == Some(&0) {
            n.pop();
        }
        n.resize(n.len().max(3), 0);
        Some((n, pre))
    }
    let (Some((a, pa)), Some((b, pb))) = (parse(latest), parse(installed)) else { return false };
    if a != b {
        return a > b;
    }
    match (pa, pb) {
        (None, Some(_)) => true,
        (Some(pa), Some(pb)) => {
            use std::cmp::Ordering;
            let ident = |x: &str, y: &str| match (x.parse::<u64>(), y.parse::<u64>()) {
                (Ok(x), Ok(y)) => x.cmp(&y),
                (Ok(_), Err(_)) => Ordering::Less,
                (Err(_), Ok(_)) => Ordering::Greater,
                (Err(_), Err(_)) => x.cmp(y),
            };
            let ord = pa.iter().zip(&pb).map(|(x, y)| ident(x, y)).find(|o| o.is_ne()).unwrap_or_else(|| pa.len().cmp(&pb.len()));
            ord == Ordering::Greater
        }
        _ => false,
    }
}

/// The major version: the first number, after any v, < or space.
pub fn major(v: &str) -> String {
    v.trim_start_matches(['v', '<', ' ']).split(['.', '-']).next().unwrap_or("").to_string()
}

/// The warning for a new major version, which the menu's a key skips.
pub fn major_warning(installed: &str, latest: &str) -> String {
    format!("major version {} → {}, o for release notes; a skips it", major(installed), major(latest))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn copies_warn_with_the_fix_of_the_place_unless_they_are_kept() {
        let copy = |v: &str| crate::copies::Copy { name: "Tool".into(), version: v.into(), folder: Some("one".into()), entry: None };
        let copies = crate::copies::plan(vec![copy("1"), copy("2")], "a.a", "2", &|_| None);
        let mut c = Check { name: "tool".into(), warning: Some("close it".into()), copies, ..Default::default() };
        let at = |c: &Check, p: Place| c.warnings(p).unwrap();
        assert_eq!(at(&c, Place::Menu), "close it; Tool is installed twice in the same folder · press u to fix");
        assert!(at(&c, Place::Shell).ends_with("· update --clean-up tool fixes it"));
        assert!(at(&c, Place::Run).ends_with("in the same folder"));
        c.copies.as_mut().unwrap().quiet = true;
        assert_eq!(at(&c, Place::Menu), "close it");
        c.warning = None;
        assert_eq!(c.warnings(Place::Menu), None);
    }

    #[test]
    fn a_new_major_version_is_held_unless_any_major() {
        let found = |i: &str, l: &str, update| Found { installed: Some(i.into()), latest: Some(l.into()), update, ..Default::default() };
        let mut f = found("1.9", "2.0", true);
        f.hold_major(false);
        assert!(f.skip_select && f.warning.as_deref().is_some_and(|w| w.contains("major version 1 → 2")));
        let mut f = found("1.9", "2.0", true);
        f.hold_major(true);
        assert!(!f.skip_select && f.warning.is_none());
        let mut f = found("1.9", "1.10", true);
        f.hold_major(false);
        assert!(!f.skip_select);
        // Not installed: nothing to hold.
        let mut f = Found { latest: Some("2.0".into()), ..Default::default() };
        f.hold_major(false);
        assert!(!f.skip_select && f.warning.is_none());
    }

    #[test]
    fn wingets_older_and_newer_marks_read_as_words() {
        let c = |v: &str| Check { installed: Some(v.into()), ..Default::default() }.installed_text().unwrap();
        assert_eq!(c("< 3.21.0.65535"), "3.21.0.65535 or older");
        assert_eq!(c("> 1.2"), "1.2 or newer");
        assert_eq!(c("1.8.2"), "1.8.2");
    }

    #[test]
    fn versions_compare_as_numbers() {
        assert!(newer("1.2.10", "1.2.9"));
        assert!(!newer("1.2.9", "1.2.10"));
        assert!(!newer("v1.2.3", "1.2.3"));
        assert!(newer("1.2.0", "1.2"));
        assert!(newer("2.0.0-beta", "1.9"));
        assert!(newer("v0.0.0-20220101000000-abc", "v0.0.0-20210616181959-e0d934b43647"));
        assert!(!newer("v0.0.0-20210616181959-e0d934b43647", "v0.0.0-20210616181959-e0d934b43647"));
        // Not versions: any difference counts.
        assert!(newer("build 2026-12-01", "build 2026-11-01"));
        assert!(!newer("same", "same"));
    }

    #[test]
    fn a_self_update_needs_a_strictly_newer_semver() {
        assert!(strictly_newer("0.2.0", "0.1.9"));
        assert!(strictly_newer("1.0.0", "1.0.0-rc.1"));
        assert!(strictly_newer("1.0.0-rc.2", "1.0.0-rc.1"));
        assert!(strictly_newer("1.0.0-rc.10", "1.0.0-rc.9"));
        assert!(strictly_newer("1.0.0-rc.1", "1.0.0-beta"));
        // The pre-release of the running version is not an update, nor is anything equal.
        assert!(!strictly_newer("0.2.0-rc.1", "0.2.0"));
        assert!(!strictly_newer("0.2.0", "0.2.0"));
        assert!(!strictly_newer("0.2.0+build5", "0.2.0"));
        assert!(!strictly_newer("1.0.0-rc.1", "1.0.0-rc.1"));
        assert!(!strictly_newer("1.0.0-rc", "1.0.0-rc.1"));
        assert!(!strictly_newer("0.1.0", "0.2.0"));
        // Not a version: refused.
        assert!(!strictly_newer("nightly", "0.1.0"));
    }

    #[test]
    fn major_takes_the_first_number() {
        assert_eq!(major("v8.0.4"), "8");
        assert_eq!(major("< 3.21.0.65535"), "3");
        assert_eq!(major("23.1.8-20261215"), "23");
    }

    #[test]
    fn the_old_cache_file_still_reads() {
        let c: Check =
            serde_json::from_str(r#"{"Title":"acme","Installed":"1.8.1","Latest":"1.8.2","Update":true,"Warning":null,"Select":false,"HasNotes":true}"#)
                .unwrap();
        assert_eq!(c.installed.as_deref(), Some("1.8.1"));
        assert!(c.update && !c.select);
        let d: Check = serde_json::from_str(r#"{"Title":"x"}"#).unwrap();
        assert!(d.select);
    }

    #[test]
    fn status_text() {
        let mut c = Check { installed: Some("1".into()), latest: Some("1".into()), ..Default::default() };
        assert_eq!(c.status(), "up to date");
        c.warning = Some("close it".into());
        assert_eq!(c.status(), "up to date · close it");
        c.error = Some("boom".into());
        assert!(c.status().starts_with("check failed: boom"));
    }
}
