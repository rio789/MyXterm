use std::{iter, ops::Range};

pub const BYTES_PER_ROW: usize = 16;

enum Differences {
    Compact(Vec<Range<u32>>),
    Wide(Vec<Range<usize>>),
}

/// Read-only comparison of two byte buffers aligned by offset.
pub struct HexComparison {
    bytes: [Vec<u8>; 2],
    differences: Differences,
}

impl HexComparison {
    /// Takes ownership of the two buffers in display order.
    pub fn new(bytes: [Vec<u8>; 2]) -> Self {
        let [left, right] = &bytes;
        let len = left.len().max(right.len());
        let mut changed = (0..len)
            .filter(|&offset| left.get(offset) != right.get(offset))
            .peekable();
        let runs = iter::from_fn(|| {
            let start = changed.next()?;
            let mut end = start + 1;
            while changed.next_if_eq(&end).is_some() {
                end += 1;
            }
            Some(start..end)
        });
        // Eight bytes per run under the transport's 2 MiB limit. Use native
        // offsets for direct callers whose buffers exceed the compact range.
        let differences = if u32::try_from(len).is_ok() {
            Differences::Compact(runs.map(|run| run.start as u32..run.end as u32).collect())
        } else {
            Differences::Wide(runs.collect())
        };
        Self { bytes, differences }
    }

    /// Number of 16-byte rows needed to display the longer side.
    pub fn row_count(&self) -> usize {
        self.byte_len(0)
            .max(self.byte_len(1))
            .div_ceil(BYTES_PER_ROW)
    }

    /// Length of side 0 or 1 in bytes. Returns zero for an invalid side.
    pub fn byte_len(&self, side: usize) -> usize {
        self.bytes.get(side).map_or(0, Vec::len)
    }

    /// Returns the byte at the given offset, if present on the given side.
    pub fn byte(&self, side: usize, offset: usize) -> Option<u8> {
        self.bytes.get(side)?.get(offset).copied()
    }

    /// True when the bytes differ or exactly one side has a byte at this offset.
    pub fn changed(&self, offset: usize) -> bool {
        self.byte(0, offset) != self.byte(1, offset)
    }

    /// Number of contiguous runs of changed offsets.
    pub fn difference_count(&self) -> usize {
        match &self.differences {
            Differences::Compact(runs) => runs.len(),
            Differences::Wide(runs) => runs.len(),
        }
    }

    /// Returns the zero-based run in ascending offset order, with an exclusive end.
    pub fn difference(&self, index: usize) -> Option<Range<usize>> {
        match &self.differences {
            Differences::Compact(runs) => runs
                .get(index)
                .map(|run| run.start as usize..run.end as usize),
            Differences::Wide(runs) => runs.get(index).cloned(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identical_and_empty_buffers_have_no_differences() {
        for len in [0, 1, 16, 17, 32] {
            let comparison = HexComparison::new([vec![0xff; len], vec![0xff; len]]);
            assert_eq!(comparison.row_count(), len.div_ceil(16));
            assert_eq!(comparison.byte_len(0), len);
            assert_eq!(comparison.byte_len(1), len);
            assert_eq!(comparison.difference_count(), 0);
            assert_eq!(comparison.difference(0), None);
            assert!((0..=len).all(|offset| !comparison.changed(offset)));
        }
    }

    #[test]
    fn compares_raw_binary_bytes_and_handles_invalid_lookups() {
        let comparison = HexComparison::new([vec![0, 0xff, 0x80, 0x0d], vec![0, 0xfe, 0x80, 0x0a]]);
        assert_eq!(comparison.byte(0, 1), Some(0xff));
        assert_eq!(comparison.byte(1, 1), Some(0xfe));
        assert_eq!(comparison.byte(0, 0), Some(0));
        assert_eq!(comparison.byte(1, 2), Some(0x80));
        assert_eq!(comparison.difference_count(), 2);
        assert_eq!(comparison.difference(0), Some(1..2));
        assert_eq!(comparison.difference(1), Some(3..4));
        assert_eq!(comparison.difference(2), None);
        assert_eq!(comparison.difference(usize::MAX), None);
        assert_eq!(comparison.byte(usize::MAX, 0), None);
        assert_eq!(comparison.byte(0, usize::MAX), None);
        assert_eq!(comparison.byte_len(usize::MAX), 0);
        assert!(!comparison.changed(usize::MAX));
    }

    #[test]
    fn groups_changes_across_rows_and_the_shorter_eof() {
        let short = vec![0; 18];
        let mut long = vec![0; 33];
        long[15..17].fill(1);
        long[17] = 2;
        for (bytes, short_side) in [([short.clone(), long.clone()], 0), ([long, short], 1)] {
            let comparison = HexComparison::new(bytes);
            assert_eq!(comparison.row_count(), 3);
            assert_eq!(comparison.byte_len(short_side), 18);
            assert_eq!(comparison.byte_len(1 - short_side), 33);
            assert_eq!(comparison.difference_count(), 1);
            assert_eq!(comparison.difference(0), Some(15..33));
            assert_eq!(comparison.byte(short_side, 18), None);
            assert_eq!(comparison.byte(1 - short_side, 18), Some(0));
            assert!((15..33).all(|offset| comparison.changed(offset)));
            assert!(!comparison.changed(14));
            assert!(!comparison.changed(33));
        }

        let comparison = HexComparison::new([vec![], vec![0; 17]]);
        assert_eq!(comparison.difference_count(), 1);
        assert_eq!(comparison.difference(0), Some(0..17));
    }

    #[test]
    fn indexes_the_maximum_number_of_runs_at_the_transport_limit() {
        let len = 2 * 1024 * 1024;
        let left = vec![0; len];
        let mut right = vec![0; len];
        for byte in right.iter_mut().skip(1).step_by(2) {
            *byte = 1;
        }
        let comparison = HexComparison::new([left, right]);
        assert!(matches!(&comparison.differences, Differences::Compact(_)));
        assert_eq!(comparison.row_count(), len / 16);
        assert_eq!(comparison.difference_count(), len / 2);
        assert_eq!(comparison.difference(0), Some(1..2));
        assert_eq!(
            comparison.difference(len / 4),
            Some(len / 2 + 1..len / 2 + 2)
        );
        assert_eq!(comparison.difference(len / 2 - 1), Some(len - 1..len));
        assert_eq!(comparison.difference(len / 2), None);
    }
}
