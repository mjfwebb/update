//! Reads a small SQLite file with the winsqlite3.dll that comes with Windows. It is loaded when it
//! is needed, so a Windows without it only loses what is read here.

use anyhow::{Context, Result, bail};
use std::ffi::{CString, c_char, c_int, c_void};
use std::path::Path;
use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};

const OK: c_int = 0;
const ROW: c_int = 100;
const DONE: c_int = 101;
const READ_ONLY: c_int = 1;
/// SQLite's own steps that one query may take, far above what a table of a package's files needs:
/// a query of a file made to never end stops there.
const MOST_STEPS: c_int = 10_000_000;
/// A query that gives more rows is an error: the package with the most links seen has 270.
const MOST_ROWS: usize = 1000;
/// The longest value, and row, in bytes. A Windows path has at most 32,767 characters.
const LONGEST: c_int = 256 * 1024;
const LIMIT_LENGTH: c_int = 0;

type Handle = *mut c_void;

struct Api {
    open: unsafe extern "system" fn(*const c_char, *mut Handle, c_int, *const c_char) -> c_int,
    close: unsafe extern "system" fn(Handle) -> c_int,
    prepare: unsafe extern "system" fn(Handle, *const c_char, c_int, *mut Handle, *mut *const c_char) -> c_int,
    limit: unsafe extern "system" fn(Handle, c_int, c_int) -> c_int,
    progress: unsafe extern "system" fn(Handle, c_int, Option<unsafe extern "system" fn(Handle) -> c_int>, Handle),
    step: unsafe extern "system" fn(Handle) -> c_int,
    count: unsafe extern "system" fn(Handle) -> c_int,
    text: unsafe extern "system" fn(Handle, c_int) -> *const u8,
    bytes: unsafe extern "system" fn(Handle, c_int) -> c_int,
    finalize: unsafe extern "system" fn(Handle) -> c_int,
}

impl Api {
    fn load() -> Result<Api> {
        let dll = crate::sys::wide(&crate::sys::system_exe("winsqlite3.dll").to_string_lossy());
        // SAFETY: a null-ended string that outlives the call, naming a file in the system folder.
        let module = unsafe { LoadLibraryW(dll.as_ptr()) };
        if module.is_null() {
            bail!("this Windows has no winsqlite3.dll");
        }
        macro_rules! function {
            ($name:literal) => {{
                // SAFETY: the module stays loaded, as it is never freed, and the name ends in a null.
                let f = unsafe { GetProcAddress(module, $name.as_ptr().cast()) }.context("winsqlite3.dll lacks a function")?;
                // SAFETY: the field it goes in has the signature sqlite3.h gives this function, and
                // winsqlite3 exports it with the system calling convention.
                #[expect(clippy::missing_transmute_annotations, reason = "the field's type says it")]
                unsafe {
                    std::mem::transmute(f)
                }
            }};
        }
        Ok(Api {
            open: function!(c"sqlite3_open_v2"),
            close: function!(c"sqlite3_close"),
            prepare: function!(c"sqlite3_prepare_v2"),
            limit: function!(c"sqlite3_limit"),
            progress: function!(c"sqlite3_progress_handler"),
            step: function!(c"sqlite3_step"),
            count: function!(c"sqlite3_column_count"),
            text: function!(c"sqlite3_column_text"),
            bytes: function!(c"sqlite3_column_bytes"),
            finalize: function!(c"sqlite3_finalize"),
        })
    }
}

/// The rows a query gives, every value as text and NULL as "".
pub fn rows(file: &Path, query: &str) -> Result<Vec<Vec<String>>> {
    run(file, query, READ_ONLY)
}

