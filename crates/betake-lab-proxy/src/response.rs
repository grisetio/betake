use crate::body::Framing;
use crate::headers::{Length, Listed, content_length, end_to_end, write};
use crate::websocket::Accept;

pub(crate) const MAX_RESPONSE_HEAD_BYTES: usize = 64 * 1024;
const MAX_HEADERS: usize = 128;
const SWITCHING: u16 = 101;
const NO_CONTENT: u16 = 204;
const NOT_MODIFIED: u16 = 304;
const CHUNKED: &str = "chunked";

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Reply {
    Partial,
    Malformed,
    Unconfirmed,
    Complete(Response),
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Response {
    pub(crate) status: u16,
    pub(crate) head: Vec<u8>,
    pub(crate) framing: Framing,
    pub(crate) length: usize,
}

impl Response {
    pub(crate) fn switches(&self) -> bool {
        self.status == SWITCHING
    }

    pub(crate) fn interim(&self) -> bool {
        (100..200).contains(&self.status)
    }
}

pub(crate) fn parse_response(buffer: &[u8], head_only: bool, upgrade: Option<&Accept>) -> Reply {
    let mut headers = [httparse::EMPTY_HEADER; MAX_HEADERS];
    let mut parsed = httparse::Response::new(&mut headers);
    let length = match parsed.parse(buffer) {
        Ok(httparse::Status::Complete(length)) => length,
        Ok(httparse::Status::Partial) => return Reply::Partial,
        Err(_) => return Reply::Malformed,
    };
    let (Some(status), Some(version)) = (parsed.code, parsed.version) else {
        return Reply::Malformed;
    };
    if status == SWITCHING {
        if version != 1 || !upgrade.is_some_and(|accept| accept.confirmed_by(parsed.headers)) {
            return Reply::Unconfirmed;
        }
        return Reply::Complete(Response {
            status,
            head: buffer.get(..length).unwrap_or_default().to_vec(),
            framing: Framing::Empty,
            length,
        });
    }
    let (Some(connection), Some(codings)) = (
        Listed::of(parsed.headers, "connection"),
        Listed::of(parsed.headers, "transfer-encoding"),
    ) else {
        return Reply::Malformed;
    };
    let declared = content_length(parsed.headers);
    let interim = (100..200).contains(&status);
    let framing = if interim || head_only || status == NO_CONTENT || status == NOT_MODIFIED {
        Framing::Empty
    } else if codings.present() {
        if codings.tokens().last().is_some_and(|last| last == CHUNKED) {
            Framing::Chunked
        } else {
            Framing::UntilClose
        }
    } else {
        match declared {
            Length::Absent => Framing::UntilClose,
            Length::Valid(length) => Framing::Length(length),
            Length::Invalid => return Reply::Malformed,
        }
    };
    let mut head = format!(
        "HTTP/1.{version} {status} {}\r\n",
        parsed.reason.unwrap_or_default()
    )
    .into_bytes();
    for header in end_to_end(parsed.headers, &connection) {
        write(&mut head, header.name, header.value);
    }
    if !interim {
        if codings.present() {
            write(&mut head, "Transfer-Encoding", codings.joined().as_bytes());
        } else if let Length::Valid(length) = declared {
            write(&mut head, "Content-Length", length.to_string().as_bytes());
        }
        write(&mut head, "Connection", b"close");
    }
    head.extend_from_slice(b"\r\n");
    Reply::Complete(Response {
        status,
        head,
        framing,
        length,
    })
}

#[cfg(test)]
mod tests {
    use super::{Reply, parse_response};
    use crate::body::Framing;
    use crate::websocket::Accept;

    const SWITCHED: &str = "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\n\
        Connection: Upgrade\r\nSec-WebSocket-Accept: s3pPLMBiTxaQ9kYGzzhZRbK+xOo=\r\n\r\n";

    fn asked() -> Option<Accept> {
        Accept::asked(&[
            httparse::Header {
                name: "Sec-WebSocket-Key",
                value: b"dGhlIHNhbXBsZSBub25jZQ==",
            },
            httparse::Header {
                name: "Sec-WebSocket-Version",
                value: b"13",
            },
        ])
    }

    fn parsed(text: &str, head_only: bool) -> Option<(String, Framing)> {
        match parse_response(text.as_bytes(), head_only, asked().as_ref()) {
            Reply::Complete(response) => Some((
                String::from_utf8_lossy(&response.head).into_owned(),
                response.framing,
            )),
            Reply::Partial | Reply::Malformed | Reply::Unconfirmed => None,
        }
    }

    #[test]
    fn a_final_response_keeps_its_framing_drops_hop_by_hop_headers_and_closes() {
        let cases = [
            (
                "HTTP/1.1 200 OK\r\nContent-Length: 5\r\nConnection: keep-alive, X-Hop\r\n\
                 Keep-Alive: timeout=5\r\nX-Hop: 1\r\nSet-Cookie: a=b\r\n\r\nhello",
                false,
                "HTTP/1.1 200 OK\r\nSet-Cookie: a=b\r\nContent-Length: 5\r\nConnection: close\r\n\r\n",
                Framing::Length(5),
            ),
            (
                "HTTP/1.1 200 OK\r\nTransfer-Encoding: gzip, chunked\r\nContent-Length: 9\r\n\r\n",
                false,
                "HTTP/1.1 200 OK\r\nTransfer-Encoding: gzip, chunked\r\nConnection: close\r\n\r\n",
                Framing::Chunked,
            ),
            (
                "HTTP/1.0 200 OK\r\nContent-Type: text/plain\r\n\r\n",
                false,
                "HTTP/1.0 200 OK\r\nContent-Type: text/plain\r\nConnection: close\r\n\r\n",
                Framing::UntilClose,
            ),
            (
                "HTTP/1.1 200 OK\r\nContent-Length: 50\r\n\r\n",
                true,
                "HTTP/1.1 200 OK\r\nContent-Length: 50\r\nConnection: close\r\n\r\n",
                Framing::Empty,
            ),
            (
                "HTTP/1.1 304 Not Modified\r\nContent-Length: 50\r\n\r\n",
                false,
                "HTTP/1.1 304 Not Modified\r\nContent-Length: 50\r\nConnection: close\r\n\r\n",
                Framing::Empty,
            ),
            (
                "HTTP/1.1 103 Early Hints\r\nLink: </a.css>; rel=preload\r\n\r\n",
                false,
                "HTTP/1.1 103 Early Hints\r\nLink: </a.css>; rel=preload\r\n\r\n",
                Framing::Empty,
            ),
            (SWITCHED, false, SWITCHED, Framing::Empty),
        ];
        for (response, head_only, head, framing) in cases {
            assert_eq!(
                Some((head.to_owned(), framing)),
                parsed(response, head_only),
                "{response:?}"
            );
        }
        for malformed in [
            "HTTP/1.1 200 OK\r\nContent-Length: 5\r\nContent-Length: 6\r\n\r\n",
            "HTTP/1.1 200 OK\r\nContent-Length: -1\r\n\r\n",
            "HTTP/2 200\r\n\r\n",
            "hello",
        ] {
            assert_eq!(None, parsed(malformed, false), "{malformed:?}");
        }
        assert_eq!(
            Reply::Partial,
            parse_response(b"HTTP/1.1 200 OK\r\n", false, None)
        );
    }

    #[test]
    fn a_switch_completes_only_when_it_confirms_the_asked_handshake() {
        let asked = asked();
        assert!(matches!(
            parse_response(SWITCHED.as_bytes(), false, asked.as_ref()),
            Reply::Complete(response) if response.switches()
        ));
        assert_eq!(
            Reply::Unconfirmed,
            parse_response(SWITCHED.as_bytes(), false, None)
        );
        for switched in [
            "HTTP/1.1 101 Switching Protocols\r\n\r\n",
            "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n\r\n",
            "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n\
             Sec-WebSocket-Accept: AAAAAAAAAAAAAAAAAAAAAAAAAAA=\r\n\r\n",
            "HTTP/1.0 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n\
             Sec-WebSocket-Accept: s3pPLMBiTxaQ9kYGzzhZRbK+xOo=\r\n\r\n",
        ] {
            assert_eq!(
                Reply::Unconfirmed,
                parse_response(switched.as_bytes(), false, asked.as_ref()),
                "{switched:?}"
            );
        }
    }
}
