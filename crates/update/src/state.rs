//! The update state lives in the local profile database. It holds no secrets or identifiers. A new profile
//! starts with consent undecided. An unreadable SQLite record prevents checking for updates.
//!
//! The last verified offer is kept as the raw signed bytes and re-verified on load, so editing the record can't
//! make the app offer something unsigned.

use crate::Secs;
use crate::boot::Layout;
use crate::decision::Decisions;
use crate::schedule::{Consent, Frequency, Schedule};
use crate::source::Policy;
use crate::verify::{KeyRecord, KeyState};
use crate::version::{self, Version};
use jettyterm_paths::profile_db;
use serde::{Deserialize, Serialize};
use std::io::{self, Read as _};
use std::path::Path;

/// Largest state payload accepted.
const STATE_MAX: usize = 512 * 1024;

/// The outcome of the last check, for the Updates page ("Checked 14:02, verified").
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LastResult {
    pub at: Secs,
    /// One line, shown as is.
    pub text: String,
    pub ok: bool,
    /// Where the answer came from (host).
    pub source: String,
    /// Signed data was refused, expired or older than seen, or the clock is wrong: "Update check needs attention".
    #[serde(default)]
    pub attention: bool,
}

/// The signed bytes of the last offer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SavedOffer {
    pub metadata: String,
    pub signature: String,
    pub source: String,
    pub verified_at: Secs,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct State {
    pub consent: Consent,
    pub frequency: Frequency,
    /// "Include preview builds" as last set by the user (owner decision 3). Read it through [`State::previews`]:
    /// until the user sets the switch ([`State::previews_set`]), a pre-release install follows pre-releases.
    pub include_previews: bool,
    /// The user has set "Include preview builds" themselves. Every state file written before this field existed holds
    /// `include_previews: false` (all fields are saved), which nobody chose, so a missing field means "not set".
    pub previews_set: bool,
    /// "When an update is found: download it, install when I quit". Off by default ("Tell me").
    pub auto_download: bool,
    /// Launch counter for the first-run question (stops counting at 1000).
    pub launches: u32,
    pub schedule: Schedule,
    pub decisions: Decisions,
    /// Remembered key rotations. Kept in its own file (`keys.json`, [`load_keys`]) so a damaged state file can't
    /// make this client forget a rotation.
    #[serde(skip)]
    pub keys: KeyRecord,
    /// The newest signed metadata seen (signing date, version): an older file from any source is "older
    /// information", never an offer (replay of a superseded `latest.json`).
    pub newest_seen: Option<(Secs, String)>,
    pub last_result: Option<LastResult>,
    pub offer: Option<SavedOffer>,
    /// When the build-age notice was last shown.
    pub build_notice_at: Option<Secs>,
}

impl State {
    /// "Include preview builds" in effect for this copy (BUG-051): a policy lock (`allow_previews = false`) wins; then
    /// the user's own choice once they have set the switch; left untouched, a pre-release install (`0.1.0-rc.3`) gets
    /// pre-releases, since it is on that channel already, and a stable install gets stable releases only.
    pub fn previews(&self, policy: &Policy, installed: &Version) -> bool {
        if policy.allow_previews == Some(false) {
            return false;
        }
        if self.previews_set {
            self.include_previews
        } else {
            self.include_previews || version::is_prerelease(installed)
        }
    }

    /// The user turns "Include preview builds" on or off: from now on that choice is kept, whatever the version.
    pub fn set_previews(&mut self, on: bool) {
        self.include_previews = on;
        self.previews_set = true;
    }

    /// One more launch (call once per process start).
    pub fn count_launch(&mut self) {
        self.launches = self.launches.saturating_add(1).min(1000);
    }
}

fn decode(bytes: &[u8]) -> io::Result<State> {
    if bytes.len() > STATE_MAX {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Update state exceeds its size limit",
        ));
    }
    Ok(serde_json::from_slice(bytes)?)
}

fn load_legacy(path: &Path) -> io::Result<State> {
    match std::fs::symlink_metadata(path) {
        Ok(meta) if !meta.is_file() || meta.len() > STATE_MAX as u64 => {
            return Ok(State::default());
        }
        Ok(_) => {}
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(State::default()),
        Err(error) => return Err(error),
    }
    let mut bytes = Vec::new();
    std::fs::File::open(path)?
        .take(STATE_MAX as u64 + 1)
        .read_to_end(&mut bytes)?;
    Ok(decode(&bytes).unwrap_or_default())
}

/// Loads the SQLite record, importing legacy JSON once when the record is missing.
pub fn load(layout: &Layout) -> io::Result<State> {
    match profile_db::read(&layout.profile_db(), profile_db::UPDATE_STATE_KEY)? {
        Some(bytes) => decode(&bytes),
        None => edit(layout, |_| {}),
    }
}

