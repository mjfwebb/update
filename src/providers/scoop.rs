//! Every scoop app, as one row.

use super::{Entry, Meta, Provider};
use crate::check::{Check, Found};
use crate::step::{self, fail_detail};
use crate::{sys, tool};
use anyhow::Result;
use std::path::{Path, PathBuf};
use std::time::Duration;

pub struct Scoop {
    meta: Meta,
}

impl Scoop {
    pub fn new(e: &Entry) -> Self {
        Scoop { meta: e.meta(Some("scoop buckets (refreshed by the check)".into()), "scoop update <app>, for each newer app") }
    }
}

fn root() -> PathBuf {
    std::env::var("SCOOP").map(PathBuf::from).unwrap_or_else(|_| sys::home().join("scoop"))
}

fn read_json(p: &Path) -> Option<serde_json::Value> {
    crate::state::read_json(p).ok().flatten()
}

/// An app with a newer version in its bucket.
#[derive(Debug, PartialEq)]
struct Behind {
    name: String,
    have: String,
    latest: String,
}

impl Behind {
    fn text(&self) -> String {
        format!("{} {} → {}", self.name, self.have, self.latest)
    }
}

/// Compares each app's installed manifest with its bucket's. Returns the count of apps and the
/// newer ones.
fn scan(root: &Path) -> Result<(usize, Vec<Behind>)> {
    let mut count = 0;
    let mut old: Vec<Behind> = Vec::new();
    let mut apps: Vec<PathBuf> = std::fs::read_dir(root.join("apps"))?.flatten().map(|e| e.path()).filter(|p| p.is_dir()).collect();
    apps.sort();
    for app in apps {
        let name = app.file_name().unwrap().to_string_lossy().into_owned();
        if name == "scoop" {
            continue;
        }
        // An app whose own files include a manifest.json keeps scoop's as scoop-manifest.json, so
        // that one comes first: the app's own would parse, but has no version.
        let cur = app.join("current");
        let read = |n: &str| read_json(&cur.join(format!("scoop-{n}"))).or_else(|| read_json(&cur.join(n)));
        let Some(manifest) = read("manifest.json") else { continue };
        count += 1;
        let info = read("install.json").unwrap_or_default();
        let Some(bucket) = info["bucket"].as_str() else { continue };
        if info["hold"].as_bool() == Some(true) {
            continue;
        }
        // A bucket keeps its manifests in bucket\ or at its top level.
        let b = root.join("buckets").join(bucket);
        let Some(latest) = [b.join("bucket").join(format!("{name}.json")), b.join(format!("{name}.json"))].iter().find_map(|p| read_json(p)) else {
            continue;
        };
        let (Some(latest), Some(have)) = (latest["version"].as_str(), manifest["version"].as_str()) else { continue };
        // Like `scoop status`: any other version counts as newer (17.0.21-9 → 17.0.21-100000002).
        if latest != have {
            old.push(Behind { name: name.clone(), have: have.into(), latest: latest.into() });
        }
    }
    Ok((count, old))
}

/// The apps to update, from the check's data. A name must be a folder under `apps` and can't
/// start with `-`, so nothing a bucket writes can become an option of `scoop update`. None when
/// the check carries no list at all.
fn apps_in(data: &serde_json::Value, root: &Path) -> Option<Vec<String>> {
    let names = data["apps"].as_array()?;
    Some(
        names
            .iter()
            .filter_map(|n| n.as_str())
            .filter(|n| !n.is_empty() && !n.starts_with('-') && !n.contains(['/', '\\']) && root.join("apps").join(n).is_dir())
            .map(str::to_string)
            .collect(),
    )
}

impl Provider for Scoop {
    fn meta(&self) -> &Meta {
        &self.meta
    }

