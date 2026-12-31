//! Windows: the registry, processes, signatures, elevation and folders.

use crate::step;
use anyhow::{Result, anyhow, bail};
use std::path::{Path, PathBuf};
use winreg::RegKey;
use winreg::enums::*;

#[cfg(not(test))]
pub fn local_dir() -> PathBuf {
    PathBuf::from(std::env::var("LOCALAPPDATA").unwrap_or_else(|_| ".".into())).join("update")
}

/// In unit tests, a folder of this test process: no test can read or change the user's state.
#[cfg(test)]
pub fn local_dir() -> PathBuf {
    temp().join(format!("update-test-local-{}", std::process::id()))
}

pub fn home() -> PathBuf {
    PathBuf::from(std::env::var("USERPROFILE").unwrap_or_else(|_| ".".into()))
}

pub fn temp() -> PathBuf {
    std::env::temp_dir()
}

/// A folder in temp that is deleted, with what is in it, when this goes out of scope: on an
/// error and a panic too. `keep` leaves it, for a file the user is told about.
pub struct TempDir(Option<PathBuf>);

impl TempDir {
    pub fn new(label: &str) -> Result<TempDir> {
        Ok(TempDir(Some(new_temp_dir(label)?)))
    }

    pub fn path(&self) -> &Path {
        self.0.as_deref().unwrap()
    }

    pub fn join(&self, p: impl AsRef<Path>) -> PathBuf {
        self.path().join(p)
    }

    /// Leaves the folder in temp.
    pub fn keep(mut self) -> PathBuf {
        self.0.take().unwrap()
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        if let Some(p) = &self.0 {
            let _ = std::fs::remove_dir_all(p);
        }
    }
}

/// Deletes the temp folders of a process that was ended before it could: they carry its id.
pub fn remove_temp_dirs_of(pid: u32) {
    let Ok(all) = std::fs::read_dir(temp()) else { return };
    let tag = format!("-{pid}-");
    for e in all.flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        if name.starts_with("update-") && name.contains(&tag) && e.path().is_dir() {
            let _ = std::fs::remove_dir_all(e.path());
        }
    }
}

/// A new, empty folder in temp named `update-<label>-<pid>-<random>`. It is never one that
/// already exists, so nothing another user or an earlier run put in temp is used.
pub fn new_temp_dir(label: &str) -> Result<PathBuf> {
    use std::hash::{BuildHasher, Hasher};
    for _ in 0..8 {
        let r = std::hash::RandomState::new().build_hasher().finish();
        let p = temp().join(format!("update-{label}-{}-{r:016x}", std::process::id()));
        match create_private_dir(&p) {
            Ok(()) => return Ok(p),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(anyhow!("couldn't make {}: {e}", p.display())),
        }
    }
    bail!("couldn't make a new folder in {}", temp().display())
}

/// Makes `p` with a DACL of its own: this user, SYSTEM and Administrators, full control, passed
/// on to what is inside, and nothing inherited from temp. On a temp other users can write, no
/// other user can then plant or swap a file in it.
fn create_private_dir(p: &Path) -> std::io::Result<()> {
    use windows_sys::Win32::Foundation::{FALSE, LocalFree};
    use windows_sys::Win32::Security::Authorization::{ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1};
    use windows_sys::Win32::Security::SECURITY_ATTRIBUTES;
    use windows_sys::Win32::Storage::FileSystem::CreateDirectoryW;
    let sddl = wide(&format!("D:PAI(A;OICI;FA;;;{})(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)", user_sid()?));
    let path = wide(&p.to_string_lossy());
    // SAFETY: the SDDL and path are NUL-terminated and outlive the calls; the descriptor Windows
    // allocates is freed once, after the directory is made.
    unsafe {
        let mut sd = std::ptr::null_mut();
        if ConvertStringSecurityDescriptorToSecurityDescriptorW(sddl.as_ptr(), SDDL_REVISION_1, &mut sd, std::ptr::null_mut()) == 0 {
            return Err(std::io::Error::last_os_error());
        }
        let sa = SECURITY_ATTRIBUTES { nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32, lpSecurityDescriptor: sd, bInheritHandle: FALSE };
        let made = CreateDirectoryW(path.as_ptr(), &sa);
        let err = std::io::Error::last_os_error();
        LocalFree(sd);
        if made == 0 { Err(err) } else { Ok(()) }
    }
}

/// This user's SID as text ("S-1-5-21-...").
fn user_sid() -> std::io::Result<String> {
    use windows_sys::Win32::Foundation::{CloseHandle, LocalFree};
    use windows_sys::Win32::Security::Authorization::ConvertSidToStringSidW;
    use windows_sys::Win32::Security::{GetTokenInformation, TOKEN_QUERY, TOKEN_USER, TokenUser};
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
    // SAFETY: the buffer is passed with its length and read as a TOKEN_USER only after Windows
    // filled it (8-byte aligned by the u64 backing); the token and the string Windows allocates
    // are each released once.
    unsafe {
        let mut token = std::ptr::null_mut();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) == 0 {
            return Err(std::io::Error::last_os_error());
        }
        let mut buf = [0u64; 64];
        let mut len = 0u32;
        let got = GetTokenInformation(token, TokenUser, buf.as_mut_ptr().cast(), std::mem::size_of_val(&buf) as u32, &mut len);
        let err = std::io::Error::last_os_error();
        CloseHandle(token);
        if got == 0 {
            return Err(err);
        }
        let mut s = std::ptr::null_mut();
        if ConvertSidToStringSidW((*buf.as_ptr().cast::<TOKEN_USER>()).User.Sid, &mut s) == 0 {
            return Err(std::io::Error::last_os_error());
        }
        let n = (0..).take_while(|&i| *s.add(i) != 0).count();
        let text = String::from_utf16_lossy(std::slice::from_raw_parts(s, n));
        LocalFree(s.cast());
        Ok(text)
    }
}

/// For tests: Git for Windows' git.exe, which carries its own signature (Windows' own files are
/// signed in catalogs, which `check_signature` doesn't read). None skips the test, except on CI,
/// where a skipped signature test would hide a broken check.
#[cfg(test)]
pub fn signed_exe() -> Option<PathBuf> {
    let found = reg_value(r"HKLM\SOFTWARE\GitForWindows\InstallPath").map(|d| PathBuf::from(d).join(r"cmd\git.exe")).filter(|p| p.exists());
    if found.is_none() {
        assert!(std::env::var_os("CI").is_none(), "CI needs Git for Windows for the signature tests");
        eprintln!("skipped: Git for Windows isn't installed");
    }
    found
}

pub fn local_app_data() -> PathBuf {
    PathBuf::from(std::env::var("LOCALAPPDATA").unwrap_or_else(|_| ".".into()))
}

/// A program of Windows' own, from the system folder as Windows reports it: never one found on
/// PATH, beside this exe, or through an environment variable, which another program can set.
/// Every Windows tool this program runs is found here.
pub fn system_exe(name: &str) -> PathBuf {
    system_dir().join(name)
}

/// Windows' system folder, as Windows reports it.
pub fn system_dir() -> &'static Path {
    static DIR: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();
    DIR.get_or_init(|| {
        let mut buf = [0u16; 260];
        // SAFETY: the buffer and its length are passed together; the call writes at most that.
        let n = unsafe { windows_sys::Win32::System::SystemInformation::GetSystemDirectoryW(buf.as_mut_ptr(), buf.len() as u32) } as usize;
        if n == 0 || n >= buf.len() { PathBuf::from(r"C:\Windows\System32") } else { PathBuf::from(String::from_utf16_lossy(&buf[..n])) }
    })
}