/// Saves the state in SQLite, keeping the higher replay watermark if another window advanced it.
pub fn save(layout: &Layout, state: &mut State) -> io::Result<()> {
    let persisted = edit(layout, |current| {
        let live_watermark = current.newest_seen.take().filter(|(date, _)| {
            state
                .newest_seen
                .as_ref()
                .is_none_or(|(seen, _)| date > seen)
        });
        *current = state.clone();
        if let Some(watermark) = live_watermark {
            current.newest_seen = Some(watermark);
        }
    })?;
    state.newest_seen = persisted.newest_seen;
    Ok(())
}

/// Marks a rolled-back version and drops its cached offer in the same transaction.
pub fn mark_rolled_back(layout: &Layout, version: &str) -> io::Result<()> {
    edit(layout, |state| {
        state.decisions.mark_failed(version);
        state.offer = None;
    })?;
    Ok(())
}

fn edit(layout: &Layout, edit: impl FnOnce(&mut State)) -> io::Result<State> {
    let mut updated = State::default();
    profile_db::update::<io::Error>(&layout.profile_db(), profile_db::UPDATE_STATE_KEY, |data| {
        updated = match data {
            Some(bytes) => decode(bytes)?,
            None => load_legacy(&layout.legacy_state())?,
        };
        edit(&mut updated);
        let bytes = serde_json::to_vec(&updated)?;
        if bytes.len() > STATE_MAX {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "Update state exceeds its size limit",
            ));
        }
        Ok(bytes)
    })?;
    Ok(updated)
}

/// The key-rotation record: missing → none; present but unreadable, oversized or not JSON → damaged (fail closed).
/// Its root signature is checked where it is used ([`crate::verify::verify`]).
pub fn load_keys(path: &Path) -> KeyRecord {
    match std::fs::symlink_metadata(path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => KeyRecord::None,
        Err(_) => KeyRecord::Damaged,
        Ok(m) if !m.is_file() || m.len() > 16 * 1024 => KeyRecord::Damaged,
        Ok(_) => std::fs::read(path)
            .ok()
            .and_then(|b| serde_json::from_slice::<KeyState>(&b).ok())
            .map_or(KeyRecord::Damaged, KeyRecord::Known),
    }
}

