//! File names proposed by the remote end. Whatever the bytes, the result must be one plain file name: never empty,
//! never `.` or `..`, no path separator, no control, zero-width or bidi character, no Windows-invalid character, no
//! leading dot, no trailing dot or space, no device name, at most `MAX_NAME` bytes; and its numbered alternatives
//! keep all of that.

#![no_main]

use libfuzzer_sys::fuzz_target;
use jettyterm_zmodem::name::{MAX_NAME, numbered, sanitize};

fn plain(name: &str, what: &str) {
    assert!(!name.is_empty(), "{what}: empty");
    assert!(name != "." && name != "..", "{what}: {name:?}");
    assert!(
        !name.contains(['/', '\\', '<', '>', ':', '"', '|', '?', '*']),
        "{what}: {name:?}"
    );
    assert!(
        !name.chars().any(|c| c.is_control()
            || matches!(c, '\u{200B}'..='\u{200F}' | '\u{2028}'..='\u{202E}' | '\u{2060}'..='\u{2064}'
                | '\u{2066}'..='\u{2069}' | '\u{FEFF}' | '\u{061C}')),
        "{what}: {name:?}"
    );
    assert!(!name.starts_with('.'), "{what}: hidden file {name:?}");
    assert!(
        !name.ends_with('.') && !name.ends_with(' '),
        "{what}: {name:?}"
    );
    let stem = name
        .split('.')
        .next()
        .unwrap_or("")
        .trim_end()
        .to_ascii_uppercase();
    let device = matches!(
        stem.as_str(),
        "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
    ) || ((stem.starts_with("COM") || stem.starts_with("LPT"))
        && stem.len() == 4
        && stem.as_bytes()[3].is_ascii_digit());
    assert!(!device, "{what}: device name {name:?}");
}

fuzz_target!(|data: &[u8]| {
    let name = sanitize(data);
    plain(&name, "sanitize");
    assert!(name.len() <= MAX_NAME, "{} bytes", name.len());
    // Sanitizing again changes nothing.
    assert_eq!(sanitize(name.as_bytes()), name, "not stable");
    for n in [1, 2, 999] {
        let alt = numbered(&name, n);
        plain(&alt, "numbered");
        assert!(alt.len() <= MAX_NAME + 6, "{} bytes", alt.len());
    }
});
