//! The ZMODEM header detector and the filter in front of a session's parser, on arbitrary output in arbitrary chunks,
//! with no transfer accepted (nothing a remote end sends can start one). Must never panic; a hit lies inside its
//! chunk and moves forward; the filter never returns more than it was given.

#![no_main]

use libfuzzer_sys::fuzz_target;
use jettyterm_terminal::OutputFilter;
use jettyterm_zmodem::detect::Detector;

fuzz_target!(|data: &[u8]| {
    let Some((&cut, input)) = data.split_first() else {
        return;
    };
    let step = usize::from(cut % 23) + 1;

    let mut detector = Detector::default();
    for chunk in input.chunks(step) {
        let mut from = 0;
        let mut hits = 0;
        while let Some(hit) = detector.find(chunk, from) {
            assert!(
                hit.start <= hit.end && hit.end <= chunk.len(),
                "{hit:?} in {} bytes",
                chunk.len()
            );
            assert!(
                hit.end > from || from == 0,
                "no progress: {hit:?} from {from}"
            );
            hits += 1;
            assert!(hits <= chunk.len() + 1, "more hits than bytes");
            if hit.end == 0 || hit.end >= chunk.len() {
                break;
            }
            from = hit.end;
        }
    }

    let (_pane, mut filter) = jettyterm_zmodem::pane(|| {});
    let mut buf = Vec::new();
    for chunk in input.chunks(step) {
        buf.clear();
        buf.extend_from_slice(chunk);
        let keep = filter.filter(&mut buf);
        assert!(keep <= chunk.len(), "kept {keep} of {}", chunk.len());
    }
});
