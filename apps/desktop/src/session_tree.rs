//! The Sessions tree's index (SESSION_TREE_R1 §0 F1/F3, §4 #2): folders and sessions in tree order, built
//! once per store change, never per frame. Rows refer to entries by index (no `Entry` clone per row), folders carry
//! recursive counts, and each entry's lower-cased search text is computed here once, so a filter keystroke is a
//! scan of precomputed strings.
//!
//! Order (R1 §1.2): folders first, then sessions, at every level; case-insensitive natural order (`sw-2` before
//! `sw-10`). Collapse state lives in app settings, keyed by folder path.
//!
//! Pure data: no GPUI, so the 10k-session benchmark (`benchmarks/tree-index`) compiles this file as is.

use jettyterm_sessions::Entry;
use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};

/// Case-insensitive natural order: digit runs compare by value, so `sw-2` < `sw-10` and `rack-02` == `rack-2`
/// by number (then by text, so the order is total and stable).
pub fn natural_cmp(a: &str, b: &str) -> Ordering {
    let (mut x, mut y) = (a.chars().peekable(), b.chars().peekable());
    loop {
        match (x.peek().copied(), y.peek().copied()) {
            (None, None) => return a.cmp(b),
            (None, Some(_)) => return Ordering::Less,
            (Some(_), None) => return Ordering::Greater,
            (Some(c), Some(d)) if c.is_ascii_digit() && d.is_ascii_digit() => {
                let mut na = String::new();
                while let Some(c) = x.peek().copied().filter(char::is_ascii_digit) {
                    na.push(c);
                    x.next();
                }
                let mut nb = String::new();
                while let Some(d) = y.peek().copied().filter(char::is_ascii_digit) {
                    nb.push(d);
                    y.next();
                }
                let (ta, tb) = (na.trim_start_matches('0'), nb.trim_start_matches('0'));
                let o = ta.len().cmp(&tb.len()).then_with(|| ta.cmp(tb));
                if o != Ordering::Equal {
                    return o;
                }
            }
            (Some(c), Some(d)) => {
                let o = c.to_lowercase().cmp(d.to_lowercase());
                if o != Ordering::Equal {
                    return o;
                }
                x.next();
                y.next();
            }
        }
    }
}

/// The lower-cased text the filter searches (same fields as `Entry::matches`).
pub fn haystack(e: &Entry) -> String {
    format!(
        "{} {} {} {} {} {}",
        e.name,
        e.host,
        e.serial.port,
        e.user.as_deref().unwrap_or(""),
        e.folder.join("/"),
        e.tag_names().join(" ")
    )
    .to_lowercase()
}

fn is_prod(e: &Entry) -> bool {
    e.is_prod()
}

/// One folder of the saved sessions.
#[derive(Debug, Clone)]
pub struct Folder {
    pub path: Vec<String>,
    pub parent: Option<u32>,
    /// Child folders, natural order.
    pub folders: Vec<u32>,
    /// Sessions directly inside (indices into the store's entries), natural order by name.
    pub sessions: Vec<u32>,
    /// Sessions inside, sub-folders included.
    pub total: u32,
    /// PROD sessions inside, sub-folders included.
    pub prod: u32,
    /// Sub-folders inside, recursively.
    pub subfolders: u32,
}

impl Folder {
    pub fn name(&self) -> &str {
        self.path.last().map(String::as_str).unwrap_or_default()
    }
}

/// The tree of saved sessions.
#[derive(Debug, Default)]
pub struct Index {
    pub folders: Vec<Folder>,
    pub by_path: HashMap<Vec<String>, u32>,
    pub root_folders: Vec<u32>,
    pub root_sessions: Vec<u32>,
    /// Favorites (indices into entries), natural order.
    pub favorites: Vec<u32>,
    hay: Vec<String>,
}

// A single reserved component keeps sidebar sections separate from persisted folder paths.
pub const ALL: &str = "\0all";
pub const UNTAGGED: &str = "\0untagged";
const TAG: &str = "\0tag:";

pub fn section_tag(path: &[String]) -> Option<&str> {
    path.first()?.strip_prefix(TAG)
}

