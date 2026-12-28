//! Bounded directory inventories and byte-level snapshot comparison.

use regex::{RegexSet, RegexSetBuilder};
use std::{
    collections::{BTreeMap, VecDeque},
    time::Duration,
};

const MAX_DIRS: usize = 128;
const MAX_ENTRIES: usize = 8192;
const MAX_DEPTH: usize = 16;
pub const MAX_PATH_BYTES: usize = 4096;
const MAX_FILE_BYTES: u64 = 16 * 1024 * 1024;
const MAX_TOTAL_BYTES: u64 = 128 * 1024 * 1024;
pub const SCAN_TIME: Duration = Duration::from_secs(30);
pub const CHUNK: usize = 32 * 1024;

#[derive(Clone, Debug)]
pub struct FolderScanOptions {
    rules: Vec<String>,
    matcher: RegexSet,
}

impl FolderScanOptions {
    /// Case-sensitive comma- or newline-separated ignore globs. Whitespace around each rule
    /// and empty rules are ignored. A rule without a slash matches a whole basename at any
    /// depth. A rule with a slash matches the whole path relative to the selected folder.
    /// `*` and `?` match within one component, `**` can cross separators, and `**/` at the
    /// start of a component allows zero or more components. Other characters are literal.
    /// Matching a directory prunes its subtree. At most 32 patterns, 256 bytes each and 4096
    /// input bytes. Use the same options for both sides of a comparison.
    pub fn new(ignore: &str) -> Result<Self, String> {
        if ignore.len() > 4096 {
            return Err("Folder ignore rules exceed 4096 bytes.".into());
        }
        let rules = ignore
            .split([',', '\n'])
            .map(str::trim)
            .filter(|rule| !rule.is_empty())
            .collect::<Vec<_>>();
        if rules.len() > 32
            || rules.iter().any(|rule| {
                rule.len() > 256
                    || rule.contains(['\0', '\r', '\\'])
                    || rule.split('/').any(|p| matches!(p, "" | "." | ".."))
            })
        {
            return Err(
                "Invalid folder ignore rules. Use up to 32 relative globs of 256 bytes.".into(),
            );
        }
        let mut rules: Vec<String> = rules.into_iter().map(str::to_owned).collect();
        rules.sort_unstable();
        rules.dedup();
        let matcher = RegexSetBuilder::new(rules.iter().map(|rule| glob(rule)))
            .size_limit(512 * 1024)
            .dfa_size_limit(512 * 1024)
            .build()
            .map_err(|_| "Folder ignore rules are too complex.".to_owned())?;
        Ok(Self { rules, matcher })
    }

    fn ignores(&self, name: &str, path: &str) -> bool {
        self.matcher.is_match(path) || (path != name && self.matcher.is_match(name))
    }
}

fn glob(rule: &str) -> String {
    let mut pattern = String::from(r"\A(?s:");
    let mut chars = rule.chars().peekable();
    let path_rule = rule.contains('/');
    let mut at_start = true;
    while let Some(ch) = chars.next() {
        match ch {
            '*' if chars.peek() == Some(&'*') => {
                chars.next();
                if at_start && chars.peek() == Some(&'/') {
                    chars.next();
                    pattern.push_str("(?:[^/]+/)*");
                    continue;
                }
                // Basename patterns are also evaluated against the relative path. Keep them
                // within one component, even when they spell two adjacent stars.
                pattern.push_str(if path_rule { ".*" } else { "[^/]*" });
            }
            '*' => pattern.push_str("[^/]*"),
            '?' => pattern.push_str("[^/]"),
            literal => pattern.push_str(&regex::escape(literal.encode_utf8(&mut [0; 4]))),
        }
        at_start = ch == '/';
    }
    pattern.push_str(r")\z");
    pattern
}

/// An inventory of one selected folder. Paths are case-sensitive UTF-8 with slash separators.
/// This is a best-effort observation of a live tree. It does not freeze the filesystem.
#[derive(Debug)]
pub struct FolderSnapshot {
    options: FolderScanOptions,
    pub entries: BTreeMap<String, Entry>,
    pub traversal_incomplete: bool,
}

