//! Start at sign-in: what was off before an update stays off after it. An installer often adds
//! its program back to the Run key, or marks it enabled again in Task Manager's list, though the
//! user had turned it off. Windows keeps that choice in an `Explorer\StartupApproved` value per
//! entry: the first byte is even when it starts, odd when it is off.

use std::path::PathBuf;
use winreg::RegKey;
use winreg::enums::*;

const RUN: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const RUN32: &str = r"Software\WOW6432Node\Microsoft\Windows\CurrentVersion\Run";
const APPROVED: &str = r"Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved";

/// The places a program can start from at sign-in, as Task Manager lists them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Place {
    UserRun,
    MachineRun,
    MachineRun32,
    UserFolder,
    MachineFolder,
}

impl Place {
    const ALL: [Place; 5] = [Place::UserRun, Place::MachineRun, Place::MachineRun32, Place::UserFolder, Place::MachineFolder];

    fn hive(self) -> winreg::HKEY {
        match self {
            Place::UserRun | Place::UserFolder => HKEY_CURRENT_USER,
            _ => HKEY_LOCAL_MACHINE,
        }
    }

    /// The StartupApproved subkey that holds the on or off of this place's entries.
    fn approved(self) -> &'static str {
        match self {
            Place::UserRun | Place::MachineRun => "Run",
            Place::MachineRun32 => "Run32",
            Place::UserFolder | Place::MachineFolder => "StartupFolder",
        }
    }

    /// The names of the entries here: Run key values, or the files in a Startup folder.
    fn names(self) -> Vec<String> {
        match self {
            Place::UserRun | Place::MachineRun | Place::MachineRun32 => {
                let key = if self == Place::MachineRun32 { RUN32 } else { RUN };
                RegKey::predef(self.hive()).open_subkey(key).map(|k| k.enum_values().flatten().map(|(n, _)| n).collect()).unwrap_or_default()
            }
            Place::UserFolder | Place::MachineFolder => {
                let Some(dir) = startup_folder(self) else { return Vec::new() };
                std::fs::read_dir(dir)
                    .into_iter()
                    .flatten()
                    .flatten()
                    .map(|e| e.file_name().to_string_lossy().into_owned())
                    .filter(|n| !n.eq_ignore_ascii_case("desktop.ini"))
                    .collect()
            }
        }
    }
}

fn startup_folder(p: Place) -> Option<PathBuf> {
    let base = match p {
        Place::UserFolder => std::env::var_os("APPDATA")?,
        _ => std::env::var_os("ProgramData")?,
    };
    Some(PathBuf::from(base).join(r"Microsoft\Windows\Start Menu\Programs\Startup"))
}

/// One entry and whether it starts. `approved` is its StartupApproved value, if it has one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub place: Place,
    pub name: String,
    pub approved: Option<Vec<u8>>,
}

impl Entry {
    /// No value means on: Windows writes one only when the entry is turned off or on in Task
    /// Manager or Settings.
    pub fn starts(&self) -> bool {
        self.approved.as_ref().and_then(|b| b.first()).is_none_or(|b| b % 2 == 0)
    }
}

/// Every entry that can start at sign-in, and whether it does.
pub fn snapshot() -> Vec<Entry> {
    let mut all = Vec::new();
    for place in Place::ALL {
        let approved = RegKey::predef(place.hive()).open_subkey(format!(r"{APPROVED}\{}", place.approved())).ok();
        for name in place.names() {
            let value = approved.as_ref().and_then(|k| k.get_raw_value(&name).ok()).map(|v| v.bytes.into_owned());
            all.push(Entry { place, name, approved: value });
        }
    }
    all
}

/// The entries to turn back off: on now, and either off before or not there at all (the user
/// had removed it, or the program never started at sign-in).
pub fn to_turn_off(before: &[Entry], after: &[Entry]) -> Vec<Entry> {
    after
        .iter()
        .filter(|a| a.starts())
        .filter(|a| before.iter().find(|b| b.place == a.place && b.name == a.name).is_none_or(|b| !b.starts()))
        .cloned()
        .collect()
}

/// The value Task Manager writes for an entry it turns off: 3, three zero bytes, then the time.
fn off_value() -> Vec<u8> {
    let mut ft = windows_sys::Win32::Foundation::FILETIME { dwLowDateTime: 0, dwHighDateTime: 0 };
    // SAFETY: writes the current time into a local struct.
    unsafe { windows_sys::Win32::System::SystemInformation::GetSystemTimeAsFileTime(&mut ft) };
    let mut v = vec![3, 0, 0, 0];
    v.extend(ft.dwLowDateTime.to_le_bytes());
    v.extend(ft.dwHighDateTime.to_le_bytes());
    v
}

