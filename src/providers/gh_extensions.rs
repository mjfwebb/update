//! GitHub CLI extensions, as one row.

use super::{Behind, Entry, Meta, Provider, behind_set, plain_name, upgrade_each};
use crate::check::{Check, Found};
use crate::tool;
use anyhow::{Result, bail};

pub struct GhExtensions {
    meta: Meta,
}

impl GhExtensions {
    pub fn new(e: &Entry) -> Self {
        GhExtensions {
            meta: e.meta(
                Some("each extension's GitHub repo, as `gh extension upgrade --dry-run` asks it".into()),
                "gh extension upgrade <extension>, for each newer extension",
            ),
        }
    }
}

/// The extensions in `gh extension list`: "gh dash\tdlvhdr/gh-dash\tv4.0.0" is (dash, v4.0.0).
/// A script extension's version is a commit.
fn listed(lines: &[String]) -> Vec<(String, String)> {
    lines
        .iter()
        .filter_map(|l| {
            let mut cols = l.split('\t');
            let name = cols.next()?.trim().strip_prefix("gh ")?;
            let _repo = cols.next()?;
            Some((name.to_string(), cols.next().unwrap_or("").trim().to_string()))
        })
        .collect()
}

/// What `gh extension upgrade --all --dry-run` says about each extension, one "[name]: ..." line
/// each: "would have upgraded from v4.0.0 to v4.28.0", "already up to date", "pinned extensions
/// can not be upgraded" or "local extensions can not be upgraded". Returns the outdated and the
/// lines it couldn't read, such as an extension's error.
fn parse_dry_run(lines: &[String]) -> (Vec<Behind>, Vec<String>) {
    static RE: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| regex::Regex::new(r"^\[([^\]]+)\]: (.*)$").unwrap());
    static MOVE: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| regex::Regex::new(r"^would have upgraded from (\S+) to (\S+)$").unwrap());
    let mut old = Vec::new();
    let mut unread = Vec::new();
    for l in lines.iter().map(|l| crate::term::sanitize(l)) {
        let Some(c) = RE.captures(l.trim()) else { continue };
        let (name, said) = (&c[1], c[2].trim());
        if said == "already up to date" || said.ends_with("extensions can not be upgraded") {
            continue;
        }
        match MOVE.captures(said) {
            Some(m) if plain_name(name) => old.push(Behind { name: name.into(), have: m[1].into(), latest: m[2].into(), install: name.into() }),
            _ => unread.push(l.trim().to_string()),
        }
    }
    (old, unread)
}

/// Why the dry run's "already up to date" may not be true: gh says it for an extension whose
/// latest release it couldn't look up (no network, GitHub's API limit used up), and exits 0.
/// `api` is `gh api rate_limit`, None when that failed; each extension may cost one request.
fn api_gap(api: Option<&serde_json::Value>, count: usize) -> Option<String> {
    let Some(api) = api else {
        return Some("gh couldn't reach GitHub's API, so an extension it calls current may not be".into());
    };
    let left = api["resources"]["core"]["remaining"].as_u64()?;
    (left < count as u64).then(|| format!("GitHub's API has {left} requests left for {count} extensions, so one gh calls current may not be"))
}

/// The row from the extension count, `gh api rate_limit` (None when it failed) and the dry run.
fn read_check(count: usize, api: Option<&serde_json::Value>, code: i32, out: &[String]) -> Result<Found> {
    let (old, unread) = parse_dry_run(out);
    if code != 0 && old.is_empty() && unread.is_empty() {
        bail!("gh extension upgrade --dry-run exited with code {code}");
    }
    let mut warnings: Vec<String> = unread.iter().map(|l| format!("couldn't read: {l}")).collect();
    warnings.extend(api_gap(api, count));
    let warning = (!warnings.is_empty()).then(|| warnings.join("; "));
    Ok(Found { warning, ..behind_set(format!("{count} extensions"), &old) })
}

impl Provider for GhExtensions {
    fn meta(&self) -> &Meta {
        &self.meta
    }

