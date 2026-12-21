//! Running programs, PATH, and HTTP.

use crate::step;
use anyhow::{Context, Result, anyhow, bail};
use std::fmt;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::sync::{OnceLock, RwLock};
use std::time::Duration;

/// A program that exited with a code not counted as success.
#[derive(Debug)]
pub struct ToolError {
    pub exe: String,
    pub code: i32,
    pub output: Vec<String>,
}

impl fmt::Display for ToolError {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        let tail: Vec<&str> = self.output.iter().map(|l| l.trim()).filter(|l| !l.is_empty()).collect();
        let tail = tail[tail.len().saturating_sub(4)..].join(" | ");
        write!(f, "{} exited with code {}: {tail}", self.exe, self.code)
    }
}
impl std::error::Error for ToolError {}

fn path_cell() -> &'static RwLock<String> {
    static P: OnceLock<RwLock<String>> = OnceLock::new();
    P.get_or_init(|| RwLock::new(std::env::var("PATH").unwrap_or_default()))
}

/// The PATH that programs we start get.
pub fn path() -> String {
    path_cell().read().unwrap().clone()
}

/// Rereads PATH from the registry, as a new process would get it, so a check or step after an
/// install that changed PATH (nvm moved node) finds programs where they are now. Entries only
/// this process has (from the shell that started it) stay at the end while they exist.
pub fn refresh_path() {
    let reg = crate::sys::registry_path();
    if reg.is_empty() {
        return;
    }
    let mut parts: Vec<String> = Vec::new();
    for p in reg.iter().chain(path().split(';').map(str::to_string).filter(|p| Path::new(p).exists()).collect::<Vec<_>>().iter()) {
        if !p.is_empty() && !parts.iter().any(|q| q.eq_ignore_ascii_case(p)) {
            parts.push(p.clone());
        }
    }
    *path_cell().write().unwrap() = parts.join(";");
}

/// Finds a program on PATH the way a shell would: the name as given when it has an extension,
/// else with .exe, .cmd or .bat. Never a same-named .ps1 (npm.ps1 next to npm.cmd under nvm v1).
pub fn which(exe: &str) -> Option<PathBuf> {
    let p = Path::new(exe);
    if p.is_absolute() || exe.contains('\\') || exe.contains('/') {
        return p.exists().then(|| p.to_path_buf());
    }
    let has_ext = p.extension().is_some_and(|e| ["exe", "cmd", "bat", "com"].contains(&e.to_string_lossy().to_lowercase().as_str()));
    let exts: &[&str] = if has_ext { &[""] } else { &[".exe", ".cmd", ".bat", ".com"] };
    for dir in path().split(';').filter(|d| !d.is_empty()) {
        for ext in exts {
            let f = Path::new(dir).join(format!("{exe}{ext}"));
            if f.is_file() {
                return Some(f);
            }
        }
    }
    None
}

/// A Command for `exe`, found on our PATH, with that PATH, and no input.
pub fn command(exe: &str) -> Result<Command> {
    let found = which(exe).ok_or_else(|| anyhow!("{exe} isn't installed (not found on PATH)"))?;
    let mut c = Command::new(found);
    c.env("PATH", path()).env(crate::sys::NO_CURRENT_DIR_IN_PATH, "1").current_dir(crate::sys::system_dir()).stdin(Stdio::null());
    Ok(c)
}

thread_local! {
    static LIMIT: std::cell::Cell<Option<Duration>> = const { std::cell::Cell::new(None) };
}

/// Runs `f` with a time limit on each program it runs on this thread: a check, a lookup or a
/// version read, never an install. Inside a step, it also makes the program's output captured,
/// not shown live. Each such program also joins a job that ends it when this
/// process ends, so a quit menu leaves none behind.
pub fn with_limit<T>(limit: Duration, f: impl FnOnce() -> T) -> T {
    struct Restore(Option<Duration>);
    impl Drop for Restore {
        fn drop(&mut self) {
            LIMIT.set(self.0);
        }
    }
    let _restore = Restore(LIMIT.replace(Some(limit)));
    f()
}

