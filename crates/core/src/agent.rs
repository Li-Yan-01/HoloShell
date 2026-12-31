//! What AI tools may do on which host, and the record of what they did.
//!
//! A host is closed to them until the user opens it. The levels are the
//! user's, kept in a file beside the host list; the record is a file of one
//! JSON object per line.

use std::collections::{HashMap, VecDeque};
use std::io::Write;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::{Error, Result};

/// How far a host is open to AI tools.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Level {
    /// Not there, as far as an AI tool can tell.
    #[default]
    Closed,
    /// Looking only: load, folders, the text of files.
    Read,
    /// Changes too, each one after the user has agreed to it.
    Confirm,
    /// Changes too, without asking.
    Allow,
}

/// Whether an operation only looks at a server or can change it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Look,
    Change,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Decision {
    Go,
    /// Only once the user has said yes to this one operation.
    Ask,
    No,
}

impl Level {
    pub fn decide(self, kind: Kind) -> Decision {
        match (self, kind) {
            (Level::Closed, _) => Decision::No,
            (_, Kind::Look) => Decision::Go,
            (Level::Read, Kind::Change) => Decision::No,
            (Level::Confirm, Kind::Change) => Decision::Ask,
            (Level::Allow, Kind::Change) => Decision::Go,
        }
    }
}

#[derive(Serialize, Deserialize)]
struct Stored {
    #[serde(default)]
    hosts: HashMap<String, Level>,
    /// Nothing goes ahead, whatever the levels say, until the user lets it again.
    #[serde(default)]
    paused: bool,
    /// An AI tool that finds the app closed may start it, out of the way.
    #[serde(default = "yes")]
    autostart: bool,
}

fn yes() -> bool {
    true
}

impl Default for Stored {
    fn default() -> Self {
        Self {
            hosts: HashMap::new(),
            paused: false,
            autostart: true,
        }
    }
}

/// The level of each host, by its id. A host that is not named is closed.
pub struct Policy {
    path: PathBuf,
    stored: Stored,
}

impl Policy {
    pub fn open(path: PathBuf) -> Result<Self> {
        let stored = match std::fs::read(&path) {
            Ok(bytes) => serde_json::from_slice(&bytes)?,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Stored::default(),
            Err(error) => return Err(error.into()),
        };
        Ok(Self { path, stored })
    }

    pub fn level(&self, host_id: &str) -> Level {
        self.stored.hosts.get(host_id).copied().unwrap_or_default()
    }

    pub fn levels(&self) -> &HashMap<String, Level> {
        &self.stored.hosts
    }

    pub fn paused(&self) -> bool {
        self.stored.paused
    }

    /// Kept over a restart: what was stopped stays stopped until the user says otherwise.
    pub fn set_paused(&mut self, paused: bool) -> Result<()> {
        self.stored.paused = paused;
        self.save()
    }

    pub fn autostart(&self) -> bool {
        self.stored.autostart
    }

    pub fn set_autostart(&mut self, autostart: bool) -> Result<()> {
        self.stored.autostart = autostart;
        self.save()
    }

    pub fn set(&mut self, host_id: &str, level: Level) -> Result<()> {
        if level == Level::Closed {
            self.stored.hosts.remove(host_id);
        } else {
            self.stored.hosts.insert(host_id.to_owned(), level);
        }
        self.save()
    }

    fn save(&self) -> Result<()> {
        let text = serde_json::to_vec_pretty(&self.stored)?;
        if let Some(dir) = self.path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        // Whole or not at all: a half-written file would close every host.
        let part = self.path.with_extension("json.part");
        std::fs::write(&part, text)?;
        std::fs::rename(&part, &self.path)?;
        Ok(())
    }
}

/// How an operation an AI tool asked for ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Outcome {
    Done,
    /// It was tried and went wrong.
    Failed,
    /// The host's level does not allow it, or the host is closed.
    Denied,
    /// The user was asked and did not agree.
    Refused,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Entry {
    /// Seconds since the Unix epoch.
    pub at: u64,
    /// The AI tool, as it names itself.
    pub client: String,
    /// The name of the host, where the operation was for one.
    pub host: Option<String>,
    /// The operation and what it was given, cut to a line.
    pub action: String,
    pub outcome: Outcome,
    /// Why it failed or was turned away.
    pub detail: Option<String>,
}

/// As many entries as the panel shows.
pub const RECENT: usize = 200;
/// The file starts over when it gets this long; the one before is kept.
const FILE_LIMIT: u64 = 1024 * 1024;
const ACTION_LIMIT: usize = 300;