    /// Reads scoop's folders instead of running `scoop update` and `scoop status`, which took
    /// about 6 s. Each bucket is a git repo: it is pulled, all at once, when its last fetch is
    /// over 15 minutes old. Then each app's installed manifest is compared with its bucket's.
    fn check(&self) -> Result<Found> {
        let root = root();
        if !root.join("apps").is_dir() {
            return Ok(Found::default());
        }
        let mut f = Found::default();
        let buckets: Vec<PathBuf> = std::fs::read_dir(root.join("buckets"))?.flatten().map(|e| e.path()).filter(|p| p.is_dir()).collect();
        let stale: Vec<&PathBuf> = buckets
            .iter()
            .filter(|b| {
                std::fs::metadata(b.join(r".git\FETCH_HEAD"))
                    .ok()
                    .and_then(|m| m.modified().ok())
                    .and_then(|t| t.elapsed().ok())
                    .is_none_or(|age| age > Duration::from_secs(15 * 60))
            })
            .collect();
        let failed = std::thread::scope(|s| {
            let hs: Vec<_> = stale
                .iter()
                .map(|b| tool::spawn_scoped(s, move || tool::run("git", &["-C", &b.to_string_lossy(), "pull", "--ff-only", "-q"]).is_err()))
                .collect();
            hs.into_iter().map(|h| h.join().unwrap_or(true)).filter(|x| *x).count()
        });
        if failed > 0 {
            f.add_warning("couldn't refresh a bucket, so this may be behind");
        }

        let (count, old) = scan(&root)?;
        // scoop refuses to update an app while a program from its folder runs.
        if !old.is_empty() {
            let apps_dir = sys::normalize(&root.join("apps")) + "\\";
            let names: Vec<String> = old.iter().map(|o| o.name.to_lowercase()).collect();
            let mut busy: Vec<String> = sys::processes()
                .iter()
                .filter_map(|p| {
                    let path = sys::normalize(Path::new(&p.path));
                    path.strip_prefix(&apps_dir).map(|rest| rest.split('\\').next().unwrap_or("").to_string())
                })
                .filter(|a| names.contains(a))
                .collect();
            busy.sort();
            busy.dedup();
            if !busy.is_empty() {
                f.add_warning(format!("close {} first: scoop won't update a running app", busy.join(", ")));
            }
        }
        let detail = old.iter().map(Behind::text).collect::<Vec<_>>().join(", ");
        let data = serde_json::json!({ "apps": old.iter().map(|o| o.name.as_str()).collect::<Vec<_>>() });
        Ok(Found { warning: f.warning, detail: Some(detail), data, ..Found::counted(format!("{count} apps"), old.len()) })
    }