#[derive(Debug, PartialEq, Eq)]
pub struct FolderComparison {
    pub rows: Vec<FolderDifference>,
    pub incomplete: bool,
}

#[derive(Debug, PartialEq, Eq)]
pub struct FolderDifference {
    pub path: String,
    pub kind: FolderDifferenceKind,
    /// Both entries are verified regular files with different contents.
    pub regular_file_pair: bool,
    /// Side where a verified regular file can be created under an existing directory.
    pub missing_file_target: Option<usize>,
    /// Only verified ordinary files in content differences or one-sided rows qualify for deletion.
    pub deletable: [bool; 2],
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FolderDifferenceKind {
    LeftOnly,
    RightOnly,
    Content,
    Type,
    Unverified,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Directory,
    File,
    Link,
    Fifo,
    Socket,
    Character,
    Block,
    Unknown,
}

#[derive(Debug)]
pub struct Entry {
    pub kind: Kind,
    pub digest: Option<[u8; 32]>,
}

impl Entry {
    pub fn new(kind: Kind) -> Self {
        Self { kind, digest: None }
    }

    fn verified(&self) -> bool {
        self.kind == Kind::Directory || self.digest.is_some()
    }
}

/// Compare path, type and verified contents, sorted by relative path. Absence is only reported
/// when the missing side finished traversing and used the same ignore options. A failed content
/// read does not invalidate directory coverage. No metadata-only match counts as equal.
pub fn compare_folders(left: FolderSnapshot, right: FolderSnapshot) -> FolderComparison {
    use FolderDifferenceKind::*;
    let same_rules = left.options.rules == right.options.rules;
    let mut incomplete = !same_rules || left.traversal_incomplete || right.traversal_incomplete;
    let mut rows = Vec::new();
    let mut left_entries = left.entries.iter().peekable();
    let mut right_entries = right.entries.iter().peekable();
    loop {
        let (path, kind, regular_file_pair) = match (left_entries.peek(), right_entries.peek()) {
            (Some((a, _)), Some((b, _))) if a == b => {
                let (path, a) = left_entries.next().unwrap();
                let (_, b) = right_entries.next().unwrap();
                incomplete |= !a.verified() || !b.verified();
                let kind = if a.kind == Kind::Unknown || b.kind == Kind::Unknown {
                    Unverified
                } else if a.kind != b.kind {
                    Type
                } else if let (Some(a), Some(b)) = (a.digest, b.digest) {
                    if a == b {
                        continue;
                    }
                    Content
                } else if a.kind == Kind::Directory {
                    continue;
                } else {
                    Unverified
                };
                let regular_file_pair = kind == Content && a.kind == Kind::File;
                (path, kind, regular_file_pair)
            }
            (Some((a, _)), Some((b, _))) if b < a => {
                let (path, entry) = right_entries.next().unwrap();
                incomplete |= !entry.verified();
                (
                    path,
                    if left.traversal_incomplete || !same_rules || entry.kind == Kind::Unknown {
                        Unverified
                    } else {
                        RightOnly
                    },
                    false,
                )
            }
            (Some(_), _) => {
                let (path, entry) = left_entries.next().unwrap();
                incomplete |= !entry.verified();
                (
                    path,
                    if right.traversal_incomplete || !same_rules || entry.kind == Kind::Unknown {
                        Unverified
                    } else {
                        LeftOnly
                    },
                    false,
                )
            }
            (None, Some(_)) => {
                let (path, entry) = right_entries.next().unwrap();
                incomplete |= !entry.verified();
                (
                    path,
                    if left.traversal_incomplete || !same_rules || entry.kind == Kind::Unknown {
                        Unverified
                    } else {
                        RightOnly
                    },
                    false,
                )
            }
            (None, None) => break,
        };
        let missing_file_target = match kind {
            LeftOnly => missing_file_target(path, &left, &right).then_some(1),
            RightOnly => missing_file_target(path, &right, &left).then_some(0),
            _ => None,
        };
        rows.push(FolderDifference {
            path: path.clone(),
            kind,
            regular_file_pair,
            missing_file_target,
            deletable: match kind {
                Content => [regular_file_pair; 2],
                LeftOnly => [verified_file(path, &left), false],
                RightOnly => [false, verified_file(path, &right)],
                _ => [false; 2],
            },
        });
    }
    FolderComparison { rows, incomplete }
}

fn verified_file(path: &str, snapshot: &FolderSnapshot) -> bool {
    snapshot
        .entries
        .get(path)
        .is_some_and(|entry| entry.kind == Kind::File && entry.digest.is_some())
}

fn missing_file_target(path: &str, from: &FolderSnapshot, to: &FolderSnapshot) -> bool {
    verified_file(path, from)
        && path.rsplit_once('/').is_none_or(|(parent, _)| {
            to.entries
                .get(parent)
                .is_some_and(|entry| entry.kind == Kind::Directory)
        })
}

pub struct Scan {
    pub snapshot: FolderSnapshot,
    pub pending: VecDeque<(String, usize)>,
    directories: usize,
    seen: usize,
    pub remaining: u64,
}

impl Scan {
    pub fn new(options: FolderScanOptions) -> Self {
        Self {
            snapshot: FolderSnapshot {
                options,
                entries: BTreeMap::new(),
                traversal_incomplete: false,
            },
            pending: VecDeque::from([(String::new(), 0)]),
            directories: 1,
            seen: 0,
            remaining: MAX_TOTAL_BYTES,
        }
    }

