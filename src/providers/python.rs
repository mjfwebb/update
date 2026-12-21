//! Python tools installed with pipx and with `uv tool`, one row for each kind.

use super::{Behind, Entry, Meta, Provider, behind_set, first_json, outdated, plain_name};
use crate::check::{Check, Found};
use crate::{step, tool};
use anyhow::{Result, anyhow, bail};

/// Upgrades each outdated tool in a step of its own; a tool that fails stops the rest, as for
/// cargo-tools. `ok` checks each name again: a name from the check data becomes an argument.
fn upgrade_each(c: &Check, exe: &str, verb: &[&str], ok: fn(&str) -> bool) -> Result<()> {
    for (name, install) in outdated(c).into_iter().filter(|t| ok(&t.1)) {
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

/// A pipx environment name, safe as an argument: a plain name, or one with the `@` or `+` a
/// `--suffix` may add (`black@22`), which can't make it an option either.
fn pipx_name(name: &str) -> bool {
    plain_name(&name.replace(['@', '+'], "_"))
}

/// From `pipx list --json`: the count of tools, and the environments installed with `--lock`,
/// which `pipx upgrade` leaves where they are.
fn parse_pipx_list(v: &serde_json::Value) -> (usize, Vec<String>) {
    let venvs = v["venvs"].as_object();
    let locked = venvs.into_iter().flatten().filter(|(_, x)| !x["metadata"]["main_package"]["lock_file"].is_null()).map(|(k, _)| k.clone()).collect();
    (venvs.map_or(0, |m| m.len()), locked)
}

/// Reads `pipx list --outdated --json`: pipx asks each tool's own index, skips one installed
/// from a URL or a folder, and names each tool by the environment its upgrade takes, which
/// differs from the package for a tool installed with `--suffix`. A pinned, injected or locked
/// tool is left out here, since `pipx upgrade` leaves it. Returns the outdated tools and what
/// couldn't be checked.
fn parse_pipx(v: &serde_json::Value, locked: &[String]) -> Result<(Vec<Behind>, Vec<String>)> {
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
        let Some(env) = p["environment"].as_str() else { continue };
        if p["pinned"].as_bool() == Some(true) || p["injected"].as_bool() == Some(true) || locked.iter().any(|l| l == env) {
            continue;
        }
        let (Some(have), Some(latest)) = (p["version"].as_str(), p["latest_version"].as_str()) else { continue };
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
        // Exit code 1: a tool's environment has a problem, or pipx failed as a whole; the JSON
        // says which.
        let json =
            |args: &[&str]| -> Result<serde_json::Value> { first_json(&tool::run_ok("pipx", args, &[0, 1])?).ok_or_else(|| anyhow!("pipx printed no JSON")) };
        let (count, locked) = parse_pipx_list(&json(&["list", "--json"])?);
        let (old, failed) = parse_pipx(&json(&["list", "--outdated", "--json"])?, &locked)?;
        Ok(Found { warning: (!failed.is_empty()).then(|| format!("couldn't check {}", failed.join(", "))), ..behind_set(format!("{count} tools"), &old) })
    }

    fn install(&self, c: &Check) -> Result<()> {
        upgrade_each(c, "pipx", &["upgrade"], pipx_name)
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
/// spec a tool was installed with, but `--outdated` names the newest anyway, so a tool whose
/// spec doesn't allow the newest is left out. A spec this can't read is trusted to allow it.
fn uv_behind(behind: &[UvLine]) -> Vec<Behind> {
    behind
        .iter()
        .filter_map(|t| {
            let latest = t.latest.clone()?;
            let held = t.required.as_deref().and_then(|r| allows(r, &latest)) == Some(false);
            (!held).then(|| Behind { name: t.name.clone(), have: t.have.clone(), latest, install: t.name.clone() })
        })
        .collect()
}

/// The release numbers of a Python version: "2.0.1rc1" is [2, 0, 1]. None for text that
/// doesn't start with one.
fn release(v: &str) -> Option<Vec<u64>> {
    let v = v.trim().trim_start_matches('v');
    let end = v.find(|c: char| !c.is_ascii_digit() && c != '.').unwrap_or(v.len());
    let nums: Option<Vec<u64>> = v[..end].trim_end_matches('.').split('.').map(|p| p.parse().ok()).collect();
    nums.filter(|n| !n.is_empty())
}

/// Compares release numbers, padding the shorter with zeros (1.0 is 1.0.0).
fn cmp_release(a: &[u64], b: &[u64]) -> std::cmp::Ordering {
    let n = a.len().max(b.len());
    let at = |v: &[u64], i: usize| v.get(i).copied().unwrap_or(0);
    (0..n).map(|i| at(a, i).cmp(&at(b, i))).find(|o| o.is_ne()).unwrap_or(std::cmp::Ordering::Equal)
}

/// Whether version `v` meets a PEP 440 spec such as ">=1.4,<2" or "==1.*", by release numbers.
/// A clause's version ends at the first character that isn't part of one, so a marker after ;
/// is ignored. None when a clause can't be read.
fn allows(spec: &str, v: &str) -> Option<bool> {
    use std::cmp::Ordering::*;
    let have = release(v)?;
    let mut all = true;
    for clause in spec.split(',').map(str::trim).filter(|c| !c.is_empty()) {
        let op = ["===", "~=", "==", "!=", "<=", ">=", "<", ">"].into_iter().find(|op| clause.starts_with(op))?;
        let val = clause[op.len()..].trim();
        let ok = match op {
            "===" => v.trim() == val,
            "==" | "!=" => {
                let eq = match val.strip_suffix(".*") {
                    Some(prefix) => {
                        let p = release(prefix)?;
                        (0..p.len()).all(|i| have.get(i).copied().unwrap_or(0) == p[i])
                    }
                    None => cmp_release(&have, &release(val)?) == Equal,
                };
                eq == (op == "==")
            }
            "~=" => {
                let r = release(val)?;
                if r.len() < 2 {
                    return None;
                }
                cmp_release(&have, &r) != Less && (0..r.len() - 1).all(|i| have.get(i).copied().unwrap_or(0) == r[i])
            }
            _ => {
                let o = cmp_release(&have, &release(val)?);
                match op {
                    "<" => o == Less,
                    "<=" => o != Greater,
                    ">" => o == Greater,
                    _ => o != Less,
                }
            }
        };
        all &= ok;
    }
    Some(all)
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
        upgrade_each(c, "uv", &["tool", "upgrade"], plain_name)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lines(s: &str) -> Vec<String> {
        s.lines().map(str::to_string).collect()
    }

    #[test]
    fn pipx_offers_what_its_upgrade_would_move() {
        // `pipx list --outdated --json` from pipx 1.22.0 (black installed with --suffix=-old),
        // plus a pinned, an injected, a locked, a failed, an `@` suffix and an odd tool, with
        // text after it as stderr would add.
        let mut out = lines(
            r#"{"command": ["list"], "data": {"packages": [
                {"environment": "black-old", "injected": false, "latest_version": "26.12.0", "package": "black-old", "pinned": false, "version": "24.1.0"},
                {"environment": "ruff", "injected": false, "latest_version": "0.17.8", "package": "ruff", "pinned": false, "version": "0.6.0"},
                {"environment": "httpie", "injected": false, "latest_version": "4.0", "package": "httpie", "pinned": true, "version": "3.2"},
                {"environment": "jupyter", "injected": true, "latest_version": "2", "package": "ipykernel", "pinned": false, "version": "1"},
                {"environment": "mypy", "injected": false, "latest_version": "2", "package": "mypy", "pinned": false, "version": "1"},
                {"environment": "black@22", "injected": false, "latest_version": "26.12.0", "package": "black@22", "pinned": false, "version": "22.1.0"},
                {"environment": "--evil", "injected": false, "latest_version": "2", "package": "x", "pinned": false, "version": "1"}
            ], "packages_checked": 8, "skipped": []},
            "errors": [{"code": "environment_outdated_check_failed", "message": "bad python", "environment": "broken"}],
            "exit_code": 1, "pipx_result_version": "1", "status": "error"}"#,
        );
        out.push("a note on stderr".into());
        let (old, failed) = parse_pipx(&first_json(&out).unwrap(), &["mypy".into()]).unwrap();
        let names: Vec<_> = old.iter().map(|b| (b.name.as_str(), b.install.as_str())).collect();
        assert_eq!(names, [("black-old", "black-old"), ("ruff", "ruff"), ("black@22", "black@22")]);
        assert_eq!(failed, ["broken", "--evil"]);
        // pipx failed as a whole (pipx 1.22.0 with PIPX_DEFAULT_BACKEND=bogus): its message shows.
        let whole =
            lines(r#"{"data": {}, "errors": [{"code": "pipx_error", "message": "Unknown backend 'bogus'. Valid backends: pip, uv."}], "exit_code": 1}"#);
        assert_eq!(parse_pipx(&first_json(&whole).unwrap(), &[]).unwrap_err().to_string(), "pipx: Unknown backend 'bogus'. Valid backends: pip, uv.");
        assert!(parse_pipx(&serde_json::json!({}), &[]).unwrap_err().to_string().contains("older pipx"));
        // No tools at all.
        let empty = lines("{\n\"data\": {\"packages\": [], \"packages_checked\": 0, \"skipped\": []}, \"errors\": []\n}");
        assert!(parse_pipx(&first_json(&empty).unwrap(), &[]).unwrap().0.is_empty());
        assert!(first_json(&lines("pipx: error: unrecognized arguments: --outdated")).is_none());
    }

    #[test]
    fn pipx_list_counts_tools_and_finds_locked_ones() {
        // Trimmed from `pipx list --json` (pipx 1.22.0); lock_file is null unless `--lock`.
        let v = serde_json::json!({ "pipx_spec_version": "0.1", "venvs": {
            "ruff": { "metadata": { "main_package": { "package": "ruff", "lock_file": null } } },
            "mypy": { "metadata": { "main_package": { "package": "mypy", "lock_file": "pylock.toml" } } },
        }});
        assert_eq!(parse_pipx_list(&v), (2, vec!["mypy".to_string()]));
        assert_eq!(parse_pipx_list(&serde_json::json!({"venvs": {}})), (0, vec![]));
        assert!(pipx_name("black@22") && pipx_name("tool+cpu") && !pipx_name("-x") && !pipx_name("a b"));
    }

    #[test]
    fn uv_offers_only_tools_an_upgrade_would_move() {
        // Recorded from uv 0.14.0, with specs added.
        let all = parse_uv(&lines("httpie v3.2.4\n- http\n- httpie\n- https\npipx v1.6.0\n- pipx\nruff v0.6.0\n- ruff\nwarning: something\n"));
        assert_eq!(all.len(), 3);
        let behind = parse_uv(&lines(
            "black v24.1.0 [required: <30] [latest: 26.12.0]\n- black\npipx v1.6.0 [latest: 1.22.0]\n- pipx\nruff v0.6.0 [required: ==0.6.0] [latest: 0.17.8]\n- ruff\n\
             httpie v3.2.4 [required: <4] [latest: 4.0]\nflake8 v7.0 [required: ~=7.0] [latest: 8.0]\nodd v1 [required: @ git+x] [latest: 2]\n",
        ));
        let f = behind_set("6 tools".into(), &uv_behind(&behind));
        assert_eq!(f.detail.as_deref(), Some("black 24.1.0 → 26.12.0, pipx 1.6.0 → 1.22.0, odd 1 → 2"));
        assert!(parse_uv(&lines("No tools installed\n")).is_empty());
    }

    #[test]
    fn specs_follow_pep_440() {
        for (spec, v, want) in [
            ("==0.6.0", "0.6.0", true),
            ("==0.6", "0.6.0", true),
            ("==0.6.0", "0.17.8", false),
            ("==1.*", "1.9.2", true),
            ("==1.*", "2.0", false),
            ("!=1.*", "2.0", true),
            ("!=2.0", "2.0", false),
            (">=1.4,<2", "1.9", true),
            (">=1.4,<2", "2.0", false),
            ("<=2", "2.0.0", true),
            ("~=1.4", "1.9", true),
            ("~=1.4", "2.0", false),
            ("~=1.4", "1.3", false),
            ("~=1.4.2", "1.5.0", false),
            ("~=1.4.2", "1.4.9", true),
            ("===1.0", "1.0", true),
            ("===1.0", "1.0.0", false),
            ("<30", "26.12.0", true),
            (">1 ; python_version > '3.8'", "2", true),
            ("", "1", true),
        ] {
            assert_eq!(allows(spec, v), Some(want), "{spec} {v}");
        }
        assert_eq!(allows("~=1", "1"), None);
        assert_eq!(allows("@ git+https://x", "1"), None);
        assert_eq!(allows(">=1", "main"), None);
    }

    /// Random versions and clauses from a fixed seed: each operator agrees with its opposite,
    /// so a comparison that drifts in one of them fails here.
    #[test]
    fn spec_operators_agree_with_their_opposites() {
        let mut seed: u64 = 0x5eed_2026;
        let mut next = |n: u64| {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            (seed >> 33) % n
        };
        for case in 0..2000 {
            let mut version = || (0..1 + next(3)).map(|_| next(4).to_string()).collect::<Vec<_>>().join(".");
            let (v, x) = (version(), version());
            let a = |s: &str| allows(s, &v).unwrap();
            let why = format!("case {case}: v {v}, x {x}");
            assert_eq!(a(&format!("=={x}")), !a(&format!("!={x}")), "{why}");
            assert_eq!(a(&format!("<{x}")), !a(&format!(">={x}")), "{why}");
            assert_eq!(a(&format!(">{x}")), !a(&format!("<={x}")), "{why}");
            assert_eq!(a(&format!("=={x}")), a(&format!(">={x},<={x}")), "{why}");
            assert_eq!(a(&format!("=={x}.*")), !a(&format!("!={x}.*")), "{why}");
            // Each version meets == of itself, padded or not.
            assert!(a(&format!("=={v}")) && a(&format!("=={v}.0")), "{why}");
        }
    }
}