    /// The check's data lists the newer apps; its detail only shows them. They update one at a
    /// time, so the bar counts apps and scoop's own lines show as they come.
    fn install(&self, c: &Check) -> Result<()> {
        let mut apps = apps_in(&c.data, &root()).unwrap_or_default();
        if apps.is_empty() {
            if c.data["apps"].as_array().is_some_and(|a| !a.is_empty()) {
                anyhow::bail!("none of the apps in the check is installed under scoop");
            }
            apps.push("*".into());
        }
        let n = apps.len();
        let title = if apps[0] == "*" { "scoop update *".to_string() } else { format!("scoop update {n} apps") };
        step::step(&title, || {
            let mut failed = Vec::new();
            let mut done = Vec::new();
            for (i, a) in apps.iter().enumerate() {
                step::counts(i as u64, n as u64, None);
                step::show(&format!("updating {a}"));
                // scoop.cmd runs scoop in a process of its own, so the clock keeps moving while
                // scoop downloads or unpacks without printing.
                let out = match tool::run("scoop.cmd", &["update", a]) {
                    Ok(o) => o,
                    Err(e) => {
                        failed.push(format!("{a} ({})", step::reason(&e)));
                        continue;
                    }
                };
                match out.iter().rev().find(|l| l.contains("ERROR") || l.contains("couldn't")) {
                    None => done.push(a.clone()),
                    Some(bad) => {
                        let mut why = bad.trim().trim_start_matches("ERROR").trim().to_string();
                        if why.contains("still running") {
                            why = "it's running; close it and try again".into();
                        }
                        failed.push(format!("{a} ({why})"));
                    }
                }
            }
            step::counts(n as u64, n as u64, None);
            // scoop keeps the old version's folder and both downloads; the updated apps drop them.
            if !done.is_empty() {
                step::show("removing old versions and cached downloads");
                let mut args = vec!["cleanup"];
                args.extend(done.iter().map(String::as_str));
                args.push("--cache");
                let _ = tool::run("scoop.cmd", &args);
            }
            if !failed.is_empty() {
                // The failure first, as the summary line is cut to the window; what did update
                // shows dimmed under it.
                let detail = if done.is_empty() { vec![] } else { vec![format!("updated: {}", done.join(", "))] };
                return Err(fail_detail(format!("{} · {} of {n} updated", failed.join("; "), done.len()), detail));
            }
            step::note(apps.join(", "));
            Ok(())
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn put(root: &Path, file: &str, text: &str) {
        let f = root.join(file);
        std::fs::create_dir_all(f.parent().unwrap()).unwrap();
        std::fs::write(f, text).unwrap();
    }

    #[test]
    fn the_check_compares_each_app_with_its_bucket_and_install_reads_the_detail_back() {
        let root = std::env::temp_dir().join(format!("update-scoop-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let app = |name: &str, version: &str, bucket: &str, hold: bool| {
            put(&root, &format!(r"apps\{name}\current\manifest.json"), &format!(r#"{{"version":"{version}"}}"#));
            put(&root, &format!(r"apps\{name}\current\install.json"), &format!(r#"{{"bucket":"{bucket}","hold":{hold}}}"#));
        };
        // a: behind, its bucket keeps manifests in bucket\.
        app("a", "1.0", "main", false);
        put(&root, r"buckets\main\bucket\a.json", r#"{"version":"1.1"}"#);
        // b: behind but held.
        app("b", "1.0", "main", true);
        put(&root, r"buckets\main\bucket\b.json", r#"{"version":"2.0"}"#);
        // c: its own manifest.json is not scoop's; scoop's is scoop-manifest.json, saved with a BOM.
        put(&root, r"apps\c\current\manifest.json", r#"{"name":"not scoop's"}"#);
        put(&root, r"apps\c\current\scoop-manifest.json", "\u{feff}{\"version\":\"2.9\"}");
        put(&root, r"apps\c\current\scoop-install.json", r#"{"bucket":"extras"}"#);
        // extras keeps its manifests at its top level.
        put(&root, r"buckets\extras\c.json", r#"{"version":"3.0"}"#);
        // scoop itself is never a row.
        app("scoop", "0.1", "main", false);
        let (count, old) = scan(&root).unwrap();
        let text: Vec<String> = old.iter().map(Behind::text).collect();
        assert_eq!((count, text), (3, vec!["a 1.0 → 1.1".to_string(), "c 2.9 → 3.0".to_string()]));
        let data = |old: &[Behind]| serde_json::json!({ "apps": old.iter().map(|o| o.name.as_str()).collect::<Vec<_>>() });
        assert_eq!(apps_in(&data(&old), &root).unwrap(), ["a", "c"]);
        // A bucket's version text can't add an argument: names come from the data, not the detail.
        app("d", "1.0", "main", false);
        put(&root, r"buckets\main\bucket\d.json", r#"{"version":"1.1, *"}"#);
        let (_, old) = scan(&root).unwrap();
        assert_eq!(apps_in(&data(&old), &root).unwrap(), ["a", "c", "d"]);
        // Names that aren't folders of apps, or look like options, are dropped.
        let bad = serde_json::json!({ "apps": ["a", "*", "--force", "-g", "zz", "..\\buckets", ""] });
        assert_eq!(apps_in(&bad, &root).unwrap(), ["a"]);
        assert!(apps_in(&serde_json::Value::Null, &root).is_none());
        let _ = std::fs::remove_dir_all(&root);
    }
}
