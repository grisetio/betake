use std::io;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use ureq::unversioned::transport::{Buffers, ConnectionDetails, Connector, NextTimeout, Transport};

use crate::fetch::REDIRECT_STATUSES;

const CONTINUE: u16 = 100;
const MAX_INTERIM_RESPONSES: usize = 100;
const INTERIM_STATUSES: std::ops::Range<u16> = 101..200;
const HOST_FIELD: &[u8] = b"host: ";
const FRAMING_HEADERS: [&str; 2] = ["transfer-encoding", "content-length"];
const HIDDEN_HEADER_START: u8 = b'X';
const SPARE_INPUT_BYTES: usize = 10 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum Stop {
    #[error("the response head is an interim {0} that urllib returns as the response")]
    Interim(u16),
    #[error("more 100 Continue heads arrived than http.client reads")]
    TooManyContinues,
}

#[derive(Debug, Default)]
struct Exchange {
    request: Option<(Vec<u8>, Vec<u8>)>,
    head: Vec<u8>,
    head_read: bool,
    continues: usize,
}

#[derive(Debug, Clone, Default)]
pub struct Wire(Arc<Mutex<Exchange>>);

impl Wire {
    fn exchange(&self) -> MutexGuard<'_, Exchange> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn send_request(&self, target: &str, host: Vec<u8>) {
        let mut exchange = self.exchange();
        exchange.request = Some((target.as_bytes().to_vec(), host));
        exchange.head.clear();
        exchange.head_read = false;
        exchange.continues = 0;
    }

    pub fn header(&self, name: &str) -> Option<Vec<u8>> {
        raw_header(&self.exchange().head, name).map(<[u8]>::to_vec)
    }

    pub fn stop(&self) -> Option<Stop> {
        self.exchange().stop()
    }
}

impl Exchange {
    fn status(&self) -> Option<u16> {
        self.head_read.then(|| status_code(&self.head)).flatten()
    }

    fn stop(&self) -> Option<Stop> {
        if self.continues >= MAX_INTERIM_RESPONSES {
            return Some(Stop::TooManyContinues);
        }
        self.status()
            .filter(|status| INTERIM_STATUSES.contains(status))
            .map(Stop::Interim)
    }

