//! Extended Clipboard pseudo-encoding (rfbproto.rst).

use miniz_oxide::deflate::compress_to_vec_zlib;
use miniz_oxide::inflate::TINFLStatus;
use miniz_oxide::inflate::core::{DecompressorOxide, decompress, inflate_flags};

use crate::update::MAX_CUT_TEXT;

/// Value to advertise in SetEncodings when the caller handles Extended Clipboard events.
pub const ENCODING: i32 = 0xc0a1_e5ce_u32 as i32;
pub const ACTION_CAPS: u32 = 1 << 24;
pub const ACTION_REQUEST: u32 = 1 << 25;
pub const ACTION_PEEK: u32 = 1 << 26;
pub const ACTION_NOTIFY: u32 = 1 << 27;
pub const ACTION_PROVIDE: u32 = 1 << 28;

const ACTION_MASK: u32 = 0xff00_0000;
const FORMAT_MASK: u32 = 0x0000_ffff;
const TEXT: u32 = 1;
const MAX_TEXT_BYTES: usize = MAX_CUT_TEXT as usize;
/// Headroom for zlib overhead on incompressible text and for format headers.
pub(crate) const MAX_WIRE_BYTES: u32 = MAX_CUT_TEXT + (64 << 10);
/// Total inflated data across all formats, including 16 length fields and the text terminator.
const MAX_INFLATED_BYTES: usize = MAX_TEXT_BYTES + 16 * 4 + 1;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Message {
    /// High-byte action flags and the maximum unsolicited UTF-8 wire size, including its terminator.
    Caps {
        actions: u32,
        text_limit: Option<u32>,
    },
    Notify {
        text: bool,
    },
    Request {
        text: bool,
    },
    Peek,
    /// A well-framed Provide, with LF-normalized text if usable.
    Provide(Option<String>),
    /// An unsupported action or an invalid extended payload.
    Other,
}

/// Encodes an extended ClientCutText (type 6). Returns `None` for unsupported messages or text
/// that exceeds the wire limits or contains NUL. Text is sent as UTF-8 with CRLF and a final NUL.
pub fn encode(message: &Message) -> Option<Vec<u8>> {
    let mut frame = vec![6, 0, 0, 0, 0, 0, 0, 0];
    let flags = match message {
        Message::Caps {
            actions,
            text_limit,
        } => ACTION_CAPS | (actions & ACTION_MASK) | text_flag(text_limit.is_some()),
        Message::Notify { text } => ACTION_NOTIFY | text_flag(*text),
        Message::Request { text } => ACTION_REQUEST | text_flag(*text),
        Message::Peek => ACTION_PEEK,
        Message::Provide(text) => ACTION_PROVIDE | text_flag(text.is_some()),
        Message::Other => return None,
    };
    frame.extend_from_slice(&flags.to_be_bytes());
    match message {
        Message::Caps {
            text_limit: Some(limit),
            ..
        } => frame.extend_from_slice(&limit.to_be_bytes()),
        Message::Provide(text) => {
            let data = match text {
                Some(text) => encode_text(text)?,
                None => Vec::new(),
            };
            frame.extend_from_slice(&compress_to_vec_zlib(&data, 6));
        }
        _ => {}
    }
    let len = u32::try_from(frame.len().checked_sub(8)?).ok()?;
    if len > MAX_WIRE_BYTES {
        return None;
    }
    let signed_len = i32::try_from(len).ok()?.checked_neg()?;
    frame[4..8].copy_from_slice(&signed_len.to_be_bytes());
    Some(frame)
}

fn text_flag(text: bool) -> u32 {
    u32::from(text)
}

fn encode_text(text: &str) -> Option<Vec<u8>> {
    if text.len() > MAX_TEXT_BYTES {
        return None;
    }
    let mut data = Vec::new();
    data.extend_from_slice(&[0; 4]);
    let mut bytes = text.bytes().peekable();
    while let Some(byte) = bytes.next() {
        match byte {
            0 => return None,
            b'\r' | b'\n' => {
                if byte == b'\r' {
                    bytes.next_if_eq(&b'\n');
                }
                data.extend_from_slice(b"\r\n");
            }
            _ => data.push(byte),
        }
        if data.len() > MAX_TEXT_BYTES + 4 {
            return None;
        }
    }
    data.push(0);
    let size = u32::try_from(data.len().checked_sub(4)?).ok()?;
    data[..4].copy_from_slice(&size.to_be_bytes());
    Some(data)
}

pub(crate) fn decode(payload: &[u8]) -> Message {
    decode_payload(payload).unwrap_or(Message::Other)
}

