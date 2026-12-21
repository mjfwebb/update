//! Tools installed with `cargo install` and `go install`, one row for each kind.

use super::{Entry, Meta, Provider, outdated, plain_name, tool_set};
use crate::check::{Check, Found};
use crate::{step, sys, tool};
use anyhow::{Result, bail};
use std::sync::mpsc;
use std::time::Duration;

pub struct Cargo {
    meta: Meta,
}

impl Cargo {
    pub fn new(e: &Entry) -> Self {
        Cargo {
            meta: e.meta(
                Some("crates.io, newest stable version of each".into()),
                "cargo binstall: the prebuilt binary when the crate publishes one, else it compiles (cargo-binstall itself is compiled once first)",
            ),
        }
    }
}

/// The crates.io tools in `cargo install --list`: "hyperfine v2.0.0:" is one; "tare v0.3.0
/// (E:\...):" is a path install, so it is skipped.
pub fn parse_cargo_list(lines: &[String]) -> Vec<(String, String)> {
    let re = regex::Regex::new(r"^(\S+) v(\S+):$").unwrap();
    lines.iter().filter_map(|l| re.captures(l.trim_end()).map(|c| (c[1].to_string(), c[2].to_string()))).collect()
}

impl Provider for Cargo {
    fn meta(&self) -> &Meta {
        &self.meta
    }

    fn check(&self) -> Result<Found> {
        if tool::which("cargo").is_none() {
            return Ok(Found::default());
        }
        let found = parse_cargo_list(&tool::run("cargo", &["install", "--list"])?);
        // All crates.io lookups at once.
        let tools = std::thread::scope(|s| {
            let hs: Vec<_> = found
                .iter()
                .map(|(name, have)| {
                    s.spawn(move || {
                        let latest = tool::get_json(&format!("https://crates.io/api/v1/crates/{name}"))
                            .ok()
                            .and_then(|j| j["crate"]["max_stable_version"].as_str().map(str::to_string));
                        (name.clone(), have.clone(), latest, name.clone())
                    })
                })
                .collect();
            hs.into_iter().map(|h| h.join().unwrap()).collect::<Vec<_>>()
        });
        Ok(tool_set(&tools))
    }

    fn install(&self, c: &Check) -> Result<()> {
        // Cargo draws its "Building [===>  ] 12/47" bar only on a terminal unless told to; the
        // step's line turns that bar into the overall progress.
        let cargo = |args: &[&str]| -> Result<()> {
            let mut cmd = tool::command("cargo")?;
            cmd.args(args).env("CARGO_TERM_PROGRESS_WHEN", "always").env("CARGO_TERM_PROGRESS_WIDTH", "100");
            let (code, out) = tool::run_command(cmd)?;
            if code != 0 {
                return Err(tool::ToolError { exe: "cargo".into(), code, output: out }.into());
            }
            Ok(())
        };
        // cargo binstall downloads the release binary a crate publishes (seconds, where compiling
        // dioxus-cli took over 5 minutes), and compiles only when there is none. It is compiled
        // from crates.io once; after that it updates itself like any tool here.
        if tool::which("cargo-binstall").is_none() {
            step::step("cargo install cargo-binstall (once, so the tools can be downloaded prebuilt)", || cargo(&["install", "--locked", "cargo-binstall"]))?;
        }
        // Checked again: a name from the check data becomes an argument.
        for (name, install) in outdated(c).into_iter().filter(|t| plain_name(&t.1)) {
            step::step(&format!("cargo binstall {name}"), || cargo(&["binstall", "--no-confirm", "--locked", &install]))?;
        }
        Ok(())
    }
}

pub struct Go {
    meta: Meta,
}

impl Go {
    pub fn new(e: &Entry) -> Self {
        Go { meta: e.meta(Some("Go module proxy, @latest of each module".into()), "go install <package>@latest, 4 tools at a time") }
    }
}

/// The package path and module (path, version) of a Go binary, from `go version -m`.
pub fn parse_go_version(lines: &[String]) -> Option<(String, String, String)> {
    let path = lines.iter().find_map(|l| l.trim().strip_prefix("path\t").or_else(|| l.trim().strip_prefix("path ")).map(|p| p.trim().to_string()))?;
    let m = lines.iter().find_map(|l| {
        let t = l.trim();
        t.starts_with("mod").then(|| t.split_whitespace().skip(1).map(str::to_string).collect::<Vec<_>>())
    })?;
    if m.len() < 2 {
        return None;
    }
    Some((path, m[0].clone(), m[1].clone()))
}

