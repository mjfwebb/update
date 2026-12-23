fn main() {
    // Before anything reads a relative path, and before any thread starts.
    update::providers::pin_config_path();
    update::sys::leave_current_folder();
    update::term::setup_console();
    update::theme::from_env();
    update::term::restore_on_panic();
    let args: Vec<String> = std::env::args().skip(1).collect();
    let code = match update::main(args) {
        Ok(code) => code,
        Err(e) => {
            update::term::restore();
            eprintln!("update: {}", update::step::reason(&e));
            1
        }
    };
    update::term::restore_console();
    std::process::exit(code);
}