fn decode_payload(payload: &[u8]) -> Option<Message> {
    let (flags, body) = payload.split_first_chunk::<4>()?;
    let flags = u32::from_be_bytes(*flags);
    let actions = flags & ACTION_MASK;
    let formats = flags & FORMAT_MASK;
    let text = formats & TEXT != 0;
    if actions & ACTION_CAPS != 0 {
        let (limits, tail) = body.as_chunks::<4>();
        if !tail.is_empty() || limits.len() != formats.count_ones() as usize {
            return None;
        }
        return Some(Message::Caps {
            actions,
            // UTF-8 is the lowest format bit, so its size comes first when present.
            text_limit: text.then(|| u32::from_be_bytes(limits[0])),
        });
    }
    match actions {
        ACTION_NOTIFY if body.is_empty() => Some(Message::Notify { text }),
        ACTION_REQUEST if body.is_empty() => Some(Message::Request { text }),
        ACTION_PEEK if body.is_empty() => Some(Message::Peek),
        ACTION_PROVIDE => decode_provide(formats, body),
        _ => None,
    }
}

fn decode_provide(formats: u32, body: &[u8]) -> Option<Message> {
    let data = inflate_provide(body)?;
    let mut rest = data.as_slice();
    let mut text = None;
    for format in 0..16 {
        if formats & (1 << format) == 0 {
            continue;
        }
        let (size, tail) = rest.split_first_chunk::<4>()?;
        let size = usize::try_from(u32::from_be_bytes(*size)).ok()?;
        let (field, tail) = tail.split_at_checked(size)?;
        rest = tail;
        if format == 0 {
            text = decode_text(field);
        }
    }
    rest.is_empty().then_some(Message::Provide(text))
}

fn decode_text(field: &[u8]) -> Option<String> {
    let bytes = field.strip_suffix(&[0])?;
    if bytes.len() > MAX_TEXT_BYTES || bytes.contains(&0) {
        return None;
    }
    let text = std::str::from_utf8(bytes).ok()?;
    Some(text.replace("\r\n", "\n").replace('\r', "\n"))
}

fn inflate_provide(body: &[u8]) -> Option<Vec<u8>> {
    const FLAGS: u32 = inflate_flags::TINFL_FLAG_PARSE_ZLIB_HEADER
        | inflate_flags::TINFL_FLAG_USING_NON_WRAPPING_OUTPUT_BUF;
    // Allow one extra byte to distinguish a full valid output from an oversized stream.
    const OUTPUT_LIMIT: usize = MAX_INFLATED_BYTES + 1;
    let mut inflater = DecompressorOxide::new();
    let mut output = vec![0; 4096];
    let mut input = body;
    let mut written = 0usize;
    loop {
        let (status, consumed, produced) = decompress(
            &mut inflater,
            input,
            &mut output,
            written,
            FLAGS | inflate_flags::TINFL_FLAG_HAS_MORE_INPUT,
        );
        input = input.get(consumed..)?;
        written = written.checked_add(produced)?;
        if written > MAX_INFLATED_BYTES {
            return None;
        }
        match status {
            TINFLStatus::Done if input.is_empty() => break,
            TINFLStatus::HasMoreOutput => {
                let next = output.len().saturating_mul(2).min(OUTPUT_LIMIT);
                let extra = next.checked_sub(output.len()).filter(|&n| n != 0)?;
                output.try_reserve_exact(extra).ok()?;
                output.resize(next, 0);
            }
            TINFLStatus::NeedsMoreInput
                if input.is_empty() && body.ends_with(&[0, 0, 255, 255]) =>
            {
                // TigerVNC ends each Provide at Z_SYNC_FLUSH. A final empty block and trailer
                // must complete the stream without producing more data.
                let mut end = [1, 0, 0, 255, 255, 0, 0, 0, 0];
                end[5..].copy_from_slice(&inflater.adler32()?.to_be_bytes());
                let result = decompress(&mut inflater, &end, &mut output, written, FLAGS);
                if result != (TINFLStatus::Done, end.len(), 0) {
                    return None;
                }
                break;
            }
            _ => return None,
        }
    }
    output.truncate(written);
    Some(output)
}

#[cfg(test)]
mod tests {
    use super::*;
    use miniz_oxide::inflate::decompress_to_vec_zlib;

    fn provide(formats: u32, data: &[u8]) -> Vec<u8> {
        let mut payload = (ACTION_PROVIDE | formats).to_be_bytes().to_vec();
        payload.extend_from_slice(&compress_to_vec_zlib(data, 6));
        payload
    }