    fn capture(&mut self, input: &mut Vec<u8>) {
        while !self.head_read && self.continues < MAX_INTERIM_RESPONSES {
            let Some(length) = head_length(input) else {
                self.head.clone_from(input);
                return;
            };
            let status = status_code(input);
            if status == Some(CONTINUE) {
                input.drain(..length);
                self.continues += 1;
                continue;
            }
            let Some(head) = input.get_mut(..length) else {
                return;
            };
            self.head = head.to_vec();
            self.head_read = true;
            if status.is_some_and(|status| REDIRECT_STATUSES.contains(&status)) {
                hide_framing(head);
            }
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
                    input: Vec::new(),
                    consumed: 0,
                    progress: false,
                    spare: Vec::new(),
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
    input: Vec<u8>,
    consumed: usize,
    progress: bool,
    spare: Vec<u8>,
}

fn with_request(prelude: &[u8], target: &[u8], host: &[u8]) -> Option<Vec<u8>> {
    let method = prelude.iter().position(|byte| *byte == b' ')? + 1;
    let (start, rest) = prelude.split_at_checked(method)?;
    let version = rest.iter().position(|byte| *byte == b' ')?;
    let rest = rest.get(version..)?;
    let line_end = rest.iter().position(|byte| *byte == b'\n')? + 1;
    let (version, headers) = rest.split_at_checked(line_end)?;
    let mut written = [start, target, version].concat();
    let mut host_written = false;
    for line in headers.split_inclusive(|byte| *byte == b'\n') {
        let host_line = line
            .get(..HOST_FIELD.len())
            .is_some_and(|field| field.eq_ignore_ascii_case(HOST_FIELD));
        if host_line && !host_written {
            written.extend_from_slice(&[HOST_FIELD, host, b"\r\n"].concat());
            host_written = true;
        } else {
            written.extend_from_slice(line);
        }
    }
    host_written.then_some(written)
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

fn hide_framing(head: &mut [u8]) {
    for line in head.split_mut(|byte| *byte == b'\n').skip(1) {
        let Some(colon) = line.iter().position(|byte| *byte == b':') else {
            continue;
        };
        let framing = line.get(..colon).is_some_and(|field| {
            FRAMING_HEADERS
                .iter()
                .any(|name| field.eq_ignore_ascii_case(name.as_bytes()))
        });
        if framing && let Some(start) = line.first_mut() {
            *start = HIDDEN_HEADER_START;
        }
    }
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

impl WireTransport {
    fn append_input(&mut self, amount: usize) {
        self.input.drain(..self.consumed);
        self.consumed = 0;
        self.input
            .extend_from_slice(self.spare.get(..amount).unwrap_or_default());
    }
}

impl Buffers for WireTransport {
    fn output(&mut self) -> &mut [u8] {
        self.inner.buffers().output()
    }

    fn input(&self) -> &[u8] {
        self.input.get(self.consumed..).unwrap_or_default()
    }

    fn input_append_buf(&mut self) -> &mut [u8] {
        self.spare.resize(SPARE_INPUT_BYTES, 0);
        &mut self.spare
    }

    fn input_appended(&mut self, amount: usize) {
        self.append_input(amount);
    }

    fn input_consume(&mut self, amount: usize) {
        self.progress = amount > 0;
        self.consumed = self.consumed.saturating_add(amount).min(self.input.len());
    }

    fn tmp_and_output(&mut self) -> (&mut [u8], &mut [u8]) {
        self.spare.resize(SPARE_INPUT_BYTES, 0);
        (&mut self.spare, self.inner.buffers().output())
    }

    fn can_use_input(&self) -> bool {
        !self.input().is_empty() && self.progress
    }
}

impl Transport for WireTransport {
    fn buffers(&mut self) -> &mut dyn Buffers {
        self
    }

    fn transmit_output(&mut self, amount: usize, timeout: NextTimeout) -> Result<(), ureq::Error> {
        let Some((target, host)) = self.wire.exchange().request.take() else {
            return self.inner.transmit_output(amount, timeout);
        };
        let unwritable = || {
            ureq::Error::Io(io::Error::other(
                "the request target and host do not fit the output",
            ))
        };
        let output = self.inner.buffers().output();
        let prelude = output
            .get(..amount)
            .and_then(|prelude| with_request(prelude, &target, &host))
            .ok_or_else(unwritable)?;
        output
            .get_mut(..prelude.len())
            .ok_or_else(unwritable)?
            .copy_from_slice(&prelude);
        self.inner.transmit_output(prelude.len(), timeout)
    }

    fn await_input(&mut self, timeout: NextTimeout) -> Result<bool, ureq::Error> {
        let progress = self.inner.await_input(timeout)?;
        let buffers = self.inner.buffers();
        let arrived = buffers.input().len();
        self.input.drain(..self.consumed);
        self.consumed = 0;
        self.input.extend_from_slice(buffers.input());
        buffers.input_consume(arrived);
        let mut exchange = self.wire.exchange();
        exchange.capture(&mut self.input);
        match exchange.stop() {
            Some(stop) => Err(ureq::Error::Io(io::Error::other(stop))),
            None => Ok(progress),
        }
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
    use super::{Exchange, Stop, head_length, hide_framing, raw_header, status_code, with_request};

    #[test]
    fn the_request_carries_the_target_and_host_urllib_sends() {
        assert_eq!(
            Some(b"GET /ok#a HTTP/1.1\r\nuser-agent: b\r\nhost: h\xa0:1\r\n\r\n".to_vec()),
            with_request(
                b"GET / HTTP/1.1\r\nuser-agent: b\r\nhost: x\r\n\r\n",
                b"/ok#a",
                b"h\xa0:1"
            )
        );
        assert_eq!(None, with_request(b"GET", b"/", b"h"));
        assert_eq!(
            None,
            with_request(b"GET / HTTP/1.1\r\nuser-agent: b\r\n\r\n", b"/", b"h")
        );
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
        exchange.capture(&mut b"HTTP/1.1 100 Continue\r\n\r\nHTTP/1.1 302 Fo".to_vec());
        assert!(!exchange.head_read);
        exchange.capture(
            &mut b"HTTP/1.1 100 Continue\r\n\r\nHTTP/1.1 302 Found\r\nLocation: /x\r\n\r\n"
                .to_vec(),
        );
        assert_eq!(Some(302), status_code(&exchange.head));
        assert_eq!(Some(&b"/x"[..]), raw_header(&exchange.head, "location"));
        let mut early_hints = Exchange::default();
        early_hints
            .capture(&mut b"HTTP/1.1 103 Early Hints\r\n\r\nHTTP/1.1 302 Found\r\n\r\n".to_vec());
        assert_eq!(Some(103), status_code(&early_hints.head));
    }

    #[test]
    fn continue_heads_are_counted_across_reads_and_kept_from_ureq() {
        let mut exchange = Exchange::default();
        let mut input = b"HTTP/1.1 100 Continue\r\n\r\n".repeat(99);
        input.extend_from_slice(b"HTTP/1.1 100 Cont");
        exchange.capture(&mut input);
        assert_eq!(b"HTTP/1.1 100 Cont".to_vec(), input);
        assert_eq!(None, exchange.stop());
        input.extend_from_slice(b"inue\r\n\r\nHTTP/1.1 302 Found\r\n\r\n");
        exchange.capture(&mut input);
        assert_eq!(Some(Stop::TooManyContinues), exchange.stop());
        assert!(!exchange.head_read);
        let mut fewer = Exchange::default();
        let mut input = b"HTTP/1.1 100 Continue\r\n\r\n".repeat(99);
        input.extend_from_slice(b"HTTP/1.1 302 Found\r\n\r\n");
        fewer.capture(&mut input);
        assert_eq!(b"HTTP/1.1 302 Found\r\n\r\n".to_vec(), input);
        assert_eq!(Some(302), fewer.status());
        assert_eq!(None, fewer.stop());
    }

    #[test]
    fn a_redirect_head_hides_its_framing_from_ureq_and_keeps_it_for_the_drain() {
        let mut input = b"HTTP/1.1 302 Found\r\nTransfer-Encoding: chunked\r\ncontent-length: 5\r\nLocation: /x\r\n\r\nContent-Length: 1".to_vec();
        let mut exchange = Exchange::default();
        exchange.capture(&mut input);
        assert_eq!(
            b"HTTP/1.1 302 Found\r\nXransfer-Encoding: chunked\r\nXontent-length: 5\r\nLocation: /x\r\n\r\nContent-Length: 1".to_vec(),
            input
        );
        assert_eq!(
            Some(&b"chunked"[..]),
            raw_header(&exchange.head, "transfer-encoding")
        );
        let mut final_head = b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\n".to_vec();
        Exchange::default().capture(&mut final_head);
        assert_eq!(
            b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\n".to_vec(),
            final_head
        );
        let mut unnamed = b"HTTP/1.1 302 Found\r\n: x\r\n\r\n".to_vec();
        hide_framing(&mut unnamed);
        assert_eq!(b"HTTP/1.1 302 Found\r\n: x\r\n\r\n".to_vec(), unnamed);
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
