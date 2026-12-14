//! Hosts page and palette benchmark: what each costs with 10,000 saved sessions, before and after the cached
//! index (`apps/desktop/src/host_index.rs`).
//!
//! The inventory is the one `benchmarks/tree-index` uses (20 sites × 4 roles × racks, names like `sw-7`,
//! documentation addresses only).
//!
//! Hosts page:
//! - before, per frame: the page cloned and sorted every matching entry (`home`), then built the flat list again,
//!   once for the row count and once for the visible rows (`home_flat` twice);
//! - after: the order is sorted once per store change (`rebuild`), filtered once per filter change (`filter`), and
//!   a frame reads the stored rows (`frame`).
//!
//! Palette, typed query:
//! - before, per call: every host scored, an id cloned per match, all matches sorted; called once for the input's
//!   change and once for the frame after it (two per keystroke), and again for every arrow key and frame;
//! - after: the texts are lower-cased once per store change (`build`), the hosts are scored once per query
//!   (`query`), and every later call for the same query reads the stored hits (`again`).
//!
//! Budget (docs/performance/PERFORMANCE_BUDGET.md): session filter per keystroke p50 ≤ 3 ms, p99 ≤ 10 ms.
//! Run: `cargo run --profile fast -p host-index`.
//!
//! Both sides are compiled from the app's own source files: the new code as the app runs it, the old code as it
//! ran for saved sessions (kept as the reference the app's tests compare against).

#[path = "../../../apps/desktop/src/host_index.rs"]
#[allow(dead_code)]
mod host_index;
#[path = "../../../apps/desktop/src/host_index_reference.rs"]
#[allow(dead_code)]
mod host_index_reference;

use host_index::{HomeOrder, PaletteHosts};
use host_index_reference as old;
use jettyterm_sessions::Entry;
use std::hint::black_box;
use std::time::{Duration, Instant};

const SITES: usize = 20;
const ROLES: [&str; 4] = ["Firewalls", "Switches", "Routers", "Servers"];
const RACKS: usize = 10;
const PER_RACK: usize = 13;
const RUNS: usize = 41;
/// Rows a list shows at once (the page's rows are 32 px high).
const VISIBLE: usize = 30;
/// `palette::MAX_ROWS`.
const MAX_ROWS: usize = 50;

fn inventory() -> Vec<Entry> {
    let mut entries = Vec::new();
    let mut n = 0usize;
    'outer: for site in 0..SITES {
        for role in ROLES {
            for rack in 0..RACKS {
                for i in 0..PER_RACK {
                    if n == 10_000 {
                        break 'outer;
                    }
                    let prefix = match role {
                        "Firewalls" => "fw",
                        "Switches" => "sw",
                        "Routers" => "rt",
                        _ => "srv",
                    };
                    // Documentation networks only (RFC 5737).
                    let host = format!(
                        "{}.{}",
                        ["192.0.2", "198.51.100", "203.0.113"][n % 3],
                        n % 250 + 1
                    );
                    let mut e = jettyterm_sessions::entry(
                        &format!("{prefix}-{}", rack * PER_RACK + i + 1),
                        &host,
                        Some("ops"),
                        None,
                    );
                    e.id = format!("s-{n}");
                    e.folder = vec![
                        format!("Site-{:02}", site + 1),
                        role.to_string(),
                        format!("Rack {}", rack + 1),
                    ];
                    e.environment = Some(["prod", "staging", "lab"][n % 3].to_string());
                    e.favorite = n.is_multiple_of(500);
                    entries.push(e);
                    n += 1;
                }
            }
        }
    }
    // Store order is the order of creation, not the page's order: every seventh entry first.
    let mut mixed: Vec<Entry> = Vec::with_capacity(entries.len());
    for k in 0..7 {
        mixed.extend(entries.iter().skip(k).step_by(7).cloned());
    }
    mixed
}

fn stats(mut v: Vec<Duration>) -> (f64, f64, f64) {
    v.sort();
    let ms = |d: Duration| d.as_secs_f64() * 1e3;
    let p = |q: f64| ms(v[((v.len() - 1) as f64 * q).round() as usize]);
    (p(0.5), p(0.99), ms(*v.last().expect("runs")))
}

fn time(runs: usize, mut f: impl FnMut()) -> (f64, f64, f64) {
    let mut out = Vec::with_capacity(runs);
    for _ in 0..runs {
        let t = Instant::now();
        f();
        out.push(t.elapsed());
    }
    stats(out)
}

fn report(name: &str, s: (f64, f64, f64), note: &str) {
    println!(
        "{name:<26} {:>8.4} ms {:>8.4} ms {:>8.4} ms   {note}",
        s.0, s.1, s.2
    );
}

