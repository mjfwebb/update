//! Global pnpm packages, as one row.

use super::{Behind, Entry, Meta, Provider, behind_set, upgrade_each};
use crate::check::{Check, Found};
use crate::tool;
use anyhow::{Context, Result, bail};

pub struct Pnpm {
    meta: Meta,
}

impl Pnpm {
    pub fn new(e: &Entry) -> Self {
        Pnpm { meta: e.meta(Some("npm registry, as `pnpm outdated -g` asks it".into()), "pnpm add -g <package>@latest, for each newer package") }
    }
}

/// An npm package name, safe as an argument: `name` or `@scope/name`, each part a plain name.
fn package_name(name: &str) -> bool {
    match name.strip_prefix('@') {
        Some(scoped) => scoped.split_once('/').is_some_and(|(scope, n)| super::plain_name(scope) && super::plain_name(n)),
        None => super::plain_name(name),
    }
}

/// What an upgrade is given: `<package>@latest`, so pnpm moves past the range it saved.
fn install_arg(install: &str) -> bool {
    install.strip_suffix("@latest").is_some_and(package_name)
}

/// pnpm's JSON from stdout. Exit code 1: `pnpm outdated` found something, or pnpm failed, which
/// it says as `{"error": {"code": ..., "message": ...}}` (a registry it can't reach, say).
fn pnpm_json(args: &[&str]) -> Result<serde_json::Value> {
    let v = serde_json::from_str(&tool::run_stdout("pnpm", args, &[0, 1])?.join("\n")).context("pnpm printed no JSON")?;
    match pnpm_error(&v) {
        Some(e) => bail!("pnpm: {e}"),
        None => Ok(v),
    }
}

/// The error pnpm reports in place of a result, if any.
fn pnpm_error(v: &serde_json::Value) -> Option<String> {
    let e = v.get("error")?;
    let text = e["message"].as_str().or(e["code"].as_str()).unwrap_or("failed");
    Some(crate::term::sanitize(text))
}

/// The packages in `pnpm ls -g --json`: a list of global folders, each with its dependencies.
fn installed(v: &serde_json::Value) -> Vec<(String, String)> {
    let folders = v.as_array().into_iter().flatten();
    folders
        .flat_map(|f| f["dependencies"].as_object().into_iter().flatten())
        .map(|(k, x)| (k.clone(), x["version"].as_str().unwrap_or("").to_string()))
        .collect()
}

/// Reads `pnpm outdated -g --format json`: `{"<package>": {"current": "1.5.0", "latest": "1.6.0",
/// ...}}`. A name that isn't a package name is left out and named, since it becomes an argument.
fn parse_outdated(v: &serde_json::Value) -> (Vec<Behind>, Vec<String>) {
    let mut old = Vec::new();
    let mut odd = Vec::new();
    for (name, x) in v.as_object().into_iter().flatten() {
        let (Some(have), Some(latest)) = (x["current"].as_str(), x["latest"].as_str()) else { continue };
        if !package_name(name) {
            odd.push(crate::term::sanitize(name));
            continue;
        }
        if crate::check::newer(latest, have) {
            let clean = crate::term::sanitize;
            old.push(Behind { name: name.clone(), have: clean(have), latest: clean(latest), install: format!("{name}@latest") });
        }
    }
    (old, odd)
}

impl Provider for Pnpm {
    fn meta(&self) -> &Meta {
        &self.meta
    }

    fn check(&self) -> Result<Found> {
        if tool::which("pnpm").is_none() {
            return Ok(Found::default());
        }
        let count = installed(&pnpm_json(&["ls", "-g", "--json"])?).len();
        let (old, odd) = if count == 0 { (vec![], vec![]) } else { parse_outdated(&pnpm_json(&["outdated", "-g", "--format", "json"])?) };
        Ok(Found { warning: (!odd.is_empty()).then(|| format!("couldn't check {}", odd.join(", "))), ..behind_set(format!("{count} packages"), &old) })
    }

