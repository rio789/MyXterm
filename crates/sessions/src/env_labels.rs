//! Custom environment labels (discussion #86): a name, a colour and a "production-like" flag, kept in
//! the profile database. A legacy `environments.toml` is imported once.
//!
//! - **Default tags**: `PROD`, `DEV` and `TEST` are ordinary editable labels. Legacy staging and lab environment
//!   names retain their display meanings.
//!   A custom label marked production-like gets every PROD guard, because [`crate::is_prod_env`] asks the installed
//!   labels ([`install`]); the app draws it with PROD's red so what is enforced and what is seen agree.
//! - **Validated**: names are 1–[`MAX_NAME`] characters (letters, digits, space, `-`, `_`, `.`), unique ignoring
//!   case and surrounding spaces; colours come from a fixed palette that has accessible values in every theme; at
//!   most [`MAX_LABELS`] labels. A file that fails any rule is refused whole, never half-loaded.
//! - **Import / export**: the same TOML; exporting and importing gives back the same labels.
//! - Profile writes use SQLite transactions, and a newer file's unknown fields are refused, not dropped.

use jettyterm_paths::profile_db::{self, ENVIRONMENTS_KEY};
use serde::{Deserialize, Serialize};
use std::path::Path;
use std::sync::{Arc, RwLock};

/// Most labels in the file.
pub const MAX_LABELS: usize = 35;
/// Longest name, in characters.
pub const MAX_NAME: usize = 24;
/// Largest file read (import or load).
const MAX_FILE: u64 = 64 * 1024;
/// File format version.
const VERSION: u32 = 2;

/// The colours a label can take. Red always means production and enables PROD guards.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum EnvColour {
    Red,
    Blue,
    Violet,
    Green,
    Orange,
    Slate,
}

impl EnvColour {
    pub const ALL: [EnvColour; 6] = [
        EnvColour::Red,
        EnvColour::Blue,
        EnvColour::Violet,
        EnvColour::Green,
        EnvColour::Orange,
        EnvColour::Slate,
    ];

    pub fn name(self) -> &'static str {
        match self {
            EnvColour::Red => "Red",
            EnvColour::Blue => "Blue",
            EnvColour::Violet => "Violet",
            EnvColour::Green => "Green",
            EnvColour::Orange => "Orange",
            EnvColour::Slate => "Slate",
        }
    }
}

/// One custom label.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EnvLabel {
    pub name: String,
    pub colour: EnvColour,
    /// Sessions with this label get the PROD guards (confirmations, paste guard, strip, close sheets).
    #[serde(default)]
    pub production_like: bool,
}

/// What can be wrong with a label or a labels file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LabelError {
    Empty,
    TooLong,
    BadCharacter(char),
    Duplicate(String),
    TooMany,
    File(String),
}

impl std::fmt::Display for LabelError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            LabelError::Empty => write!(f, "a label needs a name"),
            LabelError::TooLong => write!(f, "a label name is at most {MAX_NAME} characters"),
            LabelError::BadCharacter(c) => write!(
                f,
                "\u{201c}{}\u{201d} can't be in a label name (letters, digits, spaces, - _ . only)",
                c.escape_default()
            ),
            LabelError::Duplicate(n) => write!(f, "there is already a label \u{201c}{n}\u{201d}"),
            LabelError::TooMany => write!(f, "at most {MAX_LABELS} labels"),
            LabelError::File(why) => write!(f, "{why}"),
        }
    }
}

impl std::error::Error for LabelError {}

/// The comparison key of a name: trimmed, lower case.
fn key(name: &str) -> String {
    name.trim().to_lowercase()
}

/// Whether two names are the same label (trimmed, case ignored), without allocating: [`crate::is_prod_env`] runs
/// for every row drawn.
fn same(a: &str, b: &str) -> bool {
    a.trim()
        .chars()
        .flat_map(char::to_lowercase)
        .eq(b.trim().chars().flat_map(char::to_lowercase))
}

/// Checks a name and returns it trimmed.
pub fn check_name(name: &str) -> Result<String, LabelError> {
    let n = name.trim();
    if n.is_empty() {
        return Err(LabelError::Empty);
    }
    if n.chars().count() > MAX_NAME {
        return Err(LabelError::TooLong);
    }
    if let Some(bad) = n
        .chars()
        .find(|c| !(c.is_alphanumeric() || matches!(c, ' ' | '-' | '_' | '.')))
    {
        return Err(LabelError::BadCharacter(bad));
    }
    Ok(n.to_string())
}

