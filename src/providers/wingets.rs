//! winget packages: one package per row, or a group of packages as one row.

use super::{Entry, Meta, Provider};
use crate::check::{self, Check, Found};
use crate::copies::Removal;
use crate::{step, sys, winget};
use anyhow::{Context, Result, bail};
use std::path::Path;

pub struct Winget {
    meta: Meta,
    id: String,
    any_major: bool,
    verb: String,
    extra: Vec<String>,
    /// Installed version from Windows' list of programs, for an install winget doesn't list.
    registry_name: Option<regex::Regex>,
    notes: bool,
    versions: bool,
    uninstall: bool,
    /// Uninstalling and installing the program leaves it as it was: nothing in the row says that
    /// its install needs more than winget's own.
    plain_install: bool,
    /// Several copies are wanted, so they are no warning.
    keep_copies: bool,
    notes_url: Option<String>,
    close: Close,
    keep_line: Option<super::keep_line::KeepLine>,
    /// Scheduled tasks stopped around an install or uninstall.
    stop_tasks: Vec<String>,
}

/// What must be closed before the installer can run: named processes, or anything running from
/// a folder that a registry value names.
pub struct Close {
    processes: Vec<String>,
    folder: Option<String>,
    label: Option<String>,
}

impl Close {
    pub fn new(e: &Entry) -> Self {
        Close { processes: e.close_processes.clone(), folder: e.close_folder.clone(), label: e.close_label.clone() }
    }

    /// "1 app.exe" or "12 helper.exe, 1 agent.exe", or None when nothing blocks.
    pub fn busy(&self) -> Option<String> {
        let mut procs = Vec::new();
        if !self.processes.is_empty() {
            procs.extend(sys::processes_named(&self.processes));
        }
        if let Some(dir) = self.folder.as_deref().and_then(sys::reg_value) {
            procs.extend(sys::processes_under(Path::new(&dir)));
        }
        (!procs.is_empty()).then(|| sys::count_names(&procs))
    }

    fn label(&self) -> String {
        self.label.as_deref().map(|l| format!(" ({l})")).unwrap_or_default()
    }

    pub fn warn(&self, f: &mut Found) {
        if f.update
            && let Some(b) = self.busy()
        {
            f.add_warning(format!("close {b} first{}", self.label()));
        }
    }

    /// A step that stops the install while something it needs closed runs.
    pub fn step(&self) -> Result<()> {
        if self.processes.is_empty() && self.folder.is_none() {
            return Ok(());
        }
        step::step("check that nothing blocks the installer", || match self.busy() {
            Some(b) => bail!("still running: {b}{}. Close it, then update again", self.label()),
            None => Ok(()),
        })
    }
}

impl Winget {
    pub fn new(e: &Entry) -> Result<Self> {
        let id = e.need("id", &e.id)?;
        crate::tasks::check_names(&e.stop_tasks).with_context(|| e.name.clone())?;
        Ok(Winget {
            meta: e.meta(Some(format!("winget: {id}")), "winget upgrade, silent"),
            any_major: e.any_major,
            verb: e.verb.clone().unwrap_or_else(|| "upgrade".into()),
            extra: e.extra.clone(),
            registry_name: e.registry_name.as_deref().map(regex::Regex::new).transpose()?,
            notes: e.notes.unwrap_or(true),
            versions: e.versions.unwrap_or(true),
            uninstall: e.uninstall.unwrap_or(true),
            plain_install: e.extra.is_empty() && e.verb.is_none() && e.keep_line_in.is_none(),
            keep_copies: match e.copies.as_deref() {
                None => false,
                Some("keep") => true,
                Some(v) => bail!("{}: copies is \"keep\" or left out, not {v:?}", e.name),
            },
            notes_url: e.notes_url.clone(),
            close: Close::new(e),
            keep_line: super::keep_line::KeepLine::new(e)?,
            stop_tasks: e.stop_tasks.clone(),
            id,
        })
    }
}

impl Winget {
    /// Whether the row's settings leave room for a removal of copies.
    fn may(&self, r: &Removal) -> bool {
        self.uninstall && (self.plain_install || !r.installs())
    }
}

impl Provider for Winget {
    fn meta(&self) -> &Meta {
        &self.meta
    }