    fn install(&self, c: &Check) -> Result<()> {
        upgrade_each(c, "pnpm", &["add", "-g"], install_arg, |install| {
            let name = install.strip_suffix("@latest")?;
            installed(&pnpm_json(&["ls", "-g", "--json"]).ok()?).into_iter().find(|p| p.0 == name).map(|p| p.1)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::providers::outdated;

    #[test]
    fn pnpm_offers_its_outdated_list() {
        // Recorded from pnpm 12.30.1 with cowsay 1.5.0 and is-odd 2.0.0 installed globally, plus
        // a scoped package, one already current, one without a latest, and an odd name.
        let ls: serde_json::Value = serde_json::from_str(
            r#"[{"path": "C:\\Users\\me\\AppData\\Local\\pnpm\\global\\v11", "private": true, "dependencies": {
                "cowsay": {"from": "cowsay", "version": "1.5.0", "path": "x"},
                "is-odd": {"from": "is-odd", "version": "2.0.0", "path": "y"}}}]"#,
        )
        .unwrap();
        assert_eq!(installed(&ls), [("cowsay".to_string(), "1.5.0".to_string()), ("is-odd".into(), "2.0.0".into())]);
        let none: serde_json::Value = serde_json::from_str(r#"[{"path": "x", "private": true, "dependencies": {}}]"#).unwrap();
        assert!(installed(&none).is_empty());
        let out: serde_json::Value = serde_json::from_str(
            r#"{
              "cowsay": {"current": "1.5.0", "latest": "1.6.0", "wanted": "1.5.0", "isDeprecated": false, "dependencyType": "dependencies"},
              "is-odd": {"current": "2.0.0", "latest": "3.0.1", "wanted": "2.0.0", "isDeprecated": false, "dependencyType": "dependencies"},
              "@scope/tool": {"current": "1.0.0", "latest": "1.1.0"},
              "same": {"current": "1.0.0", "latest": "1.0.0", "isDeprecated": true},
              "gone": {"current": "1.0.0"},
              "--evil": {"current": "1", "latest": "2"}
            }"#,
        )
        .unwrap();
        let (old, odd) = parse_outdated(&out);
        let got: Vec<_> = old.iter().map(|b| (b.name.as_str(), b.have.as_str(), b.latest.as_str(), b.install.as_str())).collect();
        // In name order: serde_json keeps an object's keys sorted.
        assert_eq!(
            got,
            [
                ("@scope/tool", "1.0.0", "1.1.0", "@scope/tool@latest"),
                ("cowsay", "1.5.0", "1.6.0", "cowsay@latest"),
                ("is-odd", "2.0.0", "3.0.1", "is-odd@latest")
            ]
        );
        assert_eq!(odd, ["--evil"]);
        // What the upgrade is given is checked again, since the check data can come from a file.
        let f = behind_set("2 packages".into(), &old);
        let c = Check { data: f.data, ..Default::default() };
        assert_eq!(super::super::outdated_where(&c, install_arg).len(), 3);
        assert_eq!(outdated(&c).len(), 3);
        for bad in ["--evil@latest", "cowsay", "@scope@latest", "@/x@latest", "a b@latest", "@scope/--x@latest"] {
            assert!(!install_arg(bad), "{bad}");
        }
        assert!(parse_outdated(&serde_json::json!({})).0.is_empty());
        // pnpm 12.30.1 with a registry it can't reach: exit code 1, and this on stdout.
        let failed: serde_json::Value = serde_json::from_str(
            r#"{"error": {"code": "ERR_PNPM_OUTDATED_REGISTRY_ERROR", "message": "Failed to fetch metadata for \"cowsay\": connect ECONNREFUSED"}}"#,
        )
        .unwrap();
        assert_eq!(pnpm_error(&failed).as_deref(), Some("Failed to fetch metadata for \"cowsay\": connect ECONNREFUSED"));
        assert_eq!(pnpm_error(&serde_json::json!({"error": {"code": "ERR_X"}})).as_deref(), Some("ERR_X"));
        assert_eq!(pnpm_error(&out), None);
        assert_eq!(pnpm_error(&ls), None);
    }
}