/// A label named with one of production's other names ([`crate::PROD_ALIASES`]: `prd`, `live`) is PROD wherever it is
/// used ([`crate::is_prod_env`]), so it is production-like whatever was ticked. Such names stay editable, and older
/// labels files migrate them without losing their guards (SESS-002).
fn prod_alias_is_production_like(label: &mut EnvLabel) {
    if crate::is_prod_alias(&label.name) || label.production_like || label.colour == EnvColour::Red
    {
        label.production_like = true;
        label.colour = EnvColour::Red;
    }
}

/// The custom labels, in the user's order.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct EnvLabels {
    labels: Vec<EnvLabel>,
    // Includes tags that only exist on saved hosts or in legacy groups.
    display_order: Vec<String>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct File {
    version: u32,
    #[serde(default, rename = "label")]
    labels: Vec<EnvLabel>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Stored {
    version: u32,
    label: Vec<EnvLabel>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    display_order: Vec<String>,
}

impl EnvLabels {
    /// Default environment labels. They are persisted as ordinary labels on the next edit.
    pub fn defaults() -> EnvLabels {
        EnvLabels::new(vec![
            EnvLabel {
                name: "PROD".into(),
                colour: EnvColour::Red,
                production_like: true,
            },
            EnvLabel {
                name: "DEV".into(),
                colour: EnvColour::Green,
                production_like: false,
            },
            EnvLabel {
                name: "TEST".into(),
                colour: EnvColour::Green,
                production_like: false,
            },
        ])
        .expect("the default labels are valid")
    }

    /// Validates every label (names trimmed); refused whole on the first problem.
    pub fn new(labels: Vec<EnvLabel>) -> Result<EnvLabels, LabelError> {
        let mut out = EnvLabels::default();
        for l in labels {
            out.add(l)?;
        }
        Ok(out)
    }

    pub fn labels(&self) -> &[EnvLabel] {
        &self.labels
    }

    pub fn sort_display_names(&self, names: &mut [String]) {
        if self.display_order.is_empty() {
            return;
        }
        let positions: std::collections::HashMap<_, _> = self
            .display_order
            .iter()
            .map(String::as_str)
            .zip(0..)
            .collect();
        // Unknown names follow the explicit order, retaining their original relative order.
        names.sort_by_cached_key(|name| {
            positions
                .get(key(name).as_str())
                .copied()
                .unwrap_or(usize::MAX)
        });
    }

    pub fn set_display_order(&mut self, names: &[String]) {
        self.display_order = names.iter().map(|name| key(name)).collect();
    }

    pub fn replace_display_name(&mut self, old: &str, new: Option<&str>) {
        let old = key(old);
        if let Some(position) = self.display_order.iter().position(|name| *name == old) {
            if let Some(new) = new {
                self.display_order[position] = key(new);
            } else {
                self.display_order.remove(position);
            }
        }
    }

    pub fn is_empty(&self) -> bool {
        self.labels.is_empty()
    }

    /// The label called `name` (case and surrounding spaces ignored).
    pub fn get(&self, name: &str) -> Option<&EnvLabel> {
        self.labels.iter().find(|l| same(&l.name, name))
    }

    /// Whether `name` is a custom label marked production-like.
    pub fn is_production_like(&self, name: &str) -> bool {
        self.get(name).is_some_and(|l| l.production_like)
    }

    /// Adds a label at the end.
    pub fn add(&mut self, mut label: EnvLabel) -> Result<(), LabelError> {
        label.name = check_name(&label.name)?;
        prod_alias_is_production_like(&mut label);
        if let Some(l) = self.get(&label.name) {
            return Err(LabelError::Duplicate(l.name.clone()));
        }
        if self.labels.len() >= MAX_LABELS {
            return Err(LabelError::TooMany);
        }
        self.labels.push(label);
        Ok(())
    }

    /// Replaces the label called `name` (its name may change, to one not taken by another label).
    pub fn update(&mut self, name: &str, mut label: EnvLabel) -> Result<(), LabelError> {
        label.name = check_name(&label.name)?;
        prod_alias_is_production_like(&mut label);
        let k = key(name);
        let Some(i) = self.labels.iter().position(|l| key(&l.name) == k) else {
            return Err(LabelError::File(format!(
                "no label \u{201c}{}\u{201d}",
                name.trim()
            )));
        };
        if let Some(other) = self
            .labels
            .iter()
            .enumerate()
            .find(|(j, l)| *j != i && key(&l.name) == key(&label.name))
        {
            return Err(LabelError::Duplicate(other.1.name.clone()));
        }
        self.labels[i] = label;
        Ok(())
    }

    /// Removes the label called `name`; whether there was one.
    pub fn remove(&mut self, name: &str) -> bool {
        let k = key(name);
        let before = self.labels.len();
        self.labels.retain(|l| key(&l.name) != k);
        self.labels.len() != before
    }

    /// Imported labels: a label of the same name is replaced in place, a new one is added at the end. All or
    /// nothing: on any error nothing changes. Returns (added, replaced).
    pub fn merge(&mut self, other: &EnvLabels) -> Result<(usize, usize), LabelError> {
        let mut next = self.clone();
        let (mut added, mut replaced) = (0, 0);
        for l in &other.labels {
            if next.get(&l.name).is_some() {
                let name = l.name.clone();
                next.update(&name, l.clone())?;
                replaced += 1;
            } else {
                next.add(l.clone())?;
                added += 1;
            }
        }
        *self = next;
        Ok((added, replaced))
    }

    /// TOML is for manual exchange and the legacy import.
    pub fn to_toml(&self) -> String {
        let file = File {
            version: VERSION,
            labels: self.labels.clone(),
        };
        let body = toml::to_string_pretty(&file).unwrap_or_default();
        format!("# MyXterm environment labels\n{body}")
    }

    /// Reads labels from TOML (the file, or an import), validated whole.
    pub fn from_toml(text: &str) -> Result<EnvLabels, LabelError> {
        let file: File = toml::from_str(text).map_err(|e| {
            LabelError::File(format!(
                "not a MyXterm labels file: {}",
                e.message().lines().next().unwrap_or("unreadable")
            ))
        })?;
        if !matches!(file.version, 1 | VERSION) {
            return Err(LabelError::File(format!(
                "labels file version {} (this MyXterm reads version {VERSION})",
                file.version
            )));
        }
        if file.labels.len() > MAX_LABELS {
            return Err(LabelError::TooMany);
        }
        let mut labels = EnvLabels::new(file.labels)?;
        if file.version == 1 {
            let old = labels.clone();
            let defaults = EnvLabels::defaults();
            let mut migrated = defaults;
            migrated.merge(&old)?;
            labels = migrated;
        }
        Ok(labels)
    }

    /// Read a TOML import without changing the profile.
    pub fn import_toml(path: &Path) -> Result<EnvLabels, LabelError> {
        let meta = std::fs::metadata(path)
            .map_err(|e| LabelError::File(format!("can't read labels: {e}")))?;
        if meta.len() > MAX_FILE {
            return Err(LabelError::File(format!(
                "the labels file is larger than {} KB",
                MAX_FILE / 1024
            )));
        }
        let text = std::fs::read_to_string(path)
            .map_err(|e| LabelError::File(format!("can't read labels: {e}")))?;
        EnvLabels::from_toml(&text)
    }

    fn encode(&self) -> std::io::Result<Vec<u8>> {
        let bytes = serde_json::to_vec(&Stored {
            version: VERSION,
            label: self.labels.clone(),
            display_order: self.display_order.clone(),
        })
        .map_err(std::io::Error::other)?;
        if bytes.len() as u64 > MAX_FILE {
            return Err(std::io::Error::other("Environment record too large"));
        }
        Ok(bytes)
    }

    fn decode(bytes: &[u8]) -> Result<Self, LabelError> {
        // Unlike a TOML export, a database record must explicitly include the list.
        if bytes.len() as u64 > MAX_FILE {
            return Err(LabelError::File("Environment record too large".into()));
        }
        let stored: Stored =
            serde_json::from_slice(bytes).map_err(|err| LabelError::File(err.to_string()))?;
        if stored.version != VERSION {
            return Err(LabelError::File(format!(
                "Unsupported environment record version {}",
                stored.version
            )));
        }
        let mut labels = Self::new(stored.label)?;
        labels.set_display_order(&stored.display_order);
        Ok(labels)
    }

    /// Import only if no SQLite row exists. Another process may win the
    /// first-write race, in which case its already-committed labels win.
    pub fn load(path: &Path) -> Result<Self, LabelError> {
        let error = |e: std::io::Error| LabelError::File(e.to_string());
        if let Some(bytes) = profile_db::read(path, ENVIRONMENTS_KEY).map_err(error)? {
            return Self::decode(&bytes);
        }
        let legacy = path.with_file_name("environments.toml");
        if !legacy.try_exists().map_err(error)? {
            return Ok(Self::defaults());
        }
        let imported = Self::import_toml(&legacy)?;
        let mut winner = None;
        profile_db::update::<std::io::Error>(path, ENVIRONMENTS_KEY, |current| {
            if let Some(bytes) = current {
                winner = Some(Self::decode(bytes).map_err(std::io::Error::other)?);
                Ok(bytes.to_vec())
            } else {
                imported.encode()
            }
        })
        .map_err(error)?;
        Ok(winner.unwrap_or(imported))
    }

    /// Reject stale edits, including rollback after a failed session rename.
    pub fn save(&self, path: &Path, expected: &Self) -> std::io::Result<()> {
        profile_db::update(path, ENVIRONMENTS_KEY, |bytes| {
            let current = bytes
                .map(Self::decode)
                .transpose()
                .map_err(std::io::Error::other)?
                .unwrap_or_else(Self::defaults);
            if &current != expected {
                return Err(std::io::Error::other(
                    "Environment labels changed in another window. Reopen before editing.",
                ));
            }
            self.encode()
        })
    }
}

/// The active profile database.
pub fn path() -> Option<std::path::PathBuf> {
    crate::data_dir().map(|d| d.join(crate::PROFILE_DB_FILE))
}

fn installed_cell() -> &'static RwLock<Arc<EnvLabels>> {
    static CELL: std::sync::OnceLock<RwLock<Arc<EnvLabels>>> = std::sync::OnceLock::new();
    CELL.get_or_init(|| RwLock::new(Arc::new(EnvLabels::defaults())))
}