    fn check(&self) -> Result<Found> {
        let mut f = match &self.registry_name {
            // Installed by hand, so winget doesn't list it: the version comes from Windows' list
            // of programs and the latest from `winget show`.
            Some(re) => {
                let app = sys::installed_programs(re, true, true).into_iter().next();
                let (latest, warning) = winget::shown_version(&self.id)?;
                let mut f = Found {
                    update: app.as_ref().is_some_and(|a| check::newer(&latest, &a.version)),
                    installed: app.map(|a| a.version),
                    latest: Some(latest),
                    warning,
                    ..Default::default()
                };
                f.hold_major(self.any_major);
                f
            }
            None => winget::check(&self.id, self.any_major, self.plain_install)?,
        };
        self.close.warn(&mut f);
        if let Some(c) = &mut f.copies {
            c.quiet = self.keep_copies;
            c.choices.retain(|x| self.may(&x.removal));
        }
        Ok(f)
    }

    fn install(&self, c: &Check) -> Result<()> {
        self.close.step()?;
        let before = self.keep_line.as_ref().map(|k| k.snapshot());
        crate::tasks::stopped_around(&self.stop_tasks, || winget::install(&self.id, &self.verb, &self.extra, c.version.as_deref()))?;
        if let (Some(k), Some(b)) = (&self.keep_line, &before) {
            k.apply(b)?;
        }
        Ok(())
    }

    fn has_notes(&self) -> bool {
        self.notes
    }
    fn notes_url(&self, _c: &Check) -> Result<Option<String>> {
        match &self.notes_url {
            Some(u) => Ok(Some(u.clone())),
            None => winget::notes_url(&self.id),
        }
    }
    fn has_versions(&self) -> bool {
        self.versions
    }
    fn versions(&self) -> Result<Vec<String>> {
        winget::versions(&self.id)
    }
    fn has_uninstall(&self) -> bool {
        self.uninstall
    }
    fn uninstall(&self, c: &Check) -> Result<()> {
        let Some(removal) = &c.removal else {
            return crate::tasks::stopped_around(&self.stop_tasks, || winget::uninstall(&self.id));
        };
        if !self.may(removal) {
            bail!("the list's settings for {} don't allow that, so nothing was removed", self.meta.name);
        }
        // It installs again, so what blocks an install stops it before anything is removed.
        if removal.installs() {
            self.close.step()?;
        }
        crate::tasks::stopped_around(&self.stop_tasks, || winget::remove_copies(&self.id, removal, c.latest.as_deref().unwrap_or_default(), self.plain_install))
    }
}

/// Several winget packages as one row (a set of runtimes, say): every package whose id is in
/// `ids` or matches one of `id_patterns`, unless it has a row of its own, whose settings the
/// group doesn't know. Each package behind updates in a step of its own, and one failure leaves
/// the others to update.
pub struct Group {
    meta: Meta,
    ids: Vec<String>,
    patterns: Vec<regex::Regex>,
    /// Ids in lowercase that have a row of their own.
    own_rows: Vec<String>,
}

impl Group {
    pub fn new(e: &Entry) -> Result<Self> {
        if e.ids.is_empty() && e.id_patterns.is_empty() {
            bail!("{}: kind winget-group needs ids or id_patterns", e.name);
        }
        Ok(Group {
            meta: e.meta(Some("winget".into()), "winget upgrade, silent, for each package behind"),
            ids: e.ids.clone(),
            own_rows: e.own_rows.clone(),
            patterns: e.id_patterns.iter().map(|p| regex::Regex::new(p)).collect::<Result<_, _>>()?,
        })
    }

    fn mine<'a>(&self, t: &'a [winget::Package]) -> Vec<&'a winget::Package> {
        let named = |id: &str| self.ids.iter().any(|i| i.eq_ignore_ascii_case(id)) || self.patterns.iter().any(|r| r.is_match(id));
        let mut v: Vec<_> = t.iter().filter(|p| named(&p.id) && !self.own_rows.contains(&p.id.to_ascii_lowercase())).collect();
        v.sort_by(|a, b| a.id.cmp(&b.id));
        v
    }
}

impl Provider for Group {
    fn meta(&self) -> &Meta {
        &self.meta
    }

    fn check(&self) -> Result<Found> {
        let l = winget::listing()?;
        let mine = self.mine(&l.rows);
        let behind: Vec<_> = mine.iter().filter(|p| !p.available.is_empty()).collect();
        Ok(Found {
            detail: Some(behind.iter().map(|p| format!("{} {} → {}", p.id, p.version, p.available)).collect::<Vec<_>>().join(", ")),
            data: serde_json::json!({ "ids": behind.iter().map(|p| p.id.clone()).collect::<Vec<_>>() }),
            warning: winget::source_warning(&l.failed_sources),
            ..Found::counted(format!("{} packages", mine.len()), behind.len())
        })
    }

