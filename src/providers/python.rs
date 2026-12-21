//! Python tools installed with pipx and with `uv tool`, one row for each kind.

use super::{Entry, Meta, Provider, outdated, tool_set};
use crate::check::{Check, Found};
use crate::{step, tool};
use anyhow::{Context, Result};

/// A plain package name, so nothing a tool list says can become an option of the upgrade.
fn plain(name: &str) -> bool {
    !name.is_empty() && !name.starts_with('-') && name.chars().all(|c| c.is_ascii_alphanumeric() || "._-".contains(c))
}

/// Upgrades each outdated tool in a step of its own; a tool that fails stops the rest, as for
/// cargo-tools.
fn upgrade_each(c: &Check, exe: &str, verb: &[&str]) -> Result<()> {
    for (name, install) in outdated(c) {
        let mut args = verb.to_vec();
        args.push(&install);
        step::step(&format!("{exe} {}", args.join(" ")), || tool::run(exe, &args).map(|_| step::note(format!("{name} upgraded"))))?;
    }
    Ok(())
}

pub struct Pipx {
    meta: Meta,
}

impl Pipx {
    pub fn new(e: &Entry) -> Self {
        Pipx { meta: e.meta(Some("PyPI, newest version of each".into()), "pipx upgrade <package>, for each newer tool") }
    }
}

/// A package name as PyPI compares them: `Jupyter_Core` and `jupyter-core` are one package.
fn pep503(name: &str) -> String {
    regex::Regex::new(r"[-_.]+").unwrap().replace_all(&name.to_lowercase(), "-").into_owned()
}

/// The tools in `pipx list --json`: (package, installed version, held). A tool is held when it
/// was pinned, or installed from a version spec, a URL or a folder: `pipx upgrade` keeps it
/// where it is, so it is never offered.
fn parse_pipx(v: &serde_json::Value) -> Vec<(String, String, bool)> {
    let Some(venvs) = v["venvs"].as_object() else { return vec![] };
    venvs
        .values()
        .filter_map(|venv| {
            let m = &venv["metadata"]["main_package"];
            let (package, version) = (m["package"].as_str()?, m["package_version"].as_str()?);
            let held = m["pinned"].as_bool() == Some(true) || m["package_or_url"].as_str().is_some_and(|p| pep503(p) != pep503(package));
            plain(package).then(|| (package.to_string(), version.to_string(), held))
        })
        .collect()
}

impl Provider for Pipx {
    fn meta(&self) -> &Meta {
        &self.meta
    }

    fn check(&self) -> Result<Found> {
        if tool::which("pipx").is_none() {
            return Ok(Found::default());
        }
        let list: serde_json::Value = serde_json::from_str(&tool::run("pipx", &["list", "--json"])?.join("\n")).context("pipx printed no JSON")?;
        let found = parse_pipx(&list);
        // All PyPI lookups at once; a held tool counts as current.
        let tools = std::thread::scope(|s| {
            let hs: Vec<_> = found
                .iter()
                .map(|(name, have, held)| {
                    tool::spawn_scoped(s, move || {
                        let latest = if *held {
                            Some(have.clone())
                        } else {
                            tool::get_json(&format!("https://pypi.org/pypi/{name}/json")).ok().and_then(|j| j["info"]["version"].as_str().map(str::to_string))
                        };
                        (name.clone(), have.clone(), latest, name.clone())
                    })
                })
                .collect();
            hs.into_iter().filter_map(|h| h.join().ok()).collect::<Vec<_>>()
        });
        Ok(tool_set(&tools))
    }

    fn install(&self, c: &Check) -> Result<()> {
        upgrade_each(c, "pipx", &["upgrade"])
    }
}

pub struct Uv {
    meta: Meta,
}

impl Uv {
    pub fn new(e: &Entry) -> Self {
        Uv { meta: e.meta(Some("uv's package indexes, newest version of each".into()), "uv tool upgrade <tool>, for each newer tool") }
    }
}

/// A tool line of `uv tool list --show-version-specifiers`, with `--outdated` or without:
/// "ruff v0.6.0 [required: ==0.6.0] [latest: 0.17.8]". The lines under it, "- ruff", are the
/// tool's programs.
struct UvLine {
    name: String,
    have: String,
    required: bool,
    latest: Option<String>,
}

