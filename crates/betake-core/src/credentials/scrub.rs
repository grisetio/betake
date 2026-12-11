use std::fmt::Write as _;
use std::ops::Range;

use aho_corasick::AhoCorasick;
use base64::Engine as _;
use base64::engine::general_purpose::{STANDARD, STANDARD_NO_PAD, URL_SAFE, URL_SAFE_NO_PAD};

pub const REDACTED: &str = "[REDACTED]";

#[derive(Debug, Clone, Default)]
pub struct Scrubber {
    needles: Vec<String>,
    matcher: Option<AhoCorasick>,
}

fn merged(mut found: Vec<Range<usize>>) -> Vec<Range<usize>> {
    found.sort_unstable_by_key(|range| range.start);
    let mut joined: Vec<Range<usize>> = Vec::with_capacity(found.len());
    for range in found {
        match joined.last_mut() {
            Some(last) if range.start <= last.end => last.end = last.end.max(range.end),
            Some(_) | None => joined.push(range),
        }
    }
    joined
}

fn unreserved(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~')
}

fn percent_encoded(secret: &str, upper: bool, form: bool) -> String {
    let mut encoded = String::with_capacity(secret.len() * 3);
    for byte in secret.bytes() {
        if unreserved(byte) {
            encoded.push(char::from(byte));
        } else if form && byte == b' ' {
            encoded.push('+');
        } else if upper {
            let _ = write!(encoded, "%{byte:02X}");
        } else {
            let _ = write!(encoded, "%{byte:02x}");
        }
    }
    encoded
}

fn json_escaped(secret: &str, ascii: bool, solidus: bool) -> String {
    let mut escaped = String::with_capacity(secret.len() + 2);
    for character in secret.chars() {
        match character {
            '"' => escaped.push_str("\\\""),
            '\\' => escaped.push_str("\\\\"),
            '/' if solidus => escaped.push_str("\\/"),
            '\n' => escaped.push_str("\\n"),
            '\r' => escaped.push_str("\\r"),
            '\t' => escaped.push_str("\\t"),
            '\u{8}' => escaped.push_str("\\b"),
            '\u{c}' => escaped.push_str("\\f"),
            control if u32::from(control) < 0x20 => {
                let _ = write!(escaped, "\\u{:04x}", u32::from(control));
            }
            wide if ascii && !wide.is_ascii() => {
                let mut units = [0_u16; 2];
                for unit in wide.encode_utf16(&mut units) {
                    let _ = write!(escaped, "\\u{unit:04x}");
                }
            }
            plain => escaped.push(plain),
        }
    }
    escaped
}

impl Scrubber {
    pub fn add(&mut self, secret: &str) {
        if secret.is_empty() {
            return;
        }
        let bytes = secret.as_bytes();
        let forms = [
            secret.to_owned(),
            percent_encoded(secret, true, false),
            percent_encoded(secret, false, false),
            percent_encoded(secret, true, true),
            STANDARD.encode(bytes),
            STANDARD_NO_PAD.encode(bytes),
            URL_SAFE.encode(bytes),
            URL_SAFE_NO_PAD.encode(bytes),
            json_escaped(secret, false, false),
            json_escaped(secret, true, false),
            json_escaped(secret, true, true),
        ];
        let before = self.needles.len();
        for form in forms {
            if !self.needles.contains(&form) {
                self.needles.push(form);
            }
        }
        if self.needles.len() != before {
            self.matcher = AhoCorasick::new(&self.needles).ok();
        }
    }

    pub fn is_empty(&self) -> bool {
        self.needles.is_empty()
    }