/// The variable that stops Windows (cmd.exe, CreateProcess, SearchPath) from looking in the
/// current folder for a program started by a bare name.
pub const NO_CURRENT_DIR_IN_PATH: &str = "NoDefaultCurrentDirectoryInExePath";

/// Moves this process out of the folder it was started in, and keeps its children from looking
/// there for programs: a folder someone else filled (a cloned repo with a rust-toolchain.toml)
/// decides nothing this program starts. Run once, before any thread starts and before a
/// relative path is used (`providers::pin_config_path` makes the config one absolute first).
pub fn leave_current_folder() {
    let _ = std::env::set_current_dir(system_dir());
    // SAFETY: called at the start of main, when no other thread exists to read the environment.
    unsafe { std::env::set_var(NO_CURRENT_DIR_IN_PATH, "1") };
}

/// Windows PowerShell, never a `powershell` found earlier on PATH.
pub fn windows_powershell() -> PathBuf {
    system_exe(r"WindowsPowerShell\v1.0\powershell.exe")
}

/// One argument quoted for a command line by the rules CommandLineToArgvW reads it with.
pub fn quote_arg(a: &str) -> String {
    if !a.is_empty() && !a.contains([' ', '\t', '"']) {
        return a.to_string();
    }
    let mut out = String::from("\"");
    let mut slashes = 0;
    for ch in a.chars() {
        if ch == '\\' {
            slashes += 1;
            continue;
        }
        // Backslashes count only before a quote: there they double, and the quote gets one more.
        let n = if ch == '"' { slashes * 2 + 1 } else { slashes };
        out.extend(std::iter::repeat_n('\\', n));
        out.push(ch);
        slashes = 0;
    }
    out.extend(std::iter::repeat_n('\\', slashes * 2));
    out.push('"');
    out
}

fn local_time() -> windows_sys::Win32::Foundation::SYSTEMTIME {
    // SAFETY: SYSTEMTIME is plain integers, so zeroed is valid, and GetLocalTime only writes it.
    unsafe {
        let mut t = std::mem::zeroed();
        windows_sys::Win32::System::SystemInformation::GetLocalTime(&mut t);
        t
    }
}

/// The local time as yyyy-MM-dd-HHmmss, for log names.
pub fn local_stamp() -> String {
    let t = local_time();
    format!("{:04}-{:02}-{:02}-{:02}{:02}{:02}", t.wYear, t.wMonth, t.wDay, t.wHour, t.wMinute, t.wSecond)
}

/// The local time as HH:mm.
pub fn local_hhmm() -> String {
    let t = local_time();
    format!("{:02}:{:02}", t.wHour, t.wMinute)
}

/// What tells a file apart from every other on this PC, the same for all its hard links. None when
/// it can't be read.
pub fn file_id(path: &Path) -> Option<String> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{BY_HANDLE_FILE_INFORMATION, GetFileInformationByHandle};
    let file = std::fs::File::open(path).ok()?;
    let mut i = BY_HANDLE_FILE_INFORMATION::default();
    // SAFETY: the handle is open for the call, and `i` is a struct of the kind it fills in.
    if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut i) } == 0 {
        return None;
    }
    Some(format!("{:08x}-{:08x}{:08x}", i.dwVolumeSerialNumber, i.nFileIndexHigh, i.nFileIndexLow))
}

// --- registry -----------------------------------------------------------------------------------

/// One program in Windows' list of installed programs.
#[derive(Debug, Clone)]
pub struct Installed {
    pub name: String,
    pub version: String,
}

pub const UNINSTALL: &str = r"Software\Microsoft\Windows\CurrentVersion\Uninstall";
pub const UNINSTALL_WOW: &str = r"Software\WOW6432Node\Microsoft\Windows\CurrentVersion\Uninstall";

/// The installed programs whose display name matches `re`, from the per-user and machine lists.
pub fn installed_programs(re: &regex::Regex, user: bool, machine: bool) -> Vec<Installed> {
    let named = entries_named(user, machine, &|name| re.is_match(name));
    named.into_iter().map(|e| Installed { name: e.name, version: e.version }).collect()
}

/// One entry of Windows' list of installed programs, as the registry has it.
#[derive(Debug, Clone)]
pub struct UninstallEntry {
    /// The entry's registry key: a product code for an MSI.
    pub key: String,
    /// Where the key is, which tells apart two of one name (the 32-bit list has its own).
    pub place: String,
    /// Installed for this user alone.
    pub user: bool,
    pub name: String,
    pub version: String,
    /// Where it says it is installed; many entries don't.
    pub folder: Option<String>,
    pub msi: bool,
}

/// Every named entry of the per-user and machine lists.
pub fn uninstall_entries(user: bool, machine: bool) -> Vec<UninstallEntry> {
    entries_named(user, machine, &|_| true)
}

/// The entry at a place, as `UninstallEntry` has it.
pub fn uninstall_entry(place: &str) -> Option<UninstallEntry> {
    let (hive, path) = hive_of(place)?;
    let (path, key) = path.rsplit_once('\\')?;
    read_entry(&RegKey::predef(hive).open_subkey(path).ok()?, hive, path, key.to_string(), &|_| true)
}

/// The registry key at a place, for the values `UninstallEntry` lacks.
pub fn entry_key(place: &str) -> Option<RegKey> {
    let (hive, path) = hive_of(place)?;
    RegKey::predef(hive).open_subkey(path).ok()
}

fn hive_of(place: &str) -> Option<(winreg::HKEY, &str)> {
    let (hive, path) = place.split_once('\\')?;
    Some((if hive == "HKCU" { HKEY_CURRENT_USER } else { HKEY_LOCAL_MACHINE }, path))
}

fn entries_named(user: bool, machine: bool, wanted: &dyn Fn(&str) -> bool) -> Vec<UninstallEntry> {
    let mut found = Vec::new();
    let mut places = Vec::new();
    if user {
        places.push((HKEY_CURRENT_USER, UNINSTALL));
    }
    if machine {
        places.push((HKEY_LOCAL_MACHINE, UNINSTALL));
        places.push((HKEY_LOCAL_MACHINE, UNINSTALL_WOW));
    }
    for (hive, path) in places {
        let Ok(root) = RegKey::predef(hive).open_subkey(path) else { continue };
        found.extend(root.enum_keys().flatten().filter_map(|k| read_entry(&root, hive, path, k, wanted)));
    }
    found
}

/// The entry `key` of a list, when it has a name that is `wanted`: only then is the rest read.
fn read_entry(root: &RegKey, hive: winreg::HKEY, path: &str, key: String, wanted: &dyn Fn(&str) -> bool) -> Option<UninstallEntry> {
    let sub = root.open_subkey(&key).ok()?;
    let name = sub.get_value::<String, _>("DisplayName").ok().filter(|n| wanted(n))?;
    Some(UninstallEntry {
        name,
        version: sub.get_value::<String, _>("DisplayVersion").unwrap_or_default(),
        folder: sub.get_value::<String, _>("InstallLocation").ok().map(|f| f.trim().trim_matches('"').to_string()).filter(|f| !f.is_empty()),
        msi: sub.get_value::<u32, _>("WindowsInstaller").is_ok_and(|n| n == 1),
        user: hive == HKEY_CURRENT_USER,
        place: format!(r"{}\{path}\{key}", if hive == HKEY_CURRENT_USER { "HKCU" } else { "HKLM" }),
        key,
    })
}