impl Index {
    fn sort_sessions(&mut self, entries: &[Entry]) {
        let by_name = |list: &mut [u32]| {
            list.sort_by(|a, b| {
                let (a, b) = (&entries[*a as usize], &entries[*b as usize]);
                match (a.manual_order, b.manual_order) {
                    (Some(a_order), Some(b_order)) => a_order.cmp(&b_order),
                    (Some(_), None) => std::cmp::Ordering::Less,
                    (None, Some(_)) => std::cmp::Ordering::Greater,
                    (None, None) => natural_cmp(&a.name, &b.name),
                }
            })
        };
        by_name(&mut self.root_sessions);
        by_name(&mut self.favorites);
        for f in &mut self.folders {
            by_name(&mut f.sessions);
        }
    }

    pub fn tags(entries: &[Entry], names: Vec<String>) -> Self {
        let mut ix = Self {
            hay: entries.iter().map(haystack).collect(),
            ..Self::default()
        };
        let all = ix.ensure(&[ALL.into()]);
        let mut tags = HashMap::new();
        let mut ensure_tag = |ix: &mut Self, name: String| {
            *tags
                .entry(name.to_lowercase())
                .or_insert_with(|| ix.ensure(&[format!("{TAG}{name}")]))
        };
        for name in names {
            ensure_tag(&mut ix, name);
        }
        let mut untagged = Vec::new();
        for (i, e) in entries.iter().enumerate() {
            ix.folders[all as usize].sessions.push(i as u32);
            let labels = e.tag_names();
            if labels.is_empty() {
                untagged.push(i as u32);
            }
            for name in labels {
                let f = ensure_tag(&mut ix, name);
                ix.folders[f as usize].sessions.push(i as u32);
            }
        }
        let default_folder = ix.ensure(&[UNTAGGED.into()]);
        ix.folders[default_folder as usize].sessions = untagged;
        ix.root_folders[1..].sort_by(|a, b| match (*a == default_folder, *b == default_folder) {
            (true, false) => std::cmp::Ordering::Less,
            (false, true) => std::cmp::Ordering::Greater,
            _ => natural_cmp(
                ix.folders[*a as usize].name(),
                ix.folders[*b as usize].name(),
            ),
        });
        ix.sort_sessions(entries);
        for f in &mut ix.folders {
            f.total = f.sessions.len() as u32;
            f.prod = f
                .sessions
                .iter()
                .filter(|i| is_prod(&entries[**i as usize]))
                .count() as u32;
        }
        ix
    }

    pub fn tag_rows(&self, o: &ViewOpts<'_>) -> Vec<Row> {
        let mut out = Vec::new();
        if o.local {
            out.push(Row::Local);
        }
        let query = words(o.filter);
        let matches: Vec<_> = self.hay.iter().map(|h| hit(h, &query)).collect();
        for &folder in &self.root_folders {
            let f = &self.folders[folder as usize];
            if f.path.as_slice() == [ALL] {
                continue;
            }
            let visible = f.sessions.iter().copied().filter(|i| matches[*i as usize]);
            let count = if query.is_empty() {
                f.total
            } else {
                visible.clone().count() as u32
            };
            if count == 0
                && !query.is_empty()
                && !section_tag(&f.path).is_some_and(|t| hit(&t.to_lowercase(), &query))
            {
                continue;
            }
            let expanded = !query.is_empty() || !o.collapsed.contains(&f.path);
            out.push(Row::Folder {
                folder,
                depth: 0,
                expanded,
                count,
            });
            if expanded {
                out.extend(visible.map(|entry| Row::Session { entry, depth: 1 }));
            }
        }
        out
    }
}

