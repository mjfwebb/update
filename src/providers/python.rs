//! Python tools installed with pipx and with `uv tool`, one row for each kind.

use super::{Behind, Entry, Meta, Provider, behind_set, first_json, outdated, plain_name};
use crate::check::{Check, Found};
use crate::{step, tool};
use anyhow::{Result, anyhow};

/// Upgrades each outdated tool in a step of its own; a tool that fails stops the rest, as for
/// cargo-tools.
fn upgrade_each(c: &Check, exe: &str, verb: &[&str]) -> Result<()> {
    // Checked again: a name from the check data becomes an argument.
    for (name, install) in outdated(c).into_iter().filter(|t| plain_name(&t.1)) {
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
        Pipx { meta: e.meta(Some("each tool's package index, as `pipx list --outdated` asks it".into()), "pipx upgrade <tool>, for each newer tool") }
    }
}

/// Reads `pipx list --outdated --json`: pipx applies its own rules (a pinned tool, one installed
/// from a URL or a folder) and its own indexes, and names each tool by the environment its
/// upgrade takes, which differs from the package for a tool installed with `--suffix`. Returns
/// the count checked, the outdated tools and the environments it couldn't check.
fn parse_pipx(v: &serde_json::Value) -> Option<(u64, Vec<Behind>, Vec<String>)> {
    let data = &v["data"];
    let checked = data["packages_checked"].as_u64()?;
    let old = data["packages"]
        .as_array()?
        .iter()
        .filter(|p| p["pinned"].as_bool() != Some(true) && p["injected"].as_bool() != Some(true))
        .filter_map(|p| {
            let env = p["environment"].as_str().filter(|e| plain_name(e))?;
            Some(Behind { name: env.into(), have: p["version"].as_str()?.into(), latest: p["latest_version"].as_str()?.into(), install: env.into() })
        })
        .collect();
    let failed = v["errors"].as_array().into_iter().flatten().map(|e| e["environment"].as_str().unwrap_or("a tool").to_string()).collect();
    Some((checked, old, failed))
}

impl Provider for Pipx {
    fn meta(&self) -> &Meta {
        &self.meta
    }

    fn check(&self) -> Result<Found> {
        if tool::which("pipx").is_none() {
            return Ok(Found::default());
        }
        // Exit code 1 says some tool's environment has a problem; the rest are still listed.
        let out = tool::run_ok("pipx", &["list", "--outdated", "--json"], &[0, 1])?;
        let (checked, old, failed) = first_json(&out)
            .as_ref()
            .and_then(parse_pipx)
            .ok_or_else(|| anyhow!("pipx printed no list of outdated tools (an older pipx has no `pipx list --outdated`: upgrade pipx)"))?;
        Ok(Found { warning: (!failed.is_empty()).then(|| format!("couldn't check {}", failed.join(", "))), ..behind_set(format!("{checked} tools"), &old) })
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
    required: Option<String>,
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
            let get = |k: &str| tags.iter().find(|t| t.0 == k).map(|t| t.1.clone());
            plain_name(&c[1]).then(|| UvLine { name: c[1].to_string(), have: c[2].to_string(), required: get("required"), latest: get("latest") })
        })
        .collect()
}

/// The tools `--outdated` named that `uv tool upgrade` would move. That upgrade stays inside the
/// spec a tool was installed with, but `--outdated` names the newest anyway, so a tool whose spec
/// has a ceiling (`==0.6.0`, `<2`, `~=1.4`) is left out.
fn uv_behind(behind: &[UvLine]) -> Vec<Behind> {
    behind
        .iter()
        .filter(|t| !t.required.as_deref().is_some_and(|r| r.contains('<') || r.contains("==") || r.contains("~=")))
        .filter_map(|t| Some(Behind { name: t.name.clone(), have: t.have.clone(), latest: t.latest.clone()?, install: t.name.clone() }))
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
        let all = parse_uv(&tool::run("uv", &["tool", "list"])?).len();
        let behind = if all == 0 { vec![] } else { parse_uv(&tool::run("uv", &["tool", "list", "--outdated", "--show-version-specifiers"])?) };
        Ok(behind_set(format!("{all} tools"), &uv_behind(&behind)))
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
    fn pipx_offers_its_outdated_tools_by_environment() {
        // `pipx list --outdated --json` from pipx 1.22.0 (black installed with --suffix=-old),
        // with stderr after it, plus a pinned, an injected and a failed tool.
        let mut out = lines(
            r#"{"command": ["list"], "data": {"packages": [
                {"environment": "black-old", "injected": false, "latest_version": "26.12.0", "package": "black-old", "pinned": false, "version": "24.1.0"},
                {"environment": "ruff", "injected": false, "latest_version": "0.17.8", "package": "ruff", "pinned": false, "version": "0.6.0"},
                {"environment": "httpie", "injected": false, "latest_version": "4.0", "package": "httpie", "pinned": true, "version": "3.2"},
                {"environment": "jupyter", "injected": true, "latest_version": "2", "package": "ipykernel", "pinned": false, "version": "1"},
                {"environment": "--evil", "injected": false, "latest_version": "2", "package": "x", "pinned": false, "version": "1"}
            ], "packages_checked": 6, "skipped": []},
            "errors": [{"code": "environment_outdated_check_failed", "message": "bad python", "environment": "broken"}],
            "exit_code": 1, "pipx_result_version": "1", "status": "error"}"#,
        );
        out.push("nothing has been installed with pipx 😴".into());
        let (checked, old, failed) = parse_pipx(&first_json(&out).unwrap()).unwrap();
        assert_eq!(checked, 6);
        assert_eq!(old.iter().map(|b| (b.name.as_str(), b.install.as_str())).collect::<Vec<_>>(), [("black-old", "black-old"), ("ruff", "ruff")]);
        assert_eq!(failed, ["broken"]);
        // No tools at all: the JSON, then pipx's note on stderr.
        let empty =
            lines("{\n\"data\": {\"packages\": [], \"packages_checked\": 0, \"skipped\": []}, \"errors\": []\n}\nnothing has been installed with pipx 😴");
        assert_eq!(parse_pipx(&first_json(&empty).unwrap()).unwrap().0, 0);
        assert!(first_json(&lines("pipx: error: unrecognized arguments: --outdated")).is_none());
    }

    #[test]
    fn uv_offers_only_tools_an_upgrade_would_move() {
        // Recorded from uv 0.14.0, with specs added to show each ceiling.
        let all = parse_uv(&lines("httpie v3.2.4\n- http\n- httpie\n- https\npipx v1.6.0\n- pipx\nruff v0.6.0\n- ruff\nwarning: something\n"));
        assert_eq!(all.len(), 3);
        let behind = parse_uv(&lines(
            "black v24.1.0 [required: >=24] [latest: 26.12.0]\n- black\npipx v1.6.0 [latest: 1.22.0]\n- pipx\nruff v0.6.0 [required: ==0.6.0] [latest: 0.17.8]\n- ruff\n\
             httpie v3.2.4 [required: <4] [latest: 4.0]\nflake8 v7.0 [required: ~=7.0] [latest: 8.0]\n",
        ));
        let f = behind_set("5 tools".into(), &uv_behind(&behind));
        assert_eq!(f.detail.as_deref(), Some("black 24.1.0 → 26.12.0, pipx 1.6.0 → 1.22.0"));
        assert_eq!(
            outdated(&Check { data: f.data, ..Default::default() }),
            [("black".to_string(), "black".to_string()), ("pipx".to_string(), "pipx".to_string())]
        );
        assert!(parse_uv(&lines("No tools installed\n")).is_empty());
    }
}