/// Runs `f` under the limit already set on this thread, or under `limit` when none is: a read
/// that a check runs keeps the check's limit, and the same read inside an install gets one.
pub fn with_default_limit<T>(limit: Duration, f: impl FnOnce() -> T) -> T {
    if LIMIT.get().is_some() { f() } else { with_limit(limit, f) }
}

/// Starts `f` on a scoped thread that keeps this thread's time limit, so the programs a check
/// runs side by side are limited like its own.
pub fn spawn_scoped<'s, 'e, T: Send + 's>(s: &'s std::thread::Scope<'s, 'e>, f: impl FnOnce() -> T + Send + 's) -> std::thread::ScopedJoinHandle<'s, T> {
    let limit = LIMIT.get();
    s.spawn(move || match limit {
        Some(l) => with_limit(l, f),
        None => f(),
    })
}

/// The most output kept from one program, per stream: a tool that prints without end can't
/// fill the memory.
const OUTPUT_CAP: u64 = 16 << 20;

/// Runs a program in a job of its own and collects its output, up to OUTPUT_CAP a stream. With
/// a limit, a program past it is ended with every process it started. When the program ends,
/// so does anything it left running (a helper holding its output open), so a check leaves
/// nothing behind.
fn capture_in_job(c: Command, limit: Option<Duration>) -> Result<(i32, Vec<String>)> {
    let (code, mut lines, err) = capture_streams(c, limit)?;
    lines.extend(err);
    Ok((code, lines))
}