/// Turns off what an install turned on, as Task Manager would, so the user can turn it on there
/// again. Returns the names turned off, and those that couldn't be (a machine-wide entry, from
/// a run that isn't elevated).
pub fn keep_choices(before: &[Entry]) -> (Vec<String>, Vec<String>) {
    let (mut off, mut failed) = (Vec::new(), Vec::new());
    for e in to_turn_off(before, &snapshot()) {
        let bytes = before.iter().find(|b| b.place == e.place && b.name == e.name).and_then(|b| b.approved.clone()).unwrap_or_else(off_value);
        let written = RegKey::predef(e.place.hive())
            .create_subkey(format!(r"{APPROVED}\{}", e.place.approved()))
            .and_then(|(k, _)| k.set_raw_value(&e.name, &winreg::RegValue { bytes: bytes.into(), vtype: REG_BINARY }));
        let name = crate::term::sanitize(e.name.trim());
        if written.is_ok() { off.push(name) } else { failed.push(name) }
    }
    (off, failed)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(place: Place, name: &str, first: Option<u8>) -> Entry {
        Entry { place, name: name.into(), approved: first.map(|b| vec![b, 0, 0, 0, 1, 2, 3, 4, 5, 6, 7, 8]) }
    }

    #[test]
    fn what_was_off_or_absent_and_is_on_now_is_turned_off() {
        let before = vec![
            entry(Place::UserRun, "Docker Desktop", Some(3)),
            entry(Place::UserRun, "Steam", Some(2)),
            entry(Place::UserRun, "Discord", None),
            entry(Place::MachineRun, "Helper", Some(7)),
        ];
        let after = vec![
            // Turned back on by its installer.
            entry(Place::UserRun, "Docker Desktop", Some(2)),
            // On before and after: the user's choice.
            entry(Place::UserRun, "Steam", Some(2)),
            entry(Place::UserRun, "Discord", None),
            // Its value removed, so it starts again.
            entry(Place::MachineRun, "Helper", None),
            // New with the update.
            entry(Place::UserFolder, "Tray.lnk", None),
            // New, but already off.
            entry(Place::UserRun, "Quiet", Some(3)),
        ];
        let off = to_turn_off(&before, &after);
        let names: Vec<&str> = off.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(names, ["Docker Desktop", "Helper", "Tray.lnk"]);
    }

    #[test]
    fn an_entry_is_matched_by_place_as_well_as_name() {
        let before = vec![entry(Place::UserRun, "X", Some(2))];
        let after = vec![entry(Place::MachineRun, "X", None)];
        assert_eq!(to_turn_off(&before, &after).len(), 1);
    }

    #[test]
    fn the_off_value_is_task_managers() {
        let v = off_value();
        assert_eq!((v.len(), v[0], &v[1..4]), (12, 3, &[0u8, 0, 0][..]));
        assert!(!Entry { place: Place::UserRun, name: "x".into(), approved: Some(v) }.starts());
    }

    /// Changes this user's startup list (a throwaway entry, removed after), so it runs only when
    /// asked: `cargo test -- --ignored startup`.
    #[test]
    #[ignore]
    fn an_entry_turned_on_by_an_install_is_turned_off_as_task_manager_would() {
        let name = format!("update-test-{}", std::process::id());
        let hkcu = RegKey::predef(HKEY_CURRENT_USER);
        let (run, _) = hkcu.create_subkey(RUN).unwrap();
        let (approved, _) = hkcu.create_subkey(format!(r"{APPROVED}\Run")).unwrap();
        run.set_value(&name, &r"C:\nowhere\x.exe").unwrap();
        approved.set_raw_value(&name, &winreg::RegValue { bytes: off_value().into(), vtype: REG_BINARY }).unwrap();
        let before = snapshot();
        // The installer turns it back on.
        approved.set_raw_value(&name, &winreg::RegValue { bytes: vec![2u8; 12].into(), vtype: REG_BINARY }).unwrap();
        let (off, failed) = keep_choices(&before);
        let now = snapshot().into_iter().find(|e| e.name == name);
        let _ = run.delete_value(&name);
        let _ = approved.delete_value(&name);
        assert!(off.contains(&name) && failed.is_empty(), "{off:?} {failed:?}");
        assert!(!now.unwrap().starts());
    }

    #[test]
    fn this_machine_can_be_read() {
        // Every entry has a place and a name; reading never fails the run.
        assert!(snapshot().iter().all(|e| !e.name.is_empty()));
    }
}
