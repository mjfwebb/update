//! Reads a small SQLite file with the winsqlite3.dll that comes with Windows. It is loaded when it
//! is needed, so a Windows without it only loses what is read here.

use anyhow::{Context, Result, bail};
use std::ffi::{CStr, CString, c_char, c_int, c_void};
use std::path::Path;
use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};

const OK: c_int = 0;
const ROW: c_int = 100;
const DONE: c_int = 101;
const READ_ONLY: c_int = 1;
/// SQLite's own steps after which a read ends, far above what a table of a package's files needs.
/// The pages of a file can be made to go round without an end. It isn't a limit on time: a file made
/// for it can still make one step, or the reading of its list of tables, slow.
const MOST_STEPS: c_int = 100_000;
/// A query that gives more rows is an error: the package with the most links seen has 270.
const MOST_ROWS: usize = 1000;
/// The longest value, and row, in bytes.
const LONGEST: c_int = 256 * 1024;
const LIMIT_LENGTH: c_int = 0;
const LIMIT_FUNCTION_ARGUMENTS: c_int = 6;
/// What a query asks leave for: to read a column, and to be a SELECT.
const READ: c_int = 20;
const SELECT: c_int = 21;
const DENY: c_int = 1;

type Handle = *mut c_void;
type Authorizer = unsafe extern "system" fn(Handle, c_int, *const c_char, *const c_char, *const c_char, *const c_char) -> c_int;

struct Api {
    open: unsafe extern "system" fn(*const c_char, *mut Handle, c_int, *const c_char) -> c_int,
    close: unsafe extern "system" fn(Handle) -> c_int,
    prepare: unsafe extern "system" fn(Handle, *const c_char, c_int, *mut Handle, *mut *const c_char) -> c_int,
    limit: unsafe extern "system" fn(Handle, c_int, c_int) -> c_int,
    authorizer: unsafe extern "system" fn(Handle, Option<Authorizer>, Handle) -> c_int,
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
            authorizer: function!(c"sqlite3_set_authorizer"),
            progress: function!(c"sqlite3_progress_handler"),
            step: function!(c"sqlite3_step"),
            count: function!(c"sqlite3_column_count"),
            text: function!(c"sqlite3_column_text"),
            bytes: function!(c"sqlite3_column_bytes"),
            finalize: function!(c"sqlite3_finalize"),
        })
    }
}

/// The rows a query of one table gives, every value as text and NULL as "". Anything but a plain
/// read of `table` is an error, as is a read past the limits above.
pub fn rows(file: &Path, table: &str, query: &str) -> Result<Vec<Vec<String>>> {
    run(file, query, READ_ONLY, Some(&CString::new(table)?))
}

