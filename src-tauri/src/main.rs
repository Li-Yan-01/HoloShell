// Prevents an additional console window on Windows in release.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() {
    // `holoshell mcp`: started by an AI tool, which talks to it on the
    // standard input and output. No window, and it ends when the tool does.
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.first().is_some_and(|arg| arg == "mcp") {
        std::process::exit(holoshell_lib::mcp(&args[1..]));
    }
    holoshell_lib::run()
}
