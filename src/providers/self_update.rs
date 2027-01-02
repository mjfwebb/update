//! The `update` row: this program, updated from the latest GitHub release of its own repo. It is
//! built in, not read from the list; `self_update = false` at the top of the list turns it off.

use super::{Meta, Provider};
use crate::check::{self, Check, Found};
use crate::{step, sys, tool};
use anyhow::{Result, anyhow, bail};
use std::path::Path;

pub const NAME: &str = "update";
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// owner/repo, from Cargo.toml's `repository`.
pub fn repo() -> &'static str {
    env!("CARGO_PKG_REPOSITORY").trim_start_matches("https://github.com/").trim_end_matches('/')
}

pub struct SelfUpdate {
    meta: Meta,
}

impl Default for SelfUpdate {
    fn default() -> Self {
        Self::new()
    }
}

impl SelfUpdate {
    pub fn new() -> Self {
        SelfUpdate {
            meta: Meta {
                name: NAME.into(),
                title: "update (this program)".into(),
                source: Some(format!("the latest release of github.com/{}", repo())),
                steps: Some("download update.exe and its signature, verify it against the built-in key, check that it runs, swap it in (the old copy goes at the next start)".into()),
                twins: Vec::new(),
            },
        }
    }
}

/// The keys releases are signed with (minisign 2, SLH-DSA, a post-quantum scheme): the current
/// one, whose secret half is a secret of the release workflow, and a standby whose secret is
/// kept offline, so a leak of the first doesn't strand every installed copy. A fork makes its own
/// pairs with `minisign -G -W`.
const RELEASE_KEYS: [&str; 2] = [include_str!("../../release.pub"), include_str!("../../release-next.pub")];

/// A release: its version, and the URLs of update.exe and its signature.
#[derive(Debug, PartialEq)]
pub struct Release {
    pub version: String,
    pub exe: String,
    pub sig: String,
}

/// The release in GitHub's JSON for one.
pub fn parse_release(rel: &serde_json::Value) -> Result<Release> {
    let tag = rel["tag_name"].as_str().ok_or_else(|| anyhow!("GitHub returned no release of {}", repo()))?;
    let asset = |name: &str| {
        rel["assets"]
            .as_array()
            .into_iter()
            .flatten()
            .find(|a| a["name"].as_str() == Some(name))
            .and_then(|a| a["browser_download_url"].as_str())
            .map(str::to_string)
            .ok_or_else(|| anyhow!("release {tag} has no {name}"))
    };
    Ok(Release { version: tag.trim_start_matches('v').to_string(), exe: asset("update.exe")?, sig: asset("update.exe.minisig")? })
}

/// The latest release, or None when the repo has none yet.
fn latest() -> Result<Option<Release>> {
    match tool::get_json(&format!("https://api.github.com/repos/{}/releases/latest", repo())) {
        Ok(r) => parse_release(&r).map(Some),
        Err(e) if tool::http_status(&e) == Some(404) => Ok(None),
        Err(e) => Err(e),
    }
}

/// Checks that `sig` is the signature of `bin` by one of `keys`, made for version `want`: the
/// workflow puts "update <version>" in the signed comment, so an older signed exe can't pass as
/// a newer one.
pub fn verify(keys: &[&str], bin: &[u8], sig: &str, want: &str) -> Result<()> {
    let sig = minisign_verify::Signature::decode(sig).map_err(|e| anyhow!("the signature file is broken: {e}"))?;
    let mut last = anyhow!("there is no release key");
    let mut signed = false;
    for key in keys {
        let key = minisign_verify::PublicKey::decode(key).map_err(|e| anyhow!("the built-in release key is broken: {e}"))?;
        match key.verify(bin, &sig, false) {
            Ok(()) => {
                signed = true;
                break;
            }
            Err(e) => last = anyhow!("the signature doesn't match: {e}"),
        }
    }
    if !signed {
        return Err(last);
    }
    if sig.trusted_comment() != format!("update {want}") {
        bail!("the signature is for \"{}\", not \"update {want}\"", sig.trusted_comment());
    }
    Ok(())
}

impl Provider for SelfUpdate {
    fn meta(&self) -> &Meta {
        &self.meta
    }

    fn check(&self) -> Result<Found> {
        let Some(rel) = latest()? else {
            return Ok(Found { installed: Some(VERSION.into()), detail: Some("no release published yet".into()), ..Default::default() });
        };
        Ok(Found {
            update: check::newer(&rel.version, VERSION),
            installed: Some(VERSION.into()),
            latest: Some(rel.version.clone()),
            data: serde_json::json!({ "url": rel.exe, "sig": rel.sig }),
            ..Default::default()
        })
    }

