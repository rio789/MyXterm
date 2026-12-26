//! Aligned source lines and change markers, shared by both comparison windows.

use gpui::{HighlightStyle, Rgba, SharedString, Styled, StyledText, div, prelude::*, px};
use jettyterm_compare_core::text::Side;
use std::ops::Range;

pub const MAX_PREVIEW_BYTES: usize = 1024;

pub struct TextCellStyle {
    pub wrap: bool,
    pub horizontal: Option<(gpui::Pixels, gpui::Pixels)>,
    pub minor: Option<Rgba>,
    pub added: Rgba,
    pub removed: Rgba,
    pub gutter: Rgba,
    pub no_final_newline: SharedString,
}

/// Build a single styled text run sequence so the line still truncates as a unit.
pub fn line_preview(line: &str, changes: &[Range<usize>], tint: Rgba) -> StyledText {
    let (text, ranges) = preview_ranges(line, changes);
    let style = HighlightStyle {
        color: Some(tint.into()),
        background_color: Some(tint.opacity(0.20).into()),
        ..Default::default()
    };
    StyledText::new(text).with_highlights(ranges.into_iter().map(|range| (range, style)))
}

pub fn preview_text(line: &str) -> String {
    let line = line.trim_end_matches('\n');
    let end = line.floor_char_boundary(MAX_PREVIEW_BYTES);
    let mut text = line[..end].replace('\t', "    ");
    if end < line.len() {
        text.push('…');
    }
    text
}

fn preview_ranges(line: &str, changes: &[Range<usize>]) -> (String, Vec<Range<usize>>) {
    let line = line.trim_end_matches('\n');
    let end = line.floor_char_boundary(MAX_PREVIEW_BYTES);
    let mut text = String::new();
    let mut ranges = Vec::new();
    let mut cursor = 0;
    for span in changes.iter().take_while(|span| span.start < end) {
        let stop = span.end.min(end);
        text.push_str(&line[cursor..span.start].replace('\t', "    "));
        let start = text.len();
        text.push_str(&line[span.start..stop].replace('\t', "    "));
        ranges.push(start..text.len());
        cursor = stop;
    }
    text.push_str(&line[cursor..end].replace('\t', "    "));
    if end < line.len() {
        text.push('…');
    }
    (text, ranges)
}

pub fn cell(
    side: &Side,
    index: Option<usize>,
    changed: bool,
    right: bool,
    changes: &[Range<usize>],
    style: &TextCellStyle,
) -> gpui::Div {
    cell_with_code(side, index, changed, right, changes, style, |_, code| {
        code.into_any_element()
    })
}

pub fn cell_with_code(
    side: &Side,
    index: Option<usize>,
    changed: bool,
    right: bool,
    changes: &[Range<usize>],
    style: &TextCellStyle,
    render_code: impl FnOnce(&str, StyledText) -> gpui::AnyElement,
) -> gpui::Div {
    let tint = style
        .minor
        .unwrap_or(if right { style.added } else { style.removed });
    let marker = if changed && index.is_some() {
        if style.minor.is_some() {
            "≈"
        } else if right {
            "+"
        } else {
            "−"
        }
    } else {
        " "
    };
    let number = index.map(|i| (i + 1).to_string()).unwrap_or_default();
    let line = index.map(|i| {
        if side.empty_end_line() == Some(i) {
            ""
        } else {
            side.line(i)
        }
    });
    let body = line.unwrap_or_default();
    let code = render_code(body, line_preview(body, changes, tint));
    div()
        .flex()
        .flex_1()
        .min_w_0()
        .map(|d| {
            if style.wrap {
                d.items_start()
            } else {
                d.items_center()
            }
        })
        .overflow_hidden()
        .when(changed && index.is_some(), |d| d.bg(tint.opacity(0.13)))
        .child(
            div()
                .w(px(64.))
                .flex_none()
                .text_right()
                .pr_2()
                .text_color(style.gutter)
                .child(number),
        )
        .child(div().w(px(16.)).flex_none().text_color(tint).child(marker))
        .child(
            div()
                .min_w_0()
                .flex_1()
                .flex()
                .overflow_hidden()
                .map(|d| {
                    if style.wrap {
                        d.items_start().whitespace_normal()
                    } else if style.horizontal.is_some() {
                        d.h_full().items_center().whitespace_nowrap()
                    } else {
                        d.h_full()
                            .items_center()
                            .whitespace_nowrap()
                            .text_ellipsis()
                    }
                })
                .map(|d| {
                    if let Some((offset, width)) = style.horizontal {
                        d.child(
                            div()
                                .relative()
                                .left(offset)
                                .w(width)
                                .min_w_full()
                                .h_full()
                                .flex_none()
                                .flex()
                                .items_center()
                                .child(code),
                        )
                    } else {
                        d.child(code)
                    }
                }),
        )
        .when(
            changed && line.is_some_and(|line| !line.ends_with('\n')),
            |d| {
                d.child(
                    div()
                        .flex_none()
                        .px_1()
                        .text_color(style.gutter)
                        .child(style.no_final_newline.clone()),
                )
            },
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn highlights_follow_tab_expansion_and_utf8_truncation() {
        let (text, spans) = preview_ranges("\t中1\n", &[4..5]);
        assert_eq!(text, "    中1");
        assert_eq!(&text[spans[0].clone()], "1");
        let (text, spans) = preview_ranges("\ta\tb", &[2..3]);
        assert_eq!(&text[spans[0].clone()], "    ");
        let long = format!("{}中文", "a".repeat(1021));
        let (text, spans) = preview_ranges(&long, &[1021..1027]);
        assert_eq!(&text[spans[0].clone()], "中");
        assert!(text.ends_with("中…"));
    }
}
