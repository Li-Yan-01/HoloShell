//! Putting HoloLink into AI tools: for each one, whether it is on this
//! computer, what would be written into its settings, writing it and taking
//! it out again. Nothing is written that the user was not shown first, and
//! what is written holds no password, key or address of a host.

use std::path::{Path, PathBuf};

use serde::Serialize;
use serde_json::{json, Map, Value};

use crate::{fail, CommandResult};

/// The name the server goes by in a tool's settings.
const SERVER: &str = "holoshell";
const CLAUDE_CODE: &str = "claude-code";

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Tool {
    id: &'static str,
    name: &'static str,
    /// The tool is on this computer.
    detected: bool,
    installed: bool,
    /// What is installed starts another copy of the app than this one.
    stale: bool,
    /// The settings file, as the user would write it.
    path: String,
}

/// What a tool is shown before anything is written.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Preview {
    path: String,
    /// The lines that are added.
    snippet: String,
    /// Where the file as it was is kept, if there is one.
    backup: Option<String>,
}

/// The arguments this program is started with by a tool.
pub fn arguments(client: &str) -> Vec<String> {
    ["mcp", "--client", client].map(String::from).to_vec()
}

fn entry(program: &str, client: &str) -> Value {
    json!({ "type": "stdio", "command": program, "args": arguments(client) })
}

/// Claude Code keeps the servers of every project of a user in this file.
fn claude_settings(home: &Path) -> PathBuf {
    home.join(".claude.json")
}

fn backup_of(path: &Path) -> PathBuf {
    let mut name = path.file_name().unwrap_or_default().to_owned();
    name.push(".holoshell.bak");
    path.with_file_name(name)
}

fn shown(path: &Path, home: &Path) -> String {
    match path.strip_prefix(home) {
        Ok(rest) => format!("~/{}", rest.to_string_lossy().replace('\\', "/")),
        Err(_) => path.to_string_lossy().into_owned(),
    }
}

fn parse(text: &str) -> CommandResult<Map<String, Value>> {
    if text.trim().is_empty() {
        return Ok(Map::new());
    }
    match serde_json::from_str(text) {
        Ok(Value::Object(root)) => Ok(root),
        Ok(_) => Err("设置文件的内容不是一个对象，没有改动它".into()),
        Err(error) => Err(format!("设置文件不是合法的 JSON，没有改动它：{error}")),
    }
}

fn written(root: Map<String, Value>, like: &str) -> CommandResult<String> {
    let mut text = serde_json::to_string_pretty(&Value::Object(root)).map_err(fail)?;
    if like.is_empty() || like.ends_with('\n') {
        text.push('\n');
    }
    Ok(text)
}

/// The server as the settings in `text` have it.
fn server_in(text: &str) -> Option<Value> {
    parse(text).ok()?.get("mcpServers")?.get(SERVER).cloned()
}

/// `text` with the server in it; everything else stays as it is and where it is.
fn with_server(text: &str, entry: Value) -> CommandResult<String> {
    let mut root = parse(text)?;
    let servers = root
        .entry("mcpServers")
        .or_insert_with(|| Value::Object(Map::new()));
    let Value::Object(servers) = servers else {
        return Err("设置文件里的 mcpServers 不是一个对象，没有改动它".into());
    };
    servers.insert(SERVER.into(), entry);
    written(root, text)
}

/// `text` without the server; `None` when it is not in there.
fn without_server(text: &str) -> CommandResult<Option<String>> {
    let mut root = parse(text)?;
    let Some(Value::Object(servers)) = root.get_mut("mcpServers") else {
        return Ok(None);
    };
    if servers.shift_remove(SERVER).is_none() {
        return Ok(None);
    }
    if servers.is_empty() {
        root.shift_remove("mcpServers");
    }
    written(root, text).map(Some)
}

fn read(path: &Path) -> CommandResult<String> {
    match std::fs::read_to_string(path) {
        Ok(text) => Ok(text),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(String::new()),
        Err(error) => Err(fail(error)),
    }
}

/// Whole or not at all, and readable by this user only, as the tool keeps it.
fn replace(path: &Path, text: &str) -> CommandResult<()> {
    use std::io::Write;
    let mut name = path.file_name().unwrap_or_default().to_owned();
    name.push(".holoshell.part");
    let part = path.with_file_name(name);
    let _ = std::fs::remove_file(&part);
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let done = options
        .open(&part)
        .and_then(|mut file| file.write_all(text.as_bytes()))
        .and_then(|()| std::fs::rename(&part, path));
    if done.is_err() {
        let _ = std::fs::remove_file(&part);
    }
    done.map_err(fail)
}

fn settings(tool: &str, home: &Path) -> CommandResult<PathBuf> {
    match tool {
        CLAUDE_CODE => Ok(claude_settings(home)),
        _ => Err("还不能自动接入这个工具".into()),
    }
}

pub fn tools(home: &Path, program: &str) -> Vec<Tool> {
    let path = claude_settings(home);
    let server = server_in(&read(&path).unwrap_or_default());
    vec![Tool {
        id: CLAUDE_CODE,
        name: "Claude Code",
        detected: path.is_file() || home.join(".claude").is_dir(),
        installed: server.is_some(),
        stale: server.is_some_and(|server| server != entry(program, CLAUDE_CODE)),
        path: shown(&path, home),
    }]
}