fn run(file: &Path, query: &str, flags: c_int) -> Result<Vec<Vec<String>>> {
    let api = Api::load()?;
    let name = CString::new(file.to_str().context("the path isn't Unicode")?)?;
    let query = CString::new(query)?;
    let (mut db, mut statement): (Handle, Handle) = (std::ptr::null_mut(), std::ptr::null_mut());
    // SAFETY: the strings and the places for the handles outlive the calls. `prepare` runs only
    // with an open file, and `read` only with a statement.
    let found = unsafe {
        let open = (api.open)(name.as_ptr(), &mut db, flags, std::ptr::null()) == OK;
        if open {
            (api.limit)(db, LIMIT_LENGTH, LONGEST);
        }
        if open && (api.prepare)(db, query.as_ptr(), -1, &mut statement, std::ptr::null_mut()) == OK {
            (api.progress)(db, MOST_STEPS, Some(stop), std::ptr::null_mut());
            read(&api, statement)
        } else {
            Err(anyhow::anyhow!("can't read {}", file.display()))
        }
    };
    // SAFETY: each handle is null, which both take, or came from the calls above and is used no more.
    unsafe {
        (api.finalize)(statement);
        (api.close)(db);
    }
    found
}

/// Ends the query that has taken `MOST_STEPS`.
unsafe extern "system" fn stop(_: Handle) -> c_int {
    1
}

/// # Safety
/// `statement` is a prepared one.
unsafe fn read(api: &Api, statement: Handle) -> Result<Vec<Vec<String>>> {
    let mut rows = Vec::new();
    loop {
        // SAFETY: as the caller promises.
        match unsafe { (api.step)(statement) } {
            ROW if rows.len() == MOST_ROWS => bail!("more than {MOST_ROWS} rows"),
            ROW => {
                // SAFETY: the statement is on a row, and each column is below its count.
                rows.push(unsafe { (0..(api.count)(statement)).map(|i| column(api, statement, i)).collect() });
            }
            DONE => return Ok(rows),
            code => bail!("SQLite error {code}"),
        }
    }
}

/// # Safety
/// `statement` is on a row that has a column `i`.
unsafe fn column(api: &Api, statement: Handle, i: c_int) -> String {
    // SAFETY: the text stays valid until the next step, and `bytes` after `text` is its length.
    unsafe {
        let text = (api.text)(statement, i);
        if text.is_null() {
            return String::new();
        }
        let length = (api.bytes)(statement, i) as usize;
        String::from_utf8_lossy(std::slice::from_raw_parts(text, length)).into_owned()
    }
}

/// Runs a statement on a file, made when it isn't there.
#[cfg(test)]
pub fn write(file: &Path, statement: &str) {
    const READ_WRITE_CREATE: c_int = 2 | 4;
    run(file, statement, READ_WRITE_CREATE).unwrap();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rows_come_as_text_and_a_bad_file_is_an_error() {
        let t = crate::sys::TempDir::new("sqlite").unwrap();
        let file = t.join("é.db");
        write(&file, "CREATE TABLE t(a TEXT, b INT, c TEXT)");
        write(&file, "INSERT INTO t VALUES ('ü', 3, NULL), ('', 4, 'x')");
        assert_eq!(rows(&file, "SELECT * FROM t ORDER BY b").unwrap(), [["ü", "3", ""], ["", "4", "x"]]);
        assert!(rows(&file, "SELECT * FROM other").is_err());
        assert!(rows(&file, "SELECT abs(-9223372036854775807 - 1)").is_err(), "an error on the way through the rows");
        let endless = "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n) SELECT max(i) FROM n";
        assert!(rows(&file, endless).is_err());
        let many = |n: usize| format!("WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < {n}) SELECT i FROM n");
        assert_eq!(rows(&file, &many(MOST_ROWS)).unwrap().len(), MOST_ROWS);
        assert!(rows(&file, &many(MOST_ROWS + 1)).is_err());
        let long = |n: c_int| format!("SELECT hex(zeroblob({}))", n / 2);
        assert_eq!(rows(&file, &long(LONGEST / 2)).unwrap()[0][0].len(), LONGEST as usize / 2);
        assert!(rows(&file, &long(LONGEST * 2)).is_err());
        assert!(rows(&t.join("none.db"), "SELECT 1").is_err());
        assert!(!t.join("none.db").exists(), "a read makes no file");
        std::fs::write(t.join("text.db"), "not a database, but long enough to be read as one".repeat(20)).unwrap();
        assert!(rows(&t.join("text.db"), "SELECT * FROM t").is_err());
    }
}
