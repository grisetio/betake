use std::io;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use ureq::unversioned::transport::{Buffers, ConnectionDetails, Connector, NextTimeout, Transport};

const CONTINUE: u16 = 100;

#[derive(Debug, Default)]
struct Exchange {
    target: Option<Vec<u8>>,
    head: Vec<u8>,
    head_read: bool,
}

#[derive(Debug, Clone, Default)]
pub struct Wire(Arc<Mutex<Exchange>>);

impl Wire {
    fn exchange(&self) -> MutexGuard<'_, Exchange> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn send_target(&self, target: &str) {
        let mut exchange = self.exchange();
        exchange.target = Some(target.as_bytes().to_vec());
        exchange.head.clear();
        exchange.head_read = false;
    }

    pub fn header(&self, name: &str) -> Option<Vec<u8>> {
        raw_header(&self.exchange().head, name).map(<[u8]>::to_vec)
    }

    pub fn status(&self) -> Option<u16> {
        let exchange = self.exchange();
        exchange
            .head_read
            .then(|| status_code(&exchange.head))
            .flatten()
    }
}

impl Exchange {
    fn capture(&mut self, input: &[u8]) {
        if self.head_read {
            return;
        }
        let mut rest = input;
        loop {
            let Some(length) = head_length(rest) else {
                self.head = rest.to_vec();
                return;
            };
            let (head, after) = rest.split_at(length);
            if status_code(head) != Some(CONTINUE) {
                self.head = head.to_vec();
                self.head_read = true;
                return;
            }
            rest = after;
        }
    }
}

impl Connector<Box<dyn Transport>> for Wire {
    type Out = Box<dyn Transport>;

    fn connect(
        &self,
        details: &ConnectionDetails,
        chained: Option<Box<dyn Transport>>,
    ) -> Result<Option<Self::Out>, ureq::Error> {
        Ok(chained.map(|inner| {
            if details.needs_tls() {
                Box::new(WireTransport {
                    inner,
                    wire: self.clone(),
                })
            } else {
                inner
            }
        }))
    }
}

#[derive(Debug)]
pub struct WireTransport {
    inner: Box<dyn Transport>,
    wire: Wire,
}

fn with_target(prelude: &[u8], target: &[u8]) -> Option<Vec<u8>> {
    let method = prelude.iter().position(|byte| *byte == b' ')? + 1;
    let (start, rest) = prelude.split_at_checked(method)?;
    let version = rest.iter().position(|byte| *byte == b' ')?;
    Some([start, target, rest.get(version..)?].concat())
}

fn head_length(input: &[u8]) -> Option<usize> {
    let mut length = 0;
    let mut status_line = true;
    for line in input.split_inclusive(|byte| *byte == b'\n') {
        if !line.ends_with(b"\n") {
            return None;
        }
        length += line.len();
        if !status_line && matches!(line, b"\n" | b"\r\n") {
            return Some(length);
        }
        status_line = false;
    }
    None
}

fn status_code(head: &[u8]) -> Option<u16> {
    let status_line = head.split(|byte| *byte == b'\n').next()?;
    let code = status_line.split(|byte| *byte == b' ').nth(1)?;
    if code.len() != 3 || !code.iter().all(u8::is_ascii_digit) {
        return None;
    }
    std::str::from_utf8(code).ok()?.parse().ok()
}

fn raw_header<'a>(head: &'a [u8], name: &str) -> Option<&'a [u8]> {
    head.split(|byte| *byte == b'\n')
        .skip(1)
        .take_while(|line| !matches!(line, [] | [b'\r']))
        .find_map(|line| {
            let colon = line.iter().position(|byte| *byte == b':')?;
            let (field, value) = line.split_at(colon);
            if !field.eq_ignore_ascii_case(name.as_bytes()) {
                return None;
            }
            let value = value.get(1..).unwrap_or_default();
            let start = value
                .iter()
                .position(|byte| !matches!(byte, b' ' | b'\t'))
                .unwrap_or(value.len());
            let end = value
                .iter()
                .rposition(|byte| !matches!(byte, b'\r' | b'\n'))
                .map_or(0, |last| last + 1);
            Some(value.get(start..end.max(start)).unwrap_or_default())
        })
}

