//! Bounded UTF-8 text alignment and block merges.

use similar::{DiffTag, TextDiff};
use std::{borrow::Cow, fmt, ops::Range, time::Duration};

/// Maximum raw or decoded text size per side. Keep in step with the editor read limit.
pub const MAX_TEXT_BYTES: usize = 2 * 1024 * 1024;
pub const MAX_LINES: usize = 50_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TextError {
    TooManyBytes,
    TooManyLines,
    UnsupportedEncoding,
    Binary,
}

impl fmt::Display for TextError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::TooManyBytes => write!(f, "text exceeds the {MAX_TEXT_BYTES}-byte limit"),
            Self::TooManyLines => write!(f, "text exceeds the {MAX_LINES}-line limit"),
            Self::UnsupportedEncoding => f.write_str("unsupported text encoding (expected UTF-8)"),
            Self::Binary => f.write_str("binary file (contains disallowed control characters)"),
        }
    }
}

impl std::error::Error for TextError {}

/// Decode the editor's supported text format. Ignore the UTF-8 BOM and normalize CRLF and
/// bare CR to LF. Preserve tabs, form feeds, and the presence or absence of the final newline.
pub fn decode_text(bytes: &[u8]) -> Result<String, TextError> {
    if bytes.len() > MAX_TEXT_BYTES {
        return Err(TextError::TooManyBytes);
    }
    let raw = bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(bytes);
    let text = std::str::from_utf8(raw).map_err(|_| TextError::UnsupportedEncoding)?;
    if text
        .chars()
        .any(|c| c.is_control() && !matches!(c, '\t' | '\r' | '\n' | '\u{c}'))
    {
        return Err(TextError::Binary);
    }
    Ok(text.replace("\r\n", "\n").replace('\r', "\n"))
}

/// Options used only for alignment. Original lines remain available for display and merge.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TextRules {
    pub ignore_trailing_whitespace: bool,
    pub ignore_whitespace_changes: bool,
    pub ignore_case: bool,
}

impl TextRules {
    fn line_key(self, original: &str) -> Cow<'_, str> {
        let (body, ending) = original
            .strip_suffix('\n')
            .map_or((original, ""), |s| (s, "\n"));
        let space = |c: char| matches!(c, ' ' | '\t');
        let trimmed = if self.ignore_trailing_whitespace || self.ignore_whitespace_changes {
            body.trim_end_matches(space)
        } else {
            body
        };
        let mut key = if self.ignore_whitespace_changes {
            let mut result = String::with_capacity(trimmed.len() + ending.len());
            let mut in_space = false;
            for c in trimmed.chars() {
                if space(c) {
                    if !in_space {
                        result.push(' ');
                    }
                    in_space = true;
                } else {
                    result.push(c);
                    in_space = false;
                }
            }
            result.push_str(ending);
            Cow::Owned(result)
        } else if trimmed.len() != body.len() {
            if ending.is_empty() {
                Cow::Borrowed(trimmed)
            } else {
                Cow::Owned(format!("{trimmed}{ending}"))
            }
        } else {
            Cow::Borrowed(original)
        };
        if self.ignore_case {
            key = Cow::Owned(key.to_lowercase());
        }
        key
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Row {
    pub local: Option<usize>,
    pub remote: Option<usize>,
    pub changed: bool,
    pub minor: bool,
}

/// Changed UTF-8 byte spans in the display text on each side of one aligned row.
fn character_changes(left: &str, right: &str) -> [Vec<Range<usize>>; 2] {
    let prefix: usize = left
        .chars()
        .zip(right.chars())
        .take_while(|(left, right)| left == right)
        .map(|(ch, _)| ch.len_utf8())
        .sum();
    let suffix: usize = left[prefix..]
        .chars()
        .rev()
        .zip(right[prefix..].chars().rev())
        .take_while(|(left, right)| left == right)
        .map(|(ch, _)| ch.len_utf8())
        .sum();
    let middle = [left, right].map(|line| &line[prefix..line.len() - suffix]);
    // Bound work during rendering. Long replacements still retain their shared edges.
    const MAX_MIDDLE_BYTES: usize = 512;
    if middle
        .iter()
        .any(|text| text.is_empty() || text.len() > MAX_MIDDLE_BYTES)
    {
        return middle.map(|text| {
            (!text.is_empty())
                .then_some(prefix..prefix + text.len())
                .into_iter()
                .collect()
        });
    }
    let offsets = middle.map(|text| {
        text.char_indices()
            .map(|(offset, _)| prefix + offset)
            .chain(std::iter::once(prefix + text.len()))
            .collect::<Vec<_>>()
    });
    let diff = TextDiff::from_chars(middle[0], middle[1]);
    let mut changes = [Vec::new(), Vec::new()];
    for op in diff.ops() {
        let (tag, left, right) = op.as_tag_tuple();
        if tag != DiffTag::Equal {
            for (side, range) in [left, right].into_iter().enumerate() {
                if !range.is_empty() {
                    changes[side].push(offsets[side][range.start]..offsets[side][range.end]);
                }
            }
        }
    }
    changes
}

pub struct Side {
    text: String,
    lines: Vec<Range<usize>>,
}

impl Side {
    fn new(text: String) -> Result<Self, TextError> {
        if text.len() > MAX_TEXT_BYTES {
            return Err(TextError::TooManyBytes);
        }
        let mut start = 0;
        let lines: Vec<_> = text
            .split_inclusive('\n')
            .take(MAX_LINES + 1)
            .map(|line| {
                let end = start + line.len();
                let range = start..end;
                start = end;
                range
            })
            .collect();
        if lines.len() > MAX_LINES {
            return Err(TextError::TooManyLines);
        }
        Ok(Self { text, lines })
    }