/// The one folder an entry's program is in, by its true path (variables, short names and links
/// resolved), so two can be compared. None when Windows doesn't say, or names several.
pub fn entry_folder(e: &UninstallEntry) -> Option<String> {
    let said = match &e.folder {
        Some(f) => vec![expand_env(f)],
        None if e.msi => msi_folders(&e.key),
        None => Vec::new(),
    };
    program_folder(said.iter().filter_map(|f| true_path(Path::new(f))).collect(), &common_places())
}

/// Folders where many programs put files, so being there says nothing of where a program is.
struct CommonPlaces {
    /// Nothing under these is a program's own folder.
    under: Vec<String>,
    /// These hold programs' folders and are none themselves.
    roots: Vec<String>,
}

fn common_places() -> CommonPlaces {
    let all = |v: &[&str]| v.iter().map(|p| expand_env(p)).filter(|p| !p.contains('%')).map(|p| normalize(Path::new(&p))).collect();
    CommonPlaces {
        under: all(&[
            "%SystemRoot%",
            "%ProgramData%",
            "%PUBLIC%",
            r"%APPDATA%\Microsoft",
            r"%USERPROFILE%\Desktop",
            "%CommonProgramFiles%",
            "%CommonProgramFiles(x86)%",
        ]),
        roots: all(&["%SystemDrive%", "%ProgramFiles%", "%ProgramFiles(x86)%", "%USERPROFILE%", "%APPDATA%", "%LOCALAPPDATA%", r"%LOCALAPPDATA%\Programs"]),
    }
}

/// Of the folders a program has files in, the one that holds the others, once the common ones
/// are left out.
fn program_folder(folders: Vec<String>, common: &CommonPlaces) -> Option<String> {
    let inside = |f: &str, of: &str| f.strip_prefix(of).is_some_and(|rest| rest.is_empty() || rest.starts_with('\\'));
    let own: Vec<(String, String)> = folders
        .into_iter()
        .map(|f| (normalize(Path::new(&f)), f))
        .filter(|(n, _)| !common.under.iter().any(|c| inside(n, c)) && !common.roots.contains(n) && n.contains('\\'))
        .collect();
    let top = own.iter().min_by_key(|(n, _)| n.len())?;
    own.iter().all(|(n, _)| inside(n, &top.0)).then(|| top.1.trim_end_matches('\\').to_string())
}

fn true_path(p: &Path) -> Option<String> {
    // A relative path would be read against this program's own folder.
    let full = p.is_absolute().then(|| std::fs::canonicalize(p).ok())??;
    let s = full.to_string_lossy().into_owned();
    Some(s.strip_prefix(r"\\?\").filter(|s| !s.starts_with("UNC")).map(str::to_string).unwrap_or(s))
}

/// Whether a file is a program, and not the uninstaller, which can stay behind alone.
pub fn is_program(file: &Path) -> bool {
    let name = file.file_name().unwrap_or_default().to_string_lossy().to_lowercase();
    name.ends_with(".exe") && !name.starts_with("unins")
}

/// The architecture of the programs in a folder, as winget names it. None when they differ, or
/// there are none.
pub fn architecture(folder: &Path) -> Option<&'static str> {
    let programs = std::fs::read_dir(folder).ok()?.flatten().map(|f| f.path()).filter(|f| is_program(f));
    let mut found: Vec<Option<&'static str>> = programs.map(|f| machine(&f)).collect();
    found.dedup();
    if let [one] = found[..] { one } else { None }
}

/// The machine an .exe is built for, from its header.
fn machine(exe: &Path) -> Option<&'static str> {
    use std::io::{Read, Seek, SeekFrom};
    let mut f = std::fs::File::open(exe).ok()?;
    let (mut at, mut head) = ([0; 4], [0; 6]);
    f.seek(SeekFrom::Start(0x3c)).ok()?;
    f.read_exact(&mut at).ok()?;
    f.seek(SeekFrom::Start(u32::from_le_bytes(at).into())).ok()?;
    f.read_exact(&mut head).ok()?;
    match (&head[..4], u16::from_le_bytes([head[4], head[5]])) {
        (b"PE\0\0", 0x014c) => Some("x86"),
        (b"PE\0\0", 0x8664) => Some("x64"),
        (b"PE\0\0", 0xaa64) => Some("arm64"),
        _ => None,
    }
}

/// The Start menu's shortcuts, of all users and of this one, that name `folder`.
pub fn start_menu_shortcuts(folder: &str) -> Vec<String> {
    let menus = [r"%ProgramData%\Microsoft\Windows\Start Menu", r"%APPDATA%\Microsoft\Windows\Start Menu"];
    let links = menus.iter().flat_map(|m| files_under(Path::new(&expand_env(m))));
    let mut found: Vec<String> = links
        .filter(|(f, size)| f.extension().is_some_and(|e| e.eq_ignore_ascii_case("lnk")) && *size < 1 << 20)
        .filter(|(f, _)| std::fs::read(f).is_ok_and(|b| names_folder(&b, folder)))
        .map(|(f, _)| f.to_string_lossy().into_owned())
        .collect();
    found.sort();
    found
}

/// Whether a shortcut file holds a path in `folder`. It has its target as text, in the PC's
/// 8-bit letters, in UTF-16 or in both.
fn names_folder(link: &[u8], folder: &str) -> bool {
    let want = format!("{}\\", folder.trim_end_matches('\\')).to_lowercase();
    let wide = |b: &[u8]| String::from_utf16_lossy(&b.as_chunks::<2>().0.iter().map(|c| u16::from_le_bytes(*c)).collect::<Vec<_>>()).to_lowercase();
    // A UTF-16 text can start at an odd byte.
    String::from_utf8_lossy(link).to_lowercase().contains(&want) || (0..2).any(|i| link.get(i..).is_some_and(|b| wide(b).contains(&want)))
}

/// This user's desktop, wherever OneDrive or a policy put it, and the one all users share.
pub fn desktops() -> Vec<PathBuf> {
    use windows_sys::Win32::UI::Shell::{CSIDL_COMMON_DESKTOPDIRECTORY, CSIDL_DESKTOPDIRECTORY, SHGetFolderPathW};
    let path = |id: u32| {
        // The size the call writes at most. The newer SHGetKnownFolderPath gives a string to free,
        // with a function whose DLL would then load at every start of this program.
        let mut buf = [0u16; 260];
        // SAFETY: the buffer has the length the call asks for, and lives until it returns.
        let ok = unsafe { SHGetFolderPathW(std::ptr::null_mut(), id as i32, std::ptr::null_mut(), 0, buf.as_mut_ptr()) } == 0;
        let len = buf.iter().position(|c| *c == 0).filter(|n| ok && *n > 0)?;
        Some(PathBuf::from(<std::ffi::OsString as std::os::windows::ffi::OsStringExt>::from_wide(&buf[..len])))
    };
    [CSIDL_DESKTOPDIRECTORY, CSIDL_COMMON_DESKTOPDIRECTORY].into_iter().filter_map(path).collect()
}