    #[test]
    fn control_frame_layouts_and_capability_mask() {
        assert_eq!(ENCODING.to_be_bytes(), [0xc0, 0xa1, 0xe5, 0xce]);
        let caps = encode(&Message::Caps {
            actions: ACTION_NOTIFY | ACTION_PROVIDE | 0xffff,
            text_limit: Some(0),
        });
        assert_eq!(
            caps.unwrap(),
            [6, 0, 0, 0, 255, 255, 255, 248, 0x19, 0, 0, 1, 0, 0, 0, 0]
        );
        for (message, flags) in [
            (Message::Notify { text: true }, [8, 0, 0, 1]),
            (Message::Notify { text: false }, [8, 0, 0, 0]),
            (Message::Request { text: true }, [2, 0, 0, 1]),
            (Message::Request { text: false }, [2, 0, 0, 0]),
            (Message::Peek, [4, 0, 0, 0]),
        ] {
            let frame = encode(&message).unwrap();
            assert_eq!(frame[..8], [6, 0, 0, 0, 255, 255, 255, 252]);
            assert_eq!(frame[8..], flags);
            assert_eq!(decode(&flags), message);
        }
        assert_eq!(
            decode(&[0x01, 0, 0, 4, 0, 0, 0, 42]),
            Message::Caps {
                actions: ACTION_CAPS,
                text_limit: None,
            }
        );
        assert_eq!(decode(&[0x01, 0, 0, 1]), Message::Other);
        assert_eq!(decode(&[0x0a, 0, 0, 1]), Message::Other);
        assert_eq!(encode(&Message::Other), None);
    }

    #[test]
    fn provide_encodes_utf8_crlf_nul_and_empty_text() {
        let frame = encode(&Message::Provide(Some("é漢😀\na\r\nb\rc".into()))).unwrap();
        assert_eq!(frame[..4], [6, 0, 0, 0]);
        let len = i32::from_be_bytes(frame[4..8].try_into().unwrap());
        assert!(len < 0);
        assert_eq!(len.unsigned_abs() as usize, frame[8..].len());
        assert_eq!(frame[8..12], [0x10, 0, 0, 1]);
        let data = decompress_to_vec_zlib(&frame[12..]).unwrap();
        assert_eq!(&data[4..], "é漢😀\r\na\r\nb\r\nc\0".as_bytes());
        assert_eq!(
            u32::from_be_bytes(data[..4].try_into().unwrap()) as usize,
            data[4..].len()
        );
        assert_eq!(
            decode(&frame[8..]),
            Message::Provide(Some("é漢😀\na\nb\nc".into()))
        );
        for message in [
            Message::Provide(Some(String::new())),
            Message::Provide(None),
        ] {
            let frame = encode(&message).unwrap();
            assert_eq!(decode(&frame[8..]), message);
        }
        assert_eq!(encode(&Message::Provide(Some("a\0b".into()))), None);
    }

    #[test]
    fn provide_validates_lengths_and_text_with_multiple_formats() {
        let mixed = provide(5, b"\0\0\0\x03hi\0\0\0\0\x02\xff\xff");
        assert_eq!(decode(&mixed), Message::Provide(Some("hi".into())));
        assert_eq!(
            decode(&provide(4, b"\0\0\0\x01\xff")),
            Message::Provide(None)
        );
        for invalid_text in [
            &b"\0\0\0\x02\xff\0"[..],
            &b"\0\0\0\x01x"[..],
            &b"\0\0\0\x03a\0\0"[..],
        ] {
            assert_eq!(decode(&provide(TEXT, invalid_text)), Message::Provide(None));
        }
        for invalid_data in [
            &b"\xff\xff\xff\xff"[..],
            &b"\0\0\0\x02x"[..],
            &b"\0\0\0\x02x\0!"[..],
        ] {
            assert_eq!(decode(&provide(TEXT, invalid_data)), Message::Other);
        }

        let mut corrupt = mixed.clone();
        *corrupt.last_mut().unwrap() ^= 1;
        assert_eq!(decode(&corrupt), Message::Other);
        assert_eq!(decode(&mixed[..mixed.len() - 1]), Message::Other);
        let mut trailing = mixed;
        trailing.push(0);
        assert_eq!(decode(&trailing), Message::Other);
    }

    #[test]
    fn provide_bounds_text_after_newline_conversion_and_all_inflated_formats() {
        let text = "a".repeat(MAX_TEXT_BYTES);
        let frame = encode(&Message::Provide(Some(text.clone()))).unwrap();
        assert_eq!(decode(&frame[8..]), Message::Provide(Some(text)));
        assert_eq!(
            encode(&Message::Provide(Some("a".repeat(MAX_TEXT_BYTES + 1)))),
            None
        );
        assert_eq!(
            encode(&Message::Provide(Some("\n".repeat(MAX_TEXT_BYTES / 2 + 1)))),
            None
        );
        let inflated = vec![0; MAX_INFLATED_BYTES + 1];
        assert_eq!(
            inflate_provide(&compress_to_vec_zlib(&inflated[..MAX_INFLATED_BYTES], 6)),
            Some(inflated[..MAX_INFLATED_BYTES].to_vec())
        );
        assert_eq!(decode(&provide(TEXT, &inflated)), Message::Other);
    }
}