    fn install(&self, c: &Check) -> Result<()> {
        let (Some(url), Some(sig_url)) = (c.data["url"].as_str(), c.data["sig"].as_str()) else { bail!("the check found no download") };
        let want = c.latest.clone().unwrap_or_default();
        if ![url, sig_url].iter().all(|u| u.starts_with("https://")) {
            bail!("the release's download isn't an https link");
        }
        // An older release is signed too, so a check file that names one must not go back to it.
        if !check::strictly_newer(&want, VERSION) {
            bail!("{want} isn't newer than this update ({VERSION}), and update installs only a newer release of itself");
        }
        let dir = sys::TempDir::new("self")?;
        let (got, got_sig) = (dir.join("update.exe"), dir.join("update.exe.minisig"));
        step::step("download update.exe and its signature", || {
            // Read whole to verify: no more than a release of this program can be.
            tool::download_small(url, &got, 64 << 20)?;
            tool::download_small(sig_url, &got_sig, 64 << 10)
        })?;
        // The bytes that are verified are the bytes that run: they are written beside the exe,
        // where only whoever can write the exe's folder can swap them, and never run from TEMP.
        let exe = std::env::current_exe()?;
        let new = new_path(&exe);
        let bytes = std::fs::read(&got)?;
        step::step("verify the signature", || verify(&RELEASE_KEYS, &bytes, &std::fs::read_to_string(&got_sig)?, &want))?;
        let _ = std::fs::remove_file(&new);
        std::fs::write(&new, &bytes)?; // allowed: the exe's own folder, removed when the check fails; a torn file never passes the version check
        let run = step::step("check that it runs", || {
            let (_, out) = tool::version_output(&new)?;
            let said = out.join(" ");
            if said.trim() != format!("update {want}") {
                bail!("it says \"{}\", not \"update {want}\"", said.trim());
            }
            Ok(())
        });
        if let Err(e) = run {
            let _ = std::fs::remove_file(&new);
            return Err(e);
        }
        step::step(&format!("swap it in for {}", exe.display()), || swap(&new, &exe))
    }

    fn has_notes(&self) -> bool {
        true
    }

    fn notes_url(&self, c: &Check) -> Result<Option<String>> {
        Ok(Some(match &c.latest {
            Some(v) => format!("https://github.com/{}/releases/tag/v{v}", repo()),
            None => format!("https://github.com/{}/releases", repo()),
        }))
    }
}

/// Puts `new` where `exe` is. A running exe can't be overwritten on Windows but can be renamed,
/// so it moves aside to `.old` first, and comes back if the rename of `new` fails.
pub fn swap(new: &Path, exe: &Path) -> Result<()> {
    let old = old_path(exe);
    let _ = std::fs::remove_file(&old);
    if old.exists() {
        bail!("{} is still in use; close every update window and try again", old.display());
    }
    std::fs::rename(exe, &old)?;
    if let Err(e) = std::fs::rename(new, exe) {
        let _ = std::fs::rename(&old, exe);
        return Err(e.into());
    }
    Ok(())
}

/// Where a verified download waits beside the exe.
pub fn new_path(exe: &Path) -> std::path::PathBuf {
    exe.with_extension("exe.new")
}

pub fn old_path(exe: &Path) -> std::path::PathBuf {
    exe.with_extension("exe.old")
}

