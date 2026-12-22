# Audits

An audit takes one rule that the reviews found broken more than once, lists every place it can break by exact search, fixes the cause in one shared place, and adds a guard that fails if it breaks again. The source guards are in `src/guards.rs`; a line they flag for a good reason carries `// allowed: <reason>`.

## Done

### Programs start from a trusted path, through tool

Rule: a program is never started by a bare name, and only `tool.rs` runs one, with its time limit, its job and a cap on its output.

- Sinks, counted 21 December 2026: `Command::new|\.spawn\(\)|\.output\(\)|\.status\(\)|ShellExecute|CreateProcess` in `src`, 46 hits (tests and `c.status()` on checks included).
- Shared places: `sys::system_exe` (Windows' tools, from `GetSystemDirectoryW`), `tool::command` (tools on PATH: winget, npm, git, scoop, cargo, go, node, nvm, wt, choco, pipx, uv, rustup), `tool::capture`, `tool::run_command`, `tool::run_stdout` and `tool::capture_stdout` for a value read from stdout alone, and `tool::with_default_limit` for a read that can run inside an install.
- Sound by design, each marked: the install child (`run.rs`, a job of its own), the delivery poller (`delivery.rs`, the process-wide job), Windows Terminal (`lib.rs`), the background refresh (`versions.rs`), taskkill as the fallback (`sys.rs`).
- Guards: `no_program_starts_from_a_bare_name` flags `Command::new("…")` and `tool::…("x.exe")`; `programs_start_only_through_tool` flags `.spawn()`, `.output()` and `.status()` outside `tool.rs`.
- Open: a Windows tool named without `.exe` in `tool::run("taskkill", …)` would pass the first guard.

### Text from outside reaches the console sanitized

Rule: tool output, web text, saved state and errors are printed only after `term::sanitize`.

- Sinks, counted 20 December 2026: `println!|eprintln!|print!|eprint!|term::say|term::raw|write!|writeln!|write_all` outside tests, 65 hits; error interpolations `{e}`, `{e:#}`, `{err}`, 26 hits.
- Shared places: `step::reason` for errors, `term::sanitize` where text enters (`run_check` for every check, winget's table, npm's lists, discover's candidates, `Ended::from_child`), and `Screen::line`, which sanitizes every segment the menu draws.
- Guard: `errors_reach_the_user_only_through_reason` flags an error put into `format!`, `println!`, `eprintln!`, `say(` or `write!` on a line without `sanitize` (making a new error with `bail!`, `anyhow!`, `with_context` or `map_err` is fine).
- Open: plain `println!` of other outside text has no guard; the entry points above are the rule.

### Web requests and reads are bounded

Rule: every request is https only, redirects too, with a time limit, and every read of outside data has a cap.

- Sinks, counted 20 December 2026: `read_to_end|read_to_string|fs::read\(|\.read\(&mut|agent\(\)\.|get_text|get_json|head\(|download\(`, 31 hits.
- Shared places: `tool::agent` and the download client (`https_only`, `timeout_global` or per-read limits), `tool::download_with` (cap, `.part` removed on failure), `OUTPUT_CAP`, `LINE_CAP`, `LIVE_LINES_KEPT`, `winget::read_tail`.
- Guard: `web_requests_go_through_tool` flags `ureq::`, `TcpStream` or `reqwest` outside `tool.rs`.
- Open: files a kind reads from disk (another program's config in `keep_line`) are read whole.

### Whole files are written through state

Rule: a file is replaced through a temp file and a rename, after a check where one applies; shared state changes under its lock.

- Sinks, counted 20 December 2026: `fs::write\(|File::create|OpenOptions|write_json\(|change_json|change_cache|temp_dir\(\)|new_temp_dir|TempDir::new|fs::rename|remove_dir_all|remove_file|create_dir|fs::copy|local_dir\(\)|state::\w+\(\)`, 190 hits, tests included.
- Shared places: `state::replace_file` (follows a link to its target, so a linked `providers.toml` stays a link), `write_json`, `change_json`, `change_cache`, `set_disabled`, `sys::TempDir`. In unit tests `sys::local_dir` is a folder of the test process, so no unit test can touch the user's state.
- Sound, each marked: files in an install's own temp folder, keep_line's script, zip's `.update-etag`.
- Guard: `whole_files_are_written_through_state` flags `fs::write(` outside `state.rs`.
- Open: `File::create` (the download's `.part`, unzip) is not guarded; the integration tests in `tests/` run the library without `cfg(test)`, so they rely on `Opts` paths rather than `local_dir`; the link case of the append test skips on an account that can't make links.

### Not installed is never an update

Rule: a row with no installed version is never offered to the `a` key; `update <name> --force` installs it.

- Sinks, counted 20 December 2026: `\bupdate:|\.update =|Found \{|hold_major|skip_select`, 25 hits.
- Shared places: `providers::run_check` (`update` needs an installed version), `Found::hold_major` (the major-version rule, used by winget, winget rows with `registry_name`, installer and fake).
- Guard: `a_program_not_installed_is_never_an_update_whatever_the_kind_says` checks `run_check` with a kind that claims an update for a missing program.

### The example header matches what each kind reads

Rule: each field a kind reads is documented in its section of `providers.example.toml`, and each field a section names is read.

- Shared place: `providers::kind_reads`, which also rejects an unread field when the list loads.
- Guard: `the_example_header_documents_what_each_kind_reads`, both directions, over the `# Kinds:` section; it fails when a kind has no section.
- Open: npm's fields sit in its prose line, so only the code-to-docs direction covers them.

### Text wraps, and widths are console columns

Rule: text for the user (step names, tool output, reasons, menu messages) wraps and is never cut; only a menu table cell is cut, and the details panel shows it whole. Every width is measured in console columns, where a wide East Asian character takes two.

- Sinks, counted 22 December 2026: `term::cut\(|chars\(\)\.take\(|chars\(\)\.count\(\)` outside term.rs, 8 hits, all marked: two menu cells and a count of characters that hands a cut cell back to its coloured parts (`menu/screen.rs`), the child's 8 KB result cap (`run.rs`), the live output's line cap (`step.rs`, so the redraw can reach the frame), and three lengths that are not on screen (`sys.rs`, `providers/zip.rs`).
- Shared places: `term::fit` (wrap, colour-aware), `term::cols` and `term::col_width` (width), `term::cut` (a cut by columns), and `Screen::head` in the menu, which puts a message too long for the title on wrapped lines below it.
- Guard: `text_is_cut_only_where_marked` in `guards.rs`, over every program file under `src`. A planted unmarked `term::cut(` fails it with file and line.
- Open: `col_width` knows the common wide blocks, not the whole Unicode width table; a rare wide character outside them counts as one column.

### A value is read from a tool's stdout alone

Rule: JSON or a single value read from a tool comes from its stdout, never with stderr mixed in, where a warning ("npm warn ...") breaks the parse.

- Sinks, counted 21 December 2026: `from_str|first_json\(|json\(&` over tool output in `src`, 4 JSON reads (npm's check and versions, discover's npm list, pipx), and the single values of `npm view`, `go list -m` and `node --version`.
- Shared places: `tool::run_stdout` and `tool::capture_stdout`; every runner also strips colour codes from each line it reads (`tool::plain`), so no parser meets them.
- Guard: `json_is_read_from_stdout_alone` in `guards.rs` flags a JSON parse written around `tool::run`, `run_ok`, `run_code`, `capture` or `run_command` in one expression. A planted merged pipx read fails it.
- Open: a run kept in a variable first and parsed later passes the guard.

## Planned

1. The menu's check tickets (reviews found a dropped or doubled check three times): a property test over random key sequences, counting checks per row.
2. Console restore on every way out (three reviews): a test in a console of its own, when CI has one.
