use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use sha1::{Digest, Sha1};

use crate::headers::Listed;

const KEY_BYTES: usize = 16;
const VERSION: &str = "13";
const GUID: &[u8] = b"258EAFA5-E914-47DA-95CA-C5AB0DC85B11";
const UPGRADE: &str = "upgrade";
const WEBSOCKET: &str = "websocket";

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Accept(String);

impl Accept {
    pub(crate) fn asked(headers: &[httparse::Header<'_>]) -> Option<Self> {
        let key = only(headers, "sec-websocket-key")?;
        let version = only(headers, "sec-websocket-version")?;
        let decoded = STANDARD.decode(key).ok()?;
        if version != VERSION || decoded.len() != KEY_BYTES {
            return None;
        }
        let mut digest = Sha1::new();
        digest.update(key.as_bytes());
        digest.update(GUID);
        Some(Self(STANDARD.encode(digest.finalize())))
    }

    pub(crate) fn confirmed_by(&self, headers: &[httparse::Header<'_>]) -> bool {
        let upgraded =
            Listed::of(headers, "upgrade").is_some_and(|upgrade| upgrade.tokens() == [WEBSOCKET]);
        let connection =
            Listed::of(headers, "connection").is_some_and(|connection| connection.names(UPGRADE));
        upgraded && connection && only(headers, "sec-websocket-accept") == Some(self.0.as_str())
    }
}

fn only<'header>(headers: &[httparse::Header<'header>], name: &str) -> Option<&'header str> {
    let mut named = headers
        .iter()
        .filter(|header| header.name.eq_ignore_ascii_case(name));
    match (named.next(), named.next()) {
        (Some(header), None) => std::str::from_utf8(header.value)
            .ok()
            .map(|value| value.trim_matches([' ', '\t'])),
        (None | Some(_), _) => None,
    }
}

#[cfg(test)]
mod tests {
    use super::Accept;

    fn headers(text: &str) -> Vec<(String, String)> {
        text.split("\r\n")
            .filter_map(|line| line.split_once(": "))
            .map(|(name, value)| (name.to_owned(), value.to_owned()))
            .collect()
    }

    fn parsed(pairs: &[(String, String)]) -> Vec<httparse::Header<'_>> {
        pairs
            .iter()
            .map(|(name, value)| httparse::Header {
                name,
                value: value.as_bytes(),
            })
            .collect()
    }

    #[test]
    fn a_handshake_asks_with_one_sixteen_byte_key_and_version_13() {
        let sample =
            headers("Sec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13");
        let accept = Accept::asked(&parsed(&sample));
        assert_eq!(
            Some(Accept("s3pPLMBiTxaQ9kYGzzhZRbK+xOo=".to_owned())),
            accept
        );
        for asked in [
            "Sec-WebSocket-Version: 13",
            "Sec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==",
            "Sec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 8",
            "Sec-WebSocket-Key: c2hvcnQ=\r\nSec-WebSocket-Version: 13",
            "Sec-WebSocket-Key: not base64!\r\nSec-WebSocket-Version: 13",
            "Sec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n\
             Sec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13",
        ] {
            assert_eq!(None, Accept::asked(&parsed(&headers(asked))), "{asked:?}");
        }
    }

    #[test]
    fn a_switch_confirms_only_the_handshake_that_was_asked() {
        let accept = Accept("s3pPLMBiTxaQ9kYGzzhZRbK+xOo=".to_owned());
        let confirmed = headers(
            "Upgrade: WebSocket\r\nConnection: keep-alive, Upgrade\r\n\
             Sec-WebSocket-Accept: s3pPLMBiTxaQ9kYGzzhZRbK+xOo=",
        );
        assert!(accept.confirmed_by(&parsed(&confirmed)));
        for switched in [
            "",
            "Upgrade: websocket\r\nConnection: Upgrade",
            "Upgrade: websocket\r\nConnection: Upgrade\r\n\
             Sec-WebSocket-Accept: AAAAAAAAAAAAAAAAAAAAAAAAAAA=",
            "Upgrade: h2c\r\nConnection: Upgrade\r\n\
             Sec-WebSocket-Accept: s3pPLMBiTxaQ9kYGzzhZRbK+xOo=",
            "Upgrade: websocket\r\nConnection: close\r\n\
             Sec-WebSocket-Accept: s3pPLMBiTxaQ9kYGzzhZRbK+xOo=",
            "Upgrade: websocket\r\nConnection: Upgrade\r\n\
             Sec-WebSocket-Accept: s3pPLMBiTxaQ9kYGzzhZRbK+xOo=\r\n\
             Sec-WebSocket-Accept: s3pPLMBiTxaQ9kYGzzhZRbK+xOo=",
        ] {
            assert!(
                !accept.confirmed_by(&parsed(&headers(switched))),
                "{switched:?}"
            );
        }
    }
}