fn go_latest(module: &str) -> Option<String> {
    // A module can be merged into its parent (golang.org/x/website/tour became part of
    // golang.org/x/website), so when it has no latest version the parents are tried; the package
    // path stays the same, so `go install <package>@latest` still works.
    let mut m = module.to_string();
    while m.contains('/') {
        // `go list -m` must not run inside someone's module, or it answers for that module.
        let mut c = tool::command("go").ok()?;
        c.args(["list", "-m", "-f", "{{.Version}}", &format!("{m}@latest")]).current_dir(sys::temp());
        if let Ok((0, out)) = tool::capture(c)
            && let Some(v) = out.iter().rev().find(|l| !l.trim().is_empty())
        {
            return Some(v.trim().to_string());
        }
        m = m.rsplit_once('/').unwrap().0.to_string();
    }
    None
}

impl Provider for Go {
    fn meta(&self) -> &Meta {
        &self.meta
    }

    fn check(&self) -> Result<Found> {
        let bin = sys::home().join(r"go\bin");
        if tool::which("go").is_none() || !bin.is_dir() {
            return Ok(Found::default());
        }
        let mut exes: Vec<_> =
            std::fs::read_dir(&bin)?.flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|e| e.eq_ignore_ascii_case("exe"))).collect();
        exes.sort();
        // All tools at once: one after another took about 3 s.
        let tools = std::thread::scope(|s| {
            let hs: Vec<_> = exes
                .iter()
                .map(|exe| {
                    tool::spawn_scoped(s, move || {
                        let out = tool::run("go", &["version", "-m", &exe.to_string_lossy()]).ok()?;
                        let (pkg, module, ver) = parse_go_version(&out)?;
                        if ver == "(devel)" {
                            return None;
                        }
                        let name = exe.file_stem().unwrap().to_string_lossy().into_owned();
                        Some((name, ver, go_latest(&module), format!("{pkg}@latest")))
                    })
                })
                .collect();
            hs.into_iter().filter_map(|h| h.join().ok().flatten()).collect::<Vec<_>>()
        });
        Ok(tool_set(&tools))
    }

    /// Four builds at a time: one after another took minutes, and go shares its build and module
    /// caches safely between processes. A tool that fails doesn't stop the others.
    fn install(&self, c: &Check) -> Result<()> {
        // Checked again: a package path from the check data becomes an argument.
        let tools: Vec<(String, String)> = outdated(c).into_iter().filter(|t| !t.1.is_empty() && !t.1.starts_with('-')).collect();
        let n = tools.len();
        step::step(&format!("go install {n} tools, 4 at a time"), || {
            let (tx, rx) = mpsc::channel::<(String, Result<(i32, Vec<String>)>)>();
            let mut queue = tools.clone().into_iter();
            let mut running: Vec<String> = Vec::new();
            let mut failed = Vec::new();
            let mut done = 0;
            let start = |name: String, pkg: String, tx: mpsc::Sender<_>| {
                std::thread::spawn(move || {
                    let r = tool::command("go").and_then(|mut c| {
                        c.args(["install", &pkg]);
                        tool::capture(c)
                    });
                    let _ = tx.send((name, r));
                });
            };
            loop {
                while running.len() < 4 {
                    let Some((name, pkg)) = queue.next() else { break };
                    running.push(name.clone());
                    start(name, pkg, tx.clone());
                }
                if running.is_empty() {
                    break;
                }
                step::counts(done, n as u64, None);
                step::show(&format!("building {}", running.join(", ")));
                if let Ok((name, r)) = rx.recv_timeout(Duration::from_millis(200)) {
                    running.retain(|x| x != &name);
                    done += 1;
                    match r {
                        Ok((0, _)) => {}
                        Ok((_, out)) => failed.push(format!("{name} ({})", out.iter().rev().find(|l| !l.trim().is_empty()).map(|l| l.trim()).unwrap_or(""))),
                        Err(e) => failed.push(format!("{name} ({})", step::reason(&e))),
                    }
                }
            }
            step::counts(n as u64, n as u64, None);
            if !failed.is_empty() {
                bail!("{} of {n} failed: {}", failed.len(), failed.join("; "));
            }
            step::note(tools.iter().map(|t| t.0.as_str()).collect::<Vec<_>>().join(", "));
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
    fn cargo_list_skips_path_installs() {
        let l = lines("hyperfine v2.0.0:\n    hyperfine.exe\ntare v0.3.0 (E:\\tare):\n    tare.exe\n");
        assert_eq!(parse_cargo_list(&l), [("hyperfine".to_string(), "2.0.0".to_string())]);
    }

    #[test]
    fn go_version_gives_package_and_module() {
        let l = lines("C:\\go\\bin\\x.exe: go1.25\n\tpath\tgolang.org/x/tools/cmd/stringer\n\tmod\tgolang.org/x/tools\tv0.30.0\th1:abc=\n\tdep\tx\tv1\n");
        assert_eq!(parse_go_version(&l).unwrap(), ("golang.org/x/tools/cmd/stringer".into(), "golang.org/x/tools".into(), "v0.30.0".into()));
    }
}
