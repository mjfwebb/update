//! One entry for the fuzz targets in `fuzz/`: the parsers of what another program, a web page
//! or GitHub printed, on the same bytes, and the progress bars drawn from their numbers. That
//! text comes from outside update, so none may panic. Left out: scoop's manifests, which are
//! files, and reading the installer log and the Windows event log; the parsers of both logs are in.

use regex::Regex;
use std::sync::LazyLock;

/// Patterns like the ones a program list gives, for the parsers that take one.
static ZIP_VERSION: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"v(?<version>\S+)(?: build (?<built>\d+))?").unwrap());
static ASSET: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\.exe$").unwrap());
static LINK: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"[^"\s<>]*?(?<version>\d+(?:\.\d+)+)[^"\s<>]*"#).unwrap());
const PAGE: &str = "https://example.com/downloads/index.html";

/// Runs each parser on `data`: as bytes, as text, as lines, as the first JSON value in it, and
/// its first two lines as a pair of versions or URLs.
pub fn tool_output(data: &[u8]) {
    let text = String::from_utf8_lossy(data);
    let lines: Vec<String> = text.lines().map(String::from).collect();
    let (a, b) = (lines.first().map_or("", String::as_str), lines.get(1).map_or("", String::as_str));

    super::choco::parse_outdated(&lines);
    super::python::parse_uv(&lines);
    super::rustup::found(&lines);
    super::tools::parse_cargo_list(&lines);
    super::tools::parse_go_version(&lines);
    super::zip::parse_version(&ZIP_VERSION, &text);
    super::installers::newest_link(&text, &LINK, PAGE);
    super::installers::decode_entities(&text);
    super::installers::join_link(PAGE, a);
    let _ = super::npm::json(&lines);
    let _ = super::npm::exact_from(a, &lines);
    super::npm::is_package_name(a);

    crate::winget::parse_list(&lines);
    crate::winget::parse_search(&lines);
    crate::winget::parse_versions(&lines);
    crate::winget::parse_msi_event(&lines);
    crate::winget::decode(data);
    crate::winget::installer_hint(&lines);
    crate::winget::field(&lines, "Version");
    crate::winget::pick_notes_url(a, Some(b), Some(PAGE));
    crate::winget::url_names_version(b, a);
    crate::winget::error_from(1, &lines, None, |_| None);
    crate::tasks::parse(0, &lines);
    crate::tasks::parse(1, &lines);
    let mut p = crate::step::Progress::new();
    let mut poll = crate::delivery::Poll::default();
    for l in &lines {
        crate::step::update_progress(&mut p, l);
        if let Some(Some((done, total))) = poll.line(l) {
            let bar = crate::step::Progress { done: Some(done), total: Some(total), ..crate::step::Progress::new() };
            crate::step::format_progress("x", &bar, 40, std::time::Duration::ZERO);
        }
    }
    crate::step::format_progress("x", &p, 40, std::time::Duration::ZERO);

    if let Some(v) = super::first_json(&lines) {
        let _ = super::python::parse_pipx(&v);
        super::python::pipx_versions(&v);
        super::npm::parse_versions(&v);
        let _ = super::self_update::parse_release(&v);
        let _ = super::installers::release_asset(&v, "a/b", &ASSET);
    }
    crate::check::newer(a, b);
    crate::check::strictly_newer(a, b);
}

#[cfg(test)]
mod tests {
    #[test]
    fn odd_output_reaches_every_parser_without_a_panic() {
        let cases: [&[u8]; 9] = [
            b"",
            b"git|1|2|false\n|||\n{\"venvs\":{\"x\":{}}}",
            b"[\"1.0\",2,null]",
            b"{\"data\":{\"packages\":[{\"environment\":7}]},\"packages_checked\":1}",
            b"stable-x - update available : 1 -> \nName Id Version\n----\n\xff\xfe",
            b"1.0.0-\n1.0.0-rc.1+\xe4\xb8\xad",
            b"v1.2 build 20261215093000\n<a href=\"//x/1.2.zip\">&amp;</a>\nBuilding [=> ] 3/2",
            b"Building [] 18446744073709551615/1\n.\na 1 18446744073709551615\nb 1 18446744073709551615\n.",
            b"Building [] 18446744073709551615/18446744073709551615",
        ];
        for c in cases {
            super::tool_output(c);
        }
    }
}