/// Makes `labels` the ones every PROD test and every drawing uses (at start-up and after each change). Ends the
/// fail-closed state.
pub fn install(labels: EnvLabels) {
    let mut g = installed_cell().write().unwrap_or_else(|p| p.into_inner());
    *g = Arc::new(labels);
    FAIL_CLOSED.store(false, std::sync::atomic::Ordering::Relaxed);
}

static FAIL_CLOSED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// The labels file couldn't be read: until labels are installed again, every non-PROD-alias tag is treated as
/// production-like, so a production-like label never silently loses its PROD guards (fail closed).
pub fn install_fail_closed() {
    install(EnvLabels::defaults());
    FAIL_CLOSED.store(true, std::sync::atomic::Ordering::Relaxed);
}

/// Whether the labels are in the fail-closed state ([`install_fail_closed`]).
pub fn failed_closed() -> bool {
    FAIL_CLOSED.load(std::sync::atomic::Ordering::Relaxed)
}

/// Whether `name` is an installed production-like label (no allocation, no copy of the list).
pub fn installed_production_like(name: &str) -> bool {
    if failed_closed() {
        let n = name.trim();
        return !n.is_empty() && !crate::is_prod_alias(n);
    }
    let g = installed_cell().read().unwrap_or_else(|p| p.into_inner());
    !g.labels.is_empty() && g.is_production_like(name)
}

