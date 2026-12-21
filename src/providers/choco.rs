//! Every Chocolatey package, as one row.

use super::{Entry, Meta, Provider, outdated};
use crate::check::{Check, Found};
use crate::{step, sys, tool};
use anyhow::{Result, bail};

pub struct Choco {
    meta: Meta,
}

impl Choco {
    pub fn new(e: &Entry) -> Self {
        Choco { meta: e.meta(Some("Chocolatey's sources".into()), "choco upgrade <packages> -y, as administrator (UAC)") }
    }
}

/// One package `choco outdated -r` lists: "name|installed|available|pinned".
#[derive(Debug, PartialEq)]
struct Behind {
    name: String,
    have: String,
    latest: String,
}

/// The packages `choco outdated -r` says are behind. A pinned one is left out: `choco upgrade`
/// skips it too. A name that isn't a plain package id is left out, so no line can become an
/// option of `choco upgrade`.
fn parse_outdated(lines: &[String]) -> Vec<Behind> {
    lines
        .iter()
        .filter_map(|l| {
            let f: Vec<&str> = l.trim().split('|').collect();
            let [name, have, latest, pinned] = f[..] else { return None };
            let plain = !name.is_empty() && !name.starts_with('-') && name.chars().all(|c| c.is_ascii_alphanumeric() || "._-".contains(c));
            (plain && !pinned.eq_ignore_ascii_case("true") && have != latest).then(|| Behind { name: name.into(), have: have.into(), latest: latest.into() })
        })
        .collect()
}

/// Chocolatey's exit codes for a finished upgrade: 1641 and 3010 ask for a restart.
const UPGRADE_OK: [i32; 3] = [0, 1641, 3010];

impl Provider for Choco {
    fn meta(&self) -> &Meta {
        &self.meta
    }

    fn check(&self) -> Result<Found> {
        if tool::which("choco").is_none() {
            return Ok(Found::default());
        }
        // Exit code 2 says some are outdated, when the enhanced exit codes are on (the default).
        let behind = parse_outdated(&tool::run_ok("choco", &["outdated", "-r", "--ignore-unfound"], &[0, 2])?);
        // A folder for each installed package: `choco list` lists the online feed before
        // Chocolatey 2.
        let root = std::env::var_os("ChocolateyInstall").map(std::path::PathBuf::from).unwrap_or_else(|| r"C:\ProgramData\chocolatey".into());
        let count = std::fs::read_dir(root.join("lib")).map(|d| d.flatten().filter(|e| e.path().is_dir()).count()).unwrap_or(0);
        Ok(Found {
            detail: Some(behind.iter().map(|b| format!("{} {} → {}", b.name, b.have, b.latest)).collect::<Vec<_>>().join(", ")),
            data: serde_json::json!({ "outdated": behind.iter().map(|b| serde_json::json!({ "name": b.name, "install": b.name })).collect::<Vec<_>>() }),
            ..Found::counted(format!("{count} packages"), behind.len())
        })
    }

    /// One `choco upgrade` for every package: choco needs administrator rights, so one UAC
    /// prompt and not one for each.
    fn install(&self, c: &Check) -> Result<()> {
        let names: Vec<String> = outdated(c).into_iter().map(|t| t.0).collect();
        if names.is_empty() {
            return Ok(());
        }
        let mut args = vec!["upgrade".to_string()];
        args.extend(names.iter().cloned());
        args.extend(["-y", "--no-progress"].map(String::from));
        step::step(&format!("choco upgrade {}", names.join(" ")), || {
            let code = if sys::is_elevated() {
                let a: Vec<&str> = args.iter().map(String::as_str).collect();
                tool::run_code("choco", &a)?.0
            } else {
                let choco = tool::which("choco").ok_or_else(|| anyhow::anyhow!("choco isn't installed (not found on PATH)"))?;
                sys::run_elevated(&choco, &args.join(" "))?
            };
            if !UPGRADE_OK.contains(&code) {
                bail!("choco upgrade ended with code {code}");
            }
            if code != 0 {
                step::note("restart Windows to finish");
            }
            Ok(())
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
    fn outdated_lists_unpinned_packages_with_plain_names() {
        // The documented `choco outdated -r` shape; choco isn't installed on the PC that wrote this.
        let l = lines("git|2.44.0|2.47.1|false\n7zip|23.1.0|24.9.0|true\nnodejs|22.1.0|22.1.0|false\n-x|1|2|false\nChocolatey v2.4.1\nbad line\n");
        assert_eq!(parse_outdated(&l), [Behind { name: "git".into(), have: "2.44.0".into(), latest: "2.47.1".into() }]);
    }
}
