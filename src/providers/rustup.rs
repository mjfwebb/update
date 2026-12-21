//! Rust's toolchains and rustup itself, as one row.

use super::{Behind, Entry, Meta, Provider, behind_set, outdated_where, plain_name};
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
    // Any case: rustup 1.27 printed "Up to date" and "Update available".
    static RE: std::sync::LazyLock<regex::Regex> =
        std::sync::LazyLock::new(|| regex::Regex::new(r"(?i)^(\S+) - (up to date|update available)\s*: (.+?)(?: -> (.+))?$").unwrap());
    let re = &*RE;
    lines
        .iter()
        .filter_map(|l| {
            let c = re.captures(l.trim())?;
            let name = &c[1];
            let available = c[2].eq_ignore_ascii_case("update available");
            let newer = available.then(|| c.get(4).map(|m| m.as_str().to_string())).flatten();
            (plain_name(name) && (!available || newer.is_some())).then(|| Line { name: name.into(), have: c[3].to_string(), newer })
        })
        .collect()
}

/// "1.101.0-nightly (c36f14571 2026-10-01)" as "1.101.0-nightly 2026-10-01": the date tells two
/// nightlies apart, the hash tells a reader nothing.
fn short_version(v: &str) -> String {
    static RE: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| regex::Regex::new(r"^(\S+) \(\S+ (\d{4}-\d{2}-\d{2})\)$").unwrap());
    let re = &*RE;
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

/// The row for what `rustup check` printed.
pub(super) fn found(out: &[String]) -> Found {
    let lines = parse_check(out);
    let toolchains = lines.iter().filter(|l| l.name != SELF).count();
    let old: Vec<Behind> = lines
        .iter()
        .filter_map(|l| {
            let newer = l.newer.as_deref()?;
            Some(Behind { name: short_name(&l.name).into(), have: short_version(&l.have), latest: short_version(newer), install: l.name.clone() })
        })
        .collect();
    // A wording this doesn't know must not read as "all current": a toolchain's line that didn't
    // parse ("nightly-... - Cannot identify installed or update versions"), or no line at all.
    let unread: Vec<&str> = out.iter().map(|l| l.trim()).filter(|l| l.contains(" - ") && parse_check(&[l.to_string()]).is_empty()).collect();
    let warning = match unread.first() {
        Some(l) => Some(format!("couldn't read: {l}")),
        None => (lines.is_empty() && out.iter().any(|l| !l.trim().is_empty())).then(|| "couldn't read what rustup check printed".to_string()),
    };
    Found { warning, ..behind_set(format!("{toolchains} toolchains"), &old) }
}