/// Moves a file to the Recycle Bin, without a question or a UAC prompt. Where Windows keeps none
/// (a network folder, or a bin turned off) the file is deleted.
pub fn recycle(file: &Path) -> std::io::Result<()> {
    use windows_sys::Win32::UI::Shell::*;
    // A list of paths, which an empty one ends.
    let mut from = wide(&file.to_string_lossy());
    from.push(0);
    // SAFETY: the struct is zeroed plain data, and the list it points to lives until the call
    // returns.
    let code = unsafe {
        let mut op: SHFILEOPSTRUCTW = std::mem::zeroed();
        op.wFunc = FO_DELETE;
        op.pFrom = from.as_ptr();
        op.fFlags = (FOF_ALLOWUNDO | FOF_NOCONFIRMATION | FOF_SILENT | FOF_NOERRORUI) as u16;
        SHFileOperationW(&mut op)
    };
    // It can return 0 with the file still there.
    if code == 0 && !file.exists() { Ok(()) } else { Err(std::io::Error::other(format!("Windows didn't remove it (code {code})"))) }
}

/// Every file under a folder with its size, to see whether something changed it. Links to other
/// folders are not followed.
pub fn files_under(dir: &Path) -> Vec<(PathBuf, u64)> {
    let mut found = Vec::new();
    let mut dirs = vec![dir.to_path_buf()];
    while let Some(d) = dirs.pop() {
        for e in std::fs::read_dir(&d).into_iter().flatten().flatten() {
            match e.file_type() {
                Ok(t) if t.is_dir() => dirs.push(e.path()),
                _ => found.push((e.path(), e.metadata().map(|m| m.len()).unwrap_or(0))),
            }
        }
    }
    found.sort();
    found
}

/// The folders an MSI put files in, from Windows Installer's own records: its entry in the list
/// of programs often names none.
pub fn msi_folders(product_code: &str) -> Vec<String> {
    let Some(product) = packed_guid(product_code) else { return Vec::new() };
    let mut found = std::collections::BTreeSet::new();
    let data = r"SOFTWARE\Microsoft\Windows\CurrentVersion\Installer\UserData";
    let Ok(users) = RegKey::predef(HKEY_LOCAL_MACHINE).open_subkey(data) else { return Vec::new() };
    for user in users.enum_keys().flatten() {
        if users.open_subkey(format!(r"{user}\Products\{product}")).is_err() {
            continue;
        }
        let Ok(components) = users.open_subkey(format!(r"{user}\Components")) else { continue };
        for c in components.enum_keys().flatten() {
            let Ok(path) = components.open_subkey(&c).and_then(|k| k.get_value::<String, _>(&product)) else { continue };
            found.extend(component_folder(&path));
        }
    }
    found.into_iter().collect()
}

/// "{23170F69-40C1-2702-2606-000001000000}" as Windows Installer's records spell it,
/// "96F071321C0420726260000010000000": the first three parts back to front, then each pair.
fn packed_guid(code: &str) -> Option<String> {
    let parts: Vec<&str> = code.strip_prefix('{')?.strip_suffix('}')?.split('-').collect();
    if parts.iter().map(|p| p.len()).ne([8, 4, 4, 4, 12]) || !parts.iter().all(|p| p.chars().all(|c| c.is_ascii_hexdigit())) {
        return None;
    }
    let back = |s: &str| s.chars().rev().collect::<String>();
    let start = parts[..3].iter().map(|p| back(p)).collect::<String>();
    let end = parts[3..].concat().as_bytes().chunks(2).map(|b| back(&String::from_utf8_lossy(b))).collect::<String>();
    Some((start + &end).to_uppercase())
}

/// The folder of a component's path. A registry component ("21:\Software\...") has none. A ? marks
/// a file that programs share: "C:\?WINDOWS\system32\x.dll", or in place of the colon.
fn component_folder(path: &str) -> Option<String> {
    let b = path.as_bytes();
    if b.len() < 4 || !b[0].is_ascii_alphabetic() || !matches!(b[1], b':' | b'?') || b[2] != b'\\' {
        return None;
    }
    let rest = path[3..].trim_start_matches('?');
    let (folder, _) = rest.rsplit_once('\\')?;
    Some(format!(r"{}:\{folder}", &path[..1]))
}

/// The files Windows deletes at its next start, because they were in use when an uninstaller
/// removed them.
pub fn deleted_at_restart() -> Vec<String> {
    RegKey::predef(HKEY_LOCAL_MACHINE)
        .open_subkey(r"SYSTEM\CurrentControlSet\Control\Session Manager")
        .and_then(|k| k.get_value::<Vec<String>, _>("PendingFileRenameOperations"))
        .map(|v| pending_deletes(&v))
        .unwrap_or_default()
}

/// Of pairs (a file, its new name), the files with no new name.
fn pending_deletes(pairs: &[String]) -> Vec<String> {
    let path = |s: &String| s.split_once(r"\??\").map(|(_, p)| p.to_string());
    pairs.chunks(2).filter(|p| p.get(1).is_none_or(|to| to.is_empty())).filter_map(|p| path(&p[0])).collect()
}

/// A string value from `HKLM\...\Key\Value` or `HKCU\...`.
pub fn reg_value(full: &str) -> Option<String> {
    let (hive, rest) = full.split_once('\\')?;
    let hive = match hive.to_uppercase().as_str() {
        "HKLM" | "HKEY_LOCAL_MACHINE" => HKEY_LOCAL_MACHINE,
        "HKCU" | "HKEY_CURRENT_USER" => HKEY_CURRENT_USER,
        _ => return None,
    };
    let (key, value) = rest.rsplit_once('\\')?;
    RegKey::predef(hive).open_subkey(key).ok()?.get_value::<String, _>(value).ok()
}

/// PATH as a new process would get it: the machine's, then the user's, variables expanded.
pub fn registry_path() -> Vec<String> {
    let m = RegKey::predef(HKEY_LOCAL_MACHINE)
        .open_subkey(r"SYSTEM\CurrentControlSet\Control\Session Manager\Environment")
        .and_then(|k| k.get_value::<String, _>("Path"))
        .unwrap_or_default();
    let u = RegKey::predef(HKEY_CURRENT_USER).open_subkey("Environment").and_then(|k| k.get_value::<String, _>("Path")).unwrap_or_default();
    format!("{m};{u}").split(';').filter(|p| !p.trim().is_empty()).map(expand_env).collect()
}

pub fn expand_env(s: &str) -> String {
    static VAR: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| regex::Regex::new(r"%([^%]+)%").unwrap());
    VAR.replace_all(s, |c: &regex::Captures| std::env::var(&c[1]).unwrap_or_else(|_| c[0].to_string())).into_owned()
}

// --- processes ----------------------------------------------------------------------------------

#[derive(Debug, Clone)]
pub struct Proc {
    pub pid: u32,
    pub name: String,
    /// Empty when Windows won't tell (an elevated process).
    pub path: String,
}

pub fn processes() -> Vec<Proc> {
    use windows_sys::Win32::Foundation::*;
    use windows_sys::Win32::System::Diagnostics::ToolHelp::*;
    use windows_sys::Win32::System::Threading::*;
    let mut v = Vec::new();
    // SAFETY: the entry is zeroed plain data with dwSize set, the name buffers are read only up
    // to their own length, and every handle opened here is closed before the block ends.
    unsafe {
        let snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if snap == INVALID_HANDLE_VALUE {
            return v;
        }
        let mut e: PROCESSENTRY32W = std::mem::zeroed();
        e.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
        let mut ok = Process32FirstW(snap, &mut e);
        while ok != 0 {
            let len = e.szExeFile.iter().position(|&c| c == 0).unwrap_or(e.szExeFile.len());
            let name = String::from_utf16_lossy(&e.szExeFile[..len]);
            let mut path = String::new();
            let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, e.th32ProcessID);
            if !h.is_null() {
                let mut buf = [0u16; 1024];
                let mut n = buf.len() as u32;
                if QueryFullProcessImageNameW(h, 0, buf.as_mut_ptr(), &mut n) != 0 {
                    path = String::from_utf16_lossy(&buf[..n as usize]);
                }
                CloseHandle(h);
            }
            v.push(Proc { pid: e.th32ProcessID, name, path });
            ok = Process32NextW(snap, &mut e);
        }
        CloseHandle(snap);
    }
    v
}