/// capture_in_job with stdout and stderr apart: (exit code, stdout lines, stderr lines).
fn capture_streams(mut c: Command, limit: Option<Duration>) -> Result<(i32, Vec<String>, Vec<String>)> {
    let name = std::path::Path::new(c.get_program()).file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    c.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = c.spawn().with_context(|| format!("couldn't start {name}"))?;
    crate::sys::add_to_job(&child);
    let job = crate::sys::Job::new(true).filter(|j| j.add(&child));
    let read = |s: Option<Box<dyn Read + Send>>| {
        std::thread::spawn(move || {
            let mut b = Vec::new();
            if let Some(s) = s {
                let mut s = s.take(OUTPUT_CAP);
                let _ = s.read_to_end(&mut b);
                // Past the cap: keep draining, so the program doesn't stop on a full pipe.
                let _ = std::io::copy(&mut s.into_inner(), &mut std::io::sink());
            }
            b
        })
    };
    let out = read(child.stdout.take().map(|s| Box::new(s) as Box<dyn Read + Send>));
    let err = read(child.stderr.take().map(|s| Box::new(s) as Box<dyn Read + Send>));
    let start = std::time::Instant::now();
    let status = loop {
        if let Some(s) = child.try_wait()? {
            break s;
        }
        if limit.is_some_and(|l| start.elapsed() > l) {
            match &job {
                Some(j) => j.end(),
                None => crate::sys::kill_tree(child.id()),
            }
            let _ = child.wait();
            // A process the job didn't hold may keep the pipes open, so the readers are left.
            if job.is_some() {
                let _ = (out.join(), err.join());
            }
            bail!("{name} took longer than {} s, so it was stopped", limit.unwrap_or_default().as_secs());
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    // What the program left running ends now; its pipes close with it.
    if let Some(j) = &job {
        j.end();
    }
    Ok((status.code().unwrap_or(-1), split_lines(&out.join().unwrap_or_default()), split_lines(&err.join().unwrap_or_default())))
}

/// Runs a program for what it prints on stdout alone, such as JSON, which a warning on stderr
/// would break. Never shown live, and inside a step it has no limit of its own: run it under
/// with_limit there. An exit code outside `ok` is an error carrying both streams.
pub fn run_stdout(exe: &str, args: &[&str], ok: &[i32]) -> Result<Vec<String>> {
    let mut c = command(exe)?;
    c.args(args);
    let (code, out, err) = capture_streams(c, LIMIT.get())?;
    if !ok.contains(&code) {
        return Err(ToolError { exe: exe.to_string(), code, output: out.into_iter().chain(err).collect() }.into());
    }
    Ok(out)
}
/// Runs a program and returns its exit code and output lines: stdout, then stderr, or in the
/// order they arrive when shown live. Inside a step with no time limit set, each line shows
/// under the step's name as it arrives, and the clock keeps moving while the program prints
/// nothing.
pub fn run_code(exe: &str, args: &[&str]) -> Result<(i32, Vec<String>)> {
    let mut c = command(exe)?;
    c.args(args);
    run_command(c)
}

pub fn run_command(c: Command) -> Result<(i32, Vec<String>)> {
    // A limit is this thread's own; a step is the whole process's, so the limit decides first.
    if LIMIT.get().is_none() && step::active() {
        return run_live(c);
    }
    capture(c)
}

/// Runs a program and collects its output, never showing it live (for programs run side by
/// side inside one step).
pub fn capture(c: Command) -> Result<(i32, Vec<String>)> {
    capture_in_job(c, LIMIT.get())
}

/// capture for a value read from stdout alone: (exit code, stdout lines). A tool's notes on
/// stderr ("npm warn ...", "go: downloading ...") never become the value. Inside a step, run it
/// under with_limit, as run_stdout.
pub fn capture_stdout(c: Command) -> Result<(i32, Vec<String>)> {
    let (code, out, _) = capture_streams(c, LIMIT.get())?;
    Ok((code, out))
}

/// The longest a program may take to print its version.
pub const VERSION_LIMIT: Duration = Duration::from_secs(30);

/// The longest `schtasks` may take to end or run one task. An install runs with no limit,
/// and a captured run inside a step shows nothing while it waits.
pub const TASK_LIMIT: Duration = Duration::from_secs(60);

/// `<exe> --version`, inside a step or not, ended after VERSION_LIMIT: a program that waits for
/// input instead can't hold a run.
pub fn version_output(exe: &Path) -> Result<(i32, Vec<String>)> {
    let mut c = Command::new(exe);
    c.arg("--version");
    with_limit(VERSION_LIMIT, || capture(c))
}

/// Runs a program; an exit code outside `ok` is an error carrying its last lines.
pub fn run_ok(exe: &str, args: &[&str], ok: &[i32]) -> Result<Vec<String>> {
    let (code, out) = run_code(exe, args)?;
    if !ok.contains(&code) {
        return Err(ToolError { exe: exe.to_string(), code, output: out }.into());
    }
    Ok(out)
}

pub fn run(exe: &str, args: &[&str]) -> Result<Vec<String>> {
    run_ok(exe, args, &[0])
}

fn run_live(mut c: Command) -> Result<(i32, Vec<String>)> {
    c.stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = c.spawn().with_context(|| format!("couldn't start {}", c.get_program().to_string_lossy()))?;
    let (tx, rx) = mpsc::channel::<String>();
    let mut readers = Vec::new();
    for stream in [child.stdout.take().map(|s| Box::new(s) as Box<dyn Read + Send>), child.stderr.take().map(|s| Box::new(s) as Box<dyn Read + Send>)]
        .into_iter()
        .flatten()
    {
        let tx = tx.clone();
        readers.push(std::thread::spawn(move || {
            read_lines(stream, |l| {
                let _ = tx.send(l);
            })
        }));
    }
    drop(tx);
    // The last lines are what an error quotes; an installer's progress redraws can be endless.
    let mut lines = std::collections::VecDeque::new();
    loop {
        match rx.recv_timeout(Duration::from_millis(250)) {
            Ok(l) => {
                step::show(&l);
                if lines.len() == LIVE_LINES_KEPT {
                    lines.pop_front();
                }
                lines.push_back(l);
            }
            Err(mpsc::RecvTimeoutError::Timeout) => step::show(""),
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        }
    }
    let status = child.wait()?;
    Ok((status.code().unwrap_or(-1), lines.into()))
}

/// The most lines a program run live keeps for its result.
const LIVE_LINES_KEPT: usize = 10_000;

/// The longest line kept from a program; the rest of it, up to its end, is dropped.
const LINE_CAP: usize = 64 << 10;

/// A line of a program's output without its colour codes: a tool can colour a pipe (rustup with
/// RUSTUP_TERM_COLOR=always, uv with CLICOLOR_FORCE), and every parser reads plain text. Text
/// with no escape code is not copied, nor the regex built for it.
fn plain(b: &[u8]) -> std::borrow::Cow<'_, str> {
    let s = String::from_utf8_lossy(b);
    if !b.contains(&0x1b) {
        return s;
    }
    std::borrow::Cow::Owned(crate::term::strip_ansi(&s))
}

/// Reads a stream line by line, splitting on \n, \r\n and a lone \r (each redraw of a progress
/// bar is a line of its own).
pub fn read_lines(mut r: impl Read, mut each: impl FnMut(String)) {
    let mut buf = [0u8; 8192];
    let mut line = Vec::new();
    let mut after_cr = false;
    loop {
        let n = match r.read(&mut buf) {
            Ok(0) | Err(_) => break,
            Ok(n) => n,
        };
        for &b in &buf[..n] {
            if after_cr && b == b'\n' {
                after_cr = false;
                continue;
            }
            after_cr = false;
            if b == b'\n' || b == b'\r' {
                each(plain(&line).into_owned());
                line.clear();
                after_cr = b == b'\r';
            } else if line.len() < LINE_CAP {
                line.push(b);
            }
        }
    }
    if !line.is_empty() {
        each(plain(&line).into_owned());
    }
}

fn split_lines(b: &[u8]) -> Vec<String> {
    let mut v = Vec::new();
    // Plain capture keeps \r inside lines, as winget's spinner does; parsers take what follows it.
    for l in plain(b).split('\n') {
        v.push(l.strip_suffix('\r').unwrap_or(l).to_string());
    }
    if v.last().is_some_and(|l| l.is_empty()) {
        v.pop();
    }
    v
}

// --- HTTP ---------------------------------------------------------------------------------------

pub const USER_AGENT: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) update-cli";

