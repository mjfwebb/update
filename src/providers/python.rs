//! Python tools installed with pipx and with `uv tool`, one row for each kind.
//!
//! Each row offers what the tool's own outdated list names, without guessing which of those its
//! upgrade will leave alone (a version spec, a lock, a cooldown): the upgrade decides, and a tool
//! it left where it was says so.

use super::{Behind, Entry, Meta, Provider, behind_set, first_json, outdated_where, plain_name};
use crate::check::{Check, Found};
use crate::{step, tool};
use anyhow::{Result, anyhow, bail};

/// Upgrades each outdated tool in a step of its own; a tool that fails stops the rest, as for
/// cargo-tools. `ok` checks each name again; `version` reads a tool's version, before and after
/// its upgrade, from the one source so the two compare.
fn upgrade_each(c: &Check, exe: &str, verb: &[&str], ok: fn(&str) -> bool, version: fn(&str) -> Option<String>) -> Result<()> {
    for (name, install) in outdated_where(c, ok) {
        let mut args = verb.to_vec();
        args.push(&install);
        step::step(&format!("{exe} {}", args.join(" ")), || {
            // Captured under a limit, not shown live: inside a step a tool's output would scroll
            // under it, with stderr mixed into the JSON, and a hung list would hold the run.
            let read = || tool::with_limit(tool::VERSION_LIMIT, || version(&install));
            let before = read();
            tool::run(exe, &args)?;
            step::note(moved(&name, exe, before.as_deref(), read().as_deref()));
            Ok(())
        })?;
    }
    Ok(())
}

/// What an upgrade did to a tool, from its version before and after. The tool doesn't say why
/// it kept one (a version spec, a lock, a cooldown, no wheel for Windows), so neither does this.
fn moved(name: &str, exe: &str, before: Option<&str>, after: Option<&str>) -> String {
    match (before, after) {
        (Some(b), Some(a)) if a == b => format!("{name} stays at {a}: {exe} kept it there"),
        (Some(b), Some(a)) => format!("{name} {b} → {a}"),
        _ => format!("{name} upgraded"),
    }
}

pub struct Pipx {
    meta: Meta,
}

impl Pipx {
    pub fn new(e: &Entry) -> Self {
        Pipx { meta: e.meta(Some("each tool's package index, as `pipx list --outdated` asks it".into()), "pipx upgrade <tool>, for each newer tool") }
    }
}

/// A pipx environment name, safe as an argument: a plain name, or one with the `@` or `+` a
/// `--suffix` may add (`black@22`), which can't make it an option either.
fn pipx_name(name: &str) -> bool {
    plain_name(&name.replace(['@', '+'], "_"))
}

/// `pipx list --json` and `pipx list --outdated --json`. Exit code 1: a tool's environment has a
/// problem, or pipx failed as a whole; the JSON says which.
fn pipx_json(args: &[&str]) -> Result<serde_json::Value> {
    first_json(&tool::run_ok("pipx", args, &[0, 1])?).ok_or_else(|| anyhow!("pipx printed no JSON"))
}

/// The installed version of each environment in `pipx list --json`.
pub(super) fn pipx_versions(v: &serde_json::Value) -> Vec<(String, String)> {
    let venvs = v["venvs"].as_object().into_iter().flatten();
    venvs.filter_map(|(k, x)| Some((k.clone(), x["metadata"]["main_package"]["package_version"].as_str()?.to_string()))).collect()
}

/// Reads `pipx list --outdated --json`: pipx asks each tool's own index, skips one installed
/// from a URL or a folder, and names each tool by the environment its upgrade takes, which
/// differs from the package for a tool installed with `--suffix`. A tool the list marks pinned
/// is left out: `pipx upgrade` refuses it. Returns the outdated tools and what couldn't be
/// checked.
pub(super) fn parse_pipx(v: &serde_json::Value) -> Result<(Vec<Behind>, Vec<String>)> {
    let errors: Vec<&serde_json::Value> = v["errors"].as_array().into_iter().flatten().collect();
    let data = &v["data"];
    if data["packages_checked"].as_u64().is_none() {
        // pipx failed as a whole: its errors say why.
        if errors.is_empty() {
            bail!("pipx printed no list of outdated tools (an older pipx has no `pipx list --outdated`: upgrade pipx)");
        }
        bail!("pipx: {}", errors.iter().map(|e| e["message"].as_str().unwrap_or("failed")).collect::<Vec<_>>().join("; "));
    }
    let mut failed: Vec<String> = errors.iter().map(|e| e["environment"].as_str().unwrap_or("a tool").to_string()).collect();
    let mut old = Vec::new();
    for p in data["packages"].as_array().into_iter().flatten() {
        let (Some(env), Some(have), Some(latest)) = (p["environment"].as_str(), p["version"].as_str(), p["latest_version"].as_str()) else { continue };
        if p["pinned"].as_bool() == Some(true) {
            continue;
        }
        if pipx_name(env) {
            old.push(Behind { name: env.into(), have: have.into(), latest: latest.into(), install: env.into() });
        } else {
            failed.push(env.into());
        }
    }
    Ok((old, failed))
}