/// Writes the key-rotation record atomically before saving update state, so a crash between writes keeps the key.
pub fn save_keys(path: &Path, k: &KeyState) -> std::io::Result<()> {
    let b = serde_json::to_vec_pretty(k).map_err(std::io::Error::other)?;
    crate::swap::write_atomic(path, &b)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fresh_profile_uses_default_state_without_creating_legacy_json() {
        let dir = tempfile::tempdir().expect("d");
        let layout = Layout::new(dir.path().join("updates"));
        let mut state = load(&layout).unwrap();
        assert_eq!(state, State::default());
        state.count_launch();
        save(&layout, &mut state).unwrap();
        assert_eq!(load(&layout).unwrap(), state);
        assert!(!layout.legacy_state().exists());
    }

    #[test]
    fn legacy_state_is_imported_once_without_changing_the_file() {
        let dir = tempfile::tempdir().expect("d");
        let layout = Layout::new(dir.path().join("updates"));
        let mut legacy = State {
            consent: Consent::On,
            frequency: Frequency::Weekly,
            include_previews: true,
            auto_download: true,
            newest_seen: Some((4, "1.2.3".into())),
            offer: Some(SavedOffer {
                metadata: "{}".into(),
                signature: "cached signature".into(),
                source: "example.test".into(),
                verified_at: 5,
            }),
            ..State::default()
        };
        legacy.count_launch();
        legacy.schedule.last_success = Some(5);
        legacy.decisions.mark_failed("1.1.0");
        let bytes = serde_json::to_vec_pretty(&legacy).unwrap();
        std::fs::create_dir(&layout.dir).unwrap();
        std::fs::write(layout.legacy_state(), &bytes).unwrap();
        let mut state = load(&layout).unwrap();
        assert_eq!(state, legacy);
        state.consent = Consent::Off;
        save(&layout, &mut state).unwrap();
        assert_eq!(std::fs::read(layout.legacy_state()).unwrap(), bytes);
        assert_eq!(load(&layout).unwrap(), state);
    }

    #[test]
    fn stale_saves_cannot_lower_the_replay_watermark() {
        let dir = tempfile::tempdir().unwrap();
        let layout = Layout::new(dir.path().join("updates"));
        let mut newer = load(&layout).unwrap();
        let mut stale = load(&layout).unwrap();
        newer.newest_seen = Some((10, "2.0.0".into()));
        save(&layout, &mut newer).unwrap();
        stale.newest_seen = Some((5, "1.0.0".into()));
        save(&layout, &mut stale).unwrap();
        assert_eq!(stale.newest_seen, newer.newest_seen);
        assert_eq!(load(&layout).unwrap().newest_seen, newer.newest_seen);
    }

    #[test]
    fn damaged_sqlite_state_cannot_restore_legacy_consent_or_be_overwritten() {
        let dir = tempfile::tempdir().unwrap();
        let layout = Layout::new(dir.path().join("updates"));
        std::fs::create_dir(&layout.dir).unwrap();
        std::fs::write(layout.legacy_state(), r#"{"consent":"on"}"#).unwrap();
        let db = layout.profile_db();
        profile_db::update::<io::Error>(&db, profile_db::UPDATE_STATE_KEY, |_| {
            Ok(b"broken payload".to_vec())
        })
        .unwrap();
        assert!(load(&layout).is_err());
        assert!(save(&layout, &mut State::default()).is_err());
        assert_eq!(
            profile_db::read(&db, profile_db::UPDATE_STATE_KEY).unwrap(),
            Some(b"broken payload".to_vec())
        );
    }

    #[test]
    fn the_key_record_survives_damaged_update_state_and_fails_closed_itself() {
        let dir = tempfile::tempdir().expect("d");
        let layout = Layout::new(dir.path().join("updates"));
        let keys = layout.keys();
        assert_eq!(load_keys(&keys), KeyRecord::None);
        let k = KeyState {
            seq: 3,
            release: "RWQ".into(),
            statement: "s".into(),
            signature: "g".into(),
        };
        save_keys(&keys, &k).expect("save");
        profile_db::update::<io::Error>(&layout.profile_db(), profile_db::UPDATE_STATE_KEY, |_| {
            Ok(vec![b' '; STATE_MAX + 1])
        })
        .unwrap();
        assert!(load(&layout).is_err());
        assert_eq!(
            load_keys(&keys),
            KeyRecord::Known(k),
            "an invalid update record can't take it along"
        );
        std::fs::write(&keys, "{oops").expect("w");
        assert_eq!(load_keys(&keys), KeyRecord::Damaged);
        std::fs::write(&keys, vec![b' '; 20 * 1024]).expect("w");
        assert_eq!(load_keys(&keys), KeyRecord::Damaged);
    }

    fn v(s: &str) -> Version {
        version::parse(s).expect(s)
    }

    #[test]
    fn a_pre_release_install_follows_pre_releases_until_the_user_says_otherwise() {
        let open = Policy::default();
        let locked = Policy {
            allow_previews: Some(false),
            ..Policy::default()
        };
        let (rc, stable) = (v("0.1.0-rc.3"), v("1.2.0"));
        let untouched = State::default();
        assert!(
            untouched.previews(&open, &rc),
            "an RC install is on the RC channel"
        );
        assert!(
            !untouched.previews(&open, &stable),
            "stable installs stay stable"
        );
        assert!(!untouched.previews(&locked, &rc), "the policy lock wins");
        let mut off = State::default();
        off.set_previews(false);
        assert!(!off.previews(&open, &rc), "an explicit off wins");
        let mut on = State::default();
        on.set_previews(true);
        assert!(on.previews(&open, &stable));
        assert!(
            !on.previews(&locked, &stable),
            "the policy lock wins over an explicit on"
        );
        // Files from earlier versions: `include_previews: false` was always written and never chosen.
        let dir = tempfile::tempdir().expect("d");
        let p = dir.path().join("state.json");
        std::fs::write(&p, r#"{"consent":"on","include_previews":false}"#).expect("w");
        let old = load_legacy(&p).unwrap();
        assert_eq!(old.frequency, Frequency::LaunchAndDaily);
        assert!(!old.auto_download);
        assert!(!old.previews_set);
        assert!(old.previews(&open, &rc) && !old.previews(&open, &stable));
        std::fs::write(&p, r#"{"consent":"on","include_previews":true}"#).expect("w");
        assert!(
            load_legacy(&p).unwrap().previews(&open, &stable),
            "an earlier on stays on"
        );
        // The explicit choice survives a save and a load.
        let layout = Layout::new(dir.path().join("updates"));
        save(&layout, &mut off).expect("save");
        assert!(!load(&layout).unwrap().previews(&open, &rc));
    }

    #[test]
    fn launch_counter_saturates() {
        let mut s = State {
            launches: 999,
            ..State::default()
        };
        s.count_launch();
        s.count_launch();
        assert_eq!(s.launches, 1000);
    }
}
