// Prevents an additional console window on Windows in release.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() {
    // `holoshell mcp`, started by an AI tool, and `holoshell exec` and the
    // like: no window, and the program ends when the work is done.
    let args: Vec<String> = std::env::args().skip(1).collect();
    if let Some(status) = holoshell_lib::command_line(&args) {
        std::process::exit(status);
    }
    holoshell_lib::run()
}
