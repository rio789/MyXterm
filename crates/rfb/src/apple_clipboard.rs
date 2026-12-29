//! Text subset of the Apple RFB 3.889 packed pasteboard.
//! Wire reference: zDesk's apple-vnc-889.md, “The pasteboard”.
use miniz_oxide::deflate::{core::CompressorOxide, stream::deflate};
use miniz_oxide::inflate::TINFLStatus;
use miniz_oxide::inflate::core::{DecompressorOxide, decompress, inflate_flags};
use miniz_oxide::{DataFormat, MZFlush, MZStatus};

pub const REQUEST: u8 = 0x0b;
pub const PACKED: u8 = 0x1f;
pub const HEADER: usize = 16;
pub const ARCHIVE_LIMIT: u32 = 4 << 20;
pub const WIRE_LIMIT: u32 = 100 << 20;
const UTF8: &[u8] = b"public.utf8-plain-text";
const UTF16: &[u8] = b"public.utf16-plain-text";

pub fn supports(name: &[u8], command: u8) -> bool {
    if name.len() < 22 || !name.starts_with(&[0, 0]) || command >= 128 {
        return false;
    }
    let index = 6usize.saturating_add(usize::from(command / 8));
    name[index] & (0x80 >> (command % 8)) != 0
}

pub fn request(id: u32) -> [u8; 8] {
    let mut frame = [0; 8];
    frame[0] = REQUEST;
    frame[4..].copy_from_slice(&id.to_be_bytes());
    frame
}

pub fn text_frame(text: &str) -> Option<Vec<u8>> {
    if text.len() > 64 << 10 || text.contains('\0') {
        return None;
    }
    let mut archive = Vec::new();
    if !text.is_empty() {
        archive.extend_from_slice(&1u32.to_be_bytes());
        archive.extend_from_slice(&u32::try_from(UTF8.len()).ok()?.to_be_bytes());
        archive.extend_from_slice(UTF8);
        archive.extend_from_slice(&[0; 8]);
        archive.extend_from_slice(&u32::try_from(text.len()).ok()?.to_be_bytes());
        archive.extend_from_slice(text.as_bytes());
    }
    let mut compressor = Box::<CompressorOxide>::default();
    compressor.set_format_and_level(DataFormat::Zlib, 6);
    // A sync-flushed stream has no final block or Adler-32 trailer.
    let mut compressed = vec![0; 128 << 10];
    let result = deflate(&mut compressor, &archive, &mut compressed, MZFlush::Sync);
    if result.status != Ok(MZStatus::Ok)
        || result.bytes_consumed != archive.len()
        || result.bytes_written == compressed.len()
    {
        return None;
    }
    let mut frame = vec![0; HEADER];
    frame[0] = PACKED;
    frame[8..12].copy_from_slice(&u32::try_from(archive.len()).ok()?.to_be_bytes());
    frame[12..16].copy_from_slice(&u32::try_from(result.bytes_written).ok()?.to_be_bytes());
    frame.extend_from_slice(compressed.get(..result.bytes_written)?);
    Some(frame)
}

pub(crate) fn decode(size: u32, compressed: &[u8]) -> Option<String> {
    if size > ARCHIVE_LIMIT || compressed.len() > ARCHIVE_LIMIT as usize {
        return None;
    }
    let mut archive = vec![0; usize::try_from(size).ok()?.saturating_add(1)];
    let mut inflater = DecompressorOxide::new();
    let (status, read, written) = decompress(
        &mut inflater,
        compressed,
        &mut archive,
        0,
        inflate_flags::TINFL_FLAG_PARSE_ZLIB_HEADER
            | inflate_flags::TINFL_FLAG_USING_NON_WRAPPING_OUTPUT_BUF
            | inflate_flags::TINFL_FLAG_HAS_MORE_INPUT,
    );
    if written != usize::try_from(size).ok()?
        || read != compressed.len()
        || !(status == TINFLStatus::Done
            || (status == TINFLStatus::NeedsMoreInput && compressed.ends_with(&[0, 0, 255, 255])))
    {
        return None;
    }
    scrap_text(archive.get(..written)?)
}

fn number(bytes: &mut &[u8]) -> Option<u32> {
    let (head, tail) = bytes.split_at_checked(4)?;
    *bytes = tail;
    Some(u32::from_be_bytes(head.try_into().ok()?))
}

fn field<'a>(bytes: &mut &'a [u8]) -> Option<&'a [u8]> {
    let len = usize::try_from(number(bytes)?).ok()?;
    let (value, tail) = bytes.split_at_checked(len)?;
    *bytes = tail;
    Some(value)
}

fn scrap_text(mut bytes: &[u8]) -> Option<String> {
    while !bytes.is_empty() {
        for _ in 0..number(&mut bytes)? {
            let kind = field(&mut bytes)?;
            number(&mut bytes)?; // Translation flag.
            for _ in 0..number(&mut bytes)? {
                field(&mut bytes)?;
                field(&mut bytes)?;
            }
            let data = field(&mut bytes)?;
            if data.is_empty() || data.len() > crate::update::MAX_CUT_TEXT as usize {
                continue;
            }
            let text = match kind {
                UTF8 | b"public.plain-text" | b"NSStringPboardType" => {
                    std::str::from_utf8(data).ok().map(str::to_owned)
                }
                UTF16 | b"public.utf16-external-plain-text" => {
                    let (data, little_endian) = if let Some(body) = data.strip_prefix(&[255, 254]) {
                        (body, true)
                    } else {
                        (data.strip_prefix(&[254, 255]).unwrap_or(data), false)
                    };
                    data.len()
                        .is_multiple_of(2)
                        .then(|| {
                            let units: Vec<_> = data
                                .chunks_exact(2)
                                .map(|b| {
                                    let pair = [b[0], b[1]];
                                    if little_endian {
                                        u16::from_le_bytes(pair)
                                    } else {
                                        u16::from_be_bytes(pair)
                                    }
                                })
                                .collect();
                            String::from_utf16(&units).ok()
                        })
                        .flatten()
                }
                _ => None,
            };
            if let Some(text) = text
                && text.len() <= crate::update::MAX_CUT_TEXT as usize
                && !text.contains('\0')
            {
                return Some(text);
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip_native_sync_flush() {
        let text = "Apple 剪贴板 🌉\n";
        let frame = text_frame(text).unwrap();
        assert_eq!(frame[0], PACKED);
        let size = u32::from_be_bytes(frame[8..12].try_into().unwrap());
        assert_eq!(decode(size, &frame[HEADER..]).as_deref(), Some(text));
        assert_eq!(decode(size.saturating_add(1), &frame[HEADER..]), None);
        assert_eq!(
            decode(size, &frame[HEADER..frame.len().saturating_sub(1)]),
            None
        );
    }
}
