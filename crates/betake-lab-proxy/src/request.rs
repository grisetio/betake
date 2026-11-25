use std::num::NonZeroU16;

use betake_lab_targets::{LabOrigin, Scheme, parse_port, split_authority};

use crate::body::Framing;
use crate::headers::{Length, Listed, content_length, end_to_end, write};
use crate::websocket::Accept;

pub(crate) const MAX_HEAD_BYTES: usize = 16 * 1024;
const MAX_HEADERS: usize = 100;
const TUNNEL_METHOD: &str = "CONNECT";
const UPGRADE_METHOD: &str = "GET";
const HEAD_METHOD: &str = "HEAD";
const FORWARDED_SCHEME: &str = "http://";
const UPGRADE: &str = "upgrade";
const WEBSOCKET: &str = "websocket";
const CHUNKED: &str = "chunked";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Problem {
    Form,
    Framing,
    Host,
    Upgrade,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Head<T> {
    Partial,
    Malformed(Problem),
    Complete { request: T, length: usize },
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Request {
    Tunnel(Destination),
    Forward(Destination, Message),
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Destination {
    pub(crate) host: String,
    pub(crate) port: NonZeroU16,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Message {
    method: String,
    target: String,
    version: u8,
    headers: Vec<(String, Vec<u8>)>,
    framing: Framing,
    upgrade: Option<Accept>,
}

impl Problem {
    pub(crate) fn line(self) -> &'static str {
        match self {
            Self::Form => "send CONNECT host:port or a request for an http:// address",
            Self::Framing => {
                "frame the request body with one Content-Length or Transfer-Encoding: chunked"
            }
            Self::Host => "send one Host header naming the tunnel's host",
            Self::Upgrade => {
                "send one Sec-WebSocket-Key of 16 bytes in base64 and Sec-WebSocket-Version: 13 \
                 with Upgrade: websocket"
            }
        }
    }
}

pub(crate) fn parse_proxied(buffer: &[u8]) -> Head<Request> {
    parse(buffer, proxied)
}

pub(crate) fn parse_direct(buffer: &[u8]) -> Head<(Destination, Message)> {
    parse(buffer, direct)
}

fn parse<T>(
    buffer: &[u8],
    build: impl FnOnce(&httparse::Request<'_, '_>) -> Result<T, Problem>,
) -> Head<T> {
    let mut headers = [httparse::EMPTY_HEADER; MAX_HEADERS];
    let mut parsed = httparse::Request::new(&mut headers);
    match parsed.parse(buffer) {
        Ok(httparse::Status::Complete(length)) => match build(&parsed) {
            Ok(request) => Head::Complete { request, length },
            Err(problem) => Head::Malformed(problem),
        },
        Ok(httparse::Status::Partial) => Head::Partial,
        Err(_) => Head::Malformed(Problem::Form),
    }
}

fn proxied(parsed: &httparse::Request<'_, '_>) -> Result<Request, Problem> {
    let method = parsed.method.ok_or(Problem::Form)?;
    let address = parsed.path.ok_or(Problem::Form)?;
    if method == TUNNEL_METHOD {
        let (host, port) = split_authority(address).ok_or(Problem::Form)?;
        return Ok(Request::Tunnel(Destination {
            host: host.to_owned(),
            port: port.and_then(parse_port).ok_or(Problem::Form)?,
        }));
    }
    let (scheme, rest) = address
        .split_at_checked(FORWARDED_SCHEME.len())
        .ok_or(Problem::Form)?;
    if !scheme.eq_ignore_ascii_case(FORWARDED_SCHEME) {
        return Err(Problem::Form);
    }
    let (authority, tail) = rest
        .find(['/', '?', '#'])
        .and_then(|end| rest.split_at_checked(end))
        .unwrap_or((rest, ""));
    let destination = destination(authority).ok_or(Problem::Form)?;
    let tail = tail.split('#').next().unwrap_or_default();
    let target = if tail.starts_with('/') {
        tail.to_owned()
    } else {
        format!("/{tail}")
    };
    Ok(Request::Forward(destination, message(parsed, target)?))
}

fn direct(parsed: &httparse::Request<'_, '_>) -> Result<(Destination, Message), Problem> {
    let target = parsed.path.ok_or(Problem::Form)?;
    if !target.starts_with('/') {
        return Err(Problem::Form);
    }
    let mut hosts = parsed
        .headers
        .iter()
        .filter(|header| header.name.eq_ignore_ascii_case("host"));
    let host = match (hosts.next(), hosts.next()) {
        (Some(host), None) => std::str::from_utf8(host.value).map_err(|_| Problem::Host)?,
        (None | Some(_), _) => return Err(Problem::Host),
    };
    let destination = destination(host.trim_matches([' ', '\t'])).ok_or(Problem::Host)?;
    Ok((destination, message(parsed, target.to_owned())?))
}

fn destination(authority: &str) -> Option<Destination> {
    if authority.contains('@') {
        return None;
    }
    let (host, port) = split_authority(authority)?;
    let port = match port {
        Some(port) => parse_port(port)?,
        None => Scheme::Http.default_port(),
    };
    (!host.is_empty()).then(|| Destination {
        host: host.to_owned(),
        port,
    })
}

fn message(parsed: &httparse::Request<'_, '_>, target: String) -> Result<Message, Problem> {
    let method = parsed.method.ok_or(Problem::Form)?;
    let version = parsed.version.ok_or(Problem::Form)?;
    let connection = Listed::of(parsed.headers, "connection").ok_or(Problem::Form)?;
    let framing = framing(parsed.headers, version)?;
    let asks_to_upgrade = connection.names(UPGRADE)
        && Listed::of(parsed.headers, "upgrade")
            .is_some_and(|upgrade| upgrade.tokens() == [WEBSOCKET]);
    let upgrade = if asks_to_upgrade {
        if method != UPGRADE_METHOD
            || version != 1
            || !matches!(framing, Framing::Empty | Framing::Length(0))
        {
            return Err(Problem::Framing);
        }
        Some(Accept::asked(parsed.headers).ok_or(Problem::Upgrade)?)
    } else {
        None
    };
    let headers = end_to_end(parsed.headers, &connection)
        .map(|header| (header.name.to_owned(), header.value.to_vec()))
        .collect();
    Ok(Message {
        method: method.to_owned(),
        target,
        version,
        headers,
        framing,
        upgrade,
    })
}

fn framing(headers: &[httparse::Header<'_>], version: u8) -> Result<Framing, Problem> {
    let codings = Listed::of(headers, "transfer-encoding").ok_or(Problem::Framing)?;
    let length = content_length(headers);
    if codings.present() {
        return match (version, length) {
            (1, Length::Absent) if codings.tokens() == [CHUNKED] => Ok(Framing::Chunked),
            _ => Err(Problem::Framing),
        };
    }
    match length {
        Length::Absent => Ok(Framing::Empty),
        Length::Valid(length) => Ok(Framing::Length(length)),
        Length::Invalid => Err(Problem::Framing),
    }
}

impl Message {
    pub(crate) fn framing(&self) -> Framing {
        self.framing
    }

    pub(crate) fn upgrade(&self) -> Option<&Accept> {
        self.upgrade.as_ref()
    }

    pub(crate) fn asks_for_head_only(&self) -> bool {
        self.method == HEAD_METHOD
    }

    pub(crate) fn head(&self, origin: &LabOrigin) -> Vec<u8> {
        let port = if origin.port() == origin.scheme().default_port() {
            String::new()
        } else {
            format!(":{}", origin.port())
        };
        let mut head = format!(
            "{} {} HTTP/1.{}\r\nHost: {}{port}\r\n",
            self.method,
            self.target,
            self.version,
            origin.host()
        )
        .into_bytes();
        for (name, value) in &self.headers {
            write(&mut head, name, value);
        }
        match self.framing {
            Framing::Length(length) => {
                write(&mut head, "Content-Length", length.to_string().as_bytes());
            }
            Framing::Chunked => write(&mut head, "Transfer-Encoding", CHUNKED.as_bytes()),
            Framing::Empty | Framing::UntilClose => {}
        }
        if self.upgrade.is_some() {
            write(&mut head, "Upgrade", WEBSOCKET.as_bytes());
            write(&mut head, "Connection", b"Upgrade");
        } else {
            write(&mut head, "Connection", b"close");
        }
        head.extend_from_slice(b"\r\n");
        head
    }
}

#[cfg(test)]
mod tests {
    use std::num::NonZeroU16;

    use betake_lab_targets::{Host, Scheme, TargetSet};

    use super::{Head, Message, Problem, Request, parse_direct, parse_proxied};
    use crate::body::Framing;

    fn destination(head: &str) -> Option<(&'static str, String, u16)> {
        match parse_proxied(head.as_bytes()) {
            Head::Complete {
                request: Request::Tunnel(destination),
                ..
            } => Some(("tunnel", destination.host, destination.port.get())),
            Head::Complete {
                request: Request::Forward(destination, _),
                ..
            } => Some(("forward", destination.host, destination.port.get())),
            Head::Partial | Head::Malformed(_) => None,
        }
    }

    fn forwarded(head: &str) -> Result<Message, Problem> {
        match parse_proxied(head.as_bytes()) {
            Head::Complete {
                request: Request::Forward(_, message),
                ..
            } => Ok(message),
            Head::Malformed(problem) => Err(problem),
            Head::Complete { .. } | Head::Partial => Err(Problem::Form),
        }
    }

    fn rewritten(head: &str) -> Result<String, Problem> {
        let targets = TargetSet::from_configuration(Some("http://dev.test:*")).unwrap();
        let origin = targets
            .admit(
                Scheme::Http,
                Host::parse("dev.test").unwrap(),
                NonZeroU16::new(8080),
            )
            .unwrap();
        let message = forwarded(head)?;
        Ok(String::from_utf8_lossy(&message.head(&origin)).into_owned())
    }

    #[test]
    fn a_request_names_one_host_and_port_or_is_malformed() {
        let named = [
            (
                "CONNECT example.com:443 HTTP/1.1\r\n\r\n",
                "tunnel",
                "example.com",
                443,
            ),
            (
                "CONNECT [::1]:8443 HTTP/1.1\r\n\r\n",
                "tunnel",
                "[::1]",
                8443,
            ),
            (
                "GET http://example.com/ HTTP/1.1\r\n\r\n",
                "forward",
                "example.com",
                80,
            ),
            (
                "GET HTTP://example.com HTTP/1.1\r\n\r\n",
                "forward",
                "example.com",
                80,
            ),
            (
                "POST http://[::1]:3000/a?b HTTP/1.0\r\n\r\n",
                "forward",
                "[::1]",
                3000,
            ),
            (
                "GET http://example.com?next=http://other.test/ HTTP/1.1\r\n\r\n",
                "forward",
                "example.com",
                80,
            ),
            (
                "GET http://a_b.test:8080/x HTTP/1.1\r\n\r\n",
                "forward",
                "a_b.test",
                8080,
            ),
        ];
        for (head, kind, host, port) in named {
            assert_eq!(
                Some((kind, host.to_owned(), port)),
                destination(head),
                "{head:?}"
            );
        }
        let malformed = [
            "GET / HTTP/1.1\r\nHost: example.com\r\n\r\n",
            "GET https://example.com/ HTTP/1.1\r\n\r\n",
            "GET ws://example.com/ HTTP/1.1\r\n\r\n",
            "GET ftp://example.com/ HTTP/1.1\r\n\r\n",
            "GET http://user@example.com/ HTTP/1.1\r\n\r\n",
            "GET http://user:secret@example.com/ HTTP/1.1\r\n\r\n",
            "GET http://example.com:0/ HTTP/1.1\r\n\r\n",
            "GET http://example.com:65536/ HTTP/1.1\r\n\r\n",
            "GET http://example.com:/ HTTP/1.1\r\n\r\n",
            "GET http:///path HTTP/1.1\r\n\r\n",
            "OPTIONS * HTTP/1.1\r\n\r\n",
            "CONNECT example.com HTTP/1.1\r\n\r\n",
            "CONNECT example.com:0 HTTP/1.1\r\n\r\n",
            "CONNECT example.com:https HTTP/1.1\r\n\r\n",
            "CONNECT [::1 HTTP/1.1\r\n\r\n",
            "connect example.com:443 HTTP/1.1\r\n\r\n",
            "PRI * HTTP/2.0\r\n\r\nSM\r\n\r\n",
            "\x16\x03\x01\x02\x00\x01\x00\x01\x7c\x03\x03",
        ];
        for head in malformed {
            assert_eq!(None, destination(head), "{head:?}");
            assert!(
                matches!(parse_proxied(head.as_bytes()), Head::Malformed(_)),
                "{head:?}"
            );
        }
        assert_eq!(
            Head::Partial,
            parse_proxied(b"CONNECT example.com:443 HTTP/1.1\r\n")
        );
    }

    #[test]
    fn the_head_length_ends_at_the_blank_line() {
        let head = "CONNECT example.com:443 HTTP/1.1\r\nHost: example.com:443\r\n\r\n";
        let buffer = format!("{head}first bytes of the tunnel");
        let Head::Complete { length, .. } = parse_proxied(buffer.as_bytes()) else {
            panic!("the head is complete");
        };
        assert_eq!(head.len(), length);
    }

    #[test]
    fn a_forwarded_head_keeps_only_end_to_end_headers_and_asks_to_close() {
        assert_eq!(
            Ok("POST /form?x=1 HTTP/1.1\r\n\
                Host: dev.test:8080\r\n\
                Accept: */*\r\n\
                Expect: 100-continue\r\n\
                Content-Length: 4\r\n\
                Connection: close\r\n\r\n"
                .to_owned()),
            rewritten(
                "POST http://dev.test:8080/form?x=1#part HTTP/1.1\r\n\
                 Host: other.test\r\n\
                 Proxy-Authorization: Basic c2VjcmV0\r\n\
                 Proxy-Connection: keep-alive\r\n\
                 Connection: keep-alive, X-Secret, Upgrade, HTTP2-Settings\r\n\
                 Keep-Alive: timeout=5\r\n\
                 X-Secret: dropped\r\n\
                 Upgrade: h2c\r\n\
                 HTTP2-Settings: AAMAAABkAAQCAAAAAAIAAAAA\r\n\
                 TE: trailers\r\n\
                 Trailer: Expires\r\n\
                 Accept: */*\r\n\
                 Expect: 100-continue\r\n\
                 Content-Length: 4\r\n\r\n"
            )
        );
        assert_eq!(
            Ok("PUT / HTTP/1.1\r\nHost: dev.test:8080\r\n\
                Transfer-Encoding: chunked\r\nConnection: close\r\n\r\n"
                .to_owned()),
            rewritten("PUT http://dev.test:8080/ HTTP/1.1\r\nTransfer-Encoding: Chunked\r\n\r\n")
        );
        assert_eq!(
            Ok("GET /socket HTTP/1.1\r\nHost: dev.test:8080\r\n\
                Sec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n\
                Sec-WebSocket-Version: 13\r\n\
                Upgrade: websocket\r\nConnection: Upgrade\r\n\r\n"
                .to_owned()),
            rewritten(
                "GET http://dev.test:8080/socket HTTP/1.1\r\n\
                 Connection: keep-alive, Upgrade\r\n\
                 Upgrade: WebSocket\r\n\
                 Sec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n\
                 Sec-WebSocket-Version: 13\r\n\r\n"
            )
        );
    }

    #[test]
    fn a_body_has_exactly_one_unambiguous_framing() {
        let framed = [
            ("", Framing::Empty),
            ("Content-Length: 0\r\n", Framing::Length(0)),
            ("Content-Length: 12\r\n", Framing::Length(12)),
            (
                "Content-Length: 12\r\nContent-Length: 12, 12\r\n",
                Framing::Length(12),
            ),
            ("Transfer-Encoding: chunked\r\n", Framing::Chunked),
        ];
        for (headers, framing) in framed {
            let head = format!("POST http://dev.test/ HTTP/1.1\r\n{headers}\r\n");
            assert_eq!(
                Ok(framing),
                forwarded(&head).map(|message| message.framing()),
                "{headers:?}"
            );
        }
        let ambiguous = [
            "Content-Length: 12\r\nContent-Length: 13\r\n",
            "Content-Length: 12, 13\r\n",
            "Content-Length: +12\r\n",
            "Content-Length: 0x12\r\n",
            "Content-Length: 1 2\r\n",
            "Content-Length:\r\n",
            "Content-Length: 99999999999999999999\r\n",
            "Content-Length: 5\r\nTransfer-Encoding: chunked\r\n",
            "Transfer-Encoding: gzip, chunked\r\n",
            "Transfer-Encoding: chunked, chunked\r\n",
            "Transfer-Encoding: identity\r\n",
            "Transfer-Encoding: \r\n",
            "Transfer-Encoding: chunked\r\nTransfer-Encoding: chunked\r\n",
        ];
        for headers in ambiguous {
            let head = format!("POST http://dev.test/ HTTP/1.1\r\n{headers}\r\n");
            assert_eq!(
                Err(Problem::Framing),
                forwarded(&head).map(|message| message.framing()),
                "{headers:?}"
            );
        }
        assert_eq!(
            Err(Problem::Framing),
            forwarded("POST http://dev.test/ HTTP/1.0\r\nTransfer-Encoding: chunked\r\n\r\n")
                .map(|message| message.framing())
        );
        for upgrade in [
            "POST http://dev.test/ HTTP/1.1\r\nConnection: upgrade\r\nUpgrade: websocket\r\n\r\n",
            "GET http://dev.test/ HTTP/1.1\r\nConnection: upgrade\r\nUpgrade: websocket\r\n\
             Content-Length: 3\r\n\r\n",
            "GET http://dev.test/ HTTP/1.0\r\nConnection: upgrade\r\nUpgrade: websocket\r\n\r\n",
        ] {
            assert_eq!(
                Err(Problem::Framing),
                forwarded(upgrade).map(|message| message.upgrade().is_some()),
                "{upgrade:?}"
            );
        }
        assert_eq!(
            Ok(false),
            forwarded("GET http://dev.test/ HTTP/1.1\r\nUpgrade: websocket\r\n\r\n")
                .map(|message| message.upgrade().is_some())
        );
        for unkeyed in [
            "",
            "Sec-WebSocket-Version: 13\r\n",
            "Sec-WebSocket-Key: c2hvcnQ=\r\nSec-WebSocket-Version: 13\r\n",
            "Sec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 8\r\n",
        ] {
            let head = format!(
                "GET http://dev.test/ HTTP/1.1\r\nConnection: upgrade\r\nUpgrade: websocket\r\n\
                 {unkeyed}\r\n"
            );
            assert_eq!(
                Err(Problem::Upgrade),
                forwarded(&head).map(|message| message.upgrade().is_some()),
                "{unkeyed:?}"
            );
        }
    }

    #[test]
    fn a_request_inside_a_tunnel_names_its_host_once() {
        let named = |head: &str| match parse_direct(head.as_bytes()) {
            Head::Complete {
                request: (destination, _),
                ..
            } => Ok((destination.host, destination.port.get())),
            Head::Malformed(problem) => Err(problem),
            Head::Partial => Err(Problem::Form),
        };
        assert_eq!(
            Ok(("Dev.Test".to_owned(), 8080)),
            named("GET /a HTTP/1.1\r\nHost: Dev.Test:8080\r\n\r\n")
        );
        assert_eq!(
            Ok(("dev.test".to_owned(), 80)),
            named("GET / HTTP/1.1\r\nHost:  dev.test \r\n\r\n")
        );
        for head in [
            "GET / HTTP/1.1\r\n\r\n",
            "GET / HTTP/1.1\r\nHost: \r\n\r\n",
            "GET / HTTP/1.1\r\nHost: a.test\r\nHost: b.test\r\n\r\n",
            "GET / HTTP/1.1\r\nHost: a.test:0\r\n\r\n",
            "GET / HTTP/1.1\r\nHost: user@a.test\r\n\r\n",
        ] {
            assert_eq!(Err(Problem::Host), named(head), "{head:?}");
        }
        for head in [
            "GET http://a.test/ HTTP/1.1\r\nHost: a.test\r\n\r\n",
            "OPTIONS * HTTP/1.1\r\nHost: a.test\r\n\r\n",
        ] {
            assert_eq!(Err(Problem::Form), named(head), "{head:?}");
        }
    }
}