    pub fn scrub_bytes(&self, bytes: &[u8]) -> Option<Vec<u8>> {
        let matcher = self.matcher.as_ref()?;
        let found: Vec<Range<usize>> = matcher
            .find_overlapping_iter(bytes)
            .map(|found| found.range())
            .collect();
        if found.is_empty() {
            return None;
        }
        let mut scrubbed = Vec::with_capacity(bytes.len());
        let mut kept = 0;
        for range in merged(found) {
            scrubbed.extend_from_slice(bytes.get(kept..range.start).unwrap_or_default());
            scrubbed.extend_from_slice(REDACTED.as_bytes());
            kept = range.end;
        }
        scrubbed.extend_from_slice(bytes.get(kept..).unwrap_or_default());
        Some(scrubbed)
    }

    pub fn scrub(&self, text: &str) -> Option<String> {
        self.scrub_bytes(text.as_bytes())
            .map(|scrubbed| String::from_utf8_lossy(&scrubbed).into_owned())
    }

    pub fn scrubbed(&self, text: &str) -> String {
        self.scrub(text).unwrap_or_else(|| text.to_owned())
    }
}

#[cfg(test)]
mod tests {
    use super::{REDACTED, Scrubber};

    fn scrubber(secrets: &[&str]) -> Scrubber {
        let mut scrubber = Scrubber::default();
        for secret in secrets {
            scrubber.add(secret);
        }
        scrubber
    }

    #[test]
    fn every_encoding_of_a_secret_is_masked() {
        let scrubber = scrubber(&["p@ss w/\"ord\u{e9}"]);
        for text in [
            "p@ss w/\"ord\u{e9}",
            "p%40ss%20w%2F%22ord%C3%A9",
            "p%40ss%20w%2f%22ord%c3%a9",
            "p%40ss+w%2F%22ord%C3%A9",
            "cEBzcyB3LyJvcmTDqQ==",
            "cEBzcyB3LyJvcmTDqQ",
            "p@ss w/\\\"ord\u{e9}",
            "p@ss w/\\\"ord\\u00e9",
            "p@ss w\\/\\\"ord\\u00e9",
        ] {
            assert_eq!(
                Some(format!("<{REDACTED}>")),
                scrubber.scrub(&format!("<{text}>")),
                "{text}"
            );
        }
    }

    #[test]
    fn text_without_a_secret_is_left_alone_and_an_empty_secret_is_ignored() {
        let scrubber = scrubber(&["", "hunter2"]);
        assert_eq!(None, scrubber.scrub("nothing to see"));
        assert_eq!(
            format!("user={REDACTED}&again={REDACTED}"),
            scrubber.scrubbed("user=hunter2&again=aHVudGVyMg==")
        );
        assert!(Scrubber::default().is_empty());
    }

    #[test]
    fn a_longer_secret_is_masked_before_a_shorter_one_inside_it() {
        let scrubber = scrubber(&["abc", "abcdef"]);
        assert_eq!(Some(REDACTED.to_owned()), scrubber.scrub("abcdef"));
    }

    #[test]
    fn overlapping_secrets_are_masked_together_so_no_tail_is_left() {
        let scrubber = scrubber(&["hunter2", "xhunt"]);
        assert_eq!(Some(format!("<{REDACTED}>")), scrubber.scrub("<xhunter2>"));
    }

    #[test]
    fn raw_bytes_are_scrubbed_around_bytes_that_are_not_utf8() {
        let scrubber = scrubber(&["hunter2"]);
        let mut bytes = vec![0xff, 0xfe, b'('];
        bytes.extend_from_slice(b"hunter2");
        bytes.extend_from_slice(&[0xc3, b')', 0x80]);
        bytes.extend_from_slice(b"aHVudGVyMg==");
        let mut expected = vec![0xff, 0xfe, b'('];
        expected.extend_from_slice(REDACTED.as_bytes());
        expected.extend_from_slice(&[0xc3, b')', 0x80]);
        expected.extend_from_slice(REDACTED.as_bytes());
        assert_eq!(Some(expected), scrubber.scrub_bytes(&bytes));
        assert_eq!(None, scrubber.scrub_bytes(&[0xff, b'x']));
        assert_eq!(None, Scrubber::default().scrub_bytes(b"hunter2"));
    }
}