impl Transport for WireTransport {
    fn buffers(&mut self) -> &mut dyn Buffers {
        self.inner.buffers()
    }

    fn transmit_output(&mut self, amount: usize, timeout: NextTimeout) -> Result<(), ureq::Error> {
        let Some(target) = self.wire.exchange().target.take() else {
            return self.inner.transmit_output(amount, timeout);
        };
        let unwritable = || {
            ureq::Error::Io(io::Error::other(
                "the request target does not fit the output",
            ))
        };
        let output = self.inner.buffers().output();
        let prelude = output
            .get(..amount)
            .and_then(|prelude| with_target(prelude, &target))
            .ok_or_else(unwritable)?;
        output
            .get_mut(..prelude.len())
            .ok_or_else(unwritable)?
            .copy_from_slice(&prelude);
        self.inner.transmit_output(prelude.len(), timeout)
    }

    fn await_input(&mut self, timeout: NextTimeout) -> Result<bool, ureq::Error> {
        let progress = self.inner.await_input(timeout)?;
        self.wire.exchange().capture(self.inner.buffers().input());
        Ok(progress)
    }

    fn is_open(&mut self) -> bool {
        self.inner.is_open()
    }

    fn is_tls(&self) -> bool {
        self.inner.is_tls()
    }
}

#[cfg(test)]
mod tests {
    use super::{Exchange, head_length, raw_header, status_code, with_target};

    #[test]
    fn the_request_line_carries_the_target_urllib_sends() {
        assert_eq!(
            Some(b"GET /ok#a HTTP/1.1\r\nhost: h\r\n\r\n".to_vec()),
            with_target(b"GET / HTTP/1.1\r\nhost: h\r\n\r\n", b"/ok#a")
        );
        assert_eq!(None, with_target(b"GET", b"/"));
    }

    #[test]
    fn a_head_ends_at_its_first_empty_line() {
        assert_eq!(Some(19), head_length(b"HTTP/1.1 200 OK\r\n\r\nbody"));
        assert_eq!(Some(22), head_length(b"HTTP/1.1 200 OK\na: b\n\n"));
        assert_eq!(None, head_length(b"HTTP/1.1 200 OK\r\na: b\r\n"));
    }

    #[test]
    fn the_head_read_is_the_first_one_after_any_100_continue() {
        let mut exchange = Exchange::default();
        exchange.capture(b"HTTP/1.1 100 Continue\r\n\r\nHTTP/1.1 302 Fo");
        assert!(!exchange.head_read);
        exchange.capture(b"HTTP/1.1 100 Continue\r\n\r\nHTTP/1.1 302 Found\r\nLocation: /x\r\n\r\n");
        assert_eq!(Some(302), status_code(&exchange.head));
        assert_eq!(Some(&b"/x"[..]), raw_header(&exchange.head, "location"));
        let mut early_hints = Exchange::default();
        early_hints.capture(b"HTTP/1.1 103 Early Hints\r\n\r\nHTTP/1.1 302 Found\r\n\r\n");
        assert_eq!(Some(103), status_code(&early_hints.head));
    }

    #[test]
    fn header_values_keep_what_the_email_parser_keeps() {
        let head = b"HTTP/1.1 302 Found\r\nX: 1\r\nlocation: \t/ok \t\r\nLocation: /second\r\n\r\nLocation: /body";
        assert_eq!(Some(&b"/ok \t"[..]), raw_header(head, "Location"));
        assert_eq!(
            Some(&b""[..]),
            raw_header(b"HTTP/1.1 302 Found\r\nURI: \r\n\r\n", "uri")
        );
        assert_eq!(None, raw_header(head, "uri"));
    }
}
