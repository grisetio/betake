use std::fmt;
use std::fmt::Write as _;
use std::ops::Range;

use aho_corasick::{AhoCorasick, AhoCorasickKind};
use base64::Engine as _;
use base64::engine::general_purpose::{STANDARD, STANDARD_NO_PAD, URL_SAFE, URL_SAFE_NO_PAD};
use zeroize::Zeroize;

pub const REDACTED: &str = "[REDACTED]";

#[derive(Clone, Default)]
pub struct Scrubber {
    needles: Vec<String>,
    matcher: Option<AhoCorasick>,
}

impl fmt::Debug for Scrubber {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("Scrubber")
            .field("needles", &self.needles.len())
            .finish_non_exhaustive()
    }
}

impl Drop for Scrubber {
    fn drop(&mut self) {
        self.needles.zeroize();
    }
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
    fn push_forms(&mut self, secret: &str) {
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
        for form in forms {
            if !self.needles.contains(&form) {
                self.needles.push(form);
            }
        }
    }

    fn rebuild(&mut self) {
        self.matcher = AhoCorasick::builder()
            .kind(Some(AhoCorasickKind::NoncontiguousNFA))
            .build(&self.needles)
            .ok();
    }

    pub fn add(&mut self, secret: &str) {
        let before = self.needles.len();
        self.push_forms(secret);
        if self.needles.len() != before {
            self.rebuild();
        }
    }

    pub fn add_all<'a>(&mut self, secrets: impl IntoIterator<Item = &'a str>) {
        let before = self.needles.len();
        for secret in secrets {
            self.push_forms(secret);
        }
        if self.needles.len() != before {
            self.rebuild();
        }
    }

    pub fn is_empty(&self) -> bool {
        self.needles.is_empty()
    }

    fn ranges<'h>(&'h self, bytes: &'h [u8]) -> impl Iterator<Item = Range<usize>> + 'h {
        self.matcher
            .iter()
            .flat_map(move |matcher| matcher.find_overlapping_iter(bytes))
            .map(|found| found.range())
    }

    pub fn scrub_bytes(&self, bytes: &[u8]) -> Option<Vec<u8>> {
        self.scrub_bytes_with(bytes, [])
    }

    pub fn scrub_bytes_with<'a>(
        &self,
        bytes: &[u8],
        extras: impl IntoIterator<Item = &'a Scrubber>,
    ) -> Option<Vec<u8>> {
        let found: Vec<Range<usize>> = self
            .ranges(bytes)
            .chain(extras.into_iter().flat_map(|extra| extra.ranges(bytes)))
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
        self.scrub_with(text, [])
    }

    pub fn scrub_with<'a>(
        &self,
        text: &str,
        extras: impl IntoIterator<Item = &'a Scrubber>,
    ) -> Option<String> {
        self.scrub_bytes_with(text.as_bytes(), extras)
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
    fn debug_output_counts_needles_without_showing_them() {
        let scrubber = scrubber(&["hunter2"]);
        let shown = format!("{scrubber:?} {scrubber:#?}");
        assert!(!shown.contains("hunter2"));
        assert!(!shown.contains("aHVudGVyMg"));
        assert!(shown.starts_with("Scrubber { needles: 3, .. }"));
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

    #[test]
    fn extra_scrubbers_mask_together_with_the_permanent_one() {
        let permanent = scrubber(&["hunter2"]);
        let code = scrubber(&["2fa123"]);
        let other = scrubber(&["987654"]);
        assert_eq!(
            Some(format!("pw={REDACTED} code={REDACTED} next={REDACTED}")),
            permanent.scrub_with("pw=hunter2 code=2fa123 next=987654", [&code, &other])
        );
        assert_eq!(
            None,
            permanent.scrub_with("nothing to see", [&code, &other])
        );
        assert_eq!(
            Some(format!("<{REDACTED}>").into_bytes()),
            permanent.scrub_bytes_with(b"<MmZhMTIz>", [&code])
        );
    }

    #[test]
    fn a_needle_overlapping_across_scrubbers_is_masked_whole() {
        let permanent = scrubber(&["hunter2"]);
        let code = scrubber(&["r2fa1"]);
        assert_eq!(
            Some(format!("<{REDACTED}>")),
            permanent.scrub_with("<hunter2fa1>", [&code])
        );
        assert_eq!(
            Some(format!("<{REDACTED}>").into_bytes()),
            permanent.scrub_bytes_with(b"<hunter2fa1>", [&code])
        );
    }

    #[test]
    fn an_empty_scrubber_masks_with_its_extras_and_no_extras_masks_as_alone() {
        let code = scrubber(&["123456"]);
        let empty = Scrubber::default();
        assert_eq!(
            Some(format!("code {REDACTED}")),
            Scrubber::default().scrub_with("code 123456", [&code])
        );
        assert_eq!(
            None,
            Scrubber::default().scrub_with("code 123456", [&empty])
        );
        let permanent = scrubber(&["hunter2"]);
        let text = "pw=hunter2 code=123456";
        assert_eq!(permanent.scrub(text), permanent.scrub_with(text, []));
        assert_eq!(
            permanent.scrub_bytes(text.as_bytes()),
            permanent.scrub_bytes_with(text.as_bytes(), [])
        );
        assert_eq!(None, Scrubber::default().scrub_bytes_with(b"123456", []));
    }

    #[test]
    fn a_large_repetitive_secret_builds_and_scrubs_quickly() {
        let large = "a".repeat(20_000);
        let mut scrubber = Scrubber::default();
        scrubber.add(&large);
        assert_eq!(
            Some(format!("<{REDACTED}>")),
            scrubber.scrub(&format!("<{large}>"))
        );
    }
}