pub fn preview(tool: &str, home: &Path, program: &str) -> CommandResult<Preview> {
    let path = settings(tool, home)?;
    // Checked now, so that a file that cannot be changed is not offered.
    with_server(&read(&path)?, entry(program, tool))?;
    let snippet = serde_json::to_string_pretty(&json!({ SERVER: entry(program, tool) }))
        .map_err(fail)?;
    Ok(Preview {
        snippet: format!("\"mcpServers\": {snippet}"),
        backup: path.is_file().then(|| shown(&backup_of(&path), home)),
        path: shown(&path, home),
    })
}

pub fn install(tool: &str, home: &Path, program: &str) -> CommandResult<()> {
    let path = settings(tool, home)?;
    let before = read(&path)?;
    let after = with_server(&before, entry(program, tool))?;
    if path.is_file() {
        replace(&backup_of(&path), &before)?;
    }
    replace(&path, &after)?;
    // The tool may have saved its own settings in between: say so, not "done".
    match server_in(&read(&path)?) {
        Some(_) => Ok(()),
        None => Err("写入后没有在设置文件里找到，可能被工具自己的保存覆盖了，请再试一次".into()),
    }
}

pub fn remove(tool: &str, home: &Path) -> CommandResult<()> {
    let path = settings(tool, home)?;
    let before = read(&path)?;
    match without_server(&before)? {
        Some(after) => {
            replace(&backup_of(&path), &before)?;
            replace(&path, &after)
        }
        None => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PROGRAM: &str = "/Applications/HoloShell.app/Contents/MacOS/holoshell";

    fn ours() -> Value {
        entry(PROGRAM, CLAUDE_CODE)
    }

    #[test]
    fn the_server_is_added_and_the_rest_stays_where_it_is() {
        let before = "{\n  \"zebra\": 1,\n  \"alpha\": {\n    \"b\": [\n      1,\n      2\n    ]\n  }\n}\n";
        let after = with_server(before, ours()).unwrap();
        assert!(after.starts_with("{\n  \"zebra\": 1,\n  \"alpha\": {"));
        assert!(after.ends_with("}\n"));
        assert_eq!(server_in(&after), Some(ours()));
        // Taking it out again gives the file as it was, to the byte.
        assert_eq!(without_server(&after).unwrap().as_deref(), Some(before));
    }

    #[test]
    fn other_servers_are_kept() {
        let before = r#"{"mcpServers":{"other":{"command":"x"}},"last":true}"#;
        let after = with_server(before, ours()).unwrap();
        let root: Value = serde_json::from_str(&after).unwrap();
        assert_eq!(root["mcpServers"]["other"]["command"], "x");
        assert_eq!(root["mcpServers"][SERVER], ours());
        assert!(!after.ends_with('\n'));

        let without = without_server(&after).unwrap().unwrap();
        let root: Value = serde_json::from_str(&without).unwrap();
        assert!(root["mcpServers"].get(SERVER).is_none());
        assert_eq!(root["mcpServers"]["other"]["command"], "x");
    }

    #[test]
    fn an_entry_of_another_copy_is_replaced() {
        let old = with_server("{}", entry("/old/holoshell", CLAUDE_CODE)).unwrap();
        let new = with_server(&old, ours()).unwrap();
        assert_eq!(server_in(&new).unwrap()["command"], PROGRAM);
    }

    #[test]
    fn a_file_that_cannot_be_read_as_settings_is_left_alone() {
        assert!(with_server("{ not json", ours()).is_err());
        assert!(with_server("[1, 2]", ours()).is_err());
        assert!(with_server(r#"{"mcpServers": 3}"#, ours()).is_err());
        assert_eq!(without_server("{}").unwrap(), None);
        assert_eq!(without_server(r#"{"mcpServers":{"other":{}}}"#).unwrap(), None);
    }

    #[test]
    fn installing_and_removing_on_disk() {
        let home = tempfile::tempdir().unwrap();
        let path = claude_settings(home.path());
        let before = "{\n  \"userID\": \"abc\",\n  \"projects\": {}\n}\n";
        std::fs::write(&path, before).unwrap();

        let tool = &tools(home.path(), PROGRAM)[0];
        assert!(tool.detected && !tool.installed);
        assert_eq!(tool.path, "~/.claude.json");
        let preview = preview(CLAUDE_CODE, home.path(), PROGRAM).unwrap();
        assert!(preview.snippet.contains("\"--client\""));
        assert_eq!(preview.backup.as_deref(), Some("~/.claude.json.holoshell.bak"));

        install(CLAUDE_CODE, home.path(), PROGRAM).unwrap();
        let tool = &tools(home.path(), PROGRAM)[0];
        assert!(tool.installed && !tool.stale);
        assert!(tools(home.path(), "/elsewhere/holoshell")[0].stale);
        assert_eq!(std::fs::read_to_string(backup_of(&path)).unwrap(), before);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&path).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }

        remove(CLAUDE_CODE, home.path()).unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), before);
        assert!(!tools(home.path(), PROGRAM)[0].installed);
    }

    #[test]
    fn a_tool_without_a_settings_file_gets_one() {
        let home = tempfile::tempdir().unwrap();
        assert!(!tools(home.path(), PROGRAM)[0].detected);
        let preview = preview(CLAUDE_CODE, home.path(), PROGRAM).unwrap();
        assert_eq!(preview.backup, None);
        install(CLAUDE_CODE, home.path(), PROGRAM).unwrap();
        assert!(tools(home.path(), PROGRAM)[0].installed);
        assert!(!backup_of(&claude_settings(home.path())).exists());
        assert!(install("another-tool", home.path(), PROGRAM).is_err());
    }
}