pub struct AuditLog {
    path: PathBuf,
    recent: VecDeque<Entry>,
}

impl AuditLog {
    pub fn open(path: PathBuf) -> Self {
        let mut recent: VecDeque<Entry> = std::fs::read_to_string(&path)
            .unwrap_or_default()
            .lines()
            .filter_map(|line| serde_json::from_str(line).ok())
            .collect();
        while recent.len() > RECENT {
            recent.pop_front();
        }
        Self { path, recent }
    }

    /// Newest last.
    pub fn recent(&self) -> impl Iterator<Item = &Entry> {
        self.recent.iter()
    }

    pub fn record(
        &mut self,
        client: &str,
        host: Option<&str>,
        action: &str,
        outcome: Outcome,
        detail: Option<String>,
    ) -> Entry {
        let entry = Entry {
            at: SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_or(0, |since| since.as_secs()),
            client: client.to_owned(),
            host: host.map(str::to_owned),
            action: one_line(action),
            outcome,
            detail,
        };
        // The record on disk is a help, not a condition: without it the
        // operation still stands in the list the panel shows.
        let _ = self.append(&entry);
        self.recent.push_back(entry.clone());
        if self.recent.len() > RECENT {
            self.recent.pop_front();
        }
        entry
    }

    fn append(&self, entry: &Entry) -> Result<()> {
        if std::fs::metadata(&self.path).is_ok_and(|file| file.len() > FILE_LIMIT) {
            std::fs::rename(&self.path, self.path.with_extension("jsonl.old"))?;
        }
        if let Some(dir) = self.path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let mut options = std::fs::OpenOptions::new();
        options.create(true).append(true);
        #[cfg(unix)]
        {
            // Commands are in it, and some carry what others should not read.
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut file = options.open(&self.path)?;
        let mut line = serde_json::to_vec(entry)?;
        line.push(b'\n');
        file.write_all(&line)?;
        Ok(())
    }
}

fn one_line(text: &str) -> String {
    let mut line: String = text
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .take(ACTION_LIMIT)
        .collect();
    if text.chars().count() > ACTION_LIMIT {
        line.push('…');
    }
    line
}

/// A secret no other program can guess: what the app and its own `mcp`
/// command share through a file only this user can read.
pub fn token() -> String {
    format!(
        "{}{}",
        uuid::Uuid::new_v4().simple(),
        uuid::Uuid::new_v4().simple()
    )
}

/// Compares in the same time whatever the two hold, so that the time taken
/// says nothing about how much of a guess was right.
pub fn same_token(a: &str, b: &str) -> bool {
    a.len() == b.len()
        && a.bytes()
            .zip(b.bytes())
            .fold(0, |different, (x, y)| different | (x ^ y))
            == 0
}

/// The host an AI tool means by `wanted`, among those open to it: by name,
/// or by id. `None` for one that is closed, as for one that does not exist.
pub fn find<'a, H>(
    hosts: &'a [H],
    wanted: &str,
    name: impl Fn(&H) -> &str,
    id: impl Fn(&H) -> &str,
    level: impl Fn(&H) -> Level,
) -> Result<Option<&'a H>> {
    let open: Vec<&H> = hosts
        .iter()
        .filter(|host| level(host) != Level::Closed)
        .collect();
    if let Some(host) = open.iter().find(|host| id(host) == wanted) {
        return Ok(Some(host));
    }
    let mut named = open.iter().filter(|host| name(host) == wanted);
    match (named.next(), named.next()) {
        (Some(host), None) => Ok(Some(host)),
        (Some(_), Some(_)) => Err(Error::Other(format!(
            "有不止一台服务器叫 {wanted}，请改用 hosts_list 给出的 id"
        ))),
        _ => Ok(None),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn levels_decide_what_goes_ahead() {
        use Decision::*;
        use Kind::*;
        let table = [
            (Level::Closed, Look, No),
            (Level::Closed, Change, No),
            (Level::Read, Look, Go),
            (Level::Read, Change, No),
            (Level::Confirm, Look, Go),
            (Level::Confirm, Change, Ask),
            (Level::Allow, Look, Go),
            (Level::Allow, Change, Go),
        ];
        for (level, kind, decision) in table {
            assert_eq!(level.decide(kind), decision, "{level:?} {kind:?}");
        }
    }

    #[test]
    fn a_host_is_closed_until_it_is_opened_and_the_level_is_kept() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("agents.json");
        let mut policy = Policy::open(path.clone()).unwrap();
        assert_eq!(policy.level("a"), Level::Closed);
        policy.set("a", Level::Confirm).unwrap();
        policy.set("b", Level::Read).unwrap();
        policy.set("b", Level::Closed).unwrap();

        let policy = Policy::open(path).unwrap();
        assert_eq!(policy.level("a"), Level::Confirm);
        assert_eq!(policy.level("b"), Level::Closed);
        assert_eq!(policy.levels().len(), 1);
    }

    #[test]
    fn a_pause_is_kept_and_leaves_the_levels_alone() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("agents.json");
        let mut policy = Policy::open(path.clone()).unwrap();
        assert!(!policy.paused());
        policy.set("a", Level::Allow).unwrap();
        policy.set_paused(true).unwrap();

        let mut policy = Policy::open(path.clone()).unwrap();
        assert!(policy.paused());
        assert_eq!(policy.level("a"), Level::Allow);
        policy.set_paused(false).unwrap();
        assert!(!Policy::open(path).unwrap().paused());
    }

    #[test]
    fn a_file_from_before_the_pause_is_read() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("agents.json");
        std::fs::write(&path, r#"{"hosts":{"a":"read"}}"#).unwrap();
        let policy = Policy::open(path).unwrap();
        assert!(!policy.paused());
        // Starting the app for an AI tool is on unless it was turned off.
        assert!(policy.autostart());
        assert_eq!(policy.level("a"), Level::Read);
    }

    #[test]
    fn starting_by_itself_can_be_turned_off_and_stays_off() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("agents.json");
        let mut policy = Policy::open(path.clone()).unwrap();
        assert!(policy.autostart());
        policy.set_autostart(false).unwrap();
        policy.set("a", Level::Read).unwrap();
        let policy = Policy::open(path).unwrap();
        assert!(!policy.autostart());
        assert_eq!(policy.level("a"), Level::Read);
    }

    #[test]
    fn the_folder_is_made_where_there_is_none() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("not/there/yet");
        let mut policy = Policy::open(folder.join("agents.json")).unwrap();
        policy.set("a", Level::Read).unwrap();
        let mut log = AuditLog::open(folder.join("audit.jsonl"));
        log.record("x", None, "hosts_list", Outcome::Done, None);
        assert_eq!(Policy::open(folder.join("agents.json")).unwrap().level("a"), Level::Read);
        assert_eq!(AuditLog::open(folder.join("audit.jsonl")).recent().count(), 1);
    }

    #[test]
    fn the_record_is_kept_and_read_back() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("audit.jsonl");
        let mut log = AuditLog::open(path.clone());
        log.record("Claude Code", Some("web"), "exec ls\n-la", Outcome::Done, None);
        log.record("Codex", None, "hosts_list", Outcome::Denied, Some("why".into()));

        let log = AuditLog::open(path);
        let entries: Vec<_> = log.recent().collect();
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].action, "exec ls -la");
        assert_eq!(entries[1].outcome, Outcome::Denied);
        assert_eq!(entries[1].detail.as_deref(), Some("why"));
    }

    #[test]
    fn only_as_many_entries_as_are_shown_are_held() {
        let dir = tempfile::tempdir().unwrap();
        let mut log = AuditLog::open(dir.path().join("audit.jsonl"));
        for n in 0..RECENT + 5 {
            log.record("x", None, &n.to_string(), Outcome::Done, None);
        }
        assert_eq!(log.recent().count(), RECENT);
        assert_eq!(log.recent().next().unwrap().action, "5");
    }

    #[test]
    fn a_long_action_is_cut() {
        let long = "x".repeat(ACTION_LIMIT + 10);
        assert_eq!(one_line(&long).chars().count(), ACTION_LIMIT + 1);
    }

    #[test]
    fn tokens_differ_and_compare() {
        let (a, b) = (token(), token());
        assert_ne!(a, b);
        assert_eq!(a.len(), 64);
        assert!(same_token(&a, &a.clone()));
        assert!(!same_token(&a, &b));
        assert!(!same_token(&a, &a[1..]));
    }

    #[test]
    fn a_closed_host_is_not_found() {
        let hosts = [("1", "web", Level::Read), ("2", "db", Level::Closed), ("3", "web", Level::Allow)];
        let find = |wanted: &str| {
            find(&hosts, wanted, |h| h.1, |h| h.0, |h| h.2).map(|found| found.map(|h| h.0))
        };
        assert_eq!(find("db").unwrap(), None);
        assert_eq!(find("2").unwrap(), None);
        assert_eq!(find("nothing").unwrap(), None);
        assert_eq!(find("3").unwrap(), Some("3"));
        // Two open hosts of one name: the id has to be given.
        assert!(find("web").is_err());
    }
}
