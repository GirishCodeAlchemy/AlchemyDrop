//! Reversible mapping between on-disk names and virtual-path components.
//!
//! A Linux file name is an arbitrary byte string (no `/`, no NUL), not
//! necessarily UTF-8, while a vpath travels through JSON, URLs and browsers
//! as UTF-8 text. Dropping such files would be a silent data hole, so each
//! on-disk name has two forms (ADR 0006):
//!
//! * the **vpath component** ([`encode`]): the name itself when it is valid
//!   UTF-8, otherwise every byte that is not part of valid UTF-8 becomes
//!   [`ESCAPE`] followed by two lower-case hex digits. A literal [`ESCAPE`]
//!   character in a valid name is escaped the same way (as the three bytes of
//!   its UTF-8 form), so the mapping is injective;
//! * the **display name** ([`display`]): lossy UTF-8 (`U+FFFD` for bad bytes).
//!
//! [`decode`] is the strict inverse and only accepts the *canonical* encoding:
//! `encode(decode(c)) == c`. A hostile `%2e`-style trick such as
//! `ESCAPE "2f"` (an escaped `/`) or `ESCAPE "2e"` (an escaped `.`) is
//! therefore rejected instead of resolving to something the plain form could
//! not reach. Hidden/junk rules are applied to the decoded name by
//! [`super::is_shareable`], never to the encoded text.

use std::{
    borrow::Cow,
    ffi::{OsStr, OsString},
};

/// Marks an escaped byte in a vpath component: a Unicode noncharacter that
/// real file names practically never contain (and that is escaped if they do).
pub const ESCAPE: char = '\u{FDD0}';

/// True when `component` needs no decoding.
fn is_plain(component: &str) -> bool {
    !component.contains(ESCAPE)
}

/// The vpath component for an on-disk name.
#[must_use]
pub fn encode(name: &OsStr) -> String {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        encode_bytes(name.as_bytes())
    }
    #[cfg(not(unix))]
    {
        // Windows names are UTF-16 and always convertible; M9 revisits unpaired surrogates.
        name.to_string_lossy().replace(ESCAPE, "")
    }
}

#[cfg(unix)]
fn push_escaped(out: &mut String, byte: u8) {
    use std::fmt::Write as _;
    let _ = write!(out, "{ESCAPE}{byte:02x}");
}

/// Encodes raw name bytes (pure; unit-tested on every OS).
#[cfg(unix)]
fn encode_bytes(bytes: &[u8]) -> String {
    if let Ok(text) = std::str::from_utf8(bytes) {
        if is_plain(text) {
            return text.to_owned();
        }
    }
    let mut out = String::with_capacity(bytes.len() + 8);
    for chunk in bytes.utf8_chunks() {
        for ch in chunk.valid().chars() {
            if ch == ESCAPE {
                let mut buf = [0u8; 4];
                for b in ch.encode_utf8(&mut buf).bytes() {
                    push_escaped(&mut out, b);
                }
            } else {
                out.push(ch);
            }
        }
        for &b in chunk.invalid() {
            push_escaped(&mut out, b);
        }
    }
    out
}

/// The on-disk name for a vpath component, or `None` when the component is
/// not in canonical form (see the module documentation).
#[must_use]
pub fn decode(component: &str) -> Option<OsString> {
    if is_plain(component) {
        return Some(OsString::from(component));
    }
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStringExt;
        let bytes = decode_bytes(component)?;
        Some(OsString::from_vec(bytes))
    }
    #[cfg(not(unix))]
    {
        None
    }
}

/// Parses escapes back into bytes and checks the result is canonical.
#[cfg(unix)]
fn decode_bytes(component: &str) -> Option<Vec<u8>> {
    let mut bytes = Vec::with_capacity(component.len());
    let mut chars = component.chars();
    while let Some(ch) = chars.next() {
        if ch == ESCAPE {
            let hi = chars.next()?.to_digit(16)?;
            let lo = chars.next()?.to_digit(16)?;
            bytes.push(u8::try_from(hi * 16 + lo).ok()?);
        } else {
            let mut buf = [0u8; 4];
            bytes.extend_from_slice(ch.encode_utf8(&mut buf).as_bytes());
        }
    }
    (encode_bytes(&bytes) == component).then_some(bytes)
}

/// Lossy display name of an on-disk name (`U+FFFD` for invalid bytes).
#[must_use]
pub fn display(name: &OsStr) -> String {
    name.to_string_lossy().into_owned()
}

/// Lossy display name of a vpath component (what a person sees in a listing).
/// A component that is not canonical is returned unchanged.
#[must_use]
pub fn display_component(component: &str) -> Cow<'_, str> {
    if is_plain(component) {
        return Cow::Borrowed(component);
    }
    match decode(component) {
        Some(name) => Cow::Owned(name.to_string_lossy().into_owned()),
        None => Cow::Borrowed(component),
    }
}

/// A component as it appears inside a ZIP archive: valid text stays as is and
/// every invalid byte becomes `%XX`, so two names that differ only in their
/// bad bytes never collapse into one archive entry (a lossy name could).
#[must_use]
pub fn zip_component(component: &str) -> Cow<'_, str> {
    if is_plain(component) {
        return Cow::Borrowed(component);
    }
    #[cfg(unix)]
    {
        use std::fmt::Write as _;
        if let Some(bytes) = decode_bytes(component) {
            let mut out = String::with_capacity(bytes.len());
            for chunk in bytes.utf8_chunks() {
                out.push_str(chunk.valid());
                for b in chunk.invalid() {
                    let _ = write!(out, "%{b:02X}");
                }
            }
            return Cow::Owned(out);
        }
    }
    Cow::Borrowed(component)
}

