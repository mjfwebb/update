//! What winget, choco, pipx, uv, rustup, cargo, go, npm and GitHub print, as random bytes.
#![no_main]

libfuzzer_sys::fuzz_target!(|data: &[u8]| update::providers::fuzz::tool_output(data));