/// The client for pages and API calls: each whole call within 60 s.
pub fn agent() -> &'static ureq::Agent {
    static A: OnceLock<ureq::Agent> = OnceLock::new();
    A.get_or_init(|| config().timeout_global(Some(Duration::from_secs(60))).build().into())
}

/// The client for downloads, which can take as long as they take while data keeps coming: a
/// minute to connect and answer, and a minute at most between reads.
fn download_agent() -> &'static ureq::Agent {
    static A: OnceLock<ureq::Agent> = OnceLock::new();
    A.get_or_init(|| {
        let minute = Some(Duration::from_secs(60));
        config().timeout_connect(minute).timeout_recv_response(minute).timeout_per_read(minute).build().into()
    })
}

fn config() -> ureq::config::ConfigBuilder<ureq::typestate::AgentScope> {
    let tls = ureq::tls::TlsConfig::builder().provider(ureq::tls::TlsProvider::NativeTls).root_certs(ureq::tls::RootCerts::PlatformVerifier).build();
    // https only, redirects too: a link a page gives can't send a download over plain http.
    ureq::Agent::config_builder().tls_config(tls).user_agent(USER_AGENT).https_only(true)
}

/// The largest download: more is a server sending without end.
pub const DOWNLOAD_LIMIT: u64 = 4 << 30;

/// The HTTP status a request failed with, if that is why it failed.
pub fn http_status(e: &anyhow::Error) -> Option<u16> {
    e.chain().find_map(|c| match c.downcast_ref::<ureq::Error>() {
        Some(ureq::Error::StatusCode(s)) => Some(*s),
        _ => None,
    })
}

pub fn get_text(url: &str) -> Result<String> {
    let mut r = agent().get(url).call().with_context(|| format!("GET {url}"))?;
    Ok(r.body_mut().with_config().limit(64 * 1024 * 1024).read_to_string()?)
}

pub fn get_json(url: &str) -> Result<serde_json::Value> {
    serde_json::from_str(&get_text(url)?).with_context(|| format!("{url} didn't return JSON"))
}

/// The response headers of a HEAD request, names in lower case.
pub fn head(url: &str) -> Result<Vec<(String, String)>> {
    let r = agent().head(url).call().with_context(|| format!("HEAD {url}"))?;
    Ok(r.headers().iter().map(|(k, v)| (k.as_str().to_lowercase(), v.to_str().unwrap_or("").to_string())).collect())
}