impl Index {
    /// `folders` is the store's folder set (explicit records ∪ every prefix of every entry's path).
    pub fn build(entries: &[Entry], folders: &[Vec<String>]) -> Index {
        let mut ix = Index {
            hay: entries.iter().map(haystack).collect(),
            ..Index::default()
        };
        // `folders` is sorted, so a parent always comes before its children.
        for p in folders {
            ix.ensure(p);
        }
        for (i, e) in entries.iter().enumerate() {
            let slot = if e.folder.is_empty() {
                None
            } else {
                Some(ix.ensure(&e.folder))
            };
            match slot {
                None => ix.root_sessions.push(i as u32),
                Some(f) => ix.folders[f as usize].sessions.push(i as u32),
            }
            if e.favorite {
                ix.favorites.push(i as u32);
            }
        }
        ix.sort_sessions(entries);
        // Child lists are taken out while they are sorted by the (immutable) folder names, then put back.
        let mut roots = std::mem::take(&mut ix.root_folders);
        let mut children: Vec<Vec<u32>> = ix
            .folders
            .iter_mut()
            .map(|f| std::mem::take(&mut f.folders))
            .collect();
        let all = &ix.folders;
        let folder_order = |list: &mut Vec<u32>| {
            list.sort_by(|a, b| natural_cmp(all[*a as usize].name(), all[*b as usize].name()))
        };
        folder_order(&mut roots);
        children.iter_mut().for_each(folder_order);
        ix.root_folders = roots;
        for (f, c) in ix.folders.iter_mut().zip(children) {
            f.folders = c;
        }
        // Recursive counts, children before parents (a child's index is always greater than its parent's).
        for i in (0..ix.folders.len()).rev() {
            let direct = ix.folders[i].sessions.len() as u32;
            let prod = ix.folders[i]
                .sessions
                .iter()
                .filter(|s| is_prod(&entries[**s as usize]))
                .count() as u32;
            ix.folders[i].total += direct;
            ix.folders[i].prod += prod;
            if let Some(p) = ix.folders[i].parent {
                let (t, pr, sf) = (
                    ix.folders[i].total,
                    ix.folders[i].prod,
                    ix.folders[i].subfolders,
                );
                let parent = &mut ix.folders[p as usize];
                parent.total += t;
                parent.prod += pr;
                parent.subfolders += sf + 1;
            }
        }
        ix
    }

    /// The folder node for `path`, created (with its ancestors) when missing.
    fn ensure(&mut self, path: &[String]) -> u32 {
        if let Some(i) = self.by_path.get(path) {
            return *i;
        }
        let parent = (path.len() > 1).then(|| self.ensure(&path[..path.len() - 1]));
        let i = self.folders.len() as u32;
        self.folders.push(Folder {
            path: path.to_vec(),
            parent,
            folders: Vec::new(),
            sessions: Vec::new(),
            total: 0,
            prod: 0,
            subfolders: 0,
        });
        match parent {
            Some(p) => self.folders[p as usize].folders.push(i),
            None => self.root_folders.push(i),
        }
        self.by_path.insert(path.to_vec(), i);
        i
    }

    pub fn folder(&self, path: &[String]) -> Option<&Folder> {
        self.by_path.get(path).map(|i| &self.folders[*i as usize])
    }

    pub fn saved_count(&self) -> usize {
        self.hay.len()
    }
}

/// The "N prod" a folder row shows (ENV_COLOUR_R1 §2.5): collapsing must not hide production, so a
/// collapsed folder holding PROD sessions (recursively) reports how many; an expanded one reports nothing (its PROD
/// rows are visible). Read from the index's recursive count, never computed per frame. There is no environment
/// roll-up: a folder never shows a derived plate.
pub fn collapsed_prod(folder: &Folder, expanded: bool) -> Option<u32> {
    (!expanded && folder.prod > 0).then_some(folder.prod)
}

/// Which group a header row starts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Group {
    Local,
    Favorites,
    Saved,
}

/// One visible row. Entries are referred to by index into the store's entries.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Row {
    Group(Group, u32),
    Local,
    Folder {
        folder: u32,
        depth: u16,
        expanded: bool,
        /// Sessions shown under it: all of them, or the matches while filtering.
        count: u32,
    },
    Session {
        entry: u32,
        depth: u16,
    },
    Favorite {
        entry: u32,
    },
    /// The inline "new folder" edit row (R1 §1.3).
    NewFolder {
        depth: u16,
    },
}

/// What a row is, by identity (survives rebuilds; the cursor and the selection hold these).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Key {
    Local,
    Session(String),
    /// The same session's copy in the Favorites group (a separate row for the cursor).
    Favorite(String),
    Folder(Vec<String>),
}