    fn check(&self) -> Result<Found> {
        if tool::which("gh").is_none() {
            return Ok(Found::default());
        }
        let count = listed(&tool::run_stdout("gh", &["extension", "list"], &[0])?).len();
        if count == 0 {
            return Ok(behind_set("0 extensions".into(), &[]));
        }
        // Asked before the dry run, which spends the requests it counts.
        let api = tool::run_stdout("gh", &["api", "rate_limit"], &[0]).ok().and_then(|l| serde_json::from_str(&l.join("\n")).ok());
        // stdout and stderr both: an extension that fails says so in a "[name]: ..." line.
        let (code, out) = tool::run_code("gh", &["extension", "upgrade", "--all", "--dry-run"])?;
        read_check(count, api.as_ref(), code, &out)
    }

    fn install(&self, c: &Check) -> Result<()> {
        upgrade_each(c, "gh", &["extension", "upgrade"], plain_name, |name| {
            listed(&tool::run_stdout("gh", &["extension", "list"], &[0]).ok()?).into_iter().find(|e| e.0 == name).map(|e| e.1)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lines(s: &str) -> Vec<String> {
        s.lines().map(str::to_string).collect()
    }

    #[test]
    fn gh_offers_what_its_dry_run_would_upgrade() {
        // Recorded from gh 2.108.0: the list, and a dry run with gh-dash at v4.0.0, a pinned
        // extension, and one already current; plus an error line, an odd name and noise.
        assert_eq!(
            listed(&lines("gh dash\tdlvhdr/gh-dash\tv4.0.0\ngh actions-lock\tgithub/gh-actions-lock\tv0.4.1\nno tabs here\n")),
            [("dash".to_string(), "v4.0.0".to_string()), ("actions-lock".into(), "v0.4.1".into())]
        );
        let (old, unread) = parse_dry_run(&lines(
            "[dash]: would have upgraded from v4.0.0 to v4.28.0\n\
             [actions-lock]: pinned extensions can not be upgraded\n\
             [other]: already up to date\n\
             [mine]: local extensions can not be upgraded\n\
             [broken]: could not check for binary extension upgrade: HTTP 404\n\
             [--evil]: would have upgraded from 1 to 2\n\
             some note without a name\n",
        ));
        let got: Vec<_> = old.iter().map(|b| (b.name.as_str(), b.have.as_str(), b.latest.as_str(), b.install.as_str())).collect();
        assert_eq!(got, [("dash", "v4.0.0", "v4.28.0", "dash")]);
        assert_eq!(unread, ["[broken]: could not check for binary extension upgrade: HTTP 404", "[--evil]: would have upgraded from 1 to 2"]);
        // `gh api rate_limit`, as gh 2.108.0 prints it.
        let api = |left: u64| serde_json::json!({"resources": {"core": {"limit": 5000, "remaining": left, "reset": 1797892181, "used": 5}}});
        assert_eq!(api_gap(Some(&api(4995)), 2), None);
        assert_eq!(api_gap(Some(&api(2)), 2), None);
        assert!(api_gap(Some(&api(1)), 2).unwrap().contains("1 requests left for 2 extensions"));
        assert!(api_gap(None, 2).unwrap().contains("couldn't reach"));
        // Offline, gh says "already up to date" and exits 0; the row warns.
        let offline = read_check(1, None, 0, &lines("[dash]: already up to date")).unwrap();
        assert!(offline.warning.unwrap().contains("couldn't reach"));
        let fine = read_check(2, Some(&api(4995)), 0, &lines("[dash]: would have upgraded from v4.0.0 to v4.28.0\n[other]: already up to date")).unwrap();
        assert_eq!(fine.warning, None);
        let both = read_check(2, Some(&api(0)), 0, &lines("[a]: error one\n[b]: error two")).unwrap().warning.unwrap();
        assert!(both.contains("[a]: error one") && both.contains("[b]: error two") && both.contains("0 requests left"), "{both}");
        assert!(read_check(1, None, 1, &[]).is_err());
        // Coloured output reads the same.
        let (old, _) = parse_dry_run(&lines("\u{1b}[0;32m[dash]: would have upgraded from v4.0.0 to v4.28.0\u{1b}[0m"));
        assert_eq!(old.len(), 1);
    }
}
