pub(crate) const HANDSHAKE: u8 = 22;
pub(crate) const MAX_HELLO_BYTES: usize = 72 * 1024;
const RECORD_HEADER: usize = 5;
const MESSAGE_HEADER: usize = 4;
const MAX_RECORD: usize = 16 * 1024;
const MAX_HELLO: usize = 64 * 1024;
const RECORD_MAJOR: u8 = 3;
const CLIENT_HELLO: u8 = 1;
const SERVER_NAME: u16 = 0;
const HOST_NAME: u8 = 0;
const VERSION: usize = 2;
const RANDOM: usize = 32;
const MAX_SESSION_ID: usize = 32;

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Hello {
    Partial,
    Malformed,
    Named(Vec<u8>),
    Unnamed,
}

pub(crate) fn client_hello(bytes: &[u8]) -> Hello {
    match handshake(bytes) {
        Some(Some(body)) => match server_name(&body) {
            Some(Some(name)) => Hello::Named(name.to_vec()),
            Some(None) => Hello::Unnamed,
            None => Hello::Malformed,
        },
        Some(None) => Hello::Partial,
        None => Hello::Malformed,
    }
}

fn handshake(mut bytes: &[u8]) -> Option<Option<Vec<u8>>> {
    let mut message = Vec::new();
    loop {
        let Some((header, rest)) = bytes.split_at_checked(RECORD_HEADER) else {
            return Some(None);
        };
        let [kind, major, _, high, low] = *header else {
            return None;
        };
        let length = usize::from(u16::from_be_bytes([high, low]));
        if kind != HANDSHAKE || major != RECORD_MAJOR || length == 0 || length > MAX_RECORD {
            return None;
        }
        let Some((fragment, rest)) = rest.split_at_checked(length) else {
            return Some(None);
        };
        message.extend_from_slice(fragment);
        bytes = rest;
        let Some((header, body)) = message.split_at_checked(MESSAGE_HEADER) else {
            continue;
        };
        let [CLIENT_HELLO, a, b, c] = *header else {
            return None;
        };
        let declared = usize::from(a) << 16 | usize::from(b) << 8 | usize::from(c);
        if declared > MAX_HELLO || body.len() > declared {
            return None;
        }
        if body.len() == declared {
            return Some(Some(body.to_vec()));
        }
    }
}

struct Cursor<'bytes>(&'bytes [u8]);

impl<'bytes> Cursor<'bytes> {
    fn take(&mut self, length: usize) -> Option<&'bytes [u8]> {
        let (taken, rest) = self.0.split_at_checked(length)?;
        self.0 = rest;
        Some(taken)
    }

    fn byte(&mut self) -> Option<u8> {
        self.take(1)?.first().copied()
    }

    fn short(&mut self) -> Option<u16> {
        let [high, low] = *self.take(2)? else {
            return None;
        };
        Some(u16::from_be_bytes([high, low]))
    }

    fn short_prefixed(&mut self) -> Option<Cursor<'bytes>> {
        let length = usize::from(self.short()?);
        self.take(length).map(Cursor)
    }

    fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

fn server_name(body: &[u8]) -> Option<Option<&[u8]>> {
    let mut hello = Cursor(body);
    hello.take(VERSION + RANDOM)?;
    let session = usize::from(hello.byte()?);
    if session > MAX_SESSION_ID {
        return None;
    }
    hello.take(session)?;
    let suites = hello.short_prefixed()?;
    if suites.is_empty() || suites.0.len() % 2 != 0 {
        return None;
    }
    let compressions = usize::from(hello.byte()?);
    if compressions == 0 {
        return None;
    }
    hello.take(compressions)?;
    if hello.is_empty() {
        return Some(None);
    }
    let mut extensions = hello.short_prefixed()?;
    if !hello.is_empty() {
        return None;
    }
    let mut name = None;
    while !extensions.is_empty() {
        let kind = extensions.short()?;
        let data = extensions.short_prefixed()?;
        if kind == SERVER_NAME {
            if name.is_some() {
                return None;
            }
            name = Some(host_name(data)?);
        }
    }
    Some(name)
}