/// The installed labels.
pub fn installed() -> Arc<EnvLabels> {
    installed_cell()
        .read()
        .unwrap_or_else(|p| p.into_inner())
        .clone()
}

/// Serializes the tests that change or depend on the process-wide labels (tests run in parallel).
#[cfg(test)]
pub(crate) fn test_lock() -> std::sync::MutexGuard<'static, ()> {
    static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    LOCK.lock().unwrap_or_else(|p| p.into_inner())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn label(name: &str, colour: EnvColour, production_like: bool) -> EnvLabel {
        EnvLabel {
            name: name.into(),
            colour,
            production_like,
        }
    }

    #[test]
    fn default_environment_names_are_valid_ordinary_labels() {
        assert_eq!(check_name("  QA  ").unwrap(), "QA");
        assert_eq!(check_name("Acme DR-2.east_1").unwrap(), "Acme DR-2.east_1");
        assert_eq!(check_name("Zürich").unwrap(), "Zürich");
        assert_eq!(check_name("   "), Err(LabelError::Empty));
        assert_eq!(
            check_name(&"x".repeat(MAX_NAME + 1)),
            Err(LabelError::TooLong)
        );
        assert!(check_name(&"x".repeat(MAX_NAME)).is_ok());
        for bad in ["a/b", "a\nb", "a\u{202e}b", "a\"b", "a=b", "[x]"] {
            assert!(
                matches!(check_name(bad), Err(LabelError::BadCharacter(_))),
                "{bad:?}"
            );
        }
        for name in ["prod", "PROD", " Production ", "dev", "Test"] {
            assert!(check_name(name).is_ok(), "{name}");
        }
        let labels = EnvLabels::defaults();
        assert_eq!(
            labels
                .labels()
                .iter()
                .map(|l| l.name.as_str())
                .collect::<Vec<_>>(),
            ["PROD", "DEV", "TEST"]
        );
        assert!(labels.is_production_like("prod"));
    }

    /// SESS-002: "prd" and "live" mean PROD everywhere now. A label of that name (saved before, or made now) still
    /// loads, and is production-like whatever its file says, so its plate and its guards agree.
    #[test]
    fn a_label_named_like_production_loads_and_is_production_like() {
        let text = EnvLabels::new(vec![label("QA", EnvColour::Blue, false)])
            .unwrap()
            .to_toml()
            .replace("QA", "Live");
        assert!(text.contains("production_like = false"), "{text}");
        let l = EnvLabels::from_toml(&text).expect("the file still loads");
        assert!(l.is_production_like("live"));
        let mut l = EnvLabels::default();
        l.add(label("PRD", EnvColour::Slate, false)).unwrap();
        assert!(l.is_production_like("prd"));
        l.update("prd", label("Live", EnvColour::Green, false))
            .unwrap();
        assert!(l.is_production_like("LIVE"));
        l.update("live", label("QA", EnvColour::Green, false))
            .unwrap();
        assert!(!l.is_production_like("qa"));
    }

    #[test]
    fn labels_are_unique_bounded_and_refused_whole() {
        let mut l = EnvLabels::default();
        l.add(label("QA", EnvColour::Blue, false)).unwrap();
        assert_eq!(
            l.add(label(" qa ", EnvColour::Green, true)),
            Err(LabelError::Duplicate("QA".into()))
        );
        assert!(
            EnvLabels::new(vec![
                label("DR", EnvColour::Orange, true),
                label("dr", EnvColour::Slate, false),
            ])
            .is_err()
        );
        for i in 1..MAX_LABELS {
            l.add(label(&format!("L{i}"), EnvColour::Slate, false))
                .unwrap();
        }
        assert_eq!(
            l.add(label("one more", EnvColour::Slate, false)),
            Err(LabelError::TooMany)
        );
        // Update: rename to a free name works, to a taken one doesn't.
        l.update("qa", label("QA-2", EnvColour::Violet, true))
            .unwrap();
        assert!(l.is_production_like("qa-2"));
        assert_eq!(
            l.update("QA-2", label("L1", EnvColour::Violet, true)),
            Err(LabelError::Duplicate("L1".into()))
        );
        assert!(l.remove(" QA-2"));
        assert!(!l.remove("QA-2"));
    }

    #[test]
    fn export_and_import_round_trip() {
        let l = EnvLabels::new(vec![
            label("QA", EnvColour::Blue, false),
            label("Acme DR", EnvColour::Orange, true),
            label("Zürich", EnvColour::Violet, false),
        ])
        .unwrap();
        let text = l.to_toml();
        assert_eq!(EnvLabels::from_toml(&text).unwrap(), l);
        // Through a file, atomically.
        let dir = std::env::temp_dir().join(format!("jettyterm-env-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join(crate::PROFILE_DB_FILE);
        let legacy = dir.join("environments.toml");
        assert_eq!(EnvLabels::load(&p).unwrap(), EnvLabels::defaults());
        std::fs::write(&legacy, &text).unwrap();
        assert_eq!(EnvLabels::load(&p).unwrap(), l);
        assert_eq!(std::fs::read_to_string(&legacy).unwrap(), text);
        assert!(profile_db::read(&p, ENVIRONMENTS_KEY).unwrap().is_some());
        let empty = EnvLabels::default();
        empty.save(&p, &l).unwrap();
        assert!(l.save(&p, &l).is_err());
        std::fs::write(&legacy, "invalid TOML").unwrap();
        assert_eq!(EnvLabels::load(&p).unwrap(), empty);
        l.save(&p, &empty).unwrap();
        assert_eq!(EnvLabels::load(&p).unwrap(), l);
        assert_eq!(std::fs::read_to_string(&legacy).unwrap(), "invalid TOML");
        assert!(!dir.join("environments.toml.bak").exists());
        // Merge: the same name is replaced in place, a new one appended.
        let mut mine = EnvLabels::new(vec![label("qa", EnvColour::Green, true)]).unwrap();
        assert_eq!(mine.merge(&l).unwrap(), (2, 1));
        assert_eq!(mine, l);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn invalid_profile_and_invalid_legacy_labels_never_overwrite_each_other() {
        let dir = std::env::temp_dir().join(format!("jettyterm-bad-env-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(crate::PROFILE_DB_FILE);
        let legacy = dir.join("environments.toml");
        std::fs::write(&legacy, "malformed").unwrap();
        assert!(EnvLabels::load(&path).is_err());
        assert!(!path.exists());
        std::fs::write(&legacy, EnvLabels::defaults().to_toml()).unwrap();
        let bad = br#"{"version":2}"#;
        profile_db::update::<std::io::Error>(&path, ENVIRONMENTS_KEY, |_| Ok(bad.to_vec()))
            .unwrap();
        assert!(EnvLabels::load(&path).is_err());
        assert!(
            EnvLabels::default()
                .save(&path, &EnvLabels::defaults())
                .is_err()
        );
        assert_eq!(
            profile_db::read(&path, ENVIRONMENTS_KEY).unwrap().unwrap(),
            bad
        );
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn bad_files_are_refused_whole_with_a_reason() {
        let cases = [
            ("version = 3\n", "version 3"),
            ("nonsense", "not a MyXterm labels file"),
            (
                "version = 2\n[[label]]\nname = \"QA\"\ncolour = \"pink\"\n",
                "not a MyXterm labels file",
            ),
            (
                "version = 1\n[[label]]\nname = \"QA\"\ncolour = \"blue\"\nextra = 1\n",
                "not a MyXterm labels file",
            ),
            (
                "version = 1\n[[label]]\nname = \"QA\"\ncolour = \"blue\"\n[[label]]\nname = \"qa\"\ncolour = \"slate\"\n",
                "already a label",
            ),
        ];
        for (text, why) in cases {
            let e = EnvLabels::from_toml(text).unwrap_err().to_string();
            assert!(e.contains(why), "{text:?}: {e}");
        }
        let mut many = String::from("version = 2\n");
        for i in 0..=MAX_LABELS {
            many.push_str(&format!("[[label]]\nname = \"L{i}\"\ncolour = \"blue\"\n"));
        }
        assert_eq!(EnvLabels::from_toml(&many), Err(LabelError::TooMany));
        // An empty v1 file migrates defaults; an empty v2 file records an intentional empty list.
        assert_eq!(
            EnvLabels::from_toml("version = 1\n").unwrap(),
            EnvLabels::defaults()
        );
        assert!(EnvLabels::from_toml("version = 2\n").unwrap().is_empty());
        let migrated =
            EnvLabels::from_toml("version = 1\n[[label]]\nname = \"vpn\"\ncolour = \"blue\"\n")
                .unwrap();
        assert!(migrated.get("PROD").is_some());
        assert!(migrated.get("DEV").is_some());
        assert!(migrated.get("TEST").is_some());
        assert!(migrated.get("vpn").is_some());
    }

    /// A production-like custom label gets every PROD guard: the one PROD test says so, and only while installed.
    #[test]
    fn a_production_like_label_is_prod_for_every_guard() {
        let _g = test_lock();
        // A name no other test installs (the registry is process-wide).
        let name = "Guard Test PRD";
        assert!(!crate::is_prod_env(name));
        let mut l = EnvLabels::new(vec![label(name, EnvColour::Orange, true)]).unwrap();
        l.add(label("Guard Test QA", EnvColour::Blue, false))
            .unwrap();
        install(l.clone());
        assert!(crate::is_prod_env(name));
        assert!(crate::is_prod_env(" guard test prd "));
        assert!(!crate::is_prod_env("Guard Test QA"));
        assert!(crate::is_prod_env("PROD"), "PROD keeps its safeguards");
        l.update(name, label(name, EnvColour::Orange, false))
            .unwrap();
        install(l);
        assert!(!crate::is_prod_env(name));
        // A labels file that can't be read: every non-PROD-alias tag is PROD until labels are installed again.
        install_fail_closed();
        assert!(crate::is_prod_env(name));
        assert!(crate::is_prod_env("anything"));
        assert!(crate::is_prod_env("staging") && crate::is_prod_env(" LAB "));
        assert!(!crate::is_prod_env(""));
        install(EnvLabels::defaults());
        assert!(!crate::is_prod_env("anything"));
    }
}
