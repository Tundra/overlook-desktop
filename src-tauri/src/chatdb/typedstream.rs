//! Decoder for the `message.attributedBody` column.
//!
//! On modern macOS the `message.text` column is frequently NULL and the real
//! message content lives in `attributedBody`: an Apple `typedstream`
//! (`NSArchiver`) serialization of an `NSMutableAttributedString`.
//!
//! A full typedstream parser is a large amount of work. This is the pragmatic
//! subset used by every tool in the wild (ported from `mac_messages_mcp`'s
//! `extract_body_from_attributed`, `messages.py:92-165`; its license is in
//! `THIRD_PARTY_NOTICES.md`): locate the first
//! `NSString` class marker, skip its 5-byte header, read a variable-length
//! integer, and take that many bytes of UTF-8.
//!
//! Layout after the `NSString` marker:
//!   `\x01 <byte> \x84 \x01 +` then a length, then the UTF-8 payload.
//!
//! Length encoding of the first byte:
//!   `< 0x80` — the byte itself is the length
//!   `0x81`   — next 2 bytes, little-endian
//!   `0x82`   — next 3 bytes, little-endian
//!   `0x83`   — next 4 bytes, little-endian

const MARKER: &[u8] = b"NSString";
const HEADER_LEN: usize = 5;

/// Extract the message body from an `attributedBody` blob.
///
/// Returns `None` when the blob has no readable string payload — which is
/// normal and expected for attachment-only messages and app/balloon payloads.
pub fn decode_attributed_body(blob: &[u8]) -> Option<String> {
    let idx = find_subsequence(blob, MARKER)?;
    let mut pos = idx.checked_add(MARKER.len())?.checked_add(HEADER_LEN)?;

    let length_byte = *blob.get(pos)?;
    pos += 1;

    let text_length = match length_byte {
        n if n < 0x80 => n as usize,
        0x81 => read_le(blob, pos, 2)?,
        0x82 => read_le(blob, pos, 3)?,
        0x83 => read_le(blob, pos, 4)?,
        _ => return None,
    };
    pos += match length_byte {
        n if n < 0x80 => 0,
        0x81 => 2,
        0x82 => 3,
        0x83 => 4,
        _ => unreachable!(),
    };

    let end = pos.checked_add(text_length)?;
    let bytes = blob.get(pos..end)?;

    // `from_utf8_lossy` mirrors the reference implementation's
    // `errors="replace"` — a mangled tail is better than dropping the message.
    let text = String::from_utf8_lossy(bytes).into_owned();
    if text.is_empty() {
        None
    } else {
        Some(text)
    }
}

fn read_le(blob: &[u8], pos: usize, n: usize) -> Option<usize> {
    let bytes = blob.get(pos..pos.checked_add(n)?)?;
    let mut value = 0usize;
    for (i, b) in bytes.iter().enumerate() {
        value |= (*b as usize) << (8 * i);
    }
    Some(value)
}

fn find_subsequence(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || haystack.len() < needle.len() {
        return None;
    }
    haystack.windows(needle.len()).position(|w| w == needle)
}

/// U+FFFC marks an inline attachment; it carries no text and renders blank.
const OBJECT_REPLACEMENT: char = '\u{FFFC}';

