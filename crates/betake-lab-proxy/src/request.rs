use std::num::NonZeroU16;

use betake_lab_targets::{LabOrigin, Scheme, parse_port, split_authority};

pub(crate) const MAX_HEAD_BYTES: usize = 16 * 1024;
const MAX_HEADERS: usize = 100;
const TUNNEL_METHOD: &str = "CONNECT";
const FORWARDED_SCHEME: &str = "http://";
const DROPPED_PREFIX: &str = "proxy-";
const REPLACED: [&str; 2] = ["host", "connection"];

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Head {
    Partial,
    Malformed,
    Complete { request: Request, length: usize },
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Request {
    Tunnel(Destination),
    Forward(Destination, Forwarded),
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Destination {
    pub(crate) host: String,
    pub(crate) port: NonZeroU16,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Forwarded {
    method: String,
    target: String,
    version: u8,
    headers: Vec<(String, Vec<u8>)>,
}

pub(crate) fn parse(buffer: &[u8]) -> Head {
    let mut headers = [httparse::EMPTY_HEADER; MAX_HEADERS];
    let mut parsed = httparse::Request::new(&mut headers);
    let length = match parsed.parse(buffer) {
        Ok(httparse::Status::Complete(length)) => length,
        Ok(httparse::Status::Partial) => return Head::Partial,
        Err(_) => return Head::Malformed,
    };
    match request(&parsed) {
        Some(request) => Head::Complete { request, length },
        None => Head::Malformed,
    }
}

fn request(parsed: &httparse::Request<'_, '_>) -> Option<Request> {
    let method = parsed.method?;
    let address = parsed.path?;
    if method == TUNNEL_METHOD {
        let (host, port) = split_authority(address)?;
        return Some(Request::Tunnel(Destination {
            host: host.to_owned(),
            port: parse_port(port?)?,
        }));
    }
    let (scheme, rest) = address.split_at_checked(FORWARDED_SCHEME.len())?;
    if !scheme.eq_ignore_ascii_case(FORWARDED_SCHEME) {
        return None;
    }
    let (authority, tail) = rest
        .find(['/', '?', '#'])
        .and_then(|end| rest.split_at_checked(end))
        .unwrap_or((rest, ""));
    if authority.contains('@') {
        return None;
    }
    let (host, port) = split_authority(authority)?;
    let port = match port {
        Some(port) => parse_port(port)?,
        None => Scheme::Http.default_port(),
    };
    let tail = tail.split('#').next().unwrap_or_default();
    let target = if tail.starts_with('/') {
        tail.to_owned()
    } else {
        format!("/{tail}")
    };
    let headers = parsed
        .headers
        .iter()
        .filter(|header| passes_on(header.name))
        .map(|header| (header.name.to_owned(), header.value.to_vec()))
        .collect();
    Some(Request::Forward(
        Destination {
            host: host.to_owned(),
            port,
        },
        Forwarded {
            method: method.to_owned(),
            target,
            version: parsed.version?,
            headers,
        },
    ))
}

fn passes_on(name: &str) -> bool {
    let for_the_proxy = name
        .split_at_checked(DROPPED_PREFIX.len())
        .is_some_and(|(prefix, _)| prefix.eq_ignore_ascii_case(DROPPED_PREFIX));
    !for_the_proxy
        && !REPLACED
            .iter()
            .any(|replaced| name.eq_ignore_ascii_case(replaced))
}

impl Forwarded {
    pub(crate) fn head(&self, target: &LabOrigin) -> Vec<u8> {
        let port = if target.port() == target.scheme().default_port() {
            String::new()
        } else {
            format!(":{}", target.port())
        };
        let mut head = format!(
            "{} {} HTTP/1.{}\r\nHost: {}{port}\r\n",
            self.method,
            self.target,
            self.version,
            target.host()
        )
        .into_bytes();
        for (name, value) in &self.headers {
            head.extend_from_slice(name.as_bytes());
            head.extend_from_slice(b": ");
            head.extend_from_slice(value);
            head.extend_from_slice(b"\r\n");
        }
        head.extend_from_slice(b"Connection: close\r\n\r\n");
        head
    }
}

#[cfg(test)]
mod tests {
    use super::{Head, Request, parse};

    fn destination(head: &str) -> Option<(&'static str, String, u16)> {
        match parse(head.as_bytes()) {
            Head::Complete {
                request: Request::Tunnel(destination),
                ..
            } => Some(("tunnel", destination.host, destination.port.get())),
            Head::Complete {
                request: Request::Forward(destination, _),
                ..
            } => Some(("forward", destination.host, destination.port.get())),
            Head::Partial | Head::Malformed => None,
        }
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
            "OPTIONS * HTTP/1.1\r\n\r\n",
            "CONNECT example.com HTTP/1.1\r\n\r\n",
            "CONNECT example.com:https HTTP/1.1\r\n\r\n",
            "CONNECT [::1 HTTP/1.1\r\n\r\n",
            "connect example.com:443 HTTP/1.1\r\n\r\n",
            "\x16\x03\x01\x02\x00\x01\x00\x01\x7c\x03\x03",
        ];
        for head in malformed {
            assert_eq!(Head::Malformed, parse(head.as_bytes()), "{head:?}");
        }
        assert_eq!(
            Head::Partial,
            parse(b"CONNECT example.com:443 HTTP/1.1\r\n")
        );
    }

    #[test]
    fn the_head_length_ends_at_the_blank_line() {
        let head = "CONNECT example.com:443 HTTP/1.1\r\nHost: example.com:443\r\n\r\n";
        let buffer = format!("{head}first bytes of the tunnel");
        let Head::Complete { length, .. } = parse(buffer.as_bytes()) else {
            panic!("the head is complete");
        };
        assert_eq!(head.len(), length);
    }
}
