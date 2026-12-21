//! One entry for the fuzz targets in `fuzz/`: every parser of what another program printed, on
//! the same bytes. Their output comes from tools update doesn't control, so none may panic.

/// Runs each line parser on `data` split into lines, then each JSON parser on its first JSON
/// value, then the version comparisons on its first two lines.
pub fn tool_output(data: &[u8]) {
    let text = String::from_utf8_lossy(data);
    let lines: Vec<String> = text.lines().map(String::from).collect();
    super::choco::parse_outdated(&lines);
    super::python::parse_uv(&lines);
    super::rustup::found(&lines);
    super::tools::parse_cargo_list(&lines);
    super::tools::parse_go_version(&lines);
    crate::winget::parse_list(&lines);
    crate::winget::parse_versions(&lines);
    crate::winget::parse_msi_event(&lines);
    if let Some(v) = super::first_json(&lines) {
        let _ = super::python::parse_pipx(&v);
        super::python::pipx_versions(&v);
        super::npm::parse_versions(&v);
        let _ = super::self_update::parse_release(&v);
    }
    let (a, b) = (lines.first().map_or("", String::as_str), lines.get(1).map_or("", String::as_str));
    crate::check::newer(a, b);
    crate::check::strictly_newer(a, b);
}

#[cfg(test)]
mod tests {
    #[test]
    fn odd_output_reaches_every_parser_without_a_panic() {
        let cases: [&[u8]; 6] = [
            b"",
            b"git|1|2|false\n|||\n{\"venvs\":{\"x\":{}}}",
            b"[\"1.0\",2,null]",
            b"{\"data\":{\"packages\":[{\"environment\":7}]},\"packages_checked\":1}",
            b"stable-x - update available : 1 -> \nName Id Version\n----\n\xff\xfe",
            b"1.0.0-\n1.0.0-rc.1+\xe4\xb8\xad",
        ];
        for c in cases {
            super::tool_output(c);
        }
    }
}
