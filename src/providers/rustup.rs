//! Rust's toolchains and rustup itself, as one row.

use super::{Entry, Meta, Provider, outdated};
use crate::check::{Check, Found};
use crate::{step, tool};
use anyhow::Result;

pub struct Rustup {
    meta: Meta,
}

impl Rustup {
    pub fn new(e: &Entry) -> Self {
        Rustup { meta: e.meta(Some("Rust's release channels".into()), "rustup update <toolchain> for each newer toolchain, then rustup self update") }
    }
}

/// The name `rustup self update` has in the check's list.
const SELF: &str = "rustup";

/// A line of `rustup check`.
#[derive(Debug, PartialEq)]
struct Line {
    /// A toolchain, or `rustup` for rustup itself.
    name: String,
    have: String,
    /// Some when rustup says an update is available.
    newer: Option<String>,
}

/// Reads `rustup check`: "stable-x86_64-pc-windows-msvc - up to date: 1.100.1 (20ddd0171
/// 2026-11-25)", "... - update available: A (hash date) -> B (hash date)", and "rustup - update
/// available : 1.29.3 -> 1.29.4". rustup's word decides: a nightly keeps its version number for
/// weeks while its date moves.
fn parse_check(lines: &[String]) -> Vec<Line> {
    let re = regex::Regex::new(r"^(\S+) - (up to date|update available)\s*: (.+?)(?: -> (.+))?$").unwrap();
    lines
        .iter()
        .filter_map(|l| {
            let c = re.captures(l.trim())?;
            let name = &c[1];
            let plain = !name.starts_with('-') && name.chars().all(|c| c.is_ascii_alphanumeric() || "._-".contains(c));
            let newer = (&c[2] == "update available").then(|| c.get(4).map(|m| m.as_str().to_string())).flatten();
            (plain && (&c[2] == "up to date" || newer.is_some())).then(|| Line { name: name.into(), have: c[3].to_string(), newer })
        })
        .collect()
}

/// "1.101.0-nightly (c36f14571 2026-10-01)" as "1.101.0-nightly 2026-10-01": the date tells two
/// nightlies apart, the hash tells a reader nothing.
fn short_version(v: &str) -> String {
    let re = regex::Regex::new(r"^(\S+) \(\S+ (\d{4}-\d{2}-\d{2})\)$").unwrap();
    match re.captures(v.trim()) {
        Some(c) if c[1].contains('-') => format!("{} {}", &c[1], &c[2]),
        Some(c) => c[1].to_string(),
        None => v.trim().to_string(),
    }
}

/// A toolchain without the host it is built for: `nightly-x86_64-pc-windows-msvc` is `nightly`.
fn short_name(name: &str) -> &str {
    ["-x86_64-", "-i686-", "-aarch64-"].iter().find_map(|h| name.find(h).map(|i| &name[..i])).unwrap_or(name)
}

impl Provider for Rustup {
    fn meta(&self) -> &Meta {
        &self.meta
    }

    fn check(&self) -> Result<Found> {
        if tool::which("rustup").is_none() {
            return Ok(Found::default());
        }
        // Exit code 100 says an update is available.
        let lines = parse_check(&tool::run_ok("rustup", &["check"], &[0, 100])?);
        let toolchains = lines.iter().filter(|l| l.name != SELF).count();
        let old: Vec<&Line> = lines.iter().filter(|l| l.newer.is_some()).collect();
        Ok(Found {
            detail: Some(
                old.iter()
                    .map(|l| format!("{} {} → {}", short_name(&l.name), short_version(&l.have), short_version(l.newer.as_deref().unwrap_or(""))))
                    .collect::<Vec<_>>()
                    .join(", "),
            ),
            data: serde_json::json!({ "outdated": old.iter().map(|l| serde_json::json!({ "name": l.name, "install": l.name })).collect::<Vec<_>>() }),
            ..Found::counted(format!("{toolchains} toolchains"), old.len())
        })
    }

    /// The toolchains first, then rustup: a toolchain update must not update rustup halfway.
    fn install(&self, c: &Check) -> Result<()> {
        let (me, toolchains): (Vec<_>, Vec<_>) = outdated(c).into_iter().partition(|t| t.0 == SELF);
        for (name, _) in toolchains {
            step::step(&format!("rustup update {}", short_name(&name)), || tool::run("rustup", &["update", &name, "--no-self-update"]).map(|_| ()))?;
        }
        if !me.is_empty() {
            step::step("rustup self update", || tool::run("rustup", &["self", "update"]).map(|_| ()))?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lines(s: &str) -> Vec<String> {
        s.lines().map(str::to_string).collect()
    }

    #[test]
    fn check_lines_follow_rustups_word() {
        // Recorded from rustup 1.29.3, plus an up-to-date rustup line and noise.
        let l = parse_check(&lines(
            "stable-x86_64-pc-windows-msvc - up to date: 1.100.1 (20ddd0171 2026-11-25)\n\
             nightly-x86_64-pc-windows-msvc - update available: 1.101.0-nightly (c36f14571 2026-10-01) -> 1.103.0-nightly (47a8f579a 2026-12-20)\n\
             rustup - update available : 1.29.3 -> 1.29.4\n\
             rustup - up to date : 1.29.4\n\
             info: checking for updates\n\
             --evil - update available: 1 -> 2\n",
        ));
        let names: Vec<_> = l.iter().map(|x| (x.name.as_str(), x.newer.is_some())).collect();
        assert_eq!(names, [("stable-x86_64-pc-windows-msvc", false), ("nightly-x86_64-pc-windows-msvc", true), ("rustup", true), ("rustup", false)]);
        assert_eq!(short_version(&l[1].have), "1.101.0-nightly 2026-10-01");
        assert_eq!(short_version(&l[0].have), "1.100.1");
        assert_eq!(short_version(l[2].newer.as_deref().unwrap()), "1.29.4");
        assert_eq!(short_name(&l[1].name), "nightly");
        assert_eq!(short_name("1.80.0-aarch64-pc-windows-msvc"), "1.80.0");
    }
}