/// Inputs of the visible-row list besides the index.
pub struct ViewOpts<'a> {
    pub filter: &'a str,
    pub collapsed: &'a HashSet<Vec<String>>,
    /// The Local group matches the filter.
    pub local: bool,
    /// Where an inline "new folder" row goes (the parent path; empty = top level).
    pub new_folder_in: Option<&'a [String]>,
}

fn words(filter: &str) -> Vec<String> {
    filter
        .trim()
        .to_lowercase()
        .split_whitespace()
        .map(str::to_string)
        .collect()
}

fn hit(hay: &str, words: &[String]) -> bool {
    words.iter().all(|w| hay.contains(w.as_str()))
}

/// The visible rows: Local, Favorites and Saved (the folder tree).
///
/// While filtering, matching sessions show under their ancestor folders, every folder on the way is expanded for
/// the duration of the filter (the saved collapse state is untouched), and folders without a match are hidden.
pub fn rows(ix: &Index, o: &ViewOpts<'_>) -> Vec<Row> {
    let w = words(o.filter);
    let filtering = !w.is_empty();
    let mut out = Vec::with_capacity(ix.hay.len() + ix.folders.len() + 8);
    if o.local {
        out.push(Row::Group(Group::Local, 0));
        out.push(Row::Local);
    }
    let matched: Vec<bool> = if filtering {
        ix.hay.iter().map(|h| hit(h, &w)).collect()
    } else {
        Vec::new()
    };
    let is_hit = |e: u32| !filtering || matched[e as usize];
    let favs: Vec<u32> = ix
        .favorites
        .iter()
        .copied()
        .filter(|e| is_hit(*e))
        .collect();
    if !favs.is_empty() {
        out.push(Row::Group(Group::Favorites, favs.len() as u32));
        out.extend(favs.into_iter().map(|entry| Row::Favorite { entry }));
    }
    // Matches per folder, recursive (children have higher indices than their parents).
    let shown: Vec<u32> = if filtering {
        let mut n: Vec<u32> = ix
            .folders
            .iter()
            .map(|f| f.sessions.iter().filter(|e| matched[**e as usize]).count() as u32)
            .collect();
        for i in (0..ix.folders.len()).rev() {
            if let Some(p) = ix.folders[i].parent {
                n[p as usize] += n[i];
            }
        }
        n
    } else {
        ix.folders.iter().map(|f| f.total).collect()
    };
    let root_hits = ix.root_sessions.iter().filter(|e| is_hit(**e)).count() as u32
        + ix.root_folders
            .iter()
            .map(|f| shown[*f as usize])
            .sum::<u32>();
    if root_hits > 0 || !filtering {
        out.push(Row::Group(Group::Saved, root_hits));
        if o.new_folder_in.is_some_and(<[String]>::is_empty) {
            out.push(Row::NewFolder { depth: 0 });
        }
        // Folders first, then sessions, at every level: emit a folder, its subtree, then the next folder; the
        // level's sessions follow its last folder. An explicit stack keeps deep trees off the call stack.
        enum Step {
            Folder(u32, u16),
            Sessions(Option<u32>, u16),
        }
        let mut steps: Vec<Step> = vec![Step::Sessions(None, 0)];
        for f in ix.root_folders.iter().rev() {
            steps.push(Step::Folder(*f, 0));
        }
        while let Some(step) = steps.pop() {
            match step {
                Step::Folder(f, depth) => {
                    if filtering && shown[f as usize] == 0 {
                        continue;
                    }
                    let node = &ix.folders[f as usize];
                    let editing_here = o.new_folder_in == Some(node.path.as_slice());
                    let expanded = filtering || editing_here || !o.collapsed.contains(&node.path);
                    out.push(Row::Folder {
                        folder: f,
                        depth,
                        expanded,
                        count: shown[f as usize],
                    });
                    if editing_here {
                        out.push(Row::NewFolder { depth: depth + 1 });
                    }
                    if expanded {
                        steps.push(Step::Sessions(Some(f), depth + 1));
                        for c in node.folders.iter().rev() {
                            steps.push(Step::Folder(*c, depth + 1));
                        }
                    }
                }
                Step::Sessions(of, depth) => {
                    let list = match of {
                        None => &ix.root_sessions,
                        Some(f) => &ix.folders[f as usize].sessions,
                    };
                    out.extend(
                        list.iter()
                            .copied()
                            .filter(|e| is_hit(*e))
                            .map(|entry| Row::Session { entry, depth }),
                    );
                }
            }
        }
    }
    out
}

