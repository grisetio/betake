use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use sha1::{Digest, Sha1};

use crate::headers::Listed;

const KEY_BYTES: usize = 16;
const VERSION: &str = "13";
const GUID: &[u8] = b"258EAFA5-E914-47DA-95CA-C5AB0DC85B11";
const UPGRADE: &str = "upgrade";
const WEBSOCKET: &str = "websocket";
const PROTOCOL: &str = "sec-websocket-protocol";

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Accept {
    key: String,
    protocols: Vec<String>,
    extensions: Vec<String>,
}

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
        Some(Self {
            key: STANDARD.encode(digest.finalize()),
            protocols: protocols(headers)?,
            extensions: extensions(headers)?,
        })
    }

    pub(crate) fn confirmed_by(&self, headers: &[httparse::Header<'_>]) -> bool {
        let upgraded =
            Listed::of(headers, "upgrade").is_some_and(|upgrade| upgrade.tokens() == [WEBSOCKET]);
        let connection =
            Listed::of(headers, "connection").is_some_and(|connection| connection.names(UPGRADE));
        upgraded
            && connection
            && only(headers, "sec-websocket-accept") == Some(self.key.as_str())
            && self.offered_protocol(headers)
            && extensions(headers).is_some_and(|chosen| {
                chosen
                    .iter()
                    .all(|extension| self.extensions.contains(extension))
            })
    }

    fn offered_protocol(&self, headers: &[httparse::Header<'_>]) -> bool {
        let chosen = headers
            .iter()
            .any(|header| header.name.eq_ignore_ascii_case(PROTOCOL));
        !chosen
            || only(headers, PROTOCOL)
                .is_some_and(|chosen| self.protocols.iter().any(|offered| offered == chosen))
    }
}

fn protocols(headers: &[httparse::Header<'_>]) -> Option<Vec<String>> {
    let mut offered = Vec::new();
    for header in headers
        .iter()
        .filter(|header| header.name.eq_ignore_ascii_case(PROTOCOL))
    {
        offered.extend(
            std::str::from_utf8(header.value)
                .ok()?
                .split(',')
                .map(|protocol| protocol.trim_matches([' ', '\t']))
                .filter(|protocol| !protocol.is_empty())
                .map(str::to_owned),
        );
    }
    Some(offered)
}

fn extensions(headers: &[httparse::Header<'_>]) -> Option<Vec<String>> {
    Some(
        Listed::of(headers, "sec-websocket-extensions")?
            .tokens()
            .iter()
            .map(|extension| {
                extension
                    .split(';')
                    .next()
                    .unwrap_or_default()
                    .trim_matches([' ', '\t'])
                    .to_owned()
            })
            .collect(),
    )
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
            Some("s3pPLMBiTxaQ9kYGzzhZRbK+xOo="),
            accept.as_ref().map(|accept| accept.key.as_str())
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
        let accept = Accept::asked(&parsed(&headers(
            "Sec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13",
        )))
        .unwrap();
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
            "Upgrade: websocket\r\nConnection: Upgrade\r\n\
             Sec-WebSocket-Accept: s3pPLMBiTxaQ9kYGzzhZRbK+xOo=\r\nSec-WebSocket-Protocol: chat",
            "Upgrade: websocket\r\nConnection: Upgrade\r\n\
             Sec-WebSocket-Accept: s3pPLMBiTxaQ9kYGzzhZRbK+xOo=\r\n\
             Sec-WebSocket-Extensions: permessage-deflate",
        ] {
            assert!(
                !accept.confirmed_by(&parsed(&headers(switched))),
                "{switched:?}"
            );
        }
    }

    #[test]
    fn a_switch_selects_only_a_subprotocol_and_extensions_the_client_offered() {
        let accept = Accept::asked(&parsed(&headers(
            "Sec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\n\
             Sec-WebSocket-Protocol: chat, superchat\r\nSec-WebSocket-Protocol: v2\r\n\
             Sec-WebSocket-Extensions: permessage-deflate; client_max_window_bits, x-webkit",
        )))
        .unwrap();
        let switched = "Upgrade: websocket\r\nConnection: Upgrade\r\n\
            Sec-WebSocket-Accept: s3pPLMBiTxaQ9kYGzzhZRbK+xOo=";
        for selected in [
            "",
            "\r\nSec-WebSocket-Protocol: superchat",
            "\r\nSec-WebSocket-Protocol: v2",
            "\r\nSec-WebSocket-Extensions: permessage-deflate; server_no_context_takeover",
            "\r\nSec-WebSocket-Protocol: chat\r\n\
             Sec-WebSocket-Extensions: Permessage-Deflate, x-webkit",
        ] {
            assert!(
                accept.confirmed_by(&parsed(&headers(&format!("{switched}{selected}")))),
                "{selected:?}"
            );
        }
        for selected in [
            "\r\nSec-WebSocket-Protocol: Chat",
            "\r\nSec-WebSocket-Protocol: graphql-ws",
            "\r\nSec-WebSocket-Protocol: chat, superchat",
            "\r\nSec-WebSocket-Protocol: chat\r\nSec-WebSocket-Protocol: chat",
            "\r\nSec-WebSocket-Extensions: permessage-deflate, x-unoffered",
            "\r\nSec-WebSocket-Extensions: client_max_window_bits",
        ] {
            assert!(
                !accept.confirmed_by(&parsed(&headers(&format!("{switched}{selected}")))),
                "{selected:?}"
            );
        }
    }
}