fn host_name(mut data: Cursor<'_>) -> Option<&[u8]> {
    let mut list = data.short_prefixed()?;
    if !data.is_empty() {
        return None;
    }
    let mut found = None;
    while !list.is_empty() {
        let kind = list.byte()?;
        let name = list.short_prefixed()?;
        if kind != HOST_NAME || found.is_some() || name.is_empty() {
            return None;
        }
        found = Some(name.0);
    }
    found
}

#[cfg(test)]
mod tests {
    use super::{Hello, client_hello};

    fn short(value: usize) -> [u8; 2] {
        u16::try_from(value).unwrap().to_be_bytes()
    }

    fn hello_body(names: &[&[u8]]) -> Vec<u8> {
        let mut body = vec![3, 3];
        body.extend_from_slice(&[7; 32]);
        body.push(0);
        body.extend_from_slice(&[0, 2, 0x13, 0x01, 1, 0]);
        let mut extensions = Vec::new();
        extensions.extend_from_slice(&[0, 0x2b, 0, 3, 2, 3, 4]);
        for name in names {
            let mut list = vec![0];
            list.extend_from_slice(&short(name.len()));
            list.extend_from_slice(name);
            let mut data = short(list.len()).to_vec();
            data.extend_from_slice(&list);
            extensions.extend_from_slice(&[0, 0]);
            extensions.extend_from_slice(&short(data.len()));
            extensions.extend_from_slice(&data);
        }
        body.extend_from_slice(&short(extensions.len()));
        body.extend_from_slice(&extensions);
        body
    }

    fn records(body: &[u8], split: usize) -> Vec<u8> {
        let mut message = vec![1, 0];
        message.extend_from_slice(&short(body.len()));
        message.extend_from_slice(body);
        let mut bytes = Vec::new();
        for fragment in [
            &message[..split.min(message.len())],
            &message[split.min(message.len())..],
        ] {
            if fragment.is_empty() {
                continue;
            }
            bytes.extend_from_slice(&[22, 3, 1]);
            bytes.extend_from_slice(&short(fragment.len()));
            bytes.extend_from_slice(fragment);
        }
        bytes
    }

    #[test]
    fn a_client_hello_names_at_most_one_server_even_across_records() {
        let named = records(&hello_body(&[b"dev.test"]), usize::MAX);
        assert_eq!(Hello::Named(b"dev.test".to_vec()), client_hello(&named));
        let split = records(&hello_body(&[b"dev.test"]), 3);
        assert_eq!(Hello::Named(b"dev.test".to_vec()), client_hello(&split));
        for end in 0..split.len() {
            assert_eq!(Hello::Partial, client_hello(&split[..end]), "{end}");
        }
        let mut followed = named.clone();
        followed.extend_from_slice(&[23, 3, 3, 0, 1, 0]);
        assert_eq!(Hello::Named(b"dev.test".to_vec()), client_hello(&followed));
        assert_eq!(
            Hello::Unnamed,
            client_hello(&records(&hello_body(&[]), usize::MAX))
        );
    }

    #[test]
    fn a_client_hello_that_is_not_one_or_names_two_servers_is_malformed() {
        let mut trailing = hello_body(&[b"dev.test"]);
        trailing.push(0);
        let mut wrong_kind = records(&hello_body(&[b"dev.test"]), usize::MAX);
        wrong_kind[5] = 2;
        let mut oversized = records(&hello_body(&[b"dev.test"]), usize::MAX);
        oversized[6] = 2;
        let cases = [
            records(&hello_body(&[b"a.test", b"b.test"]), usize::MAX),
            records(&hello_body(&[b""]), usize::MAX),
            records(&trailing, usize::MAX),
            wrong_kind,
            oversized,
            b"GET / HTTP/1.1\r\n\r\n".to_vec(),
            vec![22, 3, 1, 0, 0],
            vec![22, 2, 0, 0, 4],
            vec![21, 3, 3, 0, 2, 2, 40],
        ];
        for bytes in cases {
            assert_eq!(Hello::Malformed, client_hello(&bytes), "{bytes:?}");
        }
    }
}