fn main() {
    let saved = inventory();
    println!(
        "inventory: {} saved sessions, {RUNS} runs each, median / p99 / max",
        saved.len()
    );

    println!("\nHosts page");
    for filter in ["", "sw-1", "fw site-07"] {
        let label = if filter.is_empty() {
            "no filter".to_string()
        } else {
            format!("filter {filter:?}")
        };
        // Before: one frame of the list view.
        let mut rows = 0;
        let before = time(RUNS, || {
            let cards = old::home_saved(filter, &saved);
            let n = old::home_flat(filter, &saved).len();
            let flat = old::home_flat(filter, &saved);
            let visible: Vec<Entry> = flat.iter().take(VISIBLE).map(|e| (*e).clone()).collect();
            rows = n;
            black_box((cards, visible));
        });
        report(
            "before  frame",
            before,
            &format!("{label}: {rows} rows; clone + sort, flat list twice"),
        );
        // After: one frame of the list view (rows already stored).
        let mut order = HomeOrder::default();
        order.refresh(1, filter, &saved);
        assert_eq!(order.len(), rows, "same rows as before");
        let frame = time(RUNS, || {
            order.refresh(1, filter, &saved);
            let n = order.len();
            let visible: Vec<Entry> = (0..VISIBLE.min(n))
                .filter_map(|i| saved.get(order.row(i)? as usize).cloned())
                .collect();
            black_box((n, visible));
        });
        report("after   frame", frame, &format!("{label}: stored rows"));
    }
    let mut rev = 1u64;
    let mut order = HomeOrder::default();
    let rebuild = time(RUNS, || {
        rev += 1;
        order.refresh(rev, "", &saved);
        black_box(order.len());
    });
    report(
        "after   rebuild",
        rebuild,
        "once per store change: sort, search texts",
    );
    let mut flip = false;
    let filter = time(RUNS * 2, || {
        flip = !flip;
        order.refresh(rev, if flip { "sw-1" } else { "fw site-07" }, &saved);
        black_box(order.len());
    });
    report(
        "after   filter",
        filter,
        "once per filter keystroke; budget p50 ≤ 3 ms, p99 ≤ 10 ms",
    );

    println!("\nPalette, typed query");
    let hosts: Vec<&Entry> = saved.iter().collect();
    let mut index = PaletteHosts::default();
    let mut rev = 0u64;
    let build = time(RUNS, || {
        rev += 1;
        index.refresh(rev, &saved);
    });
    for query in ["s", "sw-1", "fw site-07", "prod rack 3"] {
        let mut matched = 0;
        // Before: one call of `palette::items`, host part.
        let before = time(RUNS, || {
            let mut scored: Vec<(i32, String)> = old::palette_host_scores(query, &hosts)
                .into_iter()
                .map(|(s, i)| (s, hosts[i as usize].id.clone()))
                .collect();
            scored.sort_by_key(|a| std::cmp::Reverse(a.0));
            matched = scored.len();
            scored.truncate(MAX_ROWS);
            black_box(scored);
        });
        report(
            "before  call",
            before,
            &format!(
                "{query:?}: {matched} hosts match; 2 calls per keystroke, 1 per arrow key and frame"
            ),
        );
        // After: the first call for a query scores the hosts.
        let mut other = false;
        let mut first = Vec::with_capacity(RUNS);
        let mut again = Vec::with_capacity(RUNS);
        for _ in 0..RUNS {
            // Another query in between, so each timed call is the first one for `query`.
            other = !other;
            index.hits(if other { "zz" } else { "yy" }, MAX_ROWS);
            let t = Instant::now();
            let hits = index.hits(query, MAX_ROWS);
            let ids: Vec<String> = hits
                .top
                .iter()
                .map(|&(_, i)| hosts[i as usize].id.clone())
                .collect();
            first.push(t.elapsed());
            assert_eq!(hits.matched, matched, "same matches as before");
            black_box(ids);
            let t = Instant::now();
            index.refresh(rev, &saved);
            let hits = index.hits(query, MAX_ROWS).clone();
            let ids: Vec<String> = hits
                .top
                .iter()
                .map(|&(_, i)| hosts[i as usize].id.clone())
                .collect();
            again.push(t.elapsed());
            black_box(ids);
        }
        report(
            "after   query",
            stats(first),
            &format!("{query:?}: once per keystroke"),
        );
        report(
            "after   again",
            stats(again),
            &format!("{query:?}: every later call (arrow key, frame)"),
        );
    }
    report(
        "after   build",
        build,
        "once per store change: lower-cased texts",
    );
}
