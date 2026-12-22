//! Every Chocolatey package, as one row.

use super::{Behind, Entry, Meta, Provider, behind_set, outdated_where, plain_name};
use crate::check::{Check, Found};
use crate::{step, sys, tool};
use anyhow::{Result, bail};

pub struct Choco {
    meta: Meta,
}

impl Choco {
    pub fn new(e: &Entry) -> Self {
        Choco { meta: e.meta(Some("Chocolatey's sources".into()), "choco upgrade <packages> -y") }
    }
}

/// The packages `choco outdated -r` says are behind, from its "name|installed|available|pinned"
/// lines. A pinned one is left out: `choco upgrade` skips it too.
pub(super) fn parse_outdated(lines: &[String]) -> Vec<Behind> {
    lines
        .iter()
        .filter_map(|l| {
            let f: Vec<&str> = l.trim().split('|').collect();
            let [name, have, latest, pinned] = f[..] else { return None };
            (plain_name(name) && !pinned.eq_ignore_ascii_case("true") && have != latest).then(|| Behind {
                name: name.into(),
                have: have.into(),
                latest: latest.into(),
                install: name.into(),
            })
        })
        .collect()
}

/// Chocolatey's exit codes for a finished upgrade: 1641 and 3010 ask for a restart, and 2 (with
/// enhanced exit codes on) says there was nothing left to upgrade.
const UPGRADE_OK: [i32; 4] = [0, 2, 1641, 3010];

/// choco warns and goes on when a source can't be reached, and with `--ignore-unfound` it then
/// lists nothing, the same as when every package is current.
fn unreachable(out: &[String]) -> Option<String> {
    out.iter().any(|l| l.contains("Unable to connect to source")).then(|| "couldn't reach a Chocolatey source, so a newer version may be missing".to_string())
}

/// What a failed upgrade says. update never asks for admin rights for choco: the admin run would
/// still read a user's ChocolateyInstall and could start from a folder a user can write.
fn upgrade_failed(code: i32, elevated: bool) -> String {
    let fix = if elevated { "" } else { ": a Chocolatey installed for the whole machine needs admin rights, so run update as administrator" };
    format!("choco upgrade ended with code {code}{fix}")
}

impl Provider for Choco {
    fn meta(&self) -> &Meta {
        &self.meta
    }

    fn check(&self) -> Result<Found> {
        if tool::which("choco").is_none() {
            return Ok(Found::default());
        }
        // Exit code 2 says some are outdated, when the enhanced exit codes feature is on.
        let out = tool::run_ok("choco", &["outdated", "-r", "--ignore-unfound"], &[0, 2])?;
        let behind = parse_outdated(&out);
        // A folder for each installed package: `choco list` lists the online feed before
        // Chocolatey 2.
        let root = std::env::var_os("ChocolateyInstall").map(std::path::PathBuf::from).unwrap_or_else(|| r"C:\ProgramData\chocolatey".into());
        let count = std::fs::read_dir(root.join("lib")).map(|d| d.flatten().filter(|e| e.path().is_dir()).count()).unwrap_or(0);
        Ok(Found { warning: unreachable(&out), ..behind_set(format!("{count} packages"), &behind) })
    }

    /// One `choco upgrade` for every package, at this process's own level.
    fn install(&self, c: &Check) -> Result<()> {
        // Checked again: the names go on choco's command line.
        let names: Vec<String> = outdated_where(c, plain_name).into_iter().map(|t| t.1).collect();
        if names.is_empty() {
            return Ok(());
        }
        let mut args = vec!["upgrade"];
        args.extend(names.iter().map(String::as_str));
        args.extend(["-y", "--no-progress"]);
        step::step(&format!("choco upgrade {}", names.join(" ")), || {
            let code = tool::run_code("choco", &args)?.0;
            if !UPGRADE_OK.contains(&code) {
                bail!(upgrade_failed(code, sys::is_elevated()));
            }
            if code == 1641 || code == 3010 {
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
        assert_eq!(parse_outdated(&l), [Behind { name: "git".into(), have: "2.44.0".into(), latest: "2.47.1".into(), install: "git".into() }]);
    }

    #[test]
    fn a_source_choco_couldnt_reach_gives_a_warning() {
        // The text of choco's own message; choco isn't installed on the PC that wrote this.
        assert_eq!(unreachable(&lines("git|2.44.0|2.47.1|false\n")), None);
        assert!(unreachable(&lines("Unable to connect to source 'https://community.chocolatey.org/api/v2/':\n")).is_some());
    }

    #[test]
    fn a_failure_without_admin_rights_says_how_to_get_them() {
        assert_eq!(upgrade_failed(1, true), "choco upgrade ended with code 1");
        assert!(upgrade_failed(1, false).ends_with("run update as administrator"));
    }
}