/// What `rustup update` did with a nightly that `rustup check` offered: rustup skips a nightly
/// that lacks a component the toolchain has (miri, say), tries up to 21 days back, and can stay
/// where it was with exit code 0. `rustup check` ignores components, so the row stays offered;
/// this says why. Reads rustup's "info: skipping nightly with missing component(s): a, b" and
/// its summary "<toolchain> unchanged - rustc <version>" or "updated - rustc <version> (from ...)".
fn held_note(name: &str, toolchain: &str, out: &[String]) -> Option<String> {
    // Plain text first: with RUSTUP_TERM_COLOR=always rustup colours the summary even in a pipe.
    let out: Vec<String> = out.iter().map(|l| crate::term::sanitize(l)).collect();
    let mut missing: Vec<&str> = Vec::new();
    for l in &out {
        if let Some((_, list)) = l.split_once("skipping nightly with missing component") {
            let list = list.trim_start_matches('s').trim_start_matches(':');
            for c in list.split(',').map(|c| c.trim()).filter(|c| !c.is_empty()) {
                if !missing.contains(&c) {
                    missing.push(c);
                }
            }
        }
    }
    let summary = out.iter().map(|l| l.trim()).find_map(|l| l.strip_prefix(toolchain)?.strip_prefix(' '))?;
    let version = |rest: &str| short_version(rest.split(" (from ").next().unwrap_or(rest).trim_start_matches("rustc "));
    let lacks = || format!("newer nightlies lack {}", missing.join(", "));
    if let Some(rest) = summary.strip_prefix("unchanged - ") {
        let v = version(rest);
        return Some(if missing.is_empty() {
            format!("{name} stays at {v}: rustup found nothing newer to install")
        } else {
            format!("{name} stays at {v}: {}", lacks())
        });
    }
    let rest = summary.strip_prefix("updated - ")?;
    (!missing.is_empty()).then(|| format!("{name} moved to {}, not the newest: {}", version(rest), lacks()))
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
        Ok(found(&tool::run_ok("rustup", &["check"], &[0, 100])?))
    }

    /// The toolchains first, then rustup: a toolchain update must not update rustup halfway.
    fn install(&self, c: &Check) -> Result<()> {
        // Checked again: a name from the check data becomes an argument.
        let (me, toolchains): (Vec<_>, Vec<_>) = outdated_where(c, plain_name).into_iter().partition(|t| t.1 == SELF);
        for (name, toolchain) in toolchains {
            step::step(&format!("rustup update {name}"), || {
                let out = tool::run("rustup", &["update", &toolchain, "--no-self-update"])?;
                if let Some(n) = held_note(&name, &toolchain, &out) {
                    step::note(n);
                }
                Ok(())
            })?;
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
    use crate::providers::outdated;

    fn lines(s: &str) -> Vec<String> {
        s.lines().map(str::to_string).collect()
    }

    #[test]
    fn a_nightly_rustup_kept_says_why() {
        // rustup's wording from its source (src/cli/common.rs, src/dist/mod.rs). Live, the info
        // lines on stderr and the summary on stdout arrive in either order.
        let tc = "nightly-x86_64-pc-windows-msvc";
        let held = lines(
            "\n  nightly-x86_64-pc-windows-msvc unchanged - rustc 1.101.0-nightly (c36f14571 2026-10-01)\n\n\
             info: syncing channel updates for 'nightly-x86_64-pc-windows-msvc'\n\
             info: skipping nightly with missing components: miri, rust-src\n\
             info: skipping nightly with missing component: miri\n",
        );
        assert_eq!(held_note("nightly", tc, &held).as_deref(), Some("nightly stays at 1.101.0-nightly 2026-10-01: newer nightlies lack miri, rust-src"));
        let moved = lines(
            "  nightly-x86_64-pc-windows-msvc updated - rustc 1.102.0-nightly (aaa 2026-12-15) (from rustc 1.101.0-nightly (c36f14571 2026-10-01))\n\
             info: skipping nightly with missing component: miri",
        );
        assert_eq!(held_note("nightly", tc, &moved).as_deref(), Some("nightly moved to 1.102.0-nightly 2026-12-15, not the newest: newer nightlies lack miri"));
        // An ordinary update says nothing more; an unchanged one without a skip says so plainly.
        let plain = lines("  nightly-x86_64-pc-windows-msvc updated - rustc 1.103.0-nightly (b 2026-12-20) (from rustc 1.101.0-nightly (c 2026-10-01))");
        assert_eq!(held_note("nightly", tc, &plain), None);
        let same = lines("  nightly-x86_64-pc-windows-msvc unchanged - rustc 1.101.0-nightly (c 2026-10-01)");
        assert_eq!(held_note("nightly", tc, &same).as_deref(), Some("nightly stays at 1.101.0-nightly 2026-10-01: rustup found nothing newer to install"));
        // Another toolchain's summary, or none, is not this one's.
        let other = lines("  stable-x86_64-pc-windows-msvc unchanged - rustc 1.100.1 (a 2026-11-25)\ninfo: skipping nightly with missing component: miri");
        assert_eq!(held_note("nightly", tc, &other), None);
        assert_eq!(held_note("nightly", tc, &[]), None);
        // Coloured (RUSTUP_TERM_COLOR=always), and a component name written twice that way.
        let coloured = lines(
            "  \u{1b}[1mnightly-x86_64-pc-windows-msvc unchanged\u{1b}[0m - rustc 1.101.0-nightly (c 2026-10-01)\n\
             \u{1b}[1minfo:\u{1b}[0m skipping nightly with missing component: \u{1b}[1mmiri\u{1b}[0m\n\
             info: skipping nightly with missing component: miri",
        );
        assert_eq!(held_note("nightly", tc, &coloured).as_deref(), Some("nightly stays at 1.101.0-nightly 2026-10-01: newer nightlies lack miri"));
    }

    #[test]
    fn check_lines_follow_rustups_word() {
        // Recorded from rustup 1.29.3, plus an up-to-date rustup line, the capitals of older
        // rustups, and noise.
        let l = parse_check(&lines(
            "stable-x86_64-pc-windows-msvc - up to date: 1.100.1 (20ddd0171 2026-11-25)\n\
             nightly-x86_64-pc-windows-msvc - update available: 1.101.0-nightly (c36f14571 2026-10-01) -> 1.103.0-nightly (47a8f579a 2026-12-20)\n\
             rustup - update available : 1.29.3 -> 1.29.4\n\
             rustup - up to date : 1.29.4\n\
             beta-x86_64-pc-windows-msvc - Update available : 1.99.0-beta.1 (abc 2026-11-01) -> 1.99.0-beta.2 (def 2026-11-08)\n\
             info: checking for updates\n\
             --evil - update available: 1 -> 2\n\
             odd - update available: 1\n",
        ));
        let names: Vec<_> = l.iter().map(|x| (x.name.as_str(), x.newer.is_some())).collect();
        assert_eq!(
            names,
            [
                ("stable-x86_64-pc-windows-msvc", false),
                ("nightly-x86_64-pc-windows-msvc", true),
                ("rustup", true),
                ("rustup", false),
                ("beta-x86_64-pc-windows-msvc", true)
            ]
        );
        assert_eq!(short_version(&l[1].have), "1.101.0-nightly 2026-10-01");
        assert_eq!(short_version(&l[0].have), "1.100.1");
        assert_eq!(short_version(l[2].newer.as_deref().unwrap()), "1.29.4");
        assert_eq!(short_name(&l[1].name), "nightly");
        assert_eq!(short_name("1.80.0-aarch64-pc-windows-msvc"), "1.80.0");
        let f = found(&lines(
            "nightly-x86_64-pc-windows-msvc - update available: 1.101.0-nightly (c 2026-10-01) -> 1.101.0-nightly (d 2026-10-08)\nrustup - up to date : 1.29.4",
        ));
        assert_eq!(f.installed.as_deref(), Some("1 toolchains"));
        assert_eq!(f.detail.as_deref(), Some("nightly 1.101.0-nightly 2026-10-01 → 1.101.0-nightly 2026-10-08"));
        assert_eq!(outdated(&Check { data: f.data, ..Default::default() }), [("nightly".to_string(), "nightly-x86_64-pc-windows-msvc".to_string())]);
        assert!(f.warning.is_none());
        // A wording this doesn't know: warned, not "all current" in silence.
        assert!(found(&lines("stable: all fine")).warning.is_some());
        let one = found(&lines(
            "stable-x86_64-pc-windows-msvc - up to date: 1.100.1 (20ddd0171 2026-11-25)\nnightly-x86_64-pc-windows-msvc - Cannot identify installed or update versions",
        ));
        assert_eq!(one.warning.as_deref(), Some("couldn't read: nightly-x86_64-pc-windows-msvc - Cannot identify installed or update versions"));
        assert!(found(&[]).warning.is_none());
    }
}