/// The fewest characters a prefix (a name ending in *) may have: shorter would match most of
/// what runs.
const MIN_PREFIX: usize = 3;

/// Refuses a process name list with a prefix too short to name one program.
pub fn check_process_names(names: &[String]) -> Result<()> {
    let short = |pre: &str| pre.chars().count() < MIN_PREFIX; // allowed: a pattern's length, not text on screen
    for n in names {
        if let Some(pre) = n.strip_suffix('*')
            && short(pre)
        {
            bail!("{n:?} is too short a prefix: at least {MIN_PREFIX} characters before the *");
        }
    }
    Ok(())
}

/// Whether `base` (a process name without .exe) is one of `names`, case ignored; a name ending
/// in * matches as a prefix of at least MIN_PREFIX characters.
fn name_matches(base: &str, names: &[String]) -> bool {
    let base = base.to_lowercase();
    names.iter().any(|n| {
        let n = n.to_lowercase();
        match n.strip_suffix('*') {
            Some(pre) => pre.chars().count() >= MIN_PREFIX && base.starts_with(pre), // allowed: a pattern's length, not text on screen
            None => base == n,
        }
    })
}

/// Processes whose file name (without .exe) is one of `names`, case ignored; a name ending in *
/// matches as a prefix.
pub fn processes_named(names: &[String]) -> Vec<Proc> {
    processes().into_iter().filter(|p| name_matches(p.name.strip_suffix(".exe").or_else(|| p.name.strip_suffix(".EXE")).unwrap_or(&p.name), names)).collect()
}

/// Processes running from a file under `dir`.
pub fn processes_under(dir: &Path) -> Vec<Proc> {
    let root = normalize(dir);
    let root = if root.ends_with('\\') { root } else { format!("{root}\\") };
    processes().into_iter().filter(|p| !p.path.is_empty() && normalize(Path::new(&p.path)).starts_with(&root)).collect()
}

/// A full path in lower case with ".." resolved, for comparing ("Acme\bin\..\usr\bin\tool.exe").
pub fn normalize(p: &Path) -> String {
    let mut out: Vec<String> = Vec::new();
    for c in p.to_string_lossy().replace('/', "\\").split('\\') {
        match c {
            "" | "." => {}
            ".." => {
                out.pop();
            }
            c => out.push(c.to_lowercase()),
        }
    }
    out.join("\\")
}

/// "12 helper.exe, 1 agent.exe", most first.
pub fn count_names(procs: &[Proc]) -> String {
    let mut counts: Vec<(String, usize)> = Vec::new();
    for p in procs {
        match counts.iter_mut().find(|(n, _)| n.eq_ignore_ascii_case(&p.name)) {
            Some(c) => c.1 += 1,
            None => counts.push((p.name.clone(), 1)),
        }
    }
    counts.sort_by_key(|c| std::cmp::Reverse(c.1));
    counts.iter().map(|(n, c)| format!("{c} {n}")).collect::<Vec<_>>().join(", ")
}

/// Whether `p` is this program: never one to stop, whatever a row lists.
fn is_this_program(p: &Proc) -> bool {
    p.pid == std::process::id() || std::env::current_exe().is_ok_and(|me| !p.path.is_empty() && normalize(Path::new(&p.path)) == normalize(&me))
}

/// The file name of the process behind an open handle, lower case.
fn handle_file_name(h: windows_sys::Win32::Foundation::HANDLE) -> Option<String> {
    let mut buf = [0u16; 1024];
    let mut n = buf.len() as u32;
    // SAFETY: the buffer and its length are passed together; the call writes at most that.
    let ok = unsafe { windows_sys::Win32::System::Threading::QueryFullProcessImageNameW(h, 0, buf.as_mut_ptr(), &mut n) };
    (ok != 0).then(|| String::from_utf16_lossy(&buf[..n as usize]).rsplit('\\').next().unwrap_or("").to_lowercase())
}

/// Ends `p`, if it still is the program it was listed as: its id may have gone to another
/// process since the list was made. Never ends this program. True when it was ended.
pub fn kill(p: &Proc) -> bool {
    use windows_sys::Win32::Foundation::*;
    use windows_sys::Win32::System::Threading::*;
    if is_this_program(p) {
        return false;
    }
    // SAFETY: the handle is checked for null and closed after use.
    unsafe {
        let h = OpenProcess(PROCESS_TERMINATE | PROCESS_SYNCHRONIZE | PROCESS_QUERY_LIMITED_INFORMATION, 0, p.pid);
        if h.is_null() {
            return false;
        }
        // The name is read from the handle that will end it, so it can't change in between.
        let same = handle_file_name(h).is_some_and(|n| n == p.name.to_lowercase());
        if same {
            TerminateProcess(h, 1);
            WaitForSingleObject(h, 10_000);
        }
        CloseHandle(h);
        same
    }
}

/// A Windows job: a process in it puts every process it starts in it too, so ending the job
/// ends them all, even one whose parent has already exited. An elevated process is started by
/// Windows, not by its asker, so it is never in the job.
pub struct Job(usize);

impl Job {
    /// With `kill_on_close`, Windows ends the job's processes when this process ends. None when
    /// Windows refuses either part, so a caller never trusts a job that won't do its work.
    pub fn new(kill_on_close: bool) -> Option<Job> {
        use windows_sys::Win32::System::JobObjects::*;
        // SAFETY: the limit struct is zeroed plain data with one flag set and its size passed;
        // the handle is checked for null and closed by Drop.
        unsafe {
            let h = CreateJobObjectW(std::ptr::null(), std::ptr::null());
            if h.is_null() {
                return None;
            }
            let job = Job(h as usize);
            if kill_on_close {
                let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
                info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
                let size = std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32;
                if SetInformationJobObject(h, JobObjectExtendedLimitInformation, &info as *const _ as *const _, size) == 0 {
                    return None;
                }
            }
            Some(job)
        }
    }

    pub fn add(&self, child: &std::process::Child) -> bool {
        use std::os::windows::io::AsRawHandle;
        // SAFETY: the job's handle is open while self lives, the child's while it is borrowed.
        unsafe { windows_sys::Win32::System::JobObjects::AssignProcessToJobObject(self.0 as _, child.as_raw_handle() as _) != 0 }
    }

    /// Ends every process in the job.
    pub fn end(&self) {
        // SAFETY: the job's handle is open while self lives.
        unsafe {
            windows_sys::Win32::System::JobObjects::TerminateJobObject(self.0 as _, 1);
        }
    }
}

impl Drop for Job {
    fn drop(&mut self) {
        // SAFETY: the handle came from CreateJobObjectW and is closed once.
        unsafe {
            windows_sys::Win32::Foundation::CloseHandle(self.0 as _);
        }
    }
}

/// Puts `child` in a job that Windows ends, with every process in it, when this process ends.
pub fn add_to_job(child: &std::process::Child) {
    // Kept for the life of the process on purpose: its closing is what ends the processes.
    static JOB: std::sync::OnceLock<Option<Job>> = std::sync::OnceLock::new();
    if let Some(job) = JOB.get_or_init(|| Job::new(true)) {
        job.add(child);
    }
}