/// Removes the copy a self-update moved aside, once nothing runs it.
pub fn remove_old() {
    if let Ok(exe) = std::env::current_exe() {
        let _ = std::fs::remove_file(old_path(&exe));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const TEST_KEY: &str = include_str!("../../tests/fixtures/test-release.pub");
    const BIN: &[u8] = include_bytes!("../../tests/fixtures/test-release.bin");
    const SIG: &str = include_str!("../../tests/fixtures/test-release.bin.minisig");

    #[test]
    fn a_download_runs_only_with_a_signature_for_its_version() {
        verify(&[TEST_KEY], BIN, SIG, "1.2.0").unwrap();
        // One byte changed.
        let mut bad = BIN.to_vec();
        bad[0] ^= 1;
        assert!(format!("{:#}", verify(&[TEST_KEY], &bad, SIG, "1.2.0").unwrap_err()).contains("doesn't match"));
        // An older signed exe offered as a newer version.
        assert!(format!("{:#}", verify(&[TEST_KEY], BIN, SIG, "1.3.0").unwrap_err()).contains("not \"update 1.3.0\""));
        // Signed by another key: the real release key.
        assert!(verify(&RELEASE_KEYS, BIN, SIG, "1.2.0").is_err());
        assert!(verify(&[TEST_KEY], BIN, "not a signature", "1.2.0").is_err());
    }

    #[test]
    fn a_signature_passes_only_from_one_of_the_two_keys() {
        // The test key stands in for either built-in key, in either place.
        verify(&[TEST_KEY, RELEASE_KEYS[1]], BIN, SIG, "1.2.0").unwrap();
        verify(&[RELEASE_KEYS[0], TEST_KEY], BIN, SIG, "1.2.0").unwrap();
        // A third key, the signer here, is no key of the pair.
        assert!(format!("{:#}", verify(&RELEASE_KEYS, BIN, SIG, "1.2.0").unwrap_err()).contains("doesn't match"));
        // The standby is a key of its own, not a copy of the current one.
        let id = |k: &str| minisign_verify::PublicKey::decode(k).unwrap();
        assert_ne!(RELEASE_KEYS[0].lines().nth(1), RELEASE_KEYS[1].lines().nth(1));
        id(RELEASE_KEYS[0]);
        id(RELEASE_KEYS[1]);
    }

    #[test]
    fn the_release_json_gives_the_version_and_both_downloads() {
        let rel = serde_json::json!({"tag_name": "v1.2.0", "assets": [
            {"name": "update.exe", "browser_download_url": "https://x/update.exe"},
            {"name": "update.exe.minisig", "browser_download_url": "https://x/update.exe.minisig"}]});
        assert_eq!(
            parse_release(&rel).unwrap(),
            Release { version: "1.2.0".into(), exe: "https://x/update.exe".into(), sig: "https://x/update.exe.minisig".into() }
        );
        let unsigned = serde_json::json!({"tag_name": "v1.2.0", "assets": [{"name": "update.exe", "browser_download_url": "u"}]});
        assert!(format!("{:#}", parse_release(&unsigned).unwrap_err()).contains("has no update.exe.minisig"));
        assert!(format!("{:#}", parse_release(&serde_json::json!({"tag_name": "v1", "assets": []})).unwrap_err()).contains("has no update.exe"));
    }

    #[test]
    fn an_older_release_or_a_plain_http_link_is_refused_before_any_download() {
        let check = |latest: &str, url: &str| Check {
            latest: Some(latest.into()),
            data: serde_json::json!({ "url": url, "sig": format!("{url}.minisig") }),
            ..Default::default()
        };
        // Port 9 is never answered: a download would fail with another message.
        let e = SelfUpdate::new().install(&check("0.0.1", "https://127.0.0.1:9/u.exe")).unwrap_err();
        assert!(e.to_string().contains("isn't newer than this update"), "{e:#}");
        // The running version's own release candidate, and the running version itself.
        for same in [format!("{VERSION}-rc.1"), VERSION.to_string(), format!("{VERSION}+build")] {
            let e = SelfUpdate::new().install(&check(&same, "https://127.0.0.1:9/u.exe")).unwrap_err();
            assert!(e.to_string().contains("isn't newer than this update"), "{same}: {e:#}");
        }
        let e = SelfUpdate::new().install(&check("999.0.0", "http://127.0.0.1:9/u.exe")).unwrap_err();
        assert!(e.to_string().contains("isn't an https link"), "{e:#}");
    }

    #[test]
    fn the_repo_comes_from_cargo_toml() {
        assert_eq!(repo().split('/').count(), 2, "{}", repo());
    }

    #[test]
    fn a_swap_moves_the_old_exe_aside_and_puts_the_new_one_in_place() {
        let dir = std::env::temp_dir().join(format!("update-swap-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let (exe, new) = (dir.join("update.exe"), dir.join("new.exe"));
        std::fs::write(&exe, "old").unwrap();
        std::fs::write(&new, "new").unwrap();
        swap(&new, &exe).unwrap();
        assert_eq!(std::fs::read_to_string(&exe).unwrap(), "new");
        assert_eq!(std::fs::read_to_string(old_path(&exe)).unwrap(), "old");
        // Again: the last .old goes first.
        std::fs::write(&new, "newer").unwrap();
        swap(&new, &exe).unwrap();
        assert_eq!(std::fs::read_to_string(old_path(&exe)).unwrap(), "new");
        assert_eq!(new_path(&exe).file_name().unwrap(), "update.exe.new");
        assert!(!new.exists(), "the new file is moved, not copied");
        // A swap that fails puts the old exe back.
        assert!(swap(&dir.join("missing.exe"), &exe).is_err());
        assert_eq!(std::fs::read_to_string(&exe).unwrap(), "newer");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