impl Provider for Pipx {
    fn meta(&self) -> &Meta {
        &self.meta
    }

    fn check(&self) -> Result<Found> {
        if tool::which("pipx").is_none() {
            return Ok(Found::default());
        }
        let count = pipx_versions(&pipx_json(&["list", "--json"])?).len();
        let (old, failed) = parse_pipx(&pipx_json(&["list", "--outdated", "--json"])?)?;
        Ok(Found { warning: (!failed.is_empty()).then(|| format!("couldn't check {}", failed.join(", "))), ..behind_set(format!("{count} tools"), &old) })
    }

    fn install(&self, c: &Check) -> Result<()> {
        upgrade_each(c, "pipx", &["upgrade"], pipx_name, |env| {
            pipx_versions(&pipx_json(&["list", "--json"]).ok()?).into_iter().find(|(k, _)| k == env).map(|(_, v)| v)
        })
    }
}

pub struct Uv {
    meta: Meta,
}

impl Uv {
    pub fn new(e: &Entry) -> Self {
        Uv { meta: e.meta(Some("uv's package indexes, as `uv tool list --outdated` asks them".into()), "uv tool upgrade <tool>, for each newer tool") }
    }
}

/// The tool lines of `uv tool list`, with `--outdated` or without: (name, version, latest).
/// "ruff v0.6.0 [latest: 0.17.8]" is one; the lines under it, "- ruff",
/// are the tool's programs.
pub(super) fn parse_uv(lines: &[String]) -> Vec<(String, String, Option<String>)> {
    static RE: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| regex::Regex::new(r"^(\S+) v(\S+)((?: \[[a-z]+: [^\]]*\])*)$").unwrap());
    let re = &*RE;
    static LATEST: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| regex::Regex::new(r"\[latest: ([^\]]*)\]").unwrap());
    let latest = &*LATEST;
    lines
        .iter()
        .filter_map(|l| {
            let c = re.captures(l.trim_end())?;
            plain_name(&c[1]).then(|| (c[1].to_string(), c[2].to_string(), latest.captures(&c[3]).map(|t| t[1].to_string())))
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
        let all = parse_uv(&tool::run("uv", &["tool", "list"])?).len();
        let behind = if all == 0 { vec![] } else { parse_uv(&tool::run("uv", &["tool", "list", "--outdated"])?) };
        let old: Vec<Behind> =
            behind.into_iter().filter_map(|(name, have, latest)| Some(Behind { install: name.clone(), name, have, latest: latest? })).collect();
        Ok(behind_set(format!("{all} tools"), &old))
    }

    fn install(&self, c: &Check) -> Result<()> {
        upgrade_each(c, "uv", &["tool", "upgrade"], plain_name, |name| {
            parse_uv(&tool::run("uv", &["tool", "list"]).ok()?).into_iter().find(|t| t.0 == name).map(|t| t.1)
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
    fn pipx_offers_its_outdated_list() {
        // `pipx list --outdated --json` from pipx 1.22.0 (black installed with --suffix=-old,
        // ruff from ruff==0.6.0, which pipx's upgrade still moves), plus a pinned, a failed, an
        // `@` suffix and an odd tool, with text after it as stderr would add.
        let mut out = lines(
            r#"{"command": ["list"], "data": {"packages": [
                {"environment": "black-old", "injected": false, "latest_version": "26.12.0", "package": "black-old", "pinned": false, "version": "24.1.0"},
                {"environment": "ruff", "injected": false, "latest_version": "0.17.8", "package": "ruff", "pinned": false, "version": "0.6.0"},
                {"environment": "httpie", "injected": false, "latest_version": "4.0", "package": "httpie", "pinned": true, "version": "3.2"},
                {"environment": "black@22", "injected": false, "latest_version": "26.12.0", "package": "black@22", "pinned": false, "version": "22.1.0"},
                {"environment": "--evil", "injected": false, "latest_version": "2", "package": "x", "pinned": false, "version": "1"}
            ], "packages_checked": 6, "skipped": []},
            "errors": [{"code": "environment_outdated_check_failed", "message": "bad python", "environment": "broken"}],
            "exit_code": 1, "pipx_result_version": "1", "status": "error"}"#,
        );
        out.push("a note on stderr".into());
        let (old, failed) = parse_pipx(&first_json(&out).unwrap()).unwrap();
        let names: Vec<_> = old.iter().map(|b| (b.name.as_str(), b.have.as_str(), b.install.as_str())).collect();
        assert_eq!(names, [("black-old", "24.1.0", "black-old"), ("ruff", "0.6.0", "ruff"), ("black@22", "22.1.0", "black@22")]);
        assert_eq!(failed, ["broken", "--evil"]);
        // pipx failed as a whole (pipx 1.22.0 with PIPX_DEFAULT_BACKEND=bogus): its message shows.
        let whole =
            lines(r#"{"data": {}, "errors": [{"code": "pipx_error", "message": "Unknown backend 'bogus'. Valid backends: pip, uv."}], "exit_code": 1}"#);
        assert_eq!(parse_pipx(&first_json(&whole).unwrap()).unwrap_err().to_string(), "pipx: Unknown backend 'bogus'. Valid backends: pip, uv.");
        assert!(parse_pipx(&serde_json::json!({})).unwrap_err().to_string().contains("older pipx"));
        // No tools at all.
        let empty = lines("{\n\"data\": {\"packages\": [], \"packages_checked\": 0, \"skipped\": []}, \"errors\": []\n}");
        assert!(parse_pipx(&first_json(&empty).unwrap()).unwrap().0.is_empty());
        assert!(first_json(&lines("pipx: error: unrecognized arguments: --outdated")).is_none());
        assert!(pipx_name("black@22") && pipx_name("tool+cpu") && !pipx_name("-x") && !pipx_name("a b"));
    }

    #[test]
    fn pipx_list_gives_each_environments_version() {
        // Trimmed from `pipx list --json` (pipx 1.22.0).
        let v = serde_json::json!({ "pipx_spec_version": "0.1", "venvs": {
            "ruff": { "metadata": { "main_package": { "package": "ruff", "package_version": "0.6.0" } } },
            "black-old": { "metadata": { "main_package": { "package": "black", "package_version": "24.1.0" } } },
        }});
        let mut got = pipx_versions(&v);
        got.sort();
        assert_eq!(got, [("black-old".to_string(), "24.1.0".to_string()), ("ruff".to_string(), "0.6.0".to_string())]);
        assert!(pipx_versions(&serde_json::json!({"venvs": {}})).is_empty());
    }

    #[test]
    fn uv_offers_its_outdated_list() {
        // Recorded from uv 0.14.0: the whole list, then `--outdated` (ruff installed as
        // ruff==0.6.0), plus a warning line and an odd name.
        let all = parse_uv(&lines("httpie v3.2.4\n- http\n- httpie\n- https\npipx v1.6.0\n- pipx\nruff v0.6.0\n- ruff\nwarning: something\n"));
        assert_eq!(all.len(), 3);
        assert_eq!(all[2], ("ruff".to_string(), "0.6.0".to_string(), None));
        let behind = parse_uv(&lines("pipx v1.6.0 [latest: 1.22.0]\n- pipx\nruff v0.6.0 [latest: 0.17.8]\n- ruff\n-x v1 [latest: 2]\n"));
        assert_eq!(behind, [("pipx".to_string(), "1.6.0".to_string(), Some("1.22.0".to_string())), ("ruff".into(), "0.6.0".into(), Some("0.17.8".into()))]);
        assert!(parse_uv(&lines("No tools installed\n")).is_empty());
    }

    #[test]
    fn an_upgrade_that_left_a_tool_says_so() {
        assert_eq!(moved("ruff", "uv", Some("0.6.0"), Some("0.17.8")), "ruff 0.6.0 → 0.17.8");
        assert_eq!(moved("ruff", "uv", Some("0.6.0"), Some("0.6.0")), "ruff stays at 0.6.0: uv kept it there");
        assert_eq!(moved("ruff", "uv", None, Some("0.6.0")), "ruff upgraded");
    }
}
