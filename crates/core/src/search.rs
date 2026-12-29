//! Looking for files by name, and if asked by content, on the server.
//! Only reads. Results arrive while the search runs, and it can be stopped.

use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use russh::ChannelMsg;
use serde::Serialize;

use crate::session::Session;
use crate::{Error, Result};

const MAX_MATCHES: usize = 200;
/// A search over a whole server must not go on for ever.
const TIME_LIMIT: Duration = Duration::from_secs(120);
/// Larger files are matched by name only.
const CONTENT_LIMIT_KB: u32 = 10 * 1024;
/// Most names sent along with one update, for showing what is being looked at.
const SAMPLE: usize = 40;

/// Picks the matching names on the server, so that only those cross the
/// network, and now and then one more to show how far it is.
const NAMES: &str = r#"BEGIN { q = tolower(ENVIRON["Q"]) }
/^@@/ { print; next }
{
  n++
  name = $0
  sub(/.*\//, "", name)
  hit = index(tolower(name), q)
  show = n <= 40 || n % 200 == 0
  if (hit) print "m" $0
  if (show) print "s" n " " $0
  if (hit || show) fflush()
}
END { print "n" n + 0 }"#;

#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Found {
    pub path: String,
    pub is_dir: bool,
    /// Its place among all the entries looked at, counted from 1.
    pub number: u64,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Match {
    pub path: String,
    pub is_dir: bool,
    /// Matched by what the file says, not by its name.
    pub content: bool,
}

/// What is new since the last update.
#[derive(Debug, Clone, Default, Serialize)]
pub struct Update {
    /// Entries looked at so far.
    pub scanned: u64,
    /// The latest of them.
    pub seen: Vec<Found>,
    pub matches: Vec<Match>,
    /// Every name has been looked at; only contents may follow.
    #[serde(rename = "namesDone")]
    pub names_done: bool,
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Summary {
    pub scanned: u64,
    /// Stopped by the user before the end.
    pub stopped: bool,
    /// Ended early: too many results or entries, or out of time.
    pub truncated: bool,
    /// Some directories could not be read.
    pub unreadable: bool,
}

fn quote(text: &str) -> String {
    format!("'{}'", text.replace('\'', r"'\''"))
}

/// The script prints one record per line: `md/path` or `mf/path` for a
/// matching name (directory or not), `s12 f/path` for the twelfth entry looked
/// at, `n99` for how many there were, then the paths of files whose content
/// matches. A phase is not started once the connection is gone and its marker
/// cannot be written.
fn script(root: &str, query: &str, recursive: bool, content: bool) -> String {
    let depth = if recursive { "" } else { "-maxdepth 1" };
    // These hold no files of the user's, and reading them can block.
    let prune = if recursive && root == "/" {
        r"\( -path /proc -o -path /sys -o -path /dev \) -prune -o"
    } else {
        ""
    };
    let find = format!(r#"$n find "$d" -mindepth 1 {depth} {prune}"#);
    let contents = if content {
        format!(
            r#"printf "@@content\n" || exit
{find} -type f -size -{CONTENT_LIMIT_KB}k -exec grep -IliF -e "$q" {{}} + 2>/dev/null
"#
        )
    } else {
        String::new()
    };
    format!(
        r#"printf "@@pid %s\n" "$$"
d={root}
q={query}
[ -d "$d" ] && [ -r "$d" ] || {{ printf "@@nodir\n"; exit 0; }}
n=
command -v nice >/dev/null 2>&1 && n="nice -n 10"
printf "@@names\n" || exit
{{ {find} -type d -exec printf "d%s\n" {{}} + -o -exec printf "f%s\n" {{}} + 2>/dev/null || echo @@unreadable; }} |
Q="$q" LC_ALL=C $n awk {awk}
{contents}printf "@@done\n"
"#,
        root = quote(root),
        query = quote(query),
        awk = quote(NAMES),
    )
}

#[derive(Debug, PartialEq)]
enum Phase {
    Start,
    Names,
    Content,
    Done,
}

/// Turns the script's output, in whatever pieces it arrives, into results.
struct Parser {
    buffer: Vec<u8>,
    phase: Phase,
    /// The script's process group, for stopping it.
    group: Option<u32>,
    unreadable_root: bool,
    unreadable: bool,
    matched: HashSet<String>,
    update: Update,
}

impl Parser {
    fn new() -> Self {
        Self {
            buffer: Vec::new(),
            phase: Phase::Start,
            group: None,
            unreadable_root: false,
            unreadable: false,
            matched: HashSet::new(),
            update: Update::default(),
        }
    }

    fn full(&self) -> bool {
        self.matched.len() >= MAX_MATCHES
    }

    fn feed(&mut self, data: &[u8]) {
        self.buffer.extend_from_slice(data);
        let mut start = 0;
        while let Some(length) = self.buffer[start..].iter().position(|&b| b == b'\n') {
            let record = String::from_utf8_lossy(&self.buffer[start..start + length]).into_owned();
            start += length + 1;
            self.record(&record);
        }
        self.buffer.drain(..start);
    }

    fn record(&mut self, record: &str) {
        if let Some(marker) = record.strip_prefix("@@") {
            let (name, value) = marker.split_once(' ').unwrap_or((marker, ""));
            match name {
                "pid" => self.group = value.parse().ok().filter(|&pid| pid > 1),
                "nodir" => self.unreadable_root = true,
                "names" => self.phase = Phase::Names,
                "unreadable" => self.unreadable = true,
                "content" => {
                    self.phase = Phase::Content;
                    self.update.names_done = true;
                }
                "done" => {
                    self.phase = Phase::Done;
                    self.update.names_done = true;
                }
                _ => {}
            }
            return;
        }
        match self.phase {
            Phase::Names => self.name(record),
            // Anything that is not an absolute path is noise.
            Phase::Content if record.starts_with('/') => self.found(record, false, true),
            _ => {}
        }
    }

    fn name(&mut self, record: &str) {
        // `d/path` or `f/path`; anything else is half of a name with a newline.
        let entry = |text: &str| {
            let (kind, path) = text.split_at_checked(1)?;
            (matches!(kind, "d" | "f") && path.starts_with('/'))
                .then(|| (path.to_owned(), kind == "d"))
        };
        let (tag, rest) = record.split_at_checked(1).unwrap_or_default();
        match tag {
            "m" => {
                if let Some((path, is_dir)) = entry(rest) {
                    self.found(&path, is_dir, false);
                }
            }
            "s" => {
                let Some((number, rest)) = rest.split_once(' ') else {
                    return;
                };
                if let (Ok(number), Some((path, is_dir))) = (number.parse(), entry(rest)) {
                    self.update.scanned = self.update.scanned.max(number);
                    self.update.seen.push(Found {
                        path,
                        is_dir,
                        number,
                    });
                }
            }
            "n" => {
                if let Ok(count) = rest.parse() {
                    self.update.scanned = count;
                }
            }
            _ => {}
        }
    }

    fn found(&mut self, path: &str, is_dir: bool, content: bool) {
        if !self.full() && self.matched.insert(path.to_owned()) {
            self.update.matches.push(Match {
                path: path.to_owned(),
                is_dir,
                content,
            });
        }
    }

    /// Hands over what is new, keeping the running count.
    fn take(&mut self) -> Update {
        let (scanned, names_done) = (self.update.scanned, self.update.names_done);
        let mut update = std::mem::take(&mut self.update);
        self.update.scanned = scanned;
        self.update.names_done = names_done;
        let extra = update.seen.len().saturating_sub(SAMPLE);
        update.seen.drain(..extra);
        update
    }
}

impl Session {
    /// Looks under `root` for `query`, ignoring case, in names and, with
    /// `content`, in what the files say. `cancel` ends it early, keeping what
    /// was found.
    pub async fn search(
        &self,
        root: &str,
        query: &str,
        recursive: bool,
        content: bool,
        cancel: &AtomicBool,
        mut on_update: impl FnMut(Update),
    ) -> Result<Summary> {
        if query.is_empty() || query.contains(['\n', '\0']) || !root.starts_with('/') {
            return Err(Error::Other("查找内容无效".into()));
        }
        let mut channel = self.open_channel().await?;
        // `exec` makes the script the leader of the session sshd starts, so
        // that its whole process group can be stopped.
        let command = format!("exec sh -c {}", quote(&script(root, query, recursive, content)));
        channel.exec(true, command).await?;

        let mut parser = Parser::new();
        let mut summary = Summary::default();
        let started = Instant::now();
        let mut reported = started;
        let finished = loop {
            if cancel.load(Ordering::Relaxed) {
                summary.stopped = true;
                break false;
            }
            if parser.full() || started.elapsed() >= TIME_LIMIT {
                summary.truncated = true;
                break false;
            }
            // Waking up to look at `cancel` even while the server is silent.
            match tokio::time::timeout(Duration::from_millis(100), channel.wait()).await {
                Ok(Some(ChannelMsg::Data { data })) => parser.feed(&data),
                Ok(Some(ChannelMsg::Failure)) => {
                    return Err(Error::Other("服务器拒绝执行命令".into()));
                }
                Ok(Some(_)) | Err(_) => {}
                Ok(None) => break true,
            }
            if reported.elapsed() >= Duration::from_millis(80) {
                reported = Instant::now();
                on_update(parser.take());
            }
        };

        if !finished {
            // Stopped at once, the script may not have said who it is yet.
            let _ = tokio::time::timeout(Duration::from_secs(5), async {
                while parser.group.is_none() {
                    match channel.wait().await {
                        Some(ChannelMsg::Data { data }) => parser.feed(&data),
                        Some(_) => {}
                        None => break,
                    }
                }
            })
            .await;
            if let Some(group) = parser.group {
                // The output is read on meanwhile: left unread, it would stall
                // every other channel of the connection.
                let kill = format!("kill -s TERM -- -{group}");
                let drain = async { while channel.wait().await.is_some() {} };
                let _ = tokio::join!(
                    self.exec(&kill),
                    tokio::time::timeout(Duration::from_secs(5), drain)
                );
            }
            let _ = channel.close().await;
        } else if parser.unreadable_root {
            return Err(Error::Other("无法读取该目录".into()));
        } else if parser.phase != Phase::Done {
            return Err(Error::Other(if parser.group.is_none() {
                "查找需要服务器支持 sh 和 find".into()
            } else {
                "查找意外中断".into()
            }));
        }

        let last = parser.take();
        summary.scanned = last.scanned;
        summary.unreadable = parser.unreadable;
        on_update(last);
        Ok(summary)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn matches(update: &Update) -> Vec<(&str, bool)> {
        let mut found: Vec<_> = update
            .matches
            .iter()
            .map(|m| (m.path.as_str(), m.content))
            .collect();
        found.sort();
        found
    }

    #[test]
    fn parses_output_split_anywhere() {
        let output = b"@@pid 4321\n@@names\nmd/a/Logs\ns1 d/a/Logs\nmf/a/log.txt\n\
                       half a name\n@@unreadable\nn3\n@@content\n/a/log.txt\n/a/other\n@@done\n";
        let mut parser = Parser::new();
        for byte in output {
            parser.feed(&[*byte]);
        }
        assert_eq!(parser.group, Some(4321));
        assert_eq!(parser.phase, Phase::Done);
        assert!(parser.unreadable);
        let update = parser.take();
        assert_eq!(update.scanned, 3);
        assert!(update.names_done);
        assert_eq!(update.seen.len(), 1);
        assert_eq!(
            matches(&update),
            [("/a/Logs", false), ("/a/log.txt", false), ("/a/other", true)]
        );
        assert_eq!(parser.take().scanned, 3);
    }

    /// Runs the script as the server would, with this computer's tools.
    fn run(root: &str, query: &str, recursive: bool, content: bool) -> (Parser, Update) {
        let output = std::process::Command::new("sh")
            .arg("-c")
            .arg(script(root, query, recursive, content))
            .output()
            .unwrap();
        let mut parser = Parser::new();
        parser.feed(&output.stdout);
        let update = parser.take();
        (parser, update)
    }

    #[test]
    fn finds_names_and_content() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("it's here");
        std::fs::create_dir_all(root.join("sub Archive")).unwrap();
        std::fs::write(root.join("archive.zip"), [0u8, 1, 2]).unwrap();
        std::fs::write(root.join("notes.txt"), "see the ARCHIVE folder\n").unwrap();
        std::fs::write(root.join("sub Archive/deep $x"), "-n it's 'quoted'\n").unwrap();
        let root = root.to_str().unwrap();
        let at = |name: &str| format!("{root}/{name}");

        let (parser, update) = run(root, "archive", false, false);
        assert_eq!(parser.phase, Phase::Done);
        assert!(!parser.unreadable);
        assert_eq!(update.scanned, 3);
        assert_eq!(
            matches(&update),
            [
                (at("archive.zip").as_str(), false),
                (at("sub Archive").as_str(), false),
            ]
        );
        assert!(update
            .matches
            .iter()
            .all(|m| m.is_dir == m.path.ends_with("Archive")));

        let (_, update) = run(root, "archive", false, true);
        assert_eq!(
            matches(&update),
            [
                (at("archive.zip").as_str(), false),
                (at("notes.txt").as_str(), true),
                (at("sub Archive").as_str(), false),
            ]
        );

        // The query is text: not an option, a pattern or part of the command.
        let (_, update) = run(root, "-n it's 'q", true, true);
        assert_eq!(update.scanned, 4);
        assert_eq!(
            matches(&update),
            [(at("sub Archive/deep $x").as_str(), true)]
        );
        assert!(run(root, "$(echo archive)", true, true).1.matches.is_empty());
        assert!(run(root, ".*", true, true).1.matches.is_empty());
        assert_eq!(run(root, "DEEP $X", true, false).1.matches.len(), 1);

        assert!(run("/no/such/place", "a", true, false).0.unreadable_root);
    }
}
