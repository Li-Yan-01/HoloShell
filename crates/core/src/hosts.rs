use std::fs;
use std::io::Write;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::{Error, Result};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum AuthMethod {
    /// Password stored in the system keychain.
    Password,
    /// Private key file; an optional passphrase is stored in the keychain.
    Key { path: String },
    /// Keys offered by the running `ssh-agent`.
    Agent,
}

/// Where the host is drawn on the map, derived from its address.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Location {
    pub code: String,
    pub name: String,
    pub lat: f64,
    pub lon: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Host {
    /// Empty for a host that has not been saved yet.
    #[serde(default)]
    pub id: String,
    pub name: String,
    pub address: String,
    pub port: u16,
    pub username: String,
    pub auth: AuthMethod,
    #[serde(default)]
    pub location: Option<Location>,
    /// The address `location` and `lan` were derived from.
    #[serde(default)]
    pub located_address: Option<String>,
    /// The server is on the same private network as this computer.
    #[serde(default)]
    pub lan: bool,
}

impl Host {
    fn validate(&self) -> Result<()> {
        let blank = |s: &str| s.trim().is_empty();
        if blank(&self.name) || blank(&self.address) || blank(&self.username) {
            return Err(Error::Other("名称、地址和用户名不能为空".into()));
        }
        if self.port == 0 {
            return Err(Error::Other("端口无效".into()));
        }
        Ok(())
    }
}

/// Hosts persisted as a JSON file. Secrets are never written here.
pub struct HostStore {
    path: PathBuf,
    hosts: Vec<Host>,
}

impl HostStore {
    pub fn open(path: PathBuf) -> Result<Self> {
        let hosts = match fs::read(&path) {
            Ok(bytes) => serde_json::from_slice(&bytes)?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Vec::new(),
            Err(e) => return Err(e.into()),
        };
        Ok(Self { path, hosts })
    }

    pub fn list(&self) -> &[Host] {
        &self.hosts
    }

    pub fn get(&self, id: &str) -> Result<&Host> {
        self.hosts
            .iter()
            .find(|h| h.id == id)
            .ok_or_else(|| Error::Other("主机不存在".into()))
    }

    /// Inserts a new host (empty id) or replaces the one with the same id.
    pub fn save(&mut self, mut host: Host) -> Result<Host> {
        host.validate()?;
        let mut next = self.hosts.clone();
        // Only `set_location` writes the location; a new address discards it.
        let unchanged = next
            .iter()
            .find(|h| h.id == host.id && h.address == host.address);
        host.location = unchanged.and_then(|h| h.location.clone());
        host.located_address = unchanged.and_then(|h| h.located_address.clone());
        host.lan = unchanged.is_some_and(|h| h.lan);
        if host.id.is_empty() {
            host.id = uuid::Uuid::new_v4().to_string();
            next.push(host.clone());
        } else {
            let slot = next
                .iter_mut()
                .find(|h| h.id == host.id)
                .ok_or_else(|| Error::Other("主机不存在".into()))?;
            *slot = host.clone();
        }
        self.write(&next)?;
        self.hosts = next;
        Ok(host)
    }

    /// Records where `address` is, unless the host has moved on to another one.
    pub fn set_location(
        &mut self,
        id: &str,
        address: &str,
        location: Option<Location>,
        lan: bool,
    ) -> Result<Host> {
        let mut next = self.hosts.clone();
        let host = next
            .iter_mut()
            .find(|h| h.id == id)
            .ok_or_else(|| Error::Other("主机不存在".into()))?;
        if host.address == address {
            host.location = location;
            host.located_address = Some(address.to_owned());
            host.lan = lan;
        }
        let host = host.clone();
        self.write(&next)?;
        self.hosts = next;
        Ok(host)
    }

    pub fn delete(&mut self, id: &str) -> Result<()> {
        let mut next = self.hosts.clone();
        next.retain(|h| h.id != id);
        self.write(&next)?;
        self.hosts = next;
        Ok(())
    }

    /// Write to a temporary file and rename, so a crash cannot truncate the list.
    fn write(&self, hosts: &[Host]) -> Result<()> {
        if let Some(dir) = self.path.parent() {
            fs::create_dir_all(dir)?;
        }
        let tmp = self.path.with_extension("json.tmp");
        let mut file = fs::File::create(&tmp)?;
        file.write_all(&serde_json::to_vec_pretty(hosts)?)?;
        file.sync_all()?;
        fs::rename(&tmp, &self.path)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn host() -> Host {
        Host {
            id: String::new(),
            name: "web".into(),
            address: "203.0.113.1".into(),
            port: 22,
            username: "deploy".into(),
            auth: AuthMethod::Key {
                path: "~/.ssh/id_ed25519".into(),
            },
            location: None,
            located_address: None,
            lan: false,
        }
    }

    #[test]
    fn location_follows_the_address() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = HostStore::open(dir.path().join("hosts.json")).unwrap();
        let saved = store.save(host()).unwrap();
        let city = Location {
            code: "杭州".into(),
            name: "杭州".into(),
            lat: 30.0,
            lon: 120.0,
        };
        let placed = store
            .set_location(&saved.id, &saved.address, Some(city.clone()), false)
            .unwrap();

        // An edit from the form carries no location but keeps the stored one.
        let mut renamed = saved.clone();
        renamed.name = "api".into();
        assert_eq!(store.save(renamed).unwrap().location, Some(city.clone()));

        let mut moved = placed;
        moved.address = "203.0.113.2".into();
        let moved = store.save(moved).unwrap();
        assert_eq!((moved.location, moved.located_address), (None, None));

        // A lookup of the old address that finishes late is ignored.
        let late = store
            .set_location(&saved.id, "203.0.113.1", Some(city), false)
            .unwrap();
        assert_eq!(late.location, None);
    }

    #[test]
    fn save_update_delete_round_trip() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("hosts.json");

        let mut store = HostStore::open(path.clone()).unwrap();
        let mut saved = store.save(host()).unwrap();
        assert!(!saved.id.is_empty());

        saved.name = "api".into();
        store.save(saved.clone()).unwrap();
        assert_eq!(
            HostStore::open(path.clone()).unwrap().list(),
            [saved.clone()]
        );

        store.delete(&saved.id).unwrap();
        assert!(HostStore::open(path).unwrap().list().is_empty());
    }

    #[test]
    fn rejects_incomplete_host() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = HostStore::open(dir.path().join("hosts.json")).unwrap();
        let mut bad = host();
        bad.address = "  ".into();
        assert!(store.save(bad).is_err());
        assert!(store.list().is_empty());
    }
}
