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

/// Whether `name` is a package name as the npm registry takes one (`tool` or `@scope/tool`).
/// Anything else `npm i -g` would install from where it points: a URL, a folder, a git repo, or
/// `name@version`; a word starting with - would be a flag; and npm reads a name ending in .tgz,
/// .tar or .tar.gz as a file in the current folder.
pub fn is_package_name(name: &str) -> bool {
    static NAME: std::sync::LazyLock<regex::Regex> =
        std::sync::LazyLock::new(|| regex::Regex::new(r"^(@[A-Za-z0-9~][A-Za-z0-9._~-]*/)?[A-Za-z0-9~][A-Za-z0-9._~-]*$").unwrap());
    let lower = name.to_ascii_lowercase();
    name.len() <= 214 && NAME.is_match(name) && ![".tgz", ".tar", ".tar.gz"].iter().any(|end| lower.ends_with(end))
}

/// The registry's package of exactly this name, as (name, latest version). None when it has none,
/// or when `name` is no package name.
pub fn exact(name: &str) -> Result<Option<(String, String)>> {
    if !is_package_name(name) {
        return Ok(None);
    }
    exact_from(name, &tool::run_stdout("npm", &["view", name, "name", "version", "--json"], &[0, 1])?)
}

/// `exact` from what `npm view <name> name version --json` printed.
pub fn exact_from(name: &str, lines: &[String]) -> Result<Option<(String, String)>> {
    let v = json(lines)?;
    if let Some(e) = v.get("error") {
        if e["code"] == "E404" {
            return Ok(None);
        }
        anyhow::bail!("npm: {}", crate::term::sanitize(e["summary"].as_str().unwrap_or("it couldn't look the package up")));
    }
    let text = |k: &str| v[k].as_str().map(crate::term::sanitize);
    // Another name in the answer is another package, which nobody asked for; and only a package
    // name is ever passed on to an install.
    Ok(text("name").filter(|n| n == name && is_package_name(n)).zip(text("version")))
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
    fn only_a_registry_name_is_a_package_name() {
        for ok in ["typescript", "@angular/cli", "JSONStream", "left-pad", "a.b_c~d", "7zip-bin"] {
            assert!(is_package_name(ok), "{ok}");
        }
        // Each of these `npm i -g` would install from somewhere else, or read as a flag.
        for bad in [
            "",
            "-g",
            "--registry=https://example.invalid",
            "tool@1.0",
            "@scope/tool@1.0",
            "https://example.invalid/tool.tgz",
            "git+https://example.invalid/tool.git",
            "github:acme/tool",
            "acme/tool",
            "./tool",
            "..",
            ".hidden",
            r"C:\tool",
            "file:tool",
            "tool.tgz",
            "Tool.TGZ",
            "tool.tar",
            "tool.tar.gz",
            "tool ",
            "a b",
            "@scope/",
            "@/tool",
        ] {
            assert!(!is_package_name(bad), "{bad}");
        }
        assert!(is_package_name(&"a".repeat(214)) && !is_package_name(&"a".repeat(215)));
    }

    #[test]
    fn the_registrys_answer_is_a_package_none_or_an_error() {
        let lines = |s: &str| s.lines().map(String::from).collect::<Vec<_>>();
        let found = "{\n  \"name\": \"@angular/cli\",\n  \"version\": \"22.3.2\"\n}";
        assert_eq!(exact_from("@angular/cli", &lines(found)).unwrap(), Some(("@angular/cli".into(), "22.3.2".into())));
        let missing = r#"{"error": {"code": "E404", "summary": "Not Found - GET https://registry.npmjs.org/nothing - Not found"}}"#;
        assert_eq!(exact_from("nothing", &lines(missing)).unwrap(), None);
        // The answer names another package than the one asked for, in case or in full.
        assert_eq!(exact_from("@Angular/cli", &lines(found)).unwrap(), None);
        assert_eq!(exact_from("cli", &lines(found)).unwrap(), None);
        let offline = r#"{"error": {"code": "ENOTFOUND", "summary": "request to registry failed\u001b[2J"}}"#;
        let e = exact_from("tool", &lines(offline)).unwrap_err().to_string();
        assert!(e.contains("request to registry failed") && !e.chars().any(char::is_control), "{e:?}");
        // A name in the answer that is no package name is never passed on.
        let url = "https://example.invalid/x.tgz";
        assert_eq!(exact_from(url, &lines(&format!(r#"{{"name": "{url}", "version": "1.0"}}"#))).unwrap(), None);
        assert_eq!(exact_from("tool", &lines(r#"{"name": "tool"}"#)).unwrap(), None);
        assert!(exact_from("tool", &lines("npm ERR!")).is_err());
    }

    #[test]
    fn uninstall_false_turns_the_u_key_off() {
        let e = |u: Option<bool>| Entry { name: "x".into(), kind: "npm".into(), package: Some("x".into()), uninstall: u, ..Default::default() };
        assert!(Npm::new(&e(None)).unwrap().has_uninstall());
        assert!(!Npm::new(&e(Some(false))).unwrap().has_uninstall());
    }
}