/// Kills a process and every process it started.
pub fn kill_tree(pid: u32) {
    let _ = std::process::Command::new(system_exe("taskkill.exe"))
        .args(["/T", "/F", "/PID", &pid.to_string()])
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status(); // allowed: taskkill is the fallback when a job could not be made
}

/// Runs `file` elevated (the UAC prompt) and waits for it while the step's clock keeps moving.
/// Returns its exit code.
pub fn run_elevated(file: &Path, args: &str) -> Result<i32> {
    use windows_sys::Win32::Foundation::*;
    use windows_sys::Win32::System::Threading::*;
    use windows_sys::Win32::UI::Shell::*;
    let verb = wide("runas");
    let f = wide(&file.to_string_lossy());
    let a = wide(args);
    // The system folder, so the program starts there and not in the folder this one was started in.
    let dir = wide(&system_dir().to_string_lossy());
    // SAFETY: the struct is zeroed plain data with cbSize set; the wide strings it points to live
    // until the block ends, and the process handle it returns is closed.
    unsafe {
        let mut info: SHELLEXECUTEINFOW = std::mem::zeroed();
        info.cbSize = std::mem::size_of::<SHELLEXECUTEINFOW>() as u32;
        info.fMask = SEE_MASK_NOCLOSEPROCESS;
        info.lpVerb = verb.as_ptr();
        info.lpFile = f.as_ptr();
        info.lpParameters = a.as_ptr();
        info.lpDirectory = dir.as_ptr();
        info.nShow = 1;
        if ShellExecuteExW(&mut info) == 0 {
            bail!("couldn't start {} elevated: {}", file.display(), std::io::Error::last_os_error());
        }
        if info.hProcess.is_null() {
            bail!("{} started without a process to wait for", file.display());
        }
        while WaitForSingleObject(info.hProcess, 250) == WAIT_TIMEOUT {
            step::show("");
        }
        let mut code = 0u32;
        GetExitCodeProcess(info.hProcess, &mut code);
        CloseHandle(info.hProcess);
        Ok(code as i32)
    }
}

/// Whether this process runs as administrator.
pub fn is_elevated() -> bool {
    // SAFETY: no arguments, no pointers.
    unsafe { windows_sys::Win32::UI::Shell::IsUserAnAdmin() != 0 }
}

/// Opens a URL in the default browser.
pub fn open_url(url: &str) -> Result<()> {
    use windows_sys::Win32::UI::Shell::ShellExecuteW;
    let (op, u) = (wide("open"), wide(url));
    // SAFETY: both strings are NUL-terminated and outlive the call; the other pointers may be null.
    let r = unsafe { ShellExecuteW(std::ptr::null_mut(), op.as_ptr(), u.as_ptr(), std::ptr::null(), std::ptr::null(), 1) };
    if (r as isize) <= 32 {
        bail!("Windows couldn't open {url}");
    }
    Ok(())
}

pub fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}

// --- signatures ---------------------------------------------------------------------------------

/// WinVerifyTrust's answers when the revocation lists can't be reached.
const REVOCATION_UNKNOWN: [u32; 2] = [0x800B_010E, 0x8009_2013];

/// Checks that `file` carries a valid Authenticode signature, from a certificate that is not
/// revoked, whose signer's name matches `signer` (a regex), and returns the signer's name. When
/// the revocation lists can't be reached (offline), the rest is checked and a note says so.
pub fn check_signature(file: &Path, signer: &str) -> Result<String> {
    let (mut status, mut name) = authenticode(file, true)?;
    if REVOCATION_UNKNOWN.contains(&(status as u32)) {
        (status, name) = authenticode(file, false)?;
        if status == 0 {
            crate::step::note("couldn't check whether the certificate was revoked (offline?)");
        }
    }
    let valid = status == 0;
    let re = signer_pattern(signer)?;
    if !valid || !re.is_match(&name) {
        bail!("signature check failed ({}, {})", if valid { "valid" } else { "not valid" }, if name.is_empty() { "no signer" } else { &name });
    }
    Ok(name)
}

/// The names a signer pattern must not match: a pattern that matches one of these names no one.
const UNRELATED_SIGNERS: [&str; 3] = ["z", "zz", "Zq Xv Inc."];

/// A `signer` setting as a regex that must match the whole name: "Acme Inc" accepts only that,
/// not "NotAcme Inc Ltd". A pattern that matches an unrelated name ("." or ".*") is refused: it
/// would accept any certificate.
pub fn signer_pattern(signer: &str) -> Result<regex::Regex> {
    if signer.is_empty() {
        bail!("signer is empty: name the signer");
    }
    let re = regex::Regex::new(&format!("^(?:{signer})$")).map_err(|e| anyhow!("signer {signer:?} isn't a pattern: {e}"))?;
    if let Some(n) = UNRELATED_SIGNERS.iter().find(|n| re.is_match(n)) {
        bail!("signer {signer:?} would accept {n:?}: name the signer, as in '^Acme Inc$'");
    }
    Ok(re)
}