/// [`display_component`] for every component after the first of a vpath
/// (`alias/dir/file`). The alias is plain text and is never decoded.
#[must_use]
pub fn display_last(vpath: &str) -> Cow<'_, str> {
    match vpath.rsplit_once('/') {
        Some((_, last)) => display_component(last),
        None => Cow::Borrowed(vpath),
    }
}

/// Applies [`zip_component`] to every `/`-separated component of `rest`.
#[must_use]
pub fn zip_path(rest: &str) -> Cow<'_, str> {
    if is_plain(rest) {
        return Cow::Borrowed(rest);
    }
    Cow::Owned(
        rest.split('/')
            .map(zip_component)
            .collect::<Vec<_>>()
            .join("/"),
    )
}

#[cfg(test)]
#[cfg(unix)]
mod tests {
    use super::*;
    use std::os::unix::ffi::OsStrExt;

    fn os(bytes: &[u8]) -> &OsStr {
        OsStr::from_bytes(bytes)
    }

    #[test]
    fn valid_names_are_untouched() {
        for name in ["report.pdf", "naïve ünï.txt", "日本語.txt", "a b", "x~"] {
            assert_eq!(encode(OsStr::new(name)), name);
            assert_eq!(decode(name).unwrap(), OsString::from(name));
            assert_eq!(display_component(name), name);
        }
    }

    #[test]
    fn invalid_bytes_are_escaped_and_round_trip() {
        let cases: [&[u8]; 6] = [
            b"caf\xe9.txt",             // Latin-1 e-acute
            b"\xff\xfe",                // only bad bytes
            b"a\xc3",                   // truncated 2-byte sequence at the end
            b"\xe6\x97",                // truncated 3-byte sequence
            b"ok-\xf0\x9f\x98\x80\xff", // valid emoji then a bad byte
            b"\x80",                    // lone continuation byte
        ];
        for raw in cases {
            let enc = encode(os(raw));
            assert!(enc.contains(ESCAPE), "{raw:?} -> {enc}");
            assert!(!enc.contains('/') && !enc.contains('\0'));
            assert_eq!(decode(&enc).unwrap().as_bytes(), raw, "{enc}");
        }
        assert_eq!(encode(os(b"caf\xe9.txt")), "caf\u{FDD0}e9.txt");
    }

    #[test]
    fn a_literal_escape_character_is_itself_escaped() {
        let name = format!("a{ESCAPE}b");
        let enc = encode(OsStr::new(&name));
        assert_eq!(enc, "a\u{FDD0}ef\u{FDD0}b7\u{FDD0}90b");
        assert_eq!(decode(&enc).unwrap(), OsString::from(&name));
        // ... and cannot collide with a real invalid-byte name
        assert_ne!(enc, encode(os(b"a\xefb")));
    }

    #[test]
    fn different_invalid_names_stay_different() {
        assert_ne!(encode(os(b"a\xe9")), encode(os(b"a\xe8")));
        assert_ne!(encode(os(b"a\xe9")), encode(os(b"a\xc3\xa9"))); // Latin-1 vs UTF-8 e-acute
        assert_eq!(display(os(b"a\xe9")), display(os(b"a\xe8"))); // but both look the same
    }

    #[test]
    fn only_the_canonical_form_decodes() {
        // escaped separators, dots and ordinary letters are refused
        for bad in [
            "\u{FDD0}2f",           // '/'
            "\u{FDD0}2e",           // '.'
            "\u{FDD0}00",           // NUL
            "\u{FDD0}41",           // 'A'
            "a\u{FDD0}",            // truncated escape
            "a\u{FDD0}4",           // truncated escape
            "a\u{FDD0}zz",          // not hex
            "a\u{FDD0}E9",          // upper-case hex is not canonical
            "\u{FDD0}c3\u{FDD0}a9", // escapes that spell valid UTF-8 (e-acute)
        ] {
            assert!(decode(bad).is_none(), "{bad:?}");
        }
    }

    #[test]
    fn display_is_lossy_and_zip_names_are_unique_text() {
        let enc = encode(os(b"caf\xe9.txt"));
        assert_eq!(display_component(&enc), "caf\u{FFFD}.txt");
        assert_eq!(zip_component(&enc), "caf%E9.txt");
        assert_eq!(zip_path(&format!("dir/{enc}")), "dir/caf%E9.txt");
        assert_eq!(zip_path("dir/plain.txt"), "dir/plain.txt");
        assert_eq!(display_last(&format!("root/sub/{enc}")), "caf\u{FFFD}.txt");
        assert_eq!(display_last("root"), "root");
    }

    #[test]
    fn a_non_canonical_component_is_shown_as_is() {
        assert_eq!(display_component("a\u{FDD0}2f"), "a\u{FDD0}2f");
        assert_eq!(zip_component("a\u{FDD0}2f"), "a\u{FDD0}2f");
    }

    proptest::proptest! {
        #[test]
        fn encode_decode_is_the_identity_on_any_bytes(
            bytes in proptest::collection::vec(proptest::prelude::any::<u8>(), 1..64)
        ) {
            // names cannot contain '/' or NUL
            let raw: Vec<u8> = bytes.into_iter().filter(|b| *b != b'/' && *b != 0).collect();
            let enc = encode(os(&raw));
            proptest::prop_assert!(!enc.contains('/') && !enc.contains('\0'));
            let back = decode(&enc).unwrap();
            proptest::prop_assert_eq!(back.as_bytes(), raw.as_slice());
        }

        #[test]
        fn decode_never_panics_and_only_returns_canonical_names(text in "[a-f0-9\u{FDD0}/.]{0,12}") {
            if let Some(name) = decode(&text) {
                proptest::prop_assert_eq!(encode(&name), text);
            }
        }
    }
}
