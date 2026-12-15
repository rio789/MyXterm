//! Saved tunnels in the profile database (`jettyterm_paths::profile_db`). Damaged data is an error. A second MyXterm
//! window's changes are merged by tunnel id on save, and a clash is refused with a message (F-SEC-1). No secret is
//! ever written here.

use crate::{Carrier, Tunnel, ValidationError};
use jettyterm_paths::{
    profile_db,
    store::{Fingerprint, merge_keyed},
};
use std::path::{Path, PathBuf};

const KEY: &str = profile_db::TUNNELS_KEY;

#[derive(Debug)]
pub enum Error {
    Io(PathBuf, std::io::Error),
    Parse(PathBuf, String),
    Invalid(ValidationError),
    /// Another MyXterm changed the same tunnel (or the stored data can't be read any more); nothing was written.
    Conflict(String),
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Error::Io(p, e) => write!(f, "{}: {e}", p.display()),
            Error::Parse(p, e) => write!(f, "{}: {e}", p.display()),
            Error::Invalid(e) => write!(f, "{e}"),
            Error::Conflict(why) => f.write_str(why),
        }
    }
}

impl std::error::Error for Error {}

/// The saved-tunnel store. Order is the user's order (drag to reorder).
#[derive(Debug)]
pub struct TunnelStore {
    path: PathBuf,
    tunnels: Vec<Tunnel>,
    /// The payload as last read or written here, and the tunnels it held (the base of a merge).
    disk: Fingerprint,
    base: Vec<Tunnel>,
    /// After a refused save: the current stored tunnels, taken over once the refused change is rolled back.
    on_disk: Option<(Vec<Tunnel>, Fingerprint)>,
}

impl From<std::io::Error> for Error {
    fn from(e: std::io::Error) -> Error {
        Error::Io(PathBuf::new(), e)
    }
}

fn parse(path: &Path, bytes: &[u8]) -> Result<Vec<Tunnel>, Error> {
    serde_json::from_slice(bytes).map_err(|e| Error::Parse(path.to_path_buf(), e.to_string()))
}

fn new_id() -> String {
    use std::sync::atomic::{AtomicU64, Ordering};
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    format!("t-{nanos:x}-{:x}", COUNTER.fetch_add(1, Ordering::Relaxed))
}

impl TunnelStore {
    /// The shared profile database in the per-user data directory.
    pub fn default_path() -> Option<PathBuf> {
        jettyterm_sessions::data_dir().map(|d| d.join(profile_db::FILE_NAME))
    }

    /// Loads tunnels from the profile database at `path`. A missing record is an empty store.
    pub fn load(path: impl Into<PathBuf>) -> Result<TunnelStore, Error> {
        let path = path.into();
        let bytes = profile_db::read(&path, KEY).map_err(|e| Error::Io(path.clone(), e))?;
        let tunnels = match &bytes {
            Some(b) => parse(&path, b)?,
            None => Vec::new(),
        };
        Ok(TunnelStore {
            path,
            base: tunnels.clone(),
            tunnels,
            disk: Fingerprint::of(bytes.as_deref()),
            on_disk: None,
        })
    }