/// The identity of a row (`None` for headers and the edit row).
pub fn key_of(row: &Row, ix: &Index, entries: &[Entry]) -> Option<Key> {
    Some(match *row {
        Row::Local => Key::Local,
        Row::Folder { folder, .. } => Key::Folder(ix.folders[folder as usize].path.clone()),
        Row::Session { entry, .. } => Key::Session(entries.get(entry as usize)?.id.clone()),
        Row::Favorite { entry } => Key::Favorite(entries.get(entry as usize)?.id.clone()),
        Row::Group(..) | Row::NewFolder { .. } => return None,
    })
}

/// Whether `row` is the row `key` names, without allocating.
pub fn row_is(row: &Row, key: &Key, ix: &Index, entries: &[Entry]) -> bool {
    fn id_at(list: &[Entry], i: u32) -> Option<&str> {
        list.get(i as usize).map(|e| e.id.as_str())
    }
    match (row, key) {
        (Row::Local, Key::Local) => true,
        (Row::Folder { folder, .. }, Key::Folder(p)) => ix.folders[*folder as usize].path == *p,
        (Row::Session { entry, .. }, Key::Session(id)) => {
            id_at(entries, *entry) == Some(id.as_str())
        }
        (Row::Favorite { entry }, Key::Favorite(id)) => id_at(entries, *entry) == Some(id.as_str()),
        _ => false,
    }
}

/// Whether the row can hold the keyboard cursor (headers and the edit row can't).
pub fn selectable(row: &Row) -> bool {
    !matches!(row, Row::Group(..) | Row::NewFolder { .. })
}

/// The depth of a row inside the Saved tree (`None` outside it).
pub fn tree_depth(row: &Row) -> Option<u16> {
    match row {
        Row::Folder { depth, .. } | Row::Session { depth, .. } => Some(*depth),
        _ => None,
    }
}

/// The index of the folder row that contains row `i` (Left on a session or a collapsed folder).
pub fn parent_row(rows: &[Row], i: usize) -> Option<usize> {
    let depth = tree_depth(rows.get(i)?)?;
    if depth == 0 {
        return None;
    }
    (0..i)
        .rev()
        .take_while(|j| tree_depth(&rows[*j]).is_some())
        .find(|j| matches!(rows[*j], Row::Folder { depth: d, .. } if d + 1 == depth))
}

/// (session id, its folder) pairs and top-most folders: what a selection moves or deletes.
pub type Payload = (Vec<(String, Vec<String>)>, Vec<Vec<String>>);

/// Removes descendants of selected folders from a selection, so every item moves once (R1 §2.1).
/// `sessions` are (id, folder) pairs.
pub fn normalize(sessions: Vec<(String, Vec<String>)>, mut folders: Vec<Vec<String>>) -> Payload {
    folders.sort();
    folders.dedup();
    let tops: Vec<Vec<String>> = folders
        .iter()
        .filter(|f| {
            !folders
                .iter()
                .any(|g| g.len() < f.len() && f.starts_with(g))
        })
        .cloned()
        .collect();
    // A set for the duplicate check: Cmd+A on 10,000 rows must stay linear.
    let mut seen: HashSet<String> = HashSet::new();
    let mut out = Vec::new();
    for (id, folder) in sessions {
        if !tops.iter().any(|t| folder.starts_with(t)) && seen.insert(id.clone()) {
            out.push((id, folder));
        }
    }
    (out, tops)
}

/// Rewrites stored folder paths (the collapse set) after a rename, move or ungroup: `map` returns the new path, or
/// `None` to drop it.
pub fn rekey(set: &mut HashSet<Vec<String>>, map: impl Fn(&[String]) -> Option<Vec<String>>) {
    *set = set.drain().filter_map(|p| map(&p)).collect();
}