fn parse_uv(lines: &[String]) -> Vec<UvLine> {
    let re = regex::Regex::new(r"^(\S+) v(\S+)((?: \[[a-z]+: [^\]]*\])*)$").unwrap();
    let tag = regex::Regex::new(r"\[([a-z]+): ([^\]]*)\]").unwrap();
    lines
        .iter()
        .filter_map(|l| {
            let c = re.captures(l.trim_end())?;
            let tags: Vec<(String, String)> = tag.captures_iter(&c[3]).map(|t| (t[1].to_string(), t[2].to_string())).collect();
            plain(&c[1]).then(|| UvLine {
                name: c[1].to_string(),
                have: c[2].to_string(),
                required: tags.iter().any(|t| t.0 == "required"),
                latest: tags.into_iter().find(|t| t.0 == "latest").map(|t| t.1),
            })
        })
        .collect()
}

/// Every tool with its latest version: the one `--outdated` named, else the installed one. A
/// tool installed from a version spec counts as current: `uv tool upgrade` keeps it inside the
/// spec, though `--outdated` names the newest anyway.
fn uv_tools(all: &[UvLine], behind: &[UvLine]) -> Vec<(String, String, Option<String>, String)> {
    all.iter()
        .map(|t| {
            let newer = behind.iter().find(|b| b.name == t.name && !b.required && !t.required).and_then(|b| b.latest.clone());
            (t.name.clone(), t.have.clone(), Some(newer.unwrap_or_else(|| t.have.clone())), t.name.clone())
        })
        .collect()
}

impl Provider for Uv {
    fn meta(&self) -> &Meta {
        &self.meta
    }

    fn check(&self) -> Result<Found> {
        if tool::which("uv").is_none() {
            return Ok(Found::default());
        }
        let all = parse_uv(&tool::run("uv", &["tool", "list", "--show-version-specifiers"])?);
        if all.is_empty() {
            return Ok(Found::default());
        }
        let behind = parse_uv(&tool::run("uv", &["tool", "list", "--outdated", "--show-version-specifiers"])?);
        Ok(tool_set(&uv_tools(&all, &behind)))
    }

    fn install(&self, c: &Check) -> Result<()> {
        upgrade_each(c, "uv", &["tool", "upgrade"])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lines(s: &str) -> Vec<String> {
        s.lines().map(str::to_string).collect()
    }

    #[test]
    fn pipx_holds_pinned_and_spec_installs() {
        // Trimmed from `pipx list --json` (pipx 1.22.0), with ruff installed as ruff==0.6.0.
        let v = serde_json::json!({ "pipx_spec_version": "0.1", "venvs": {
            "ruff": { "metadata": { "main_package": { "package": "ruff", "package_or_url": "ruff==0.6.0", "package_version": "0.6.0", "pinned": false } } },
            "pycowsay": { "metadata": { "main_package": { "package": "pycowsay", "package_or_url": "PyCowSay", "package_version": "0.0.0.2", "pinned": false } } },
            "jupyter-core": { "metadata": { "main_package": { "package": "jupyter-core", "package_or_url": "jupyter_core", "package_version": "5.0", "pinned": false } } },
            "black": { "metadata": { "main_package": { "package": "black", "package_or_url": "black", "package_version": "24.1.0", "pinned": true } } },
            "evil": { "metadata": { "main_package": { "package": "--index-url=x", "package_or_url": "x", "package_version": "1" } } },
        }});
        let mut got = parse_pipx(&v);
        got.sort();
        assert_eq!(
            got,
            [
                ("black".into(), "24.1.0".into(), true),
                ("jupyter-core".into(), "5.0".into(), false),
                ("pycowsay".into(), "0.0.0.2".into(), false),
                ("ruff".into(), "0.6.0".into(), true)
            ]
        );
    }

    #[test]
    fn uv_offers_only_tools_outside_a_version_spec() {
        // Recorded from uv 0.14.0: the whole list, then the --outdated one.
        let all =
            parse_uv(&lines("httpie v3.2.4\n- http\n- httpie\n- https\npipx v1.6.0\n- pipx\nruff v0.6.0 [required: ==0.6.0]\n- ruff\nwarning: something\n"));
        let behind = parse_uv(&lines("pipx v1.6.0 [latest: 1.22.0]\n- pipx\nruff v0.6.0 [required: ==0.6.0] [latest: 0.17.8]\n- ruff\n"));
        let f = tool_set(&uv_tools(&all, &behind));
        assert_eq!(f.installed.as_deref(), Some("3 tools"));
        assert_eq!(f.detail.as_deref(), Some("pipx 1.6.0 → 1.22.0"));
        assert_eq!(outdated(&Check { data: f.data, ..Default::default() }), [("pipx".to_string(), "pipx".to_string())]);
        assert!(parse_uv(&lines("No tools installed\n")).is_empty());
    }
}
