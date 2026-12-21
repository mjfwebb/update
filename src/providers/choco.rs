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
        Choco { meta: e.meta(Some("Chocolatey's sources".into()), "choco upgrade <packages> -y, as administrator (UAC)") }
    }
}

/// The packages `choco outdated -r` says are behind, from its "name|installed|available|pinned"
/// lines. A pinned one is left out: `choco upgrade` skips it too.
fn parse_outdated(lines: &[String]) -> Vec<Behind> {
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

/// The choco.exe to run as administrator: the one in the machine's Chocolatey folder, from the
/// machine-wide ChocolateyInstall that only an administrator can set. Never the first choco on
/// PATH: a choco.cmd in a folder the user can write must not get the admin prompt.
fn admin_choco() -> Result<std::path::PathBuf> {
    choco_in(sys::reg_value(r"HKLM\SYSTEM\CurrentControlSet\Control\Session Manager\Environment\ChocolateyInstall"))
}

/// choco.exe in the machine's Chocolatey folder `machine_root`. With no such value there is no
/// fallback: a user can make C:\ProgramData\chocolatey, and a Chocolatey installed without admin
/// rights doesn't need them to upgrade.
fn choco_in(machine_root: Option<String>) -> Result<std::path::PathBuf> {
    let Some(root) = machine_root.map(std::path::PathBuf::from) else {
        bail!("Chocolatey isn't installed for the whole machine (no ChocolateyInstall in the machine's environment), so it isn't run as administrator");
    };
    let exe = root.join("choco.exe");
    if !exe.is_absolute() || !exe.is_file() {
        bail!("no choco.exe in {}, so it isn't run as administrator", root.display());
    }
    Ok(exe)
}

/// Chocolatey's exit codes for a finished upgrade: 1641 and 3010 ask for a restart, and 2 (with
/// enhanced exit codes on) says there was nothing left to upgrade.
const UPGRADE_OK: [i32; 4] = [0, 2, 1641, 3010];

impl Provider for Choco {
    fn meta(&self) -> &Meta {
        &self.meta
    }

    fn check(&self) -> Result<Found> {
        if tool::which("choco").is_none() {
            return Ok(Found::default());
        }
        // Exit code 2 says some are outdated, when the enhanced exit codes feature is on.
        let behind = parse_outdated(&tool::run_ok("choco", &["outdated", "-r", "--ignore-unfound"], &[0, 2])?);
        // A folder for each installed package: `choco list` lists the online feed before
        // Chocolatey 2.
        let root = std::env::var_os("ChocolateyInstall").map(std::path::PathBuf::from).unwrap_or_else(|| r"C:\ProgramData\chocolatey".into());
        let count = std::fs::read_dir(root.join("lib")).map(|d| d.flatten().filter(|e| e.path().is_dir()).count()).unwrap_or(0);
        Ok(behind_set(format!("{count} packages"), &behind))
    }

    /// One `choco upgrade` for every package: choco needs administrator rights, so one UAC
    /// prompt and not one for each.
    fn install(&self, c: &Check) -> Result<()> {
        // Checked again: the names go into an elevated command line.
        let names: Vec<String> = outdated_where(c, plain_name).into_iter().map(|t| t.1).collect();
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
                sys::run_elevated(&admin_choco()?, &args.join(" "))?
            };
            if !UPGRADE_OK.contains(&code) {
                bail!("choco upgrade ended with code {code}");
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
    fn only_the_machines_choco_exe_is_run_as_administrator() {
        let dir = std::env::temp_dir().join(format!("update-choco-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let root = dir.to_string_lossy().into_owned();
        // No choco.exe there (a choco.cmd doesn't count), or a relative root: refused.
        std::fs::write(dir.join("choco.cmd"), "").unwrap();
        assert!(choco_in(Some(root.clone())).is_err());
        assert!(choco_in(Some("chocolatey".into())).is_err());
        // No machine value: no fallback to a folder a user could have made.
        assert!(choco_in(None).unwrap_err().to_string().contains("isn't installed for the whole machine"));
        std::fs::write(dir.join("choco.exe"), "").unwrap();
        assert_eq!(choco_in(Some(root)).unwrap(), dir.join("choco.exe"));
        std::fs::remove_dir_all(dir).unwrap();
    }
}
