//! Side-by-side hexadecimal and ASCII rows aligned by byte offset.

use gpui::{Rgba, SharedString, Styled, div, prelude::*, px};
use jettyterm_compare_core::hex::{BYTES_PER_ROW, HexComparison};
use std::ops::Range;

/// Minimum width of one side in pixels. Use this for the corresponding header.
pub const SIDE_WIDTH: f32 = 426.;
/// Height of one row in pixels.
pub const ROW_HEIGHT: f32 = 23.;

/// Monospace font and colors supplied by the host application's current theme.
pub struct HexRowStyle {
    pub font_family: SharedString,
    pub background: Rgba,
    pub selected_row_background: Rgba,
    pub foreground: Rgba,
    pub offset_foreground: Rgba,
    pub separator: Rgba,
    pub changed_foreground: Rgba,
    pub changed_background: Rgba,
    pub selected_foreground: Rgba,
    pub selected_background: Rgba,
}

/// Draws a zero-based row from `0..diff.row_count()` for both sides of a comparison.
/// `selection` is a half-open range of absolute byte offsets.
pub fn render_row(
    diff: &HexComparison,
    row: usize,
    selection: Option<&Range<usize>>,
    style: &HexRowStyle,
) -> gpui::Div {
    let start = row * BYTES_PER_ROW;
    let row_selected = selection
        .is_some_and(|r| !r.is_empty() && r.start < start + BYTES_PER_ROW && start < r.end);
    div()
        .w_full()
        .h(px(ROW_HEIGHT))
        .flex()
        .items_center()
        .debug_selector(move || format!("hex-row-{row}"))
        .bg(if row_selected {
            style.selected_row_background
        } else {
            style.background
        })
        .font_family(style.font_family.clone())
        .text_size(px(11.))
        .children((0..2).map(|side| {
            let cells = |ascii: bool| {
                div()
                    .flex()
                    .children((start..start + BYTES_PER_ROW).map(|offset| {
                        let byte = diff.byte(side, offset);
                        let changed = diff.changed(offset);
                        let selected = selection.is_some_and(|r| r.contains(&offset));
                        let fg = if selected {
                            style.selected_foreground
                        } else if changed {
                            style.changed_foreground
                        } else {
                            style.foreground
                        };
                        div()
                            .w(px(if ascii { 7. } else { 14. }))
                            .flex_none()
                            .text_center()
                            .text_color(fg)
                            .when(selected, |d| d.bg(style.selected_background))
                            .when(changed && !selected, |d| {
                                d.bg(style.changed_background)
                                    .font_weight(gpui::FontWeight::BOLD)
                            })
                            .child(cell_text(byte, ascii, changed))
                    }))
            };
            div()
                .w(px(SIDE_WIDTH))
                .flex_grow(1.)
                .flex_shrink_0()
                .px_2()
                .h_full()
                .flex()
                .items_center()
                .border_r_1()
                .border_color(style.separator)
                .child(
                    div()
                        .w(px(66.))
                        .flex_none()
                        .text_color(style.offset_foreground)
                        .child(format!("{start:08X}")),
                )
                .child(cells(false))
                .child(cells(true).ml_2())
        }))
}

fn cell_text(byte: Option<u8>, ascii: bool, missing: bool) -> String {
    match (byte, ascii) {
        (Some(b), true) => (if (32..=126).contains(&b) {
            b as char
        } else {
            '.'
        })
        .into(),
        (Some(b), false) => format!("{b:02X}"),
        (None, true) if missing => "–".into(),
        (None, false) if missing => "--".into(),
        (None, _) => String::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::cell_text;

    #[test]
    fn formats_binary_ascii_and_missing_bytes() {
        assert_eq!(cell_text(Some(0xAF), false, false), "AF");
        assert_eq!(cell_text(Some(b'X'), true, false), "X");
        assert_eq!(cell_text(Some(0), true, false), ".");
        assert_eq!(cell_text(Some(0xFF), true, false), ".");
        assert_eq!(cell_text(None, false, true), "--");
        assert_eq!(cell_text(None, true, false), "");
    }
}