    fn install(&self, c: &Check) -> Result<()> {
        let ids: Vec<String> = c.data["ids"].as_array().map(|a| a.iter().filter_map(|v| v.as_str().map(str::to_string)).collect()).unwrap_or_default();
        let mut failed = Vec::new();
        for id in &ids {
            if let Err(e) = winget::install(id, "upgrade", &[], None) {
                failed.push(format!("{id} ({}{})", step::reason(&e), gone_note(id)));
            }
        }
        if !failed.is_empty() {
            bail!("{} of {} failed: {}", failed.len(), ids.len(), failed.join("; "));
        }
        Ok(())
    }
}

/// A failed installer can take the package out of Windows' program list, and the group's next
/// check would then not count it at all. Empty when winget still lists it, or can't say.
fn gone_note(id: &str) -> String {
    winget::clear_cache();
    match winget::table() {
        Ok(t) => gone_text(id, &t),
        Err(_) => String::new(),
    }
}

fn gone_text(id: &str, t: &[winget::Package]) -> String {
    if t.iter().any(|p| p.id.eq_ignore_ascii_case(id)) {
        return String::new();
    }
    format!("; it is no longer installed, and \"winget install --id {id}\" puts it back")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn copies_is_keep_or_an_error() {
        let e = |v: &str| Entry { name: "x".into(), kind: "winget".into(), id: Some("a.b".into()), copies: Some(v.into()), ..Default::default() };
        assert!(Winget::new(&e("keep")).unwrap().keep_copies);
        assert!(Winget::new(&e("kept")).err().unwrap().to_string().contains("not \"kept\""));
    }

    #[test]
    fn a_row_with_an_install_of_its_own_is_never_cleaned_up() {
        let e = Entry { name: "x".into(), kind: "winget".into(), id: Some("a.b".into()), ..Default::default() };
        let one = Removal::One { version: "1".into(), left: "2".into(), repair: None };
        let repair = Removal::One { version: "1".into(), left: "2".into(), repair: Some(crate::copies::Repair { version: "2".into(), args: Vec::new() }) };
        let may = |e: Entry| {
            let w = Winget::new(&e).unwrap();
            [w.may(&Removal::CleanUp { version: "2".into() }), w.may(&repair), w.may(&one), w.may(&Removal::All)]
        };
        assert_eq!(may(e.clone()), [true; 4]);
        assert_eq!(may(Entry { extra: vec!["-u".into()], ..e.clone() }), [false, false, true, true]);
        assert_eq!(may(Entry { verb: Some("install".into()), ..e.clone() }), [false, false, true, true]);
        let kept = Entry { keep_line_in: Some(r"C:\x\*.cfg".into()), keep_line: Some("^a".into()), ..e.clone() };
        assert_eq!(may(kept), [false, false, true, true]);
        assert_eq!(may(Entry { uninstall: Some(false), ..e }), [false; 4]);
    }

    #[test]
    fn a_group_takes_its_ids_in_any_case_and_its_patterns() {
        let e = Entry { name: "g".into(), kind: "winget-group".into(), ids: vec!["ACME.Tool".into()], id_patterns: vec!["^Fab".into()], ..Default::default() };
        let pkg = |id: &str| winget::Package { id: id.into(), version: "1".into(), available: String::new(), name: id.into(), source: "winget".into() };
        let table = [pkg("acme.tool"), pkg("Fabrikam.Studio"), pkg("other")];
        let ids: Vec<&str> = Group::new(&e).unwrap().mine(&table).iter().map(|p| p.id.as_str()).collect();
        assert_eq!(ids, ["Fabrikam.Studio", "acme.tool"]);
        // A package with a row of its own is that row's, named by id or by pattern.
        for (own, left) in [("acme.tool", "Fabrikam.Studio"), ("fabrikam.studio", "acme.tool")] {
            let g = Group::new(&Entry { own_rows: vec![own.into()], ..e.clone() }).unwrap();
            assert_eq!(g.mine(&table).iter().map(|p| p.id.as_str()).collect::<Vec<_>>(), [left]);
        }
    }

    #[test]
    fn a_failed_package_no_longer_listed_says_how_to_get_it_back() {
        let pkg = |id: &str| winget::Package { id: id.into(), version: "1".into(), available: String::new(), name: id.into(), source: "winget".into() };
        assert_eq!(gone_text("namazso.PawnIO", &[pkg("namazso.pawnio")]), "");
        assert_eq!(
            gone_text("namazso.PawnIO", &[pkg("Python.Launcher")]),
            "; it is no longer installed, and \"winget install --id namazso.PawnIO\" puts it back"
        );
    }
}
