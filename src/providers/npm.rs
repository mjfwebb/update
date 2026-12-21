//! A global npm package.

use super::{Entry, Meta, Provider};
use crate::check::{self, Check, Found};
use crate::{step, tool};
use anyhow::{Context, Result};

pub struct Npm {
    meta: Meta,
    package: String,
    notes_url: Option<String>,
    uninstall_note: Option<String>,
    /// false turns off the menu's u key.
    uninstall: bool,
}

impl Npm {
    pub fn new(e: &Entry) -> Result<Self> {
        let package = e.need("package", &e.package)?;
        Ok(Npm {
            meta: e.meta(Some("npm registry".into()), &format!("npm i -g {package}@latest")),
            notes_url: e.notes_url.clone(),
            uninstall_note: e.uninstall_note.clone(),
            uninstall: e.uninstall.unwrap_or(true),
            package,
        })
    }
}

pub(crate) fn json(lines: &[String]) -> Result<serde_json::Value> {
    serde_json::from_str(&lines.join("\n")).context("npm printed no JSON")
}

impl Provider for Npm {
    fn meta(&self) -> &Meta {
        &self.meta
    }

    fn check(&self) -> Result<Found> {
        // `npm` is npm.exe under nvm v2 and npm.cmd under v1; which() finds either.
        if tool::which("npm").is_none() {
            return Ok(Found::default());
        }
        let ls = json(&tool::run_stdout("npm", &["ls", "-g", &self.package, "--depth=0", "--json"], &[0, 1])?)?;
        let installed = ls["dependencies"][&self.package]["version"].as_str().map(str::to_string);
        let latest =
            tool::run_stdout("npm", &["view", &self.package, "version"], &[0])?.iter().rev().find(|l| !l.trim().is_empty()).map(|l| l.trim().to_string());
        Ok(Found {
            update: match (&installed, &latest) {
                (Some(i), Some(l)) => check::newer(l, i),
                // Not installed: offered by name only (`update <name> --force`), never by the a key.
                _ => false,
            },
            installed,
            latest,
            ..Default::default()
        })
    }

    fn install(&self, c: &Check) -> Result<()> {
        // The version picked with the menu's v key, else the latest.
        let v = c.version.clone().unwrap_or_else(|| "latest".into());
        step::step(&format!("npm i -g {}@{v}", self.package), || {
            tool::run("npm", &["i", "-g", &format!("{}@{v}", self.package)])?;
            step::note(format!("installed {}", c.version.as_deref().or(c.latest.as_deref()).unwrap_or(&v)));
            Ok(())
        })
    }

    fn has_notes(&self) -> bool {
        self.notes_url.is_some()
    }
    fn notes_url(&self, _c: &Check) -> Result<Option<String>> {
        Ok(self.notes_url.clone())
    }
    fn has_versions(&self) -> bool {
        true
    }
    fn versions(&self) -> Result<Vec<String>> {
        Ok(parse_versions(&json(&tool::run_stdout("npm", &["view", &self.package, "versions", "--json"], &[0])?)?))
    }
    fn has_uninstall(&self) -> bool {
        self.uninstall
    }
    fn uninstall(&self, _c: &Check) -> Result<()> {
        step::step(&format!("npm uninstall -g {}", self.package), || {
            tool::run("npm", &["uninstall", "-g", &self.package])?;
            if let Some(n) = &self.uninstall_note {
                step::note(n.clone());
            }
            Ok(())
        })
    }
}

/// `npm view <package> versions --json`, newest first. npm prints a list, or a plain string when
/// the package has one version.
pub fn parse_versions(v: &serde_json::Value) -> Vec<String> {
    let list: Vec<String> = match v {
        serde_json::Value::String(s) => vec![s.clone()],
        _ => v.as_array().map(|a| a.iter().filter_map(|x| x.as_str().map(str::to_string)).collect()).unwrap_or_default(),
    };
    let mut list: Vec<String> = list.iter().map(|s| crate::term::sanitize(s)).collect();
    list.reverse();
    list
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_parse_as_a_list_or_a_single_string() {
        assert_eq!(parse_versions(&serde_json::json!(["1.0", "1.1"])), ["1.1", "1.0"]);
        assert_eq!(parse_versions(&serde_json::json!("1.0.0")), ["1.0.0"]);
        assert_eq!(parse_versions(&serde_json::json!(["1.0\u{1b}]0;x\u{7}"])), ["1.0]0;x"]);
    }

    #[test]
    fn uninstall_false_turns_the_u_key_off() {
        let e = |u: Option<bool>| Entry { name: "x".into(), kind: "npm".into(), package: Some("x".into()), uninstall: u, ..Default::default() };
        assert!(Npm::new(&e(None)).unwrap().has_uninstall());
        assert!(!Npm::new(&e(Some(false))).unwrap().has_uninstall());
    }
}