/// Prefer the plain `text` column, falling back to decoding `attributedBody`.
/// Attachment placeholders are stripped; a body that was only placeholders
/// resolves to `None` (the attachment metadata travels separately).
pub fn resolve_body(text: Option<String>, attributed: Option<&[u8]>) -> Option<String> {
    let raw = match text {
        Some(t) if !t.trim().is_empty() => Some(t),
        _ => attributed.and_then(decode_attributed_body),
    }?;
    if !raw.contains(OBJECT_REPLACEMENT) {
        return Some(raw);
    }
    let cleaned = raw.replace(OBJECT_REPLACEMENT, "");
    let trimmed = cleaned.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Build a blob shaped like the real thing: some leading archive bytes, the
    /// `NSString` marker, the 5-byte header, a length, then the payload.
    fn blob_with(text: &[u8], length_prefix: &[u8]) -> Vec<u8> {
        let mut b = Vec::new();
        b.extend_from_slice(b"\x04\x0bstreamtyped\x81\xe8\x03\x84\x01\x40\x84\x84\x84");
        b.extend_from_slice(MARKER);
        b.extend_from_slice(&[0x01, 0x94, 0x84, 0x01, b'+']); // 5-byte header
        b.extend_from_slice(length_prefix);
        b.extend_from_slice(text);
        b.extend_from_slice(b"\x86\x84\x02iI");
        b
    }

    #[test]
    fn decodes_short_string() {
        let blob = blob_with(b"Hello there", &[11]);
        assert_eq!(
            decode_attributed_body(&blob).as_deref(),
            Some("Hello there")
        );
    }

    #[test]
    fn decodes_two_byte_length() {
        let text = "a".repeat(300);
        // 300 = 0x012C -> little-endian [0x2C, 0x01]
        let blob = blob_with(text.as_bytes(), &[0x81, 0x2C, 0x01]);
        assert_eq!(
            decode_attributed_body(&blob).as_deref(),
            Some(text.as_str())
        );
    }

    #[test]
    fn decodes_three_byte_length() {
        let text = "b".repeat(70_000);
        // 70000 = 0x011170 -> [0x70, 0x11, 0x01]
        let blob = blob_with(text.as_bytes(), &[0x82, 0x70, 0x11, 0x01]);
        assert_eq!(
            decode_attributed_body(&blob).as_deref(),
            Some(text.as_str())
        );
    }

    #[test]
    fn decodes_multibyte_utf8() {
        let text = "héllo 👋 wörld";
        let blob = blob_with(text.as_bytes(), &[u8::try_from(text.len()).unwrap()]);
        assert_eq!(decode_attributed_body(&blob).as_deref(), Some(text));
    }

    #[test]
    fn returns_none_without_marker() {
        assert_eq!(decode_attributed_body(b"no marker here"), None);
    }

    #[test]
    fn returns_none_on_empty_payload() {
        let blob = blob_with(b"", &[0]);
        assert_eq!(decode_attributed_body(&blob), None);
    }

    /// A truncated blob must not panic — these come off disk and can be
    /// anything.
    #[test]
    fn handles_truncation_without_panicking() {
        let full = blob_with(b"Hello there", &[11]);
        for cut in 0..full.len() {
            let _ = decode_attributed_body(&full[..cut]);
        }
    }

    #[test]
    fn declared_length_beyond_buffer_is_rejected() {
        let blob = blob_with(b"short", &[200]);
        assert_eq!(decode_attributed_body(&blob), None);
    }

    #[test]
    fn resolve_body_prefers_text_column() {
        let blob = blob_with(b"from blob", &[9]);
        let got = resolve_body(Some("from text".into()), Some(&blob));
        assert_eq!(got.as_deref(), Some("from text"));
    }

    #[test]
    fn resolve_body_strips_attachment_placeholders() {
        assert_eq!(resolve_body(Some("\u{FFFC}".into()), None), None);
        assert_eq!(
            resolve_body(Some("yup here you go: \u{FFFC}".into()), None).as_deref(),
            Some("yup here you go:")
        );
        assert_eq!(
            resolve_body(Some("\u{FFFC}check this out".into()), None).as_deref(),
            Some("check this out")
        );
    }

    #[test]
    fn resolve_body_falls_back_for_null_and_blank_text() {
        let blob = blob_with(b"from blob", &[9]);
        assert_eq!(
            resolve_body(None, Some(&blob)).as_deref(),
            Some("from blob")
        );
        assert_eq!(
            resolve_body(Some("   ".into()), Some(&blob)).as_deref(),
            Some("from blob")
        );
    }
}