    pub fn tunnels(&self) -> &[Tunnel] {
        &self.tunnels
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn get(&self, id: &str) -> Option<&Tunnel> {
        self.tunnels.iter().find(|t| t.id == id)
    }

    /// Validates, assigns a fresh id and saves. Returns the id. Conflicts don't block saving: the UI shows them
    /// ([`crate::conflicts_with`]) and the runner's pre-flight check refuses to start a clashing tunnel.
    pub fn add(&mut self, mut tunnel: Tunnel) -> Result<String, Error> {
        let snap = self.tunnels.clone();
        tunnel.validate().map_err(Error::Invalid)?;
        tunnel.id = new_id();
        let id = tunnel.id.clone();
        self.tunnels.push(tunnel);
        self.commit(snap)?;
        Ok(id)
    }

    /// Replaces the tunnel with the same id and saves. `Ok(false)` (nothing written) if the id is unknown.
    pub fn update(&mut self, tunnel: Tunnel) -> Result<bool, Error> {
        let snap = self.tunnels.clone();
        tunnel.validate().map_err(Error::Invalid)?;
        let Some(slot) = self.tunnels.iter_mut().find(|t| t.id == tunnel.id) else {
            return Ok(false);
        };
        *slot = tunnel;
        self.commit(snap)?;
        Ok(true)
    }

    /// Copies a tunnel as "<name> (copy)" right after the original, with autostart off (its port would clash).
    pub fn duplicate(&mut self, id: &str) -> Result<Option<String>, Error> {
        let snap = self.tunnels.clone();
        let Some(pos) = self.tunnels.iter().position(|t| t.id == id) else {
            return Ok(None);
        };
        let mut t = self.tunnels[pos].clone();
        t.name = format!("{} (copy)", t.name);
        t.autostart = false;
        t.id = new_id();
        let new = t.id.clone();
        self.tunnels.insert(pos + 1, t);
        self.commit(snap)?;
        Ok(Some(new))
    }

    pub fn remove(&mut self, id: &str) -> Result<bool, Error> {
        let snap = self.tunnels.clone();
        let before = self.tunnels.len();
        self.tunnels.retain(|t| t.id != id);
        let removed = self.tunnels.len() != before;
        if removed {
            self.commit(snap)?;
        }
        Ok(removed)
    }

    /// Moves a tunnel to `index` (clamped). `Ok(false)` if the id is unknown.
    pub fn reorder(&mut self, id: &str, index: usize) -> Result<bool, Error> {
        let snap = self.tunnels.clone();
        let Some(pos) = self.tunnels.iter().position(|t| t.id == id) else {
            return Ok(false);
        };
        let t = self.tunnels.remove(pos);
        let index = index.min(self.tunnels.len());
        self.tunnels.insert(index, t);
        if index != pos {
            self.commit(snap)?;
        }
        Ok(true)
    }

    /// Distinct group names in first-seen order.
    pub fn groups(&self) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        for g in self.tunnels.iter().filter_map(|t| t.group.as_ref()) {
            if !out.contains(g) {
                out.push(g.clone());
            }
        }
        out
    }

