//! `holoshell hosts`, `exec`, `ls` and the like: the same operations as the
//! MCP server offers, for a tool that runs commands instead. Each one is
//! handed to the app that is running, as in `mcp.rs`; what comes back is
//! printed, and the status says whether it went through.

use std::path::Path;

use serde_json::{json, Value};

use crate::mcp::{ask_app, name_of};

pub const COMMANDS: [&str; 8] = [
    "hosts", "exec", "ls", "cat", "write", "upload", "download", "monitor",
];

const USAGE: &str = "usage: holoshell [--client NAME] <command>
  hosts                                    servers open to AI tools, and how far
  exec <host> [--cwd DIR] [--timeout SECONDS] [--reason TEXT] -- <command>
  ls <host> [path]                         list a directory
  cat <host> <path>                        read a text file
  write <host> <path> [--reason TEXT]      create or replace a text file from standard input
  upload <host> <local> <remote> [--reason TEXT]
  download <host> <remote> <local>
  monitor <host>                           load of a Linux server
HoloShell has to be running. Status 0: done; 1: not done; 2: not understood.";

/// A path on this computer as the app needs it: whole, from where the command was run.
fn whole(path: &str) -> String {
    std::path::absolute(path).map_or_else(|_| path.to_owned(), |path| path.to_string_lossy().into_owned())
}

/// The operation and what it is given, from the words of the command line.
/// `input` is read only where the command takes the standard input.
fn request(command: &str, args: &[String], input: impl FnOnce() -> std::io::Result<String>) -> Result<(&'static str, Value), String> {
    // Options are taken out wherever they stand before `--`; after it, every word is the command's.
    let mut words: Vec<&str> = Vec::new();
    let mut given = json!({});
    let mut rest = args.iter().map(String::as_str);
    let mut tail: Vec<&str> = Vec::new();
    while let Some(word) = rest.next() {
        match word {
            "--" => {
                tail = rest.collect();
                break;
            }
            "--cwd" | "--reason" | "--timeout" => {
                let value = rest.next().ok_or_else(|| format!("{word} needs a value"))?;
                given[&word[2..]] = match word {
                    "--timeout" => json!(value.parse::<u64>().map_err(|_| "--timeout takes a number of seconds")?),
                    _ => json!(value),
                };
            }
            // After the host of `exec`, what is not an option starts the command.
            _ if command == "exec" && !words.is_empty() => {
                tail = std::iter::once(word).chain(rest).collect();
                break;
            }
            _ => words.push(word),
        }
    }
    let reason = given.get("reason").cloned();
    let host = |words: &[&str]| words.first().map(|host| json!(host)).ok_or("which server?");
    let needs = |count: usize| if words.len() == count { Ok(()) } else { Err("not the words this command takes".to_owned()) };
    Ok(match command {
        "hosts" => ("hosts_list", json!({})),
        "monitor" => ("monitor", json!({ "host": host(&words)? })),
        "ls" => ("file_list", json!({ "host": host(&words)?, "path": words.get(1) })),
        "cat" => {
            needs(2)?;
            ("file_read", json!({ "host": words[0], "path": words[1] }))
        }
        "exec" => {
            if tail.is_empty() {
                return Err("exec needs a command after the server".into());
            }
            (
                "exec",
                json!({ "host": host(&words)?, "command": tail.join(" "), "cwd": given.get("cwd"),
                    "timeout_seconds": given.get("timeout"), "reason": reason }),
            )
        }
        "write" => {
            needs(2)?;
            let content = input().map_err(|error| format!("could not read the standard input: {error}"))?;
            ("file_write", json!({ "host": words[0], "path": words[1], "content": content, "reason": reason }))
        }
        "upload" => {
            needs(3)?;
            ("upload", json!({ "host": words[0], "local_path": whole(words[1]), "remote_path": words[2], "reason": reason }))
        }
        "download" => {
            needs(3)?;
            ("download", json!({ "host": words[0], "remote_path": words[1], "local_path": whole(words[2]) }))
        }
        _ => return Err(format!("no command {command}")),
    })
}