/// Downloads `url` to `out` through a .part file, so a broken download never looks finished.
/// Inside a step, the step's bar counts megabytes as they arrive.
pub fn download(url: &str, out: &Path) -> Result<()> {
    download_with(download_agent(), url, out, DOWNLOAD_LIMIT)
}

/// `download` with a smaller limit, for a file that is read whole afterwards.
pub fn download_small(url: &str, out: &Path, limit: u64) -> Result<()> {
    download_with(download_agent(), url, out, limit)
}

fn download_with(agent: &ureq::Agent, url: &str, out: &Path, limit: u64) -> Result<()> {
    let part = out.with_extension(format!("{}.part", out.extension().map(|e| e.to_string_lossy().into_owned()).unwrap_or_default()));
    let r = fetch_to(agent, url, &part, limit);
    match r {
        Ok(()) => Ok(std::fs::rename(&part, out)?),
        Err(e) => {
            let _ = std::fs::remove_file(&part);
            Err(e)
        }
    }
}

fn fetch_to(agent: &ureq::Agent, url: &str, part: &Path, limit: u64) -> Result<()> {
    let r = agent.get(url).call().with_context(|| format!("GET {url}"))?;
    let total: Option<u64> = r.headers().get("content-length").and_then(|v| v.to_str().ok()).and_then(|v| v.parse().ok());
    let mut f = std::fs::File::create(part).with_context(|| format!("couldn't write {}", part.display()))?;
    let mut body = r.into_body();
    let mut reader = body.with_config().limit(limit).reader();
    let mut buf = vec![0u8; 1 << 20];
    let mut got = 0u64;
    let mut shown = std::time::Instant::now();
    loop {
        let n = reader.read(&mut buf).map_err(|e| anyhow::anyhow!("the download stopped at {got} bytes: {e}"))?;
        if n == 0 {
            break;
        }
        std::io::Write::write_all(&mut f, &buf[..n])?;
        got += n as u64;
        if shown.elapsed() >= Duration::from_millis(250) {
            show_download(got, total, mb);
            shown = std::time::Instant::now();
        }
    }
    show_download(got, total, mb);
    drop(f);
    if let Some(t) = total
        && got != t
    {
        bail!("the download stopped at {got} of {t} bytes");
    }
    Ok(())
}

fn show_download(got: u64, total: Option<u64>, mb: impl Fn(u64) -> u64) {
    match total {
        Some(t) => step::counts(mb(got), mb(t).max(1), Some("MB")),
        None => step::show(&format!("{} MB downloaded", mb(got))),
    }
}