    /// Tunnels of one group (start/stop as a unit).
    pub fn in_group<'a>(&'a self, group: &'a str) -> impl Iterator<Item = &'a Tunnel> + 'a {
        self.tunnels
            .iter()
            .filter(move |t| t.group.as_deref() == Some(group))
    }

    /// What to start on app restore: every autostart tunnel with its resolved carrier, or the reason it is skipped.
    /// A PROD carrier is never connected automatically (UI_SPEC §5); the user starts it by hand.
    pub fn autostart_plan(
        &self,
        sessions: &[jettyterm_sessions::Entry],
    ) -> Vec<(String, Result<Carrier, String>)> {
        self.tunnels
            .iter()
            .filter(|t| t.autostart)
            .map(|t| {
                let r = t
                    .via
                    .resolve(sessions)
                    .map_err(|e| e.message)
                    .and_then(|c| {
                        if c.is_prod() {
                            Err("PROD carrier: start it by hand".to_string())
                        } else {
                            Ok(c)
                        }
                    });
                (t.id.clone(), r)
            })
            .collect()
    }

    /// Saves; on failure the list goes back to `snap`.
    fn commit(&mut self, snap: Vec<Tunnel>) -> Result<(), Error> {
        let r = self.save();
        if r.is_err() {
            self.tunnels = snap;
            // A clash: show the stored tunnels so the next attempt starts from the other window's version.
            if let Some((tunnels, disk)) = self.on_disk.take() {
                self.base = tunnels.clone();
                self.tunnels = tunnels;
                self.disk = disk;
            }
        }
        r
    }

    /// Saves the tunnels. If another MyXterm changed the record, both lists are merged by tunnel id (this store
    /// then holds the merged list). If both changed the same tunnel differently, the save is refused.
    pub fn save(&mut self) -> Result<(), Error> {
        let path = &self.path;
        let mut merged = None;
        let mut clash = None;
        let saved = profile_db::update(path, KEY, |current| {
            let disk = Fingerprint::of(current);
            let tunnels = match current {
                Some(b) if disk != self.disk => {
                    let theirs = parse(path, b).map_err(|e| {
                        Error::Conflict(format!(
                            "{} was changed outside this window and can't be read now ({e}); nothing was saved.",
                            path.display()
                        ))
                    })?;
                    merge_keyed(&self.base, &self.tunnels, &theirs, |t| t.id.as_str())
                    .map_err(|ids| {
                        clash = Some((theirs, disk));
                        let names: Vec<String> = ids
                            .iter()
                            .map(|id| {
                                let n = self
                                    .tunnels
                                    .iter()
                                    .chain(&self.base)
                                    .find(|t| &t.id == id)
                                    .map_or(id.as_str(), |t| t.name.as_str());
                                format!("\u{201c}{n}\u{201d}")
                            })
                            .collect();
                        Error::Conflict(format!(
                            "Not saved: tunnel {} was also changed in another MyXterm window at the same time. That version was kept.",
                            names.join(", ")
                        ))
                    })?
                }
                _ => self.tunnels.clone(),
            };
            let bytes = serde_json::to_vec(&tunnels)
                .map_err(|e| Error::Parse(path.clone(), e.to_string()))?;
            merged = Some((tunnels, Fingerprint::of(Some(&bytes))));
            Ok(bytes)
        })
        .map_err(|e| match e {
            Error::Io(_, e) => Error::Io(path.clone(), e),
            e => e,
        });
        if let Err(e) = saved {
            self.on_disk = clash;
            return Err(e);
        }
        let (tunnels, disk) = merged.expect("profile database update produced a tunnel payload");
        self.tunnels = tunnels.clone();
        self.base = tunnels;
        self.disk = disk;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Kind, SshVia, Via};

    fn tmp(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "jettyterm-tunnels-test-{}-{name}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        dir.join(profile_db::FILE_NAME)
    }

    fn sample() -> Vec<Tunnel> {
        let mut web = Tunnel::new(
            "grafana",
            Kind::Local,
            3000,
            Via::Ssh(SshVia {
                destination: "ops@[2001:db8::1]:2222".into(),
                jump: Some("jump@bastion.example".into()),
                identity_file: Some("~/.ssh/id_ed25519".into()),
            }),
        );
        web.target_host = Some("127.0.0.1".into());
        web.target_port = Some(3000);
        web.group = Some("monitoring".into());
        web.autostart = true;
        let mut socks = Tunnel::new("socks", Kind::Dynamic, 1080, Via::Session("s-1".into()));
        socks.bind_host = "0.0.0.0".into();
        socks.allow_lan = true;
        let mut rev = Tunnel::new("reverse", Kind::Remote, 9000, Via::Session("s-2".into()));
        rev.target_host = Some("localhost".into());
        rev.target_port = Some(8000);
        rev.group = Some("monitoring".into());
        vec![web, socks, rev]
    }

    #[test]
    fn round_trip_through_the_profile_database() {
        let p = tmp("roundtrip");
        profile_db::update::<std::io::Error>(&p, profile_db::SETTINGS_KEY, |_| {
            Ok(b"settings record".to_vec())
        })
        .expect("write another profile record");
        let mut s = TunnelStore::load(&p).expect("missing record is empty");
        assert!(s.tunnels().is_empty());
        let ids: Vec<String> = sample()
            .into_iter()
            .map(|t| s.add(t).expect("add"))
            .collect();
        let bytes = profile_db::read(&p, "tunnels")
            .expect("read")
            .expect("written");
        let saved: Vec<Tunnel> = serde_json::from_slice(&bytes).expect("tunnels are JSON");
        assert_eq!(saved, s.tunnels());
        assert_eq!(
            profile_db::read(&p, profile_db::SETTINGS_KEY)
                .expect("read other record")
                .as_deref(),
            Some(b"settings record".as_slice())
        );
        let back = TunnelStore::load(&p).expect("reload");
        assert_eq!(back.tunnels(), s.tunnels());
        assert_eq!(back.get(&ids[0]).expect("web").bind_host, "127.0.0.1");
        assert_eq!(back.groups(), ["monitoring"]);
        assert_eq!(back.in_group("monitoring").count(), 2);
        let _ = std::fs::remove_dir_all(p.parent().expect("dir"));
    }

    #[test]
    fn invalid_tunnels_and_damaged_payloads_are_refused() {
        let p = tmp("invalid");
        let mut s = TunnelStore::load(&p).expect("load");
        let mut bad = sample().remove(1);
        bad.allow_lan = false;
        assert!(matches!(s.add(bad), Err(Error::Invalid(_))));
        assert!(!p.exists(), "nothing written for an invalid tunnel");
        let damaged = br#"[{"id":"x","name":"x","kind":"local","bind_port":1,"password":"fake","via":{"session":"s"}}]"#;
        profile_db::update::<std::io::Error>(&p, KEY, |_| Ok(damaged.to_vec())).expect("write");
        assert!(
            matches!(TunnelStore::load(&p), Err(Error::Parse(..))),
            "unknown fields are refused"
        );
        assert!(matches!(s.add(sample().remove(0)), Err(Error::Conflict(_))));
        assert!(s.tunnels().is_empty(), "failed save rolls back the change");
        assert_eq!(
            profile_db::read(&p, KEY)
                .expect("read damaged record")
                .as_deref(),
            Some(damaged.as_slice())
        );
        let _ = std::fs::remove_dir_all(p.parent().expect("dir"));
    }

    #[test]
    fn update_duplicate_reorder_and_remove() {
        let p = tmp("ops");
        let mut s = TunnelStore::load(&p).expect("load");
        let ids: Vec<String> = sample()
            .into_iter()
            .map(|t| s.add(t).expect("add"))
            .collect();
        let mut t = s.get(&ids[0]).expect("t").clone();
        t.name = "grafana-2".into();
        assert!(s.update(t).expect("update"));
        assert_eq!(s.get(&ids[0]).expect("t").name, "grafana-2");
        let copy = s.duplicate(&ids[0]).expect("dup").expect("id");
        assert_eq!(s.tunnels()[1].id, copy);
        assert!(!s.tunnels()[1].autostart);
        assert!(s.reorder(&copy, 99).expect("reorder"));
        assert_eq!(s.tunnels().last().expect("last").id, copy);
        assert_eq!(
            TunnelStore::load(&p).expect("reload").tunnels(),
            s.tunnels()
        );
        assert!(s.remove(&copy).expect("remove"));
        assert!(!s.remove(&copy).expect("remove again"));
        assert_eq!(
            TunnelStore::load(&p).expect("reload").tunnels(),
            s.tunnels()
        );
        let _ = std::fs::remove_dir_all(p.parent().expect("dir"));
    }

    #[test]
    fn legacy_toml_is_ignored() {
        let p = tmp("legacy");
        let dir = p.parent().expect("dir");
        let legacy = dir.join("tunnels.toml");
        let legacy_data = b"[[tunnel]]\nid='old'\nname='old'\nkind='dynamic'\nbind_port=3000\nvia={session='s'}\n";
        std::fs::create_dir_all(dir).expect("create dir");
        std::fs::write(&legacy, legacy_data).expect("write legacy file");
        let mut s = TunnelStore::load(&p).expect("load");
        assert!(s.tunnels().is_empty());
        s.add(sample().remove(0)).expect("add");
        s.add(sample().remove(1)).expect("add again");
        assert_eq!(
            std::fs::read(&legacy).expect("read legacy file"),
            legacy_data
        );
        assert!(!dir.join("tunnels.toml.bak").exists());
        let _ = std::fs::remove_dir_all(p.parent().expect("dir"));
    }

    #[test]
    fn autostart_skips_prod_carriers() {
        let p = tmp("autostart");
        let mut s = TunnelStore::load(&p).expect("load");
        let mut a = sample().remove(2);
        a.autostart = true;
        let id_prod = s.add(a.clone()).expect("add");
        a.via = Via::Session("s-1".into());
        let id_lab = s.add(a).expect("add");
        let mut prod = jettyterm_sessions::entry("p", "prod.example", None, None);
        prod.id = "s-2".into();
        prod.environment = Some("PROD".into());
        let mut lab = jettyterm_sessions::entry("l", "lab.example", None, None);
        lab.id = "s-1".into();
        let plan = s.autostart_plan(&[prod, lab]);
        assert_eq!(plan.len(), 2);
        assert_eq!(plan[0].0, id_prod);
        assert!(plan[0].1.is_err());
        assert_eq!(plan[1].0, id_lab);
        assert_eq!(
            plan[1].1.as_ref().expect("lab ok").ssh.destination,
            "lab.example"
        );
        let _ = std::fs::remove_dir_all(p.parent().expect("dir"));
    }

    /// F-SEC-1: a second MyXterm window's tunnels survive this one's save; the same tunnel edited in both is
    /// refused, not overwritten.
    #[test]
    fn two_windows_merge_and_a_clash_is_refused() {
        let p = tmp("two-windows");
        let mut a = TunnelStore::load(&p).expect("load");
        let mut it = sample().into_iter();
        let first = a.add(it.next().unwrap()).expect("add");
        let mut b = TunnelStore::load(&p).expect("second window");
        let second = a.add(it.next().unwrap()).expect("a adds");
        assert!(a.reorder(&second, 0).expect("a reorders"));
        let third = b
            .add(it.next().unwrap())
            .expect("b adds without seeing a's");
        let ids = |store: &TunnelStore| {
            store
                .tunnels()
                .iter()
                .map(|t| t.id.clone())
                .collect::<Vec<_>>()
        };
        assert_eq!(ids(&b), [second.clone(), first.clone(), third.clone()]);
        assert_eq!(
            TunnelStore::load(&p).expect("reload").tunnels(),
            b.tunnels()
        );
        assert!(b.reorder(&third, 0).expect("b reorders"));
        let mut x = a.get(&first).unwrap().clone();
        x.bind_port = 3001;
        a.update(x).expect("a edits");
        let mut y = b.get(&first).unwrap().clone();
        y.bind_port = 3002;
        let e = b.update(y).expect_err("clash");
        assert!(
            matches!(e, Error::Conflict(ref m) if m.contains("grafana")),
            "{e}"
        );
        assert_eq!(
            b.get(&first).unwrap().bind_port,
            3001,
            "b shows a's version now"
        );
        let disk = TunnelStore::load(&p).expect("reload");
        assert_eq!(disk.get(&first).unwrap().bind_port, 3001);
        assert_eq!(ids(&disk), [third, second, first]);
        assert_eq!(b.tunnels(), disk.tunnels());
        let _ = std::fs::remove_dir_all(p.parent().expect("dir"));
    }

    #[test]
    fn simultaneous_first_saves_keep_both_tunnels() {
        let p = tmp("simultaneous");
        let mut a = TunnelStore::load(&p).expect("load first store");
        let mut b = TunnelStore::load(&p).expect("load second store");
        let [web, socks, _] = sample().try_into().expect("three sample tunnels");
        let start = std::sync::Barrier::new(2);
        let (first, second) = std::thread::scope(|scope| {
            let first = scope.spawn(|| {
                start.wait();
                a.add(web).expect("first save")
            });
            start.wait();
            let second = b.add(socks).expect("second save");
            (first.join().expect("first writer"), second)
        });
        let saved = TunnelStore::load(&p).expect("reload");
        assert_eq!(saved.tunnels().len(), 2);
        assert!(saved.get(&first).is_some());
        assert!(saved.get(&second).is_some());
        let _ = std::fs::remove_dir_all(p.parent().expect("dir"));
    }
}
