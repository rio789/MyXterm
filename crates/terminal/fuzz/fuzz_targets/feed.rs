//! The whole path remote output takes into a session: OSC filter, VT parser and OSC 133 marks on a real grid, with the
//! view scrolled back and the grid resized in between (the first bytes of the input choose that). Must never panic, the
//! view offset must never pass the scrollback (BUG-003), and every visible row must be readable afterwards.

#![no_main]

use alacritty_terminal::event::VoidListener;
use alacritty_terminal::grid::{Dimensions, Scroll};
use alacritty_terminal::index::Line;
use alacritty_terminal::term::{Config, Term};
use libfuzzer_sys::fuzz_target;
use jettyterm_terminal::{Feeder, LinkTable, Size};
use std::sync::Arc;

fn size(cols: u16, rows: u16) -> Size {
    Size {
        cols,
        rows,
        cell_width: 8,
        cell_height: 16,
    }
}

fn check(t: &Term<VoidListener>) {
    let grid = t.grid();
    let offset = grid.display_offset();
    assert!(
        offset <= grid.history_size(),
        "view offset {offset} past the scrollback {}",
        grid.history_size()
    );
    let offset = i32::try_from(offset).expect("small");
    for row in 0..i32::try_from(t.screen_lines()).expect("small") {
        let line = &grid[Line(row - offset)];
        let _ = line[alacritty_terminal::index::Column(t.columns() - 1)].c;
    }
}

fuzz_target!(|data: &[u8]| {
    if data.len() < 4 {
        return;
    }
    let (head, input) = data.split_at(4);
    let cols = u16::from(head[0] % 40) + 2;
    let rows = u16::from(head[1] % 12) + 2;
    let step = usize::from(head[2]) + 1;
    let mut t = Term::new(
        Config {
            // Small, so the scrollback fills and is trimmed within one input.
            scrolling_history: 32,
            ..Config::default()
        },
        &size(cols, rows),
        VoidListener,
    );
    let mut feeder = Feeder::new(Arc::new(LinkTable::new()));
    for (i, chunk) in input.chunks(step).enumerate() {
        feeder.feed(&mut t, chunk);
        check(&t);
        // What a user does between chunks, chosen by the input.
        match (usize::from(head[3]) + i) % 7 {
            0 => t.scroll_display(Scroll::Top),
            1 => t.scroll_display(Scroll::Delta(3)),
            2 => t.scroll_display(Scroll::Bottom),
            3 => {
                let c = u16::from(chunk[0] % 40) + 2;
                let r = u16::from(chunk[chunk.len() - 1] % 12) + 2;
                t.resize(size(c, r));
            }
            _ => {}
        }
        // Not checked here: alacritty alone may leave the offset past the scrollback; the feeder (and the session's
        // snapshot) put it back before anything reads the view.
    }
    feeder.flush_sync(&mut t, true);
    check(&t);
});
