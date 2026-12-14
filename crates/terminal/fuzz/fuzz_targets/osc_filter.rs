//! The OSC filter on arbitrary bytes. Must never panic, and:
//! - every link target it hands on is a valid URI (`valid_uri`), with a printable id;
//! - what it emits doesn't depend on how the input was cut into chunks (a remote end chooses the chunking);
//! - it never emits more than it was given plus a bounded rewrite per link.

#![no_main]

use libfuzzer_sys::fuzz_target;
use jettyterm_terminal::osc_filter::{Mark, OscFilter, Sink, valid_uri};

#[derive(Default, PartialEq, Debug)]
struct Collect {
    bytes: Vec<u8>,
    /// (offset in `bytes`, mark)
    marks: Vec<(usize, Mark)>,
    /// (offset in `bytes`, id, uri)
    links: Vec<(usize, Option<String>, String)>,
}

impl Sink for Collect {
    fn bytes(&mut self, bytes: &[u8]) {
        self.bytes.extend_from_slice(bytes);
    }
    fn mark(&mut self, mark: Mark) {
        self.marks.push((self.bytes.len(), mark));
    }
    fn link(&mut self, id: Option<&str>, uri: &str) -> u64 {
        assert!(
            valid_uri(uri.as_bytes()),
            "an invalid URI reached the sink: {uri:?}"
        );
        if let Some(id) = id {
            assert!(
                id.bytes().all(|b| (0x20..=0x7E).contains(&b)),
                "a link id with control or non-ASCII bytes: {id:?}"
            );
        }
        self.links
            .push((self.bytes.len(), id.map(str::to_string), uri.to_string()));
        // The handle the feeder would store: depends only on the order of links.
        self.links.len() as u64
    }
}

fuzz_target!(|data: &[u8]| {
    let Some((&cut, input)) = data.split_first() else {
        return;
    };
    let mut whole = Collect::default();
    OscFilter::new().feed(input, &mut whole);

    // The same input in chunks: sizes follow the first byte, so the fuzzer controls where sequences are cut.
    let mut parts = Collect::default();
    let mut filter = OscFilter::new();
    let step = usize::from(cut % 17) + 1;
    for chunk in input.chunks(step) {
        filter.feed(chunk, &mut parts);
    }
    assert_eq!(
        whole, parts,
        "the output depends on the chunking (step {step})"
    );

    // Byte by byte, too.
    let mut single = Collect::default();
    let mut filter = OscFilter::new();
    for b in input {
        filter.feed(std::slice::from_ref(b), &mut single);
    }
    assert_eq!(whole, single, "the output depends on the chunking (step 1)");

    // Bounded output: a link is rewritten to a short handle, never expanded without bound.
    assert!(
        whole.bytes.len() <= input.len() + 64 * (whole.links.len() + 1),
        "{} bytes out for {} in",
        whole.bytes.len(),
        input.len()
    );
});