/// Runs one command and gives the status to end with.
pub fn run(dir: &Path, client: Option<&str>, command: &str, args: &[String]) -> i32 {
    if args.iter().any(|arg| arg == "--help" || arg == "-h") {
        println!("{USAGE}");
        return 0;
    }
    let (op, args) = match request(command, args, || std::io::read_to_string(std::io::stdin())) {
        Ok(request) => request,
        Err(error) => {
            eprintln!("holoshell {command}: {error}\n{USAGE}");
            return 2;
        }
    };
    let client = match client {
        Some(id) => name_of(id).map_or_else(|| id.to_owned(), str::to_owned),
        None => "命令行".to_owned(),
    };
    let runtime = match tokio::runtime::Builder::new_current_thread().enable_all().build() {
        Ok(runtime) => runtime,
        Err(error) => {
            eprintln!("holoshell: {error}");
            return 1;
        }
    };
    // No session: each command is a run of its own, so nothing is agreed to "for the session".
    let reply = runtime.block_on(ask_app(dir, &client, None, op, args, true));
    if reply.ok {
        println!("{}", reply.text.trim_end());
        0
    } else {
        eprintln!("{}", reply.text.trim_end());
        1
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parsed(command: &str, words: &[&str]) -> Result<(&'static str, Value), String> {
        let args: Vec<String> = words.iter().map(|word| word.to_string()).collect();
        request(command, &args, || Ok("from standard input\n".into()))
    }

    #[test]
    fn a_command_keeps_its_own_options() {
        let (op, args) = parsed("exec", &["web", "--cwd", "/srv", "--timeout", "120", "--reason", "why", "--", "ls", "-la", "--color"]).unwrap();
        assert_eq!(op, "exec");
        assert_eq!(args["host"], "web");
        assert_eq!(args["command"], "ls -la --color");
        assert_eq!(args["cwd"], "/srv");
        assert_eq!(args["timeout_seconds"], 120);
        assert_eq!(args["reason"], "why");
        // Without the two dashes, the command starts after the server.
        let (_, args) = parsed("exec", &["web", "df -h | tail -1"]).unwrap();
        assert_eq!(args["command"], "df -h | tail -1");
        assert!(args["cwd"].is_null());
        let (_, args) = parsed("exec", &["web", "grep", "--timeout", "x"]).unwrap();
        assert_eq!(args["command"], "grep --timeout x");
    }

    #[test]
    fn what_is_missing_is_said() {
        assert!(parsed("exec", &["web"]).is_err());
        assert!(parsed("exec", &[]).is_err());
        assert!(parsed("cat", &["web"]).is_err());
        assert!(parsed("upload", &["web", "/a"]).is_err());
        assert!(parsed("exec", &["web", "--timeout", "soon", "--", "ls"]).is_err());
        assert!(parsed("monitor", &[]).is_err());
        assert!(parsed("dance", &["web"]).is_err());
    }

    #[test]
    fn files_and_folders() {
        assert_eq!(parsed("hosts", &[]).unwrap().0, "hosts_list");
        let (op, args) = parsed("ls", &["web"]).unwrap();
        assert_eq!((op, args["path"].is_null()), ("file_list", true));
        assert_eq!(parsed("ls", &["web", "/etc"]).unwrap().1["path"], "/etc");
        let (op, args) = parsed("write", &["web", "/tmp/a", "--reason", "r"]).unwrap();
        assert_eq!(op, "file_write");
        assert_eq!(args["content"], "from standard input\n");
        assert_eq!(args["reason"], "r");
        let (_, args) = parsed("upload", &["web", "notes.txt", "/srv/notes.txt"]).unwrap();
        assert!(Path::new(args["local_path"].as_str().unwrap()).is_absolute());
        assert_eq!(args["remote_path"], "/srv/notes.txt");
        let (_, args) = parsed("download", &["web", "/srv/a", "/tmp/a"]).unwrap();
        assert_eq!(args["remote_path"], "/srv/a");
    }
}