/// With `only`, that table is all the query may read, and the limits hold.
fn run(file: &Path, query: &str, flags: c_int, only: Option<&CStr>) -> Result<Vec<Vec<String>>> {
    let api = Api::load()?;
    let name = CString::new(file.to_str().context("the path isn't Unicode")?)?;
    let query = CString::new(query)?;
    let (mut db, mut statement): (Handle, Handle) = (std::ptr::null_mut(), std::ptr::null_mut());
    // SAFETY: the strings and the places for the handles outlive the calls. `prepare` runs only
    // with an open file, and `read` only with a statement.
    let found = unsafe {
        let open = (api.open)(name.as_ptr(), &mut db, flags, std::ptr::null()) == OK;
        if let (true, Some(table)) = (open, only) {
            guard(&api, db, table);
        }
        if open && (api.prepare)(db, query.as_ptr(), -1, &mut statement, std::ptr::null_mut()) == OK {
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

/// Holds every later read of `db` to the limits and to `table`. It goes before `prepare`, which reads
/// the file's list of tables.
///
/// # Safety
/// `db` is open, and `table` outlives it.
unsafe fn guard(api: &Api, db: Handle, table: &CStr) {
    // SAFETY: as the caller promises, and the callbacks have the signatures of sqlite3.h.
    unsafe {
        (api.limit)(db, LIMIT_LENGTH, LONGEST);
        // SQLite doesn't ask leave for a function in the table's own columns.
        (api.limit)(db, LIMIT_FUNCTION_ARGUMENTS, 0);
        (api.progress)(db, MOST_STEPS, Some(stop), std::ptr::null_mut());
        (api.authorizer)(db, Some(allow), table.as_ptr().cast_mut().cast());
    }
}

/// Lets a query read the columns of `table` and nothing else. A view reads another table, or runs a
/// function.
unsafe extern "system" fn allow(table: Handle, action: c_int, first: *const c_char, _: *const c_char, _: *const c_char, _: *const c_char) -> c_int {
    // SAFETY: `table` is the string `guard` gave, and `first` is null or a string SQLite holds.
    let same = || unsafe { !first.is_null() && CStr::from_ptr(first).to_bytes().eq_ignore_ascii_case(CStr::from_ptr(table.cast()).to_bytes()) };
    match action {
        SELECT => OK,
        READ if same() => OK,
        _ => DENY,
    }
}

/// Ends the read that has taken `MOST_STEPS`.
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
    run(file, statement, READ_WRITE_CREATE, None).unwrap();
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
        assert_eq!(rows(&file, "t", "SELECT * FROM t").unwrap(), [["ü", "3", ""], ["", "4", "x"]]);
        assert!(rows(&file, "other", "SELECT * FROM other").is_err());
        assert!(rows(&t.join("none.db"), "t", "SELECT 1").is_err());
        assert!(!t.join("none.db").exists(), "a read makes no file");
        std::fs::write(t.join("text.db"), "not a database, but long enough to be read as one".repeat(20)).unwrap();
        assert!(rows(&t.join("text.db"), "t", "SELECT * FROM t").is_err());
    }

    #[test]
    fn a_table_with_too_much_in_it_is_an_error() {
        let t = crate::sys::TempDir::new("sqlite-much").unwrap();
        let file = t.join("t.db");
        let read = || rows(&file, "t", "SELECT a FROM t");
        write(&file, "CREATE TABLE t(a)");
        write(&file, &format!("WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < {MOST_ROWS}) INSERT INTO t SELECT i FROM n"));
        assert_eq!(read().unwrap().len(), MOST_ROWS);
        write(&file, "INSERT INTO t VALUES (0)");
        assert!(read().is_err());

        write(&file, "DELETE FROM t");
        write(&file, &format!("INSERT INTO t VALUES (hex(zeroblob({})))", LONGEST / 4));
        assert_eq!(read().unwrap()[0][0].len(), LONGEST as usize / 2);
        write(&file, &format!("INSERT INTO t VALUES (hex(zeroblob({LONGEST})))"));
        assert!(read().is_err());
    }

    /// A view can hold any query, and a column can be worked out by any function.
    #[test]
    fn only_a_plain_table_is_read() {
        let t = crate::sys::TempDir::new("sqlite-plain").unwrap();
        let file = t.join("t.db");
        write(&file, "CREATE TABLE t(a, b AS (a || 'x'))");
        write(&file, "INSERT INTO t(a) VALUES ('1')");
        write(&file, "CREATE VIEW v AS SELECT a FROM t");
        write(&file, "CREATE VIEW counted AS SELECT count(*) AS a FROM t");
        assert_eq!(rows(&file, "T", "SELECT b FROM T").unwrap(), [["1x"]]);
        assert!(rows(&file, "t", "SELECT count(*) FROM t").is_err());
        assert!(rows(&file, "v", "SELECT a FROM v").is_err());
        assert!(rows(&file, "counted", "SELECT a FROM counted").is_err());

        let function = t.join("function.db");
        write(&function, "CREATE TABLE t(a, b AS (hex(a)))");
        assert!(rows(&function, "t", "SELECT a FROM t").is_err(), "a function in a column");
    }

    /// The list of tables is itself a table, read before the query starts. Here its pages point at
    /// the same page again and again, so a small file has a list that doesn't end.
    #[test]
    fn a_list_of_tables_without_an_end_is_an_error() {
        const PAGE: usize = 4096;
        const CHILDREN: u16 = 400;
        const LEVELS: u32 = 8;
        let t = crate::sys::TempDir::new("sqlite-endless").unwrap();
        let file = t.join("t.db");
        write(&file, "CREATE TABLE t(a TEXT UNIQUE)");
        let good = std::fs::read(&file).unwrap();
        assert_eq!(good.len(), 3 * PAGE, "the list, the table and its index");
        let (table, index) = (&good[108..110], &good[110..112]);

        // A page of rows: the first page's, with its header at the start and the rows named here.
        let leaf = |cells: &[&[u8]]| {
            let mut page = good[..PAGE].to_vec();
            let count = (cells.len() as u16).to_be_bytes();
            page[..8].copy_from_slice(&[13, 0, 0, count[0], count[1], good[105], good[106], 0]);
            let cells = cells.concat();
            page[8..8 + cells.len()].copy_from_slice(&cells);
            page
        };
        // A page of pages: `count` times `left`, then `right`.
        let inner = |start: usize, count: u16, left: u32, right: u32| {
            let mut page = vec![0; PAGE];
            let cell = ((PAGE - 5) as u16).to_be_bytes();
            let n = count.to_be_bytes();
            page[start..start + 8].copy_from_slice(&[5, 0, 0, n[0], n[1], cell[0], cell[1], 0]);
            page[start + 8..start + 12].copy_from_slice(&right.to_be_bytes());
            let cells = cell.repeat(count.into());
            page[start + 12..start + 12 + cells.len()].copy_from_slice(&cells);
            page[PAGE - 5..PAGE - 1].copy_from_slice(&left.to_be_bytes());
            page[PAGE - 1] = 1;
            page
        };
        let build = |levels: u32| {
            let (both, again, first) = (4, 5, 6);
            let mut start = inner(100, 1, both, if levels == 0 { again } else { first });
            start[..100].copy_from_slice(&good[..100]);
            start[28..32].copy_from_slice(&(5 + levels).to_be_bytes());
            let mut all = [&start[..], &good[PAGE..], &leaf(&[table, index]), &leaf(&[index; 20])].concat();
            for level in 0..levels {
                let next = if level + 1 == levels { again } else { first + level + 1 };
                all.extend(inner(0, CHILDREN, next, next));
            }
            all
        };
        std::fs::write(&file, build(0)).unwrap();
        assert_eq!(rows(&file, "t", "SELECT a FROM t").unwrap().len(), 0, "the same pages with an end are read");
        std::fs::write(&file, build(LEVELS)).unwrap();
        assert!(rows(&file, "t", "SELECT a FROM t").is_err());
    }
}