    /// The decoded text used to compute these line positions.
    pub fn text(&self) -> &str {
        &self.text
    }

    /// The final empty editor line is implicit in the diff model.
    pub fn empty_end_line(&self) -> Option<usize> {
        (self.text.is_empty() || self.text.ends_with('\n')).then_some(self.lines.len())
    }

    pub fn line(&self, index: usize) -> &str {
        &self.text[self.lines[index].clone()]
    }
}

pub struct Comparison {
    local: Side,
    remote: Side,
    rows: Vec<Row>,
    changes: Vec<Range<usize>>,
}

impl Comparison {
    pub fn new(local: String, remote: String) -> Option<Self> {
        Self::try_new(local, remote).ok()
    }

    /// Align pre-decoded text. Call `decode_text` first when reading raw bytes.
    pub fn try_new(local: String, remote: String) -> Result<Self, TextError> {
        Self::with_rules(local, remote, TextRules::default())
    }

    /// Align using the selected rules, keeping both source buffers unchanged.
    pub fn with_rules(local: String, remote: String, rules: TextRules) -> Result<Self, TextError> {
        let local = Side::new(local)?;
        let remote = Side::new(remote)?;
        fn keys(side: &Side, rules: TextRules) -> Vec<Cow<'_, str>> {
            (0..side.lines.len())
                .map(|i| rules.line_key(side.line(i)))
                .collect()
        }
        // Keep the exact comparison on its original borrowing path.
        let normalized =
            (rules != TextRules::default()).then(|| [keys(&local, rules), keys(&remote, rules)]);
        fn lines(side: &Side) -> Vec<&str> {
            (0..side.lines.len()).map(|i| side.line(i)).collect()
        }
        let [left, right] = match &normalized {
            Some(sides) => sides
                .each_ref()
                .map(|side| side.iter().map(|key| key.as_ref()).collect()),
            None => [lines(&local), lines(&remote)],
        };
        // A time limit bounds worst-case alignment. The library can group
        // unmatched lines into a larger change when the limit is reached.
        let diff = TextDiff::configure()
            .timeout(Duration::from_millis(250))
            .diff_slices(&left, &right);
        let mut rows = Vec::new();
        for op in diff.ops() {
            let (tag, old, new) = op.as_tag_tuple();
            for offset in 0..old.len().max(new.len()) {
                // Normalized equal lines can still differ in the underlying document.
                let minor = tag == DiffTag::Equal
                    && normalized.is_some()
                    && local.line(old.start + offset) != remote.line(new.start + offset);
                rows.push(Row {
                    local: (offset < old.len()).then(|| old.start + offset),
                    remote: (offset < new.len()).then(|| new.start + offset),
                    changed: tag != DiffTag::Equal || minor,
                    minor,
                });
            }
        }
        let mut changes: Vec<Range<usize>> = Vec::new();
        for (index, row) in rows.iter().enumerate().filter(|(_, row)| row.changed) {
            if let Some(last) = changes
                .last_mut()
                .filter(|last| last.end == index && rows[last.start].minor == row.minor)
            {
                last.end += 1;
            } else {
                changes.push(index..index + 1);
            }
        }
        Ok(Self {
            local,
            remote,
            rows,
            changes,
        })
    }