/// WinVerifyTrust's status for `file` (0 is valid), and the signer's name when it has one.
fn authenticode(file: &Path, revocation: bool) -> Result<(i32, String)> {
    use windows_sys::Win32::Security::Cryptography::*;
    use windows_sys::Win32::Security::WinTrust::*;
    let path = wide(&file.to_string_lossy());
    let mut action = WINTRUST_ACTION_GENERIC_VERIFY_V2;
    // SAFETY: the structs are zeroed plain data with their sizes set, `fi` and `path` outlive both
    // WinVerifyTrust calls, the signer pointers are checked for null before use, the name buffer's
    // length is passed, and the verify state is closed.
    unsafe {
        let mut fi: WINTRUST_FILE_INFO = std::mem::zeroed();
        fi.cbStruct = std::mem::size_of::<WINTRUST_FILE_INFO>() as u32;
        fi.pcwszFilePath = path.as_ptr();
        let mut data: WINTRUST_DATA = std::mem::zeroed();
        data.cbStruct = std::mem::size_of::<WINTRUST_DATA>() as u32;
        data.dwUIChoice = WTD_UI_NONE;
        data.fdwRevocationChecks = if revocation { WTD_REVOKE_WHOLECHAIN } else { WTD_REVOKE_NONE };
        data.dwUnionChoice = WTD_CHOICE_FILE;
        data.Anonymous.pFile = &mut fi;
        data.dwStateAction = WTD_STATEACTION_VERIFY;
        let status = WinVerifyTrust(std::ptr::null_mut(), &mut action, &mut data as *mut _ as *mut _);
        let mut name = String::new();
        let prov = WTHelperProvDataFromStateData(data.hWVTStateData);
        if !prov.is_null() {
            let sgnr = WTHelperGetProvSignerFromChain(prov, 0, 0, 0);
            if !sgnr.is_null() && (*sgnr).csCertChain > 0 && !(*sgnr).pasCertChain.is_null() {
                let cert = (*(*sgnr).pasCertChain).pCert;
                let mut buf = [0u16; 512];
                let n = CertGetNameStringW(cert, CERT_NAME_SIMPLE_DISPLAY_TYPE, 0, std::ptr::null(), buf.as_mut_ptr(), buf.len() as u32);
                if n > 1 {
                    name = String::from_utf16_lossy(&buf[..n as usize - 1]);
                }
            }
        }
        data.dwStateAction = WTD_STATEACTION_CLOSE;
        WinVerifyTrust(std::ptr::null_mut(), &mut action, &mut data as *mut _ as *mut _);
        if status != 0 && name.is_empty() {
            return Err(anyhow!("{} has no valid signature (code 0x{:08X})", file.display(), status as u32));
        }
        Ok((status, name))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_msis_folders_come_from_its_components() {
        // 7-Zip 26.06's product code, and its key as the registry had it.
        assert_eq!(packed_guid("{23170F69-40C1-2702-2606-000001000000}").as_deref(), Some("96F071321C0420726260000010000000"));
        for bad in ["7-Zip", "{23170F69-40C1-2702-2606}", "{2317éF9-40C1-2702-2606-000001000000}"] {
            assert_eq!(packed_guid(bad), None, "{bad}");
        }
        assert_eq!(component_folder(r"C:\Program Files\7-Zip\7z.dll").as_deref(), Some(r"C:\Program Files\7-Zip"));
        // As this kind of record really looks, and as Microsoft's documentation has it.
        assert_eq!(component_folder(r"C:\?WINDOWS\SysWOW64\vccorlib120.dll").as_deref(), Some(r"C:\WINDOWS\SysWOW64"));
        assert_eq!(component_folder(r"C?\Shared\x.dll").as_deref(), Some(r"C:\Shared"));
        for none in [r"21:\Software\7-Zip\Path", r"C:\x.dll", "", "C:"] {
            assert_eq!(component_folder(none), None, "{none}");
        }
    }

    #[test]
    fn a_folder_spelled_two_ways_is_one_folder() {
        let d = TempDir(Some(temp().join(format!("update-true-path-{}", std::process::id()))));
        let dir = d.0.clone().unwrap();
        std::fs::create_dir_all(dir.join("Tool")).unwrap();
        let entry = |f: &str| UninstallEntry {
            key: String::new(),
            place: String::new(),
            user: false,
            name: String::new(),
            version: String::new(),
            folder: Some(f.into()),
            msi: false,
        };
        let plain = entry_folder(&entry(&dir.join("Tool").to_string_lossy())).unwrap();
        assert!(!plain.starts_with(r"\\?\") && plain.ends_with("Tool"), "{plain:?}");
        let other = dir.join("x").join("..").join("TOOL").to_string_lossy().to_uppercase() + r"\";
        assert_eq!(entry_folder(&entry(&other)).as_deref(), Some(plain.as_str()));
        assert_eq!(entry_folder(&entry("%SystemRoot%")), None, "a variable is expanded, and Windows' folder is no program's");
        assert_eq!(entry_folder(&entry(&dir.join("gone").to_string_lossy())), None);
        assert_eq!(entry_folder(&entry("src")), None, "a relative path says nothing");
        // Every file counts, however deep.
        std::fs::create_dir_all(dir.join(r"Tool\a\b")).unwrap();
        std::fs::File::create(dir.join(r"Tool\a\b\f")).unwrap();
        assert_eq!(files_under(&dir.join("Tool")), [(dir.join(r"Tool\a\b\f"), 0)]);
        assert!(files_under(&dir.join("gone")).is_empty());
    }

    #[test]
    fn a_programs_folder_is_the_one_that_holds_its_files_or_none() {
        let v = |p: &[&str]| p.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let common = CommonPlaces { under: v(&[r"c:\windows", r"c:\programdata"]), roots: v(&["c:", r"c:\program files"]) };
        let of = |p: &[&str]| program_folder(v(p), &common);
        let tool = Some(r"C:\Program Files\Tool".to_string());
        assert_eq!(of(&[r"C:\Program Files\Tool\Lang", r"C:\Program Files\Tool\"]), tool);
        // Files in places all programs share say nothing.
        assert_eq!(of(&[r"C:\WINDOWS\Fonts", r"C:\ProgramData\Start Menu\Tool", r"C:\Program Files", r"C:\", r"C:\Program Files\Tool"]), tool);
        assert_eq!(of(&[r"C:\Program Files\Tool", r"C:\Program Files\Tool 2"]), None, "which of two is it?");
        for none in [&[][..], &[r"C:\Windows\System32"], &[r"C:\"], &[r"C:\Program Files\"]] {
            assert_eq!(of(none), None, "{none:?}");
        }
        assert_eq!(of(&[r"C:\Windows Kits"]).as_deref(), Some(r"C:\Windows Kits"));
        // This PC's own places: each variable is one Windows sets.
        assert!(common_places().under.len() >= 6 && common_places().roots.len() >= 6);
    }

    #[test]
    fn a_shortcut_names_its_folder_in_either_text() {
        let path = r"C:\Program Files\Tool\tool.exe";
        let wide: Vec<u8> = path.encode_utf16().flat_map(u16::to_le_bytes).collect();
        for link in [path.as_bytes().to_vec(), wide.clone(), [vec![1], wide].concat()] {
            assert!(names_folder(&link, r"c:\program files\tool"));
            assert!(!names_folder(&link, r"C:\Program Files\Too") && !names_folder(&link, r"C:\Program Files (x86)\Tool"));
        }
        assert!(!names_folder(&[], r"C:\x"));
    }

    #[test]
    fn a_folder_has_the_architecture_all_its_programs_share() {
        let d = std::env::temp_dir().join(format!("update-arch-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let exe = |name: &str, machine: u16| {
            let mut b = vec![0; 0x46];
            b[0x3c] = 0x40;
            b[0x40..0x44].copy_from_slice(b"PE\0\0");
            b[0x44..].copy_from_slice(&machine.to_le_bytes());
            std::fs::write(d.join(name), b).unwrap();
        };
        // An uninstaller is 32-bit whatever it uninstalls.
        exe("unins000.exe", 0x014c);
        assert_eq!(architecture(&d), None);
        exe("a.exe", 0x8664);
        exe("b.exe", 0x8664);
        assert_eq!(architecture(&d), Some("x64"));
        exe("c.exe", 0x014c);
        assert_eq!(architecture(&d), None);
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn an_entry_is_found_again_at_its_place() {
        // This PC's own list, whatever is in it.
        for e in uninstall_entries(true, true) {
            let again = uninstall_entry(&e.place).unwrap_or_else(|| panic!("{} is gone", e.place));
            assert_eq!((again.place, again.key, again.name, again.msi, again.user), (e.place, e.key, e.name, e.msi, e.user));
        }
        assert!(uninstall_entry("HKCU").is_none() && uninstall_entry(&format!(r"HKCU\{UNINSTALL}\no such entry")).is_none());
    }

    #[test]
    fn only_a_file_with_no_new_name_is_deleted_at_restart() {
        // A move, a delete, and a delete whose empty name the registry read dropped at the end.
        let v = [r"\??\C:\a", r"!\??\C:\b", r"\??\C:\7-Zip\7-zip.dll", "", r"*1\??\C:\c"].map(String::from);
        assert_eq!(pending_deletes(&v), [r"C:\7-Zip\7-zip.dll", r"C:\c"]);
    }

    #[test]
    fn a_temp_folder_goes_on_an_error_unless_kept() {
        let fails = || -> Result<PathBuf> {
            let d = TempDir::new("test-guard")?;
            std::fs::write(d.join("x"), "x")?;
            let p = d.path().to_path_buf();
            Err(anyhow!("{}", p.display()))
        };
        let gone = PathBuf::from(fails().unwrap_err().to_string());
        assert!(!gone.exists());
        let kept = TempDir::new("test-guard").unwrap().keep();
        assert!(kept.exists());
        // A child ended mid-step leaves folders named with its id; they are found by it.
        let other = temp().join(format!("update-x-{}-0", u32::MAX));
        std::fs::create_dir_all(other.join("sub")).unwrap();
        remove_temp_dirs_of(u32::MAX);
        assert!(!other.exists() && kept.exists());
        std::fs::remove_dir_all(&kept).unwrap();
    }

    #[test]
    fn arguments_are_quoted_as_windows_reads_them() {
        assert_eq!(quote_arg("--id"), "--id");
        assert_eq!(quote_arg(""), "\"\"");
        assert_eq!(quote_arg(r"C:\a b\"), r#""C:\a b\\""#);
        assert_eq!(quote_arg(r#"say "hi" \"#), r#""say \"hi\" \\""#);
        assert_eq!(quote_arg(r#"a\"b"#), r#""a\\\"b""#);
    }

    #[test]
    fn signatures_name_their_signer() {
        let Some(git) = signed_exe() else { return };
        let name = check_signature(&git, "Johannes Schindelin").unwrap_or_else(|e| panic!("{e:#}"));
        assert!(name.contains("Johannes Schindelin"), "{name}");
        assert!(check_signature(&git, "^Somebody Else").is_err());
        // A part of the name is not the name.
        assert!(check_signature(&git, "Schindelin").is_err());
        assert!(check_signature(&git, "Johannes").is_err());
        // This test program is not signed at all.
        assert!(check_signature(&std::env::current_exe().unwrap(), ".").is_err());
    }

    #[test]
    fn a_signed_file_changed_by_one_byte_fails() {
        let Some(git) = signed_exe() else { return };
        let dir = new_temp_dir("test-sig").unwrap();
        let copy = dir.join("git.exe");
        let mut bytes = std::fs::read(&git).unwrap();
        let mid = bytes.len() / 2;
        bytes[mid] ^= 1;
        std::fs::write(&copy, bytes).unwrap();
        let r = check_signature(&copy, "Johannes Schindelin");
        let _ = std::fs::remove_dir_all(&dir);
        let e = format!("{:#}", r.unwrap_err());
        assert!(e.contains("not valid") && e.contains("Johannes Schindelin"), "{e}");
    }

    #[test]
    fn a_signer_must_match_the_whole_name_and_not_every_name() {
        let re = signer_pattern("Example Inc").unwrap();
        assert!(re.is_match("Example Inc") && !re.is_match("NotExample Inc Ltd") && !re.is_match("Example Inc."));
        assert!(signer_pattern(r"^Author Software Inc\.$").is_ok());
        assert!(signer_pattern(r"Acme (Inc|Ltd)").unwrap().is_match("Acme Ltd"));
        for any in [".", ".*", "z", "(?i)ZZ?", ""] {
            assert!(signer_pattern(any).is_err(), "{any:?} accepts any signer");
        }
        assert!(signer_pattern("(").is_err());
    }

    #[test]
    fn a_stop_prefix_needs_three_characters() {
        let v = |s: &[&str]| s.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert!(check_process_names(&v(&["*"])).is_err());
        assert!(check_process_names(&v(&["ab*"])).is_err());
        assert!(check_process_names(&v(&["abc*", "x", "NVIDIA Broadcast*"])).is_ok());
        // Even a list that skipped the check matches nothing with a short prefix.
        assert!(!name_matches("anything", &v(&["*"])));
        assert!(!name_matches("abcd", &v(&["ab*"])));
        assert!(name_matches("ABCD", &v(&["abc*"])) && name_matches("Abc", &v(&["abc"])));
    }

    /// A child that waits, as a Proc listed under `name`.
    fn waiting_child(name: &str) -> (std::process::Child, Proc) {
        let child = std::process::Command::new(system_exe("ping.exe")).args(["-n", "30", "127.0.0.1"]).stdout(std::process::Stdio::null()).spawn().unwrap(); // allowed: a test child, ended by the test
        let p = Proc { pid: child.id(), name: name.to_string(), path: String::new() };
        (child, p)
    }

    #[test]
    fn kill_ends_a_process_only_while_it_is_still_the_one_listed() {
        // Its id was reused by another program since the list was made: the name differs.
        let (mut child, stale) = waiting_child("notepad.exe");
        assert!(!kill(&stale));
        assert!(child.try_wait().unwrap().is_none(), "a process of another name was ended");
        let (_, real) = waiting_child("ping.exe");
        let live = Proc { pid: child.id(), ..real };
        assert!(kill(&live));
        assert!(child.wait().is_ok());
    }

    #[test]
    fn kill_never_ends_this_program() {
        let me = std::process::id();
        let exe = std::env::current_exe().unwrap();
        let name = exe.file_name().unwrap().to_string_lossy().into_owned();
        assert!(!kill(&Proc { pid: me, name: name.clone(), path: exe.to_string_lossy().into_owned() }));
        // Another process running the same file (a second menu, the install child) is this program too.
        assert!(!kill(&Proc { pid: u32::MAX - 1, name, path: exe.to_string_lossy().into_owned() }));
    }

    #[test]
    fn a_temp_folder_is_for_this_user_system_and_administrators_only() {
        let d = TempDir::new("test-acl").unwrap();
        let out = std::process::Command::new(system_exe("icacls.exe")).arg(d.path()).output().unwrap();
        let text = String::from_utf8_lossy(&out.stdout).into_owned();
        for who in ["SYSTEM", "Administrators"] {
            assert!(text.contains(who), "{who} missing:\n{text}");
        }
        // Whole entries, as "name:(rights)": the folder's own path can hold "Users" (C:\Users\...).
        for not in [r"BUILTIN\Users:", "Everyone:", "Authenticated Users:", "(I)"] {
            assert!(!text.contains(not), "{not} present:\n{text}");
        }
        // The owner can still use the folder.
        std::fs::write(d.join("a.txt"), "x").unwrap();
        assert_eq!(std::fs::read_to_string(d.join("a.txt")).unwrap(), "x");
    }

    /// Run by `this_program_leaves_the_folder_it_was_started_in` in a process of its own, because
    /// changing the folder changes it for every test.
    #[test]
    fn leave_current_folder_probe() {
        if std::env::var_os("UPDATE_TEST_LEAVE").is_none() {
            return;
        }
        assert_ne!(std::env::current_dir().unwrap(), system_dir());
        leave_current_folder();
        assert_eq!(std::env::current_dir().unwrap(), system_dir());
        assert_eq!(std::env::var(NO_CURRENT_DIR_IN_PATH).as_deref(), Ok("1"));
    }

    #[test]
    fn this_program_leaves_the_folder_it_was_started_in() {
        let from = new_temp_dir("test-leave").unwrap();
        let out = std::process::Command::new(std::env::current_exe().unwrap()) // allowed: the test binary run again
            .args(["--exact", "sys::tests::leave_current_folder_probe", "--nocapture"])
            .env("UPDATE_TEST_LEAVE", "1")
            .current_dir(&from)
            .output()
            .unwrap();
        let _ = std::fs::remove_dir_all(&from);
        let text = String::from_utf8_lossy(&out.stdout).into_owned() + &String::from_utf8_lossy(&out.stderr);
        assert!(out.status.success() && text.contains("1 passed"), "{text}");
    }

    #[test]
    fn this_process_is_listed_with_its_path() {
        let me = std::process::id();
        let p = processes().into_iter().find(|p| p.pid == me).unwrap();
        assert!(p.path.to_lowercase().ends_with(".exe"), "{p:?}");
    }

    #[test]
    fn paths_compare_with_dots_resolved() {
        assert_eq!(normalize(Path::new(r"C:\Acme\bin\..\usr\bin\tool.exe")), r"c:\acme\usr\bin\tool.exe");
    }
}