    pub fn incomplete(&mut self) {
        self.snapshot.traversal_incomplete = true;
    }

    pub fn count(&mut self) -> bool {
        if self.seen == MAX_ENTRIES {
            self.incomplete();
            return false;
        }
        self.seen += 1;
        true
    }

    pub fn path(&mut self, dir: &str, name: &str) -> Option<String> {
        if name.is_empty() || matches!(name, "." | "..") || name.contains(['/', '\\', '\0']) {
            self.incomplete();
            return None;
        }
        let path = if dir.is_empty() {
            name.to_owned()
        } else {
            format!("{dir}/{name}")
        };
        if path.len() > MAX_PATH_BYTES {
            self.incomplete();
            return None;
        }
        (!self.snapshot.options.ignores(name, &path)).then_some(path)
    }

    pub fn record(&mut self, path: String, entry: Entry, depth: usize) {
        if entry.kind == Kind::Directory && depth < MAX_DEPTH && self.directories < MAX_DIRS {
            self.pending.push_back((path.clone(), depth + 1));
            self.directories += 1;
        } else if matches!(entry.kind, Kind::Directory | Kind::Unknown) {
            self.incomplete();
        }
        self.snapshot.entries.insert(path, entry);
    }

    pub fn can_read(&self, size: u64) -> bool {
        size <= MAX_FILE_BYTES && size <= self.remaining
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ignore_rules_match_whole_names_and_relative_paths() {
        let mut scan =
            Scan::new(FolderScanOptions::new(" *.log, nested/**/vendor\n.cache ").unwrap());
        for (parent, child) in [
            ("", ".cache"),
            ("a", ".cache"),
            ("a", "notes.log"),
            ("nested", "vendor"),
            ("nested/deep", "vendor"),
        ] {
            assert_eq!(scan.path(parent, child), None);
        }
        assert_eq!(scan.path("any", "vendor"), Some("any/vendor".into()));
        assert_eq!(scan.path("any", "NOTES.LOG"), Some("any/NOTES.LOG".into()));
        assert!(FolderScanOptions::new("../outside").is_err());
    }

    #[test]
    fn incomplete_coverage_never_reports_definite_absence() {
        let mut left = Scan::new(FolderScanOptions::new("a,b,a").unwrap());
        let mut right = Scan::new(FolderScanOptions::new("b\na").unwrap());
        left.record(
            "only-left".into(),
            Entry {
                kind: Kind::File,
                digest: Some([1; 32]),
            },
            0,
        );
        right.incomplete();
        let result = compare_folders(left.snapshot, right.snapshot);
        assert!(result.incomplete);
        assert_eq!(result.rows[0].kind, FolderDifferenceKind::Unverified);
    }
}
