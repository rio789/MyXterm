//! The Hosts page's and the palette's host code as it was before `host_index`: every matching entry cloned and
//! sorted per frame, every host scored per call. Kept for saved sessions as the reference the `host_index` tests
//! compare against and as the "before" side of `benchmarks/host-index`. Not compiled into the app.

use jettyterm_sessions::Entry;

/// The Hosts page's saved sessions for `filter`, as `Workspace::home` built them on every frame.
pub fn home_saved(filter: &str, saved: &[Entry]) -> Vec<Entry> {
    let mut saved: Vec<Entry> = saved
        .iter()
        .filter(|e| e.matches(filter))
        .cloned()
        .collect();
    saved.sort_by(|a, b| {
        a.folder
            .cmp(&b.folder)
            .then(a.name.to_lowercase().cmp(&b.name.to_lowercase()))
    });
    saved
}

/// The Hosts page's flat list of saved sessions for `filter`, rebuilt on every call.
pub fn home_flat<'a>(filter: &str, saved: &'a [Entry]) -> Vec<&'a Entry> {
    let mut saved: Vec<&Entry> = saved.iter().filter(|e| e.matches(filter)).collect();
    saved.sort_by(|a, b| {
        a.folder
            .cmp(&b.folder)
            .then(a.name.to_lowercase().cmp(&b.name.to_lowercase()))
    });
    saved
}

/// `palette::fuzzy_score` as it was: a `Vec<char>` of the lower-cased text per call.
pub fn fuzzy_score(query: &str, text: &str) -> Option<i32> {
    let hay: Vec<char> = text.to_lowercase().chars().collect();
    let mut total = 0;
    for word in query.to_lowercase().split_whitespace() {
        let mut score = 0;
        let mut pos = 0usize;
        let mut prev: Option<usize> = None;
        for qc in word.chars() {
            let i = (pos..hay.len()).find(|&i| hay[i] == qc)?;
            score += 1;
            if prev == Some(i.wrapping_sub(1)) {
                score += 3; // contiguous
            }
            if i == 0 || !hay[i - 1].is_alphanumeric() {
                score += 5; // start of a word
            }
            prev = Some(i);
            pos = i + 1;
        }
        total += score;
    }
    Some(total - (hay.len() as i32 / 8))
}

/// The host loop of `palette::items` as it was: (score, host number) of every host that matches, in host order.
pub fn palette_host_scores(query: &str, hosts: &[&Entry]) -> Vec<(i32, u32)> {
    let fz = fuzzy_score;
    let best = |xs: [Option<i32>; 3]| xs.into_iter().flatten().max();
    let mut scored = Vec::new();
    for (i, e) in hosts.iter().enumerate() {
        let rest = format!(
            "{} {}",
            e.folder.join(" "),
            e.environment.as_deref().unwrap_or("")
        );
        if let Some(sc) = best([
            fz(query, &e.name).map(|s| s + 2),
            fz(query, &e.label()),
            fz(query, &rest).map(|s| s - 3),
        ]) {
            scored.push((sc, i as u32));
        }
    }
    scored
}