/// `p` with the prefix `from` replaced by `to` (unchanged when `p` is not under `from`).
pub fn rebase(p: &[String], from: &[String], to: &[String]) -> Vec<String> {
    if p.starts_with(from) {
        to.iter()
            .cloned()
            .chain(p[from.len()..].iter().cloned())
            .collect()
    } else {
        p.to_vec()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn path(p: &[&str]) -> Vec<String> {
        p.iter().map(|s| s.to_string()).collect()
    }

    fn e(name: &str, folder: &[&str]) -> Entry {
        let mut e = jettyterm_sessions::entry(name, "192.0.2.1", None, None);
        e.id = format!("id-{name}");
        e.folder = path(folder);
        e
    }

    #[test]
    fn tags_include_empty_definitions_and_filter_without_changing_collapse() {
        let mut host = e("router", &[]);
        host.tags = vec!["Blue".into(), "West".into()];
        let ix = Index::tags(
            &[host, e("plain", &[])],
            vec!["blue".into(), "Empty".into()],
        );
        assert_eq!(
            ix.root_folders
                .iter()
                .map(|i| ix.folders[*i as usize].total)
                .collect::<Vec<_>>(),
            [2, 1, 1, 0]
        );
        let collapsed = HashSet::from([vec![ALL.into()]]);
        let rows = |filter: &str| {
            ix.tag_rows(&ViewOpts {
                filter,
                collapsed: &collapsed,
                local: false,
                new_folder_in: None,
            })
        };
        assert_eq!(rows("Empty").len(), 1);
        assert_eq!(rows("router blue").len(), 2);
        assert_eq!(rows("").len(), 5);
        assert!(!rows("").iter().any(|row| matches!(
            row,
            Row::Folder { folder, .. } if ix.folders[*folder as usize].path.as_slice() == [ALL]
        )));
    }

    fn folders_of(entries: &[Entry], extra: &[Vec<String>]) -> Vec<Vec<String>> {
        let mut out: Vec<Vec<String>> = extra.to_vec();
        for e in entries {
            for n in 1..=e.folder.len() {
                out.push(e.folder[..n].to_vec());
            }
        }
        out.sort();
        out.dedup();
        out
    }

    fn view(ix: &Index, filter: &str, collapsed: &HashSet<Vec<String>>) -> Vec<Row> {
        rows(
            ix,
            &ViewOpts {
                filter,
                collapsed,
                local: false,
                new_folder_in: None,
            },
        )
    }

    /// The rows as text: "  Firewalls/" for folders, "  fw1" for sessions (two spaces per level).
    fn render(ix: &Index, entries: &[Entry], rows: &[Row]) -> Vec<String> {
        rows.iter()
            .filter_map(|r| match r {
                Row::Folder { folder, depth, .. } => Some(format!(
                    "{}{}/",
                    "  ".repeat(*depth as usize),
                    ix.folders[*folder as usize].name()
                )),
                Row::Session { entry, depth } => Some(format!(
                    "{}{}",
                    "  ".repeat(*depth as usize),
                    entries[*entry as usize].name
                )),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn same_named_sub_folders_each_get_their_own_row() {
        // SESSION_TREE_R1 F1: `A/Firewalls` then `B/Firewalls` lost the second Firewalls row.
        let entries = vec![
            e("fw-a", &["A", "Firewalls"]),
            e("fw-b", &["B", "Firewalls"]),
        ];
        let ix = Index::build(&entries, &folders_of(&entries, &[]));
        let r = view(&ix, "", &HashSet::new());
        assert_eq!(
            render(&ix, &entries, &r),
            [
                "A/",
                "  Firewalls/",
                "    fw-a",
                "B/",
                "  Firewalls/",
                "    fw-b"
            ]
        );
    }

    #[test]
    fn folders_come_first_in_natural_order_with_recursive_counts() {
        let entries = vec![
            e("sw-10", &["DC"]),
            e("sw-2", &["DC"]),
            e("top", &[]),
            e("fw1", &["DC", "Fw"]),
            e("Alpha", &[]),
        ];
        let ix = Index::build(&entries, &folders_of(&entries, &[path(&["DC", "Empty"])]));
        let r = view(&ix, "", &HashSet::new());
        assert_eq!(
            render(&ix, &entries, &r),
            [
                "DC/", "  Empty/", "  Fw/", "    fw1", "  sw-2", "  sw-10", "Alpha", "top"
            ]
        );
        let dc = ix.folder(&path(&["DC"])).expect("DC");
        assert_eq!((dc.total, dc.subfolders), (3, 2));
        assert_eq!(ix.folder(&path(&["DC", "Empty"])).expect("empty").total, 0);
    }

    #[test]
    fn sessions_in_a_folder_follow_manual_order() {
        let mut first = e("Alpha", &["DC"]);
        first.manual_order = Some(1);
        let mut second = e("Beta", &["DC"]);
        second.manual_order = Some(0);
        let entries = vec![first, second];
        let ix = Index::build(&entries, &folders_of(&entries, &[]));

        assert_eq!(
            render(&ix, &entries, &view(&ix, "", &HashSet::new())),
            ["DC/", "  Beta", "  Alpha"]
        );
    }

    #[test]
    fn natural_order_compares_numbers_by_value_and_ignores_case() {
        let mut v = vec![
            "sw-10", "SW-2", "sw-1", "rack-02a", "rack-2", "Rack-11", "b", "A",
        ];
        v.sort_by(|a, b| natural_cmp(a, b));
        assert_eq!(
            v,
            [
                "A", "b", "rack-2", "rack-02a", "Rack-11", "sw-1", "SW-2", "sw-10"
            ]
        );
        assert_eq!(natural_cmp("x", "x"), Ordering::Equal);
    }

    #[test]
    fn collapsed_folders_hide_their_subtree_but_filtering_shows_matches_inside() {
        let entries = vec![
            e("fw1", &["DC", "Fw"]),
            e("sw1", &["DC"]),
            e("lab1", &["Lab"]),
        ];
        let ix = Index::build(&entries, &folders_of(&entries, &[]));
        let collapsed: HashSet<Vec<String>> = [path(&["DC"])].into_iter().collect();
        assert_eq!(
            render(&ix, &entries, &view(&ix, "", &collapsed)),
            ["DC/", "Lab/", "  lab1"]
        );
        assert_eq!(
            render(&ix, &entries, &view(&ix, "fw", &collapsed)),
            ["DC/", "  Fw/", "    fw1"],
            "a match inside a collapsed folder is shown; folders without one are hidden"
        );
        let r = view(&ix, "fw", &collapsed);
        assert!(matches!(r[0], Row::Group(Group::Saved, 1)));
    }

    #[test]
    fn the_new_folder_row_sits_under_its_parent_and_expands_it() {
        let entries = vec![e("sw1", &["DC"])];
        let ix = Index::build(&entries, &folders_of(&entries, &[]));
        let collapsed: HashSet<Vec<String>> = [path(&["DC"])].into_iter().collect();
        let dc = path(&["DC"]);
        let r = rows(
            &ix,
            &ViewOpts {
                filter: "",
                collapsed: &collapsed,
                local: false,
                new_folder_in: Some(&dc),
            },
        );
        assert!(matches!(r[1], Row::Folder { expanded: true, .. }));
        assert_eq!(r[2], Row::NewFolder { depth: 1 });
    }

    #[test]
    fn parent_row_and_keys_follow_the_tree() {
        let entries = vec![e("fw1", &["DC", "Fw"]), e("sw1", &["DC"])];
        let ix = Index::build(&entries, &folders_of(&entries, &[]));
        let r = view(&ix, "", &HashSet::new());
        // Saved header, DC, Fw, fw1, sw1
        assert_eq!(parent_row(&r, 3), Some(2));
        assert_eq!(parent_row(&r, 4), Some(1));
        assert_eq!(parent_row(&r, 1), None);
        let k = key_of(&r[3], &ix, &entries).expect("key");
        assert_eq!(k, Key::Session("id-fw1".into()));
        assert!(row_is(&r[3], &k, &ix, &entries));
        assert!(!row_is(&r[4], &k, &ix, &entries));
        assert!(key_of(&r[0], &ix, &entries).is_none());
    }

    #[test]
    fn favorite_and_saved_rows_have_distinct_keys_for_the_same_session() {
        let mut fav = e("core", &["DC"]);
        fav.favorite = true;
        let entries = vec![fav];
        let ix = Index::build(&entries, &folders_of(&entries, &[]));
        let r = view(&ix, "", &HashSet::new());
        let keys: Vec<Key> = r.iter().filter_map(|r| key_of(r, &ix, &entries)).collect();
        assert_eq!(
            keys,
            [
                Key::Favorite("id-core".into()),
                Key::Folder(path(&["DC"])),
                Key::Session("id-core".into()),
            ]
        );
    }

    #[test]
    fn a_selection_moves_each_item_once() {
        let (ids, folders) = normalize(
            vec![
                ("a".into(), path(&["DC", "Fw"])),
                ("b".into(), path(&["Lab"])),
                ("b".into(), path(&["Lab"])),
            ],
            vec![path(&["DC"]), path(&["DC", "Fw"]), path(&["Old"])],
        );
        assert_eq!(ids, [("b".to_string(), path(&["Lab"]))]);
        assert_eq!(folders, [path(&["DC"]), path(&["Old"])]);
    }

    #[test]
    fn collapse_state_follows_renames() {
        let mut set: HashSet<Vec<String>> = [path(&["DC", "Fw"]), path(&["DC"]), path(&["Lab"])]
            .into_iter()
            .collect();
        let (from, to) = (path(&["DC"]), path(&["East"]));
        rekey(&mut set, |p| Some(rebase(p, &from, &to)));
        assert!(set.contains(&path(&["East", "Fw"])) && set.contains(&path(&["East"])));
        assert!(set.contains(&path(&["Lab"])) && !set.contains(&path(&["DC"])));
    }

    /// ENV_COLOUR_R1 §8.4: a collapsed folder with k PROD descendants (recursively) reports k; expanded reports
    /// none; no environment roll-up exists on a folder.
    #[test]
    fn a_collapsed_folder_reports_its_prod_sessions_and_nothing_else() {
        let env = |mut x: Entry, v: &str| {
            x.environment = Some(v.to_string());
            x
        };
        let entries = vec![
            env(e("fw1", &["DC", "Fw"]), "prod"),
            env(e("fw2", &["DC", "Fw"]), "Production"),
            env(e("core", &["DC"]), "PROD"),
            env(e("stg", &["DC"]), "staging"),
            e("unknown", &["DC"]),
            env(e("lab-r1", &["Lab"]), "lab"),
        ];
        let ix = Index::build(&entries, &folders_of(&entries, &[]));
        let dc = ix.folder(&path(&["DC"])).expect("DC");
        let fw = ix.folder(&path(&["DC", "Fw"])).expect("Fw");
        let lab = ix.folder(&path(&["Lab"])).expect("Lab");
        assert_eq!(collapsed_prod(dc, false), Some(3), "recursive");
        assert_eq!(collapsed_prod(fw, false), Some(2));
        assert_eq!(
            collapsed_prod(dc, true),
            None,
            "expanded: its PROD rows are visible"
        );
        assert_eq!(collapsed_prod(lab, false), None, "no PROD, no badge");

        // The rows carry the expansion state the badge is chosen from.
        let collapsed: HashSet<Vec<String>> = [path(&["DC"])].into_iter().collect();
        let r = view(&ix, "", &collapsed);
        let badges: Vec<Option<u32>> = r
            .iter()
            .filter_map(|row| match row {
                Row::Folder {
                    folder, expanded, ..
                } => Some(collapsed_prod(&ix.folders[*folder as usize], *expanded)),
                _ => None,
            })
            .collect();
        assert_eq!(badges, [Some(3), None], "DC collapsed (Fw hidden), Lab");

        // No roll-up field (§2.5): this pattern stops compiling if a folder ever grows an environment.
        let Folder {
            path: _,
            parent: _,
            folders: _,
            sessions: _,
            total: _,
            prod: _,
            subfolders: _,
        } = dc;
    }
}