    fn block_span(&self, block: &Range<usize>, side: usize) -> (Range<usize>, usize) {
        let (file, line): (&Side, fn(Row) -> Option<usize>) = if side == 0 {
            (&self.local, |row| row.local)
        } else {
            (&self.remote, |row| row.remote)
        };
        let (start, end) = if self.rows[block.start].minor {
            // Every minor row contributes a line on each side. A neighboring major
            // block can be one-sided, so use the minor block's own endpoints.
            (
                line(self.rows[block.start]).unwrap(),
                line(self.rows[block.end - 1]).unwrap() + 1,
            )
        } else {
            let start = block
                .start
                .checked_sub(1)
                .and_then(|i| line(self.rows[i]))
                .map_or(0, |i| i + 1);
            let end = self
                .rows
                .get(block.end)
                .and_then(|row| line(*row))
                .unwrap_or(file.lines.len());
            (start, end)
        };
        let offset = |line| {
            file.lines
                .get(line)
                .map_or(file.text.len(), |r: &Range<usize>| r.start)
        };
        (offset(start)..offset(end), end - start)
    }

    pub fn rows(&self) -> &[Row] {
        &self.rows
    }

    pub fn changes(&self) -> &[Range<usize>] {
        &self.changes
    }

    pub fn is_minor_change(&self, block: usize) -> bool {
        self.changes
            .get(block)
            .is_some_and(|block| self.rows[block.start].minor)
    }

    pub fn side(&self, side: usize) -> Option<&Side> {
        [&self.local, &self.remote].get(side).copied()
    }

    /// Highlight character changes in paired rows. Whole-line and final-newline changes
    /// continue to use the row markers.
    pub fn character_changes(&self, row: Row) -> [Vec<Range<usize>>; 2] {
        match (row.changed, row.local, row.remote) {
            (true, Some(left), Some(right)) => character_changes(
                self.local.line(left).trim_end_matches('\n'),
                self.remote.line(right).trim_end_matches('\n'),
            ),
            _ => [Vec::new(), Vec::new()],
        }
    }

    /// Number of lines contributed by each side to a change block.
    pub fn block_line_counts(&self, block: usize) -> Option<[usize; 2]> {
        let block = self.changes.get(block)?;
        Some([self.block_span(block, 0).1, self.block_span(block, 1).1])
    }

    /// Replace one aligned change in the target buffer without writing either file.
    pub fn merge_text(&self, block: usize, target: usize) -> Option<String> {
        let block = self.changes.get(block)?;
        let target_side = self.side(target)?;
        let source_side = self.side(1 - target)?;
        let (source, _) = self.block_span(block, 1 - target);
        let (dest, _) = self.block_span(block, target);
        let mut merged = target_side.text.clone();
        merged.replace_range(dest, &source_side.text[source]);
        Some(merged)
    }

