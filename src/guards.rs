//! Tests that read the source for rules the reviews found broken more than once. Each rule names
//! the shared place that holds it; see docs/audits.md.

use std::path::{Path, PathBuf};

/// Every .rs file under src, with its test module cut off: the rules are for the program.
fn program_sources() -> Vec<(PathBuf, String)> {
    fn walk(dir: &Path, out: &mut Vec<PathBuf>) {
        for e in std::fs::read_dir(dir).unwrap().flatten() {
            let p = e.path();
            if p.is_dir() {
                walk(&p, out);
            } else if p.extension().is_some_and(|x| x == "rs") {
                out.push(p);
            }
        }
    }
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut files = Vec::new();
    walk(&root, &mut files);
    files.sort();
    let out: Vec<(PathBuf, String)> = files
        .into_iter()
        .filter(|p| p.file_name().is_some_and(|n| n != "guards.rs" && n != "tests.rs"))
        .map(|p| {
            let text = std::fs::read_to_string(&p).unwrap().replace("\r\n", "\n");
            let program = match text.find("#[cfg(test)]\nmod tests") {
                Some(i) => text[..i].to_string(),
                None => text,
            };
            (p.strip_prefix(&root).unwrap().to_path_buf(), program)
        })
        .collect();
    assert!(out.len() >= 25, "the walker found only {} files", out.len());
    out
}

/// The lines matching `bad`, as "file:line: text", skipping comment lines and lines that carry
/// `// allowed: <reason>` (the reason must have text).
fn hits(bad: &regex::Regex, files: &[(PathBuf, String)], allow_in: &[&str]) -> Vec<String> {
    let mut found = Vec::new();
    for (path, text) in files {
        let name = path.to_string_lossy().replace('\\', "/");
        if allow_in.contains(&name.as_str()) {
            continue;
        }
        for (i, line) in text.lines().enumerate() {
            let t = line.trim_start();
            if t.starts_with("//") || !bad.is_match(line) {
                continue;
            }
            if let Some((_, why)) = line.split_once("// allowed:") {
                assert!(!why.trim().is_empty(), "{name}:{}: an allowed: marker needs a reason", i + 1);
                continue;
            }
            found.push(format!("{name}:{}: {}", i + 1, t));
        }
    }
    found
}

/// A program is never started by a bare name: Windows' own tools come from `sys::system_exe`,
/// and tools found on PATH go through `tool::command`, which finds them on update's PATH and
/// never beside this exe.
#[test]
fn no_program_starts_from_a_bare_name() {
    let files = program_sources();
    let literal = regex::Regex::new(r#"Command::new\(\s*""#).unwrap();
    let bad = hits(&literal, &files, &[]);
    assert!(bad.is_empty(), "start it through sys::system_exe or tool::command:\n{}", bad.join("\n"));
    // A Windows tool named with .exe but run through PATH.
    let system_by_path = regex::Regex::new(r#"tool::\w+\(\s*"\w+\.exe""#).unwrap();
    let bad = hits(&system_by_path, &files, &[]);
    assert!(bad.is_empty(), "a Windows tool comes from sys::system_exe:\n{}", bad.join("\n"));
}

/// An error becomes text for the user only through `step::reason`, which sanitizes it: an error
/// can quote a tool's output, a web page or a file. Making a new error from one (bail!, anyhow!,
/// with_context, map_err) is fine, since that error is shown through `reason` in turn.
#[test]
fn errors_reach_the_user_only_through_reason() {
    let files = program_sources();
    let shown = regex::Regex::new(r"(format!|println!|eprintln!|print!|eprint!|say\(|write!)\(?.*\{(e|err|error)(:#|:\?)?\}").unwrap();
    let bad: Vec<String> = hits(&shown, &files, &[])
        .into_iter()
        .filter(|h| !["sanitize", "bail!", "anyhow!", "with_context", "map_err"].iter().any(|ok| h.contains(ok)))
        .collect();
    assert!(bad.is_empty(), "show an error with step::reason:\n{}", bad.join("\n"));
}

/// JSON is read from a tool's stdout alone (`tool::run_stdout`): the other runners add stderr
/// after it, and a warning there ("npm warn ...") breaks the parse. Checks the parse and the run
/// written in one expression, not a run kept in a variable first.
#[test]
fn json_is_read_from_stdout_alone() {
    let files = program_sources();
    let merged = regex::Regex::new(r"json\(&(crate::)?tool::(run|run_ok|run_code|capture|run_command)\(").unwrap();
    let bad = hits(&merged, &files, &[]);
    assert!(bad.is_empty(), "read JSON with tool::run_stdout:\n{}", bad.join("\n"));
}

/// Every web request goes through tool.rs, whose clients are https only, redirects included,
/// with a time limit and a cap on what they read.
#[test]
fn web_requests_go_through_tool() {
    let files = program_sources();
    let client = regex::Regex::new(r"ureq::|TcpStream|reqwest").unwrap();
    let bad = hits(&client, &files, &["tool.rs"]);
    assert!(bad.is_empty(), "use tool::get_text, get_json, head or download:\n{}", bad.join("\n"));
}

/// A whole file is written through `state::replace_file` (temp file, check, rename), and state
/// under its lock through `change_json` or `change_cache`: a plain write can leave half a file.
#[test]
fn whole_files_are_written_through_state() {
    let files = program_sources();
    let write = regex::Regex::new(r"fs::write\(").unwrap();
    let bad = hits(&write, &files, &["state.rs"]);
    assert!(bad.is_empty(), "use state::replace_file or write_json, or mark why not:\n{}", bad.join("\n"));
}

/// Text for the user wraps (`term::say`, `term::fit`, the menu's `wrap_*`) and is never cut,
/// except where a line says why: a table cell whose whole text the details panel shows, or a
/// cap on size. Widths are console columns (`term::cols`), not characters.
#[test]
fn text_is_cut_only_where_marked() {
    let files = program_sources();
    let cut = regex::Regex::new(r"term::cut\(|chars\(\)\.take\(|chars\(\)\.count\(\)").unwrap();
    let bad = hits(&cut, &files, &["term.rs"]);
    assert!(bad.is_empty(), "wrap it with term::fit, measure it with term::cols, or mark why it is cut:\n{}", bad.join("\n"));
}

/// Ctrl+C is read by `run::is_ctrl_c`, which knows how it comes with Caps Lock on.
#[test]
fn ctrl_c_is_read_in_one_place() {
    let files = program_sources();
    let own = regex::Regex::new(r"Char\('[cC]'").unwrap();
    let bad = hits(&own, &files, &["run.rs"]);
    assert!(bad.is_empty(), "use run::is_ctrl_c:\n{}", bad.join("\n"));
}

/// Programs are started only where their limit, job and output are handled: tool.rs for every
/// tool, and a few long-lived processes that carry a marker saying why.
#[test]
fn programs_start_only_through_tool() {
    let files = program_sources();
    let sink = regex::Regex::new(r"\.spawn\(\)|\.output\(\)|\.status\(\)$|\.status\(\)[;?)]").unwrap();
    let bad = hits(&sink, &files, &["tool.rs"]);
    assert!(bad.is_empty(), "run it with tool::capture or tool::run_command, or mark why not:\n{}", bad.join("\n"));
}