/// Bytes in whole megabytes, rounded. A server's Content-Length near the top of u64 stays the
/// largest count instead of overflowing.
fn mb(b: u64) -> u64 {
    b.saturating_add(1 << 19) >> 20
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_value_read_from_stdout_leaves_stderr_out() {
        // npm prints its JSON on stdout and "npm warn ..." on stderr.
        let script = "echo [1]& echo npm warn [2] 1>&2";
        let merged = run("cmd", &["/c", script]).unwrap();
        assert!(crate::providers::npm::json(&merged).is_err(), "{merged:?}");
        assert_eq!(crate::providers::npm::json(&run_stdout("cmd", &["/c", script], &[0]).unwrap()).unwrap(), serde_json::json!([1]));
        // Inside a step too, where run would show the lines live.
        let _steps = step::test_lock();
        assert_eq!(step::step("json", || run_stdout("cmd", &["/c", script], &[0])).unwrap(), ["[1]"]);
        let mut c = command("cmd").unwrap();
        c.args(["/c", script]);
        assert_eq!(capture_stdout(c).unwrap(), (0, vec!["[1]".to_string()]));
        // A failure quotes both streams.
        let e = run_stdout("cmd", &["/c", "echo out& echo why 1>&2& exit 3"], &[0]).unwrap_err().to_string();
        assert!(e.contains("out") && e.contains("why"), "{e}");
    }

    #[test]
    fn megabytes_round_and_never_overflow() {
        assert_eq!((mb(0), mb(524_287), mb(524_288), mb(3 << 20)), (0, 0, 1, 3));
        assert_eq!(mb(u64::MAX), u64::MAX >> 20);
    }

    #[test]
    fn a_program_starts_in_the_system_folder_without_the_current_folder_on_its_path() {
        let c = command("cmd").unwrap();
        assert_eq!(c.get_current_dir(), Some(crate::sys::system_dir()));
        let var = c.get_envs().find(|(k, _)| *k == crate::sys::NO_CURRENT_DIR_IN_PATH);
        assert_eq!(var.and_then(|(_, v)| v), Some(std::ffi::OsStr::new("1")));
        // And the child sees it.
        let (_, out) = run_code("cmd", &["/c", "echo", &format!("%{}%", crate::sys::NO_CURRENT_DIR_IN_PATH)]).unwrap();
        assert_eq!(out.first().map(|l| l.trim()), Some("1"));
    }

    #[test]
    fn a_thread_a_check_starts_keeps_its_time_limit() {
        let start = std::time::Instant::now();
        let r = with_limit(Duration::from_millis(300), || {
            std::thread::scope(|s| {
                spawn_scoped(s, || {
                    let mut ping = Command::new("ping.exe");
                    ping.args(["-n", "5", "127.0.0.1"]);
                    capture(ping)
                })
                .join()
                .unwrap()
            })
        });
        assert!(format!("{:#}", r.unwrap_err()).contains("took longer"));
        assert!(start.elapsed() < Duration::from_secs(2));
    }

    #[test]
    fn a_default_limit_applies_only_where_none_is_set() {
        let ping = || {
            let mut c = Command::new("ping.exe");
            c.args(["-n", "5", "127.0.0.1"]);
            capture(c)
        };
        let short = Duration::from_millis(300);
        let start = std::time::Instant::now();
        // With no limit set, the default one stops the program.
        let e = with_default_limit(short, ping).unwrap_err();
        assert!(format!("{e:#}").contains("took longer"), "{e:#}");
        // A check's own limit stays, though the default is longer.
        let e = with_limit(short, || with_default_limit(Duration::from_secs(60), ping)).unwrap_err();
        assert!(format!("{e:#}").contains("took longer"), "{e:#}");
        assert!(start.elapsed() < Duration::from_secs(2), "{:?}", start.elapsed());
        assert_eq!(LIMIT.get(), None);
    }

    #[test]
    fn a_program_past_its_time_limit_is_stopped() {
        let start = std::time::Instant::now();
        let mut ping = Command::new("ping.exe");
        // ping waits a second between its 5 tries.
        ping.args(["-n", "5", "127.0.0.1"]);
        // capture takes the Command as it is, with no PATH lookup; under with_limit, run would
        // capture too.
        let e = with_limit(Duration::from_millis(300), || capture(ping)).unwrap_err();
        assert!(format!("{e:#}").contains("ping took longer than 0 s"), "{e:#}");
        assert!(start.elapsed() < Duration::from_secs(2), "{:?}", start.elapsed());
        // Outside with_limit there is none, and inside, a quick program is unaffected.
        assert_eq!(LIMIT.get(), None);
        let mut echo = Command::new("cmd.exe");
        echo.args(["/c", "echo", "hi"]);
        let (code, out) = with_limit(Duration::from_secs(5), || capture(echo)).unwrap();
        assert_eq!((code, out), (0, vec!["hi".to_string()]));
    }

    /// A local server that answers one request per reply with that reply, then closes.
    fn serve(replies: Vec<Vec<u8>>) -> String {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let at = format!("http://{}/x.zip", l.local_addr().unwrap());
        std::thread::spawn(move || {
            for reply in replies {
                let Ok((mut s, _)) = l.accept() else { return };
                let mut req = [0u8; 4096];
                let _ = s.read(&mut req);
                let _ = std::io::Write::write_all(&mut s, &reply);
            }
        });
        at
    }

    fn reply(length: usize, body: usize) -> Vec<u8> {
        let mut r = format!("HTTP/1.1 200 OK\r\nContent-Length: {length}\r\nConnection: close\r\n\r\n").into_bytes();
        r.extend(std::iter::repeat_n(b'x', body));
        r
    }

    #[test]
    fn a_download_is_whole_or_leaves_nothing() {
        // Plain http, which only this test's client allows.
        let agent: ureq::Agent = ureq::Agent::config_builder().https_only(false).build().into();
        let dir = crate::sys::new_temp_dir("download").unwrap();
        let out = dir.join("x.zip");
        let url = serve(vec![reply(100, 100), reply(100, 50), reply(20, 20)]);
        download_with(&agent, &url, &out, 1000).unwrap();
        assert_eq!(std::fs::read(&out).unwrap().len(), 100);
        std::fs::remove_file(&out).unwrap();
        // The server stops halfway: an error, and no file, finished or part.
        let e = download_with(&agent, &url, &out, 1000).unwrap_err();
        assert!(format!("{e:#}").contains("stopped at 50"), "{e:#}");
        // More than the cap.
        assert!(download_with(&agent, &url, &out, 10).is_err());
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 0, "a file was left");
        // The real clients refuse plain http.
        assert!(download(&url, &out).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_helper_a_check_leaves_running_ends_with_it() {
        let start = std::time::Instant::now();
        // cmd exits at once; the ping it started keeps cmd's stderr open for 30 s.
        let mut c = Command::new("cmd.exe");
        c.args(["/c", "start", "/b", "ping", "-n", "30", "127.0.0.1", ">nul", "&", "echo", "done"]);
        let (code, out) = capture(c).unwrap();
        assert_eq!((code, out), (0, vec!["done".to_string()]));
        assert!(start.elapsed() < Duration::from_secs(2), "{:?}", start.elapsed());
        // The same past its limit: the job ends the helper too, so the readers end.
        let mut c = Command::new("cmd.exe");
        c.args(["/c", "start", "/b", "ping", "-n", "30", "127.0.0.1", ">nul", "&", "ping", "-n", "5", "127.0.0.1"]);
        assert!(with_limit(Duration::from_millis(300), || capture(c)).is_err());
        assert!(start.elapsed() < Duration::from_secs(2), "{:?}", start.elapsed());
    }

    #[test]
    fn lines_split_on_lone_carriage_returns() {
        let mut v = Vec::new();
        read_lines(&b"a\r\nb\rc\nd"[..], |l| v.push(l));
        assert_eq!(v, ["a", "b", "c", "d"]);
    }

    #[test]
    fn colour_codes_leave_every_line_read() {
        // rustup's check under RUSTUP_TERM_COLOR=always; the parsers read plain text.
        let coloured = b"\x1b[1mstable-x86_64-pc-windows-msvc - \x1b[0m\x1b[1m\x1b[33mupdate available\x1b[0m : 1.0\r\n\x1b[1mruff v0.6.0\x1b[0m\n";
        let want = ["stable-x86_64-pc-windows-msvc - update available : 1.0", "ruff v0.6.0"];
        let mut live = Vec::new();
        read_lines(&coloured[..], |l| live.push(l));
        assert_eq!(live, want);
        assert_eq!(split_lines(coloured), want);
    }

    #[test]
    fn a_line_without_end_is_cut_at_the_cap() {
        let mut long = vec![b'x'; LINE_CAP * 3];
        long.extend(b"\nnext");
        let mut v = Vec::new();
        read_lines(&long[..], |l| v.push(l));
        assert_eq!(v.iter().map(String::len).collect::<Vec<_>>(), [LINE_CAP, 4]);
    }

    #[test]
    fn live_output_streams_into_the_step() {
        let _steps = step::test_lock();
        let r = step::step("echo", || run_code("cmd.exe", &["/c", "echo one&& echo two&& exit 3"]));
        let (code, lines) = r.unwrap();
        assert_eq!(code, 3);
        assert_eq!(lines.iter().map(|l| l.trim()).collect::<Vec<_>>(), ["one", "two"]);
    }

    #[test]
    fn a_failing_tool_says_its_last_lines() {
        let e = run("cmd.exe", &["/c", "echo boom&& exit 2"]).unwrap_err();
        assert!(e.to_string().contains("exited with code 2: boom"), "{e}");
    }
}