    pub fn swap_sides(&mut self) {
        std::mem::swap(&mut self.local, &mut self.remote);
        for row in &mut self.rows {
            std::mem::swap(&mut row.local, &mut row.remote);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn character_changes_locate_insertions_replacements_and_deletions() {
        let spans = |left: &str, right: &str| {
            let diff = Comparison::new(left.into(), right.into()).unwrap();
            diff.character_changes(diff.rows()[0])
        };
        assert_eq!(
            spans("@echo off11\n", "@echo off111\n"),
            [vec![], vec![11..12]]
        );
        assert_eq!(
            spans("中文テスト!\n", "中文小テスト!\n"),
            [vec![], vec![6..9]]
        );
        assert_eq!(
            spans("中文小テスト!\n", "中文テスト!\n"),
            [vec![6..9], vec![]]
        );
        assert_eq!(
            spans("a1 middle 2z\n", "a4 middle 5z\n"),
            [vec![1..2, 10..11], vec![1..2, 10..11]]
        );
        assert!(spans("same\n", "same").iter().all(Vec::is_empty));
        assert!(spans("left only\n", "").iter().all(Vec::is_empty));
        let long = "a".repeat(600);
        assert_eq!(
            spans(&format!("中{long}!"), "中B!"),
            [vec![3..603], vec![3..4]]
        );
    }

    #[test]
    fn decodes_utf8_with_bom_and_mixed_endings() {
        assert_eq!(
            decode_text(b"\xef\xbb\xbfa\r\nb\rc\t\x0c\n").unwrap(),
            "a\nb\nc\t\x0c\n"
        );
        assert_eq!(decode_text(b"a").unwrap(), "a");
        assert_eq!(
            decode_text(b"\xff\xfea\0"),
            Err(TextError::UnsupportedEncoding)
        );
        assert_eq!(decode_text(b"a\0"), Err(TextError::Binary));
        assert_eq!(decode_text(b"a\xc2\x85"), Err(TextError::Binary));
    }

    #[test]
    fn enforces_byte_and_line_limits_inclusively() {
        assert!(decode_text(&vec![b'a'; MAX_TEXT_BYTES]).is_ok());
        assert_eq!(
            decode_text(&vec![b'a'; MAX_TEXT_BYTES + 1]),
            Err(TextError::TooManyBytes)
        );
        assert!(matches!(
            Comparison::try_new("a".repeat(MAX_TEXT_BYTES + 1), String::new()),
            Err(TextError::TooManyBytes)
        ));
        assert!(Comparison::try_new(String::new(), "\n".repeat(MAX_LINES)).is_ok());
        assert!(matches!(
            Comparison::try_new(String::new(), "\n".repeat(MAX_LINES + 1)),
            Err(TextError::TooManyLines)
        ));
    }

    #[test]
    fn rules_classify_only_enabled_differences_and_keep_unmatched_lines_significant() {
        let left = "Head  \nsecond\tword\nÄlpha\nold\nlast";
        let right = "Head\nsecond word\nälpha\nnew\nlast\n";
        for (rules, expected) in [
            (TextRules::default(), vec![]),
            (
                TextRules {
                    ignore_trailing_whitespace: true,
                    ..TextRules::default()
                },
                vec![0],
            ),
            (
                TextRules {
                    ignore_whitespace_changes: true,
                    ..TextRules::default()
                },
                vec![0, 1],
            ),
            (
                TextRules {
                    ignore_case: true,
                    ..TextRules::default()
                },
                vec![2],
            ),
            (
                TextRules {
                    ignore_whitespace_changes: true,
                    ignore_case: true,
                    ignore_trailing_whitespace: true,
                },
                vec![0, 1, 2],
            ),
        ] {
            let diff = Comparison::with_rules(left.into(), right.into(), rules).unwrap();
            let minor: Vec<_> = diff
                .rows()
                .iter()
                .enumerate()
                .filter_map(|(i, r)| r.minor.then_some(i))
                .collect();
            assert_eq!(minor, expected);
            assert!(diff.rows().iter().all(|r| r.changed));
            assert!(
                !diff.rows().last().unwrap().minor,
                "final newline is significant"
            );
        }
        let rules = TextRules {
            ignore_whitespace_changes: true,
            ..TextRules::default()
        };
        let diff = Comparison::with_rules("a b\n".into(), "ab\n".into(), rules).unwrap();
        assert!(!diff.is_minor_change(0));
    }

    #[test]
    fn minor_and_major_blocks_copy_only_their_original_lines_in_both_directions() {
        let left = "Head \nMAIN\nKeep\n";
        let right = "head\ninsert\nmain\nkeep  \n";
        let rules = TextRules {
            ignore_case: true,
            ignore_trailing_whitespace: true,
            ..TextRules::default()
        };
        let mut diff = Comparison::with_rules(left.into(), right.into(), rules).unwrap();
        assert_eq!(diff.changes(), [0..1, 1..2, 2..4]);
        assert_eq!(
            [0, 1, 2].map(|i| diff.is_minor_change(i)),
            [true, false, true]
        );
        assert_eq!(diff.block_line_counts(1), Some([0, 1]));
        assert_eq!(
            diff.merge_text(1, 0).as_deref(),
            Some("Head \ninsert\nMAIN\nKeep\n")
        );
        assert_eq!(
            diff.merge_text(1, 1).as_deref(),
            Some("head\nmain\nkeep  \n")
        );
        assert_eq!(
            diff.merge_text(0, 1).as_deref(),
            Some("Head \ninsert\nmain\nkeep  \n")
        );
        assert_eq!(
            diff.merge_text(2, 0).as_deref(),
            Some("Head \nmain\nkeep  \n")
        );
        diff.swap_sides();
        assert_eq!(
            diff.merge_text(0, 0).as_deref(),
            Some("Head \ninsert\nmain\nkeep  \n")
        );
        assert_eq!(
            diff.merge_text(2, 1).as_deref(),
            Some("Head \nmain\nkeep  \n")
        );
    }

    #[test]
    fn merging_a_block_respects_alignment_and_survives_swapping() {
        let mut diff =
            Comparison::try_new("head\nkeep\nlast".into(), "head\n添加\nkeep\nlast\n".into())
                .unwrap();
        assert_eq!(diff.changes(), [1..2, 3..4]);
        assert_eq!(diff.block_line_counts(0), Some([0, 1]));
        assert_eq!(
            diff.merge_text(0, 0).as_deref(),
            Some("head\n添加\nkeep\nlast")
        );
        assert_eq!(diff.merge_text(1, 0).as_deref(), Some("head\nkeep\nlast\n"));
        assert!(diff.merge_text(0, usize::MAX).is_none());
        assert!(diff.merge_text(2, 0).is_none());
        diff.swap_sides();
        assert_eq!(diff.changes(), [1..2, 3..4]);
        assert_eq!(diff.block_line_counts(0), Some([1, 0]));
        assert_eq!(diff.merge_text(0, 0).as_deref(), Some("head\nkeep\nlast\n"));
    }
}
