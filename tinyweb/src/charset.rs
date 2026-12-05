//! Turning the bytes of a document into text: byte-order marks, the HTTP `charset`, a `<meta>`
//! prescan, and the single-byte legacy encodings real pages still use. Multi-byte East Asian
//! encodings are out of scope (there is no font for them either); those pages decode as UTF-8
//! with replacement characters.

use crate::charset_tables::*;
use alloc::string::String;
use alloc::vec::Vec;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Encoding {
    Utf8,
    Utf16Le,
    Utf16Be,
    Latin1,
    Table(&'static [char; 128]),
}

/// Maps a charset label (`utf-8`, `ISO-8859-1`, `windows-1251`...) to an encoding.
pub fn lookup(label: &str) -> Option<Encoding> {
    let label = label.trim().trim_matches(|c| c == '"' || c == '\'').to_ascii_lowercase();
    Some(match label.as_str() {
        "utf-8" | "utf8" | "unicode-1-1-utf-8" => Encoding::Utf8,
        "utf-16le" | "utf-16" | "ucs-2" => Encoding::Utf16Le,
        "utf-16be" => Encoding::Utf16Be,
        "iso-8859-1" | "latin1" | "l1" | "us-ascii" | "ascii" | "iso_8859-1" => Encoding::Table(&WINDOWS_1252),
        "windows-1252" | "cp1252" | "x-cp1252" => Encoding::Table(&WINDOWS_1252),
        "windows-1251" | "cp1251" | "x-cp1251" => Encoding::Table(&WINDOWS_1251),
        "windows-1250" | "cp1250" => Encoding::Table(&WINDOWS_1250),
        "koi8-r" | "koi8" | "koi8-u" => Encoding::Table(&KOI8_R),
        "iso-8859-2" | "latin2" => Encoding::Table(&ISO_8859_2),
        "iso-8859-15" | "latin9" => Encoding::Table(&ISO_8859_15),
        _ => return None,
    })
}

/// The `charset=` parameter of a `Content-Type` value.
pub fn charset_of(content_type: &str) -> Option<&str> {
    let lower = content_type.to_ascii_lowercase();
    let at = lower.find("charset")?;
    let rest = content_type[at + 7..].trim_start();
    let rest = rest.strip_prefix('=')?.trim_start();
    let end = rest.find(|c: char| c == ';' || c.is_whitespace()).unwrap_or(rest.len());
    Some(rest[..end].trim_matches(|c| c == '"' || c == '\''))
}

/// Looks for `<meta charset=...>` or `<meta http-equiv=Content-Type content="...charset=...">` in the
/// first kilobyte.
fn prescan(bytes: &[u8]) -> Option<String> {
    let head: Vec<u8> = bytes[..bytes.len().min(1024)].iter().map(|b| b.to_ascii_lowercase()).collect();
    let mut from = 0;
    while let Some(at) = find(&head, b"charset", from) {
        let mut i = at + 7;
        while i < head.len() && head[i].is_ascii_whitespace() {
            i += 1;
        }
        if head.get(i) == Some(&b'=') {
            i += 1;
            while i < head.len() && (head[i].is_ascii_whitespace() || head[i] == b'"' || head[i] == b'\'') {
                i += 1;
            }
            let start = i;
            while i < head.len() && (head[i].is_ascii_alphanumeric() || matches!(head[i], b'-' | b'_' | b':' | b'.')) {
                i += 1;
            }
            if i > start {
                return Some(String::from_utf8_lossy(&head[start..i]).into_owned());
            }
        }
        from = at + 7;
    }
    None
}

fn find(hay: &[u8], needle: &[u8], from: usize) -> Option<usize> {
    if hay.len() < needle.len() {
        return None;
    }
    (from..=hay.len() - needle.len()).find(|&at| &hay[at..at + needle.len()] == needle)
}

/// Decodes a document. Order of preference: a byte-order mark, the `Content-Type` charset, the
/// `<meta>` prescan, then UTF-8 if the bytes are valid UTF-8 and windows-1252 if they are not.
pub fn decode(bytes: &[u8], content_type: Option<&str>) -> String {
    if let Some(rest) = bytes.strip_prefix(&[0xef, 0xbb, 0xbf]) {
        return String::from_utf8_lossy(rest).into_owned();
    }
    if let Some(rest) = bytes.strip_prefix(&[0xff, 0xfe]) {
        return utf16(rest, false);
    }
    if let Some(rest) = bytes.strip_prefix(&[0xfe, 0xff]) {
        return utf16(rest, true);
    }
    let declared = content_type.and_then(charset_of).and_then(lookup).or_else(|| prescan(bytes).as_deref().and_then(lookup));
    match declared {
        Some(Encoding::Utf8) => String::from_utf8_lossy(bytes).into_owned(),
        Some(Encoding::Utf16Le) => utf16(bytes, false),
        Some(Encoding::Utf16Be) => utf16(bytes, true),
        Some(Encoding::Latin1) => bytes.iter().map(|&b| b as char).collect(),
        Some(Encoding::Table(table)) => single_byte(bytes, table),
        None => match core::str::from_utf8(bytes) {
            Ok(text) => String::from(text),
            Err(_) => single_byte(bytes, &WINDOWS_1252),
        },
    }
}

fn single_byte(bytes: &[u8], table: &[char; 128]) -> String {
    bytes.iter().map(|&b| if b < 0x80 { b as char } else { table[(b - 0x80) as usize] }).collect()
}

fn utf16(bytes: &[u8], big_endian: bool) -> String {
    let units = bytes.chunks_exact(2).map(|pair| if big_endian { u16::from_be_bytes([pair[0], pair[1]]) } else { u16::from_le_bytes([pair[0], pair[1]]) });
    char::decode_utf16(units).map(|c| c.unwrap_or('\u{fffd}')).collect()
}
