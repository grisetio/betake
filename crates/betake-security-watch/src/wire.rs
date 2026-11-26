use std::io::{self, ErrorKind};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use ureq::unversioned::transport::{Buffers, ConnectionDetails, Connector, NextTimeout, Transport};

use crate::pynum::parse_int;
use crate::pytext;

const CONTINUE: u16 = 100;
const MAX_INTERIM_RESPONSES: usize = 100;
const MAX_LINE: usize = 65536;
const MAX_HEADERS: usize = 100;
const INTERIM_STATUSES: std::ops::Range<u16> = 101..200;
const STATUS_CODES: std::ops::RangeInclusive<u16> = 100..=999;
const STATUS_VERSION_START: &str = "HTTP/";
const HTTP1_VERSION_START: &str = "HTTP/1.";
const OLD_VERSIONS: [&str; 2] = ["HTTP/1.0", "HTTP/0.9"];
const HEAD_ENDS: [&[u8]; 2] = [b"\r\n", b"\n"];
const FORWARDED_HEAD: &[u8] = b"HTTP/1.1 200 \r\n\r\n";
const HOST_FIELD: &[u8] = b"host: ";
const LINE_ENDS: &[u8] = b"\r\n";
const FOLD_STARTS: &[u8] = b" \t";
const VALUE_LEADING: &[u8] = b" \t\r\n";
const ENVELOPE_START: &[u8] = b"From ";
const FIELD_NAME_BYTES: [std::ops::RangeInclusive<u8>; 2] = [0x21..=0x39, 0x3b..=0x7e];
const SPARE_INPUT_BYTES: usize = 10 * 1024;
const BROKEN_CONNECTIONS: [ErrorKind; 2] =
    [ErrorKind::ConnectionReset, ErrorKind::ConnectionAborted];

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum Stop {
    #[error("the response head is an interim {0} that urllib returns as the response")]
    Interim(u16),
    #[error("more 100 Continue heads arrived than http.client reads")]
    TooManyContinues,
    #[error("a response head has more lines than http.client reads")]
    TooManyHeaders,
    #[error("a response head line is longer than http.client reads")]
    LineTooLong,
    #[error("the status line is one http.client refuses")]
    BadStatusLine,
    #[error("the status line names a protocol http.client refuses")]
    UnknownProtocol,
}

#[derive(Debug, thiserror::Error)]
#[error("the connection broke, which http.client raises instead of ending the body")]
struct Broken(#[source] io::Error);

#[derive(Debug, Default)]
struct Exchange {
    request: Option<(Vec<u8>, Vec<u8>)>,
    head: Vec<u8>,
    head_read: bool,
    status: Option<u16>,
    continues: usize,
    stop: Option<Stop>,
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
        exchange.status = None;
        exchange.continues = 0;
        exchange.stop = None;
    }

    pub fn header(&self, name: &str) -> Option<Vec<u8>> {
        raw_header(&self.exchange().head, name)
    }

    pub fn stop(&self) -> Option<Stop> {
        self.exchange().stop()
    }

    pub fn status(&self) -> Option<u16> {
        self.exchange().status
    }
}

impl Exchange {
    fn stop(&self) -> Option<Stop> {
        self.stop
    }

    fn capture(&mut self, input: &mut Vec<u8>, ended: bool) {
        while !self.head_read && self.stop.is_none() {
            let (length, status) = match read_head(input, ended) {
                Ok(Some(head)) => head,
                Ok(None) => return,
                Err(stop) => {
                    self.stop = Some(stop);
                    return;
                }
            };
            if status == CONTINUE {
                input.drain(..length);
                self.continues += 1;
                if self.continues >= MAX_INTERIM_RESPONSES {
                    self.stop = Some(Stop::TooManyContinues);
                }
                continue;
            }
            self.head = input
                .splice(..length, FORWARDED_HEAD.iter().copied())
                .collect();
            self.head_read = true;
            self.status = Some(status);
            if INTERIM_STATUSES.contains(&status) {
                self.stop = Some(Stop::Interim(status));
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
                    held: Vec::new(),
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
    held: Vec<u8>,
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

fn line_end(input: &[u8], start: usize, ended: bool) -> Result<Option<usize>, Stop> {
    let rest = input.get(start..).unwrap_or_default();
    let length = match rest.iter().position(|byte| *byte == b'\n') {
        Some(newline) => newline + 1,
        None if ended || rest.len() > MAX_LINE => rest.len(),
        None => return Ok(None),
    };
    if length > MAX_LINE {
        return Err(Stop::LineTooLong);
    }
    Ok(Some(start + length))
}

fn status_line(line: &[u8]) -> Result<u16, Stop> {
    let text: String = line.iter().copied().map(char::from).collect();
    let mut fields = pytext::split(&text).into_iter();
    let (Some(version), Some(code)) = (fields.next(), fields.next()) else {
        return Err(Stop::BadStatusLine);
    };
    if !version.starts_with(STATUS_VERSION_START) {
        return Err(Stop::BadStatusLine);
    }
    let status = parse_int(code, 10)
        .ok()
        .and_then(|code| code.as_u16())
        .filter(|status| STATUS_CODES.contains(status))
        .ok_or(Stop::BadStatusLine)?;
    let known = OLD_VERSIONS.contains(&version) || version.starts_with(HTTP1_VERSION_START);
    if status != CONTINUE && !known {
        return Err(Stop::UnknownProtocol);
    }
    Ok(status)
}

fn read_head(input: &[u8], ended: bool) -> Result<Option<(usize, u16)>, Stop> {
    let Some(mut end) = line_end(input, 0, ended)?.filter(|end| *end > 0) else {
        return Ok(None);
    };
    let status = status_line(input.get(..end).unwrap_or_default())?;
    let mut lines = 0;
    loop {
        let Some(next) = line_end(input, end, ended)? else {
            return Ok(None);
        };
        let line = input.get(end..next).unwrap_or_default();
        end = next;
        lines += 1;
        if lines > MAX_HEADERS {
            return Err(Stop::TooManyHeaders);
        }
        if line.is_empty() || HEAD_ENDS.contains(&line) {
            return Ok(Some((end, status)));
        }
    }
}

fn email_lines(mut text: &[u8]) -> Vec<&[u8]> {
    let mut lines = Vec::new();
    while !text.is_empty() {
        let end = match text.iter().position(|byte| LINE_ENDS.contains(byte)) {
            Some(at) if text.get(at..at + 2) == Some(b"\r\n") => at + 2,
            Some(at) => at + 1,
            None => text.len(),
        };
        let (line, rest) = text.split_at(end);
        lines.push(line);
        text = rest;
    }
    lines
}

fn continues_a_field(line: &[u8]) -> bool {
    line.first().is_some_and(|byte| FOLD_STARTS.contains(byte))
}

fn is_header_line(line: &[u8]) -> bool {
    line.starts_with(ENVELOPE_START)
        || continues_a_field(line)
        || line
            .iter()
            .position(|byte| !FIELD_NAME_BYTES.iter().any(|range| range.contains(byte)))
            .is_some_and(|end| line.get(end) == Some(&b':'))
}

fn email_fields(head: &[u8]) -> Vec<(&[u8], Vec<u8>)> {
    let headers = head
        .iter()
        .position(|byte| *byte == b'\n')
        .and_then(|status_end| head.get(status_end + 1..))
        .unwrap_or_default();
    let mut fields: Vec<(&[u8], Vec<u8>)> = Vec::new();
    let mut open = false;
    for line in email_lines(headers)
        .into_iter()
        .take_while(|line| is_header_line(line))
    {
        if continues_a_field(line) {
            if let Some((_, value)) = fields.last_mut().filter(|_| open) {
                value.extend_from_slice(line);
            }
            continue;
        }
        open = false;
        if line.starts_with(ENVELOPE_START) {
            continue;
        }
        let Some(colon) = line
            .iter()
            .position(|byte| *byte == b':')
            .filter(|at| *at > 0)
        else {
            continue;
        };
        let (name, value) = line.split_at(colon);
        fields.push((name, value.get(1..).unwrap_or_default().to_vec()));
        open = true;
    }
    fields
}

fn compat32_value(value: &[u8]) -> Vec<u8> {
    let start = value
        .iter()
        .position(|byte| !VALUE_LEADING.contains(byte))
        .unwrap_or(value.len());
    let end = value
        .iter()
        .rposition(|byte| !LINE_ENDS.contains(byte))
        .map_or(0, |last| last + 1);
    value
        .get(start..end.max(start))
        .unwrap_or_default()
        .to_vec()
}

fn raw_header(head: &[u8], name: &str) -> Option<Vec<u8>> {
    email_fields(head)
        .into_iter()
        .find(|(field, _)| field.eq_ignore_ascii_case(name.as_bytes()))
        .map(|(_, value)| compat32_value(&value))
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
        let head_read = self.wire.exchange().head_read;
        let progress = match self.inner.await_input(timeout) {
            Err(ureq::Error::Io(error))
                if !head_read && error.kind() == ErrorKind::UnexpectedEof =>
            {
                false
            }
            Err(ureq::Error::Io(error)) if BROKEN_CONNECTIONS.contains(&error.kind()) => {
                return Err(ureq::Error::Io(io::Error::other(Broken(error))));
            }
            awaited => awaited?,
        };
        let buffers = self.inner.buffers();
        let arrived = buffers.input().len();
        self.input.drain(..self.consumed);
        self.consumed = 0;
        let mut exchange = self.wire.exchange();
        if exchange.head_read {
            self.input.extend_from_slice(buffers.input());
        } else {
            self.held.extend_from_slice(buffers.input());
            exchange.capture(&mut self.held, !progress);
            if exchange.head_read {
                self.input.append(&mut self.held);
            }
        }
        buffers.input_consume(arrived);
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
    use super::{Exchange, Stop, raw_header, read_head, status_line, with_request};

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
        assert_eq!(
            Ok(Some((19, 200))),
            read_head(b"HTTP/1.1 200 OK\r\n\r\nbody", false)
        );
        assert_eq!(
            Ok(Some((22, 200))),
            read_head(b"HTTP/1.1 200 OK\na: b\n\n", false)
        );
        assert_eq!(Ok(None), read_head(b"HTTP/1.1 200 OK\r\na: b\r\n", false));
        assert_eq!(Ok(None), read_head(b"HTTP/1.1 200 OK", false));
    }

    #[test]
    fn the_end_of_input_ends_a_head_as_http_client_reads_it() {
        assert_eq!(
            Ok(Some((23, 200))),
            read_head(b"HTTP/1.1 200 OK\r\na: b\r\n", true)
        );
        assert_eq!(
            Ok(Some((22, 200))),
            read_head(b"HTTP/1.1 200 OK\r\na: bc", true)
        );
        assert_eq!(Ok(Some((12, 103))), read_head(b"HTTP/1.1 103", true));
        assert_eq!(Ok(None), read_head(b"", true));
        assert_eq!(
            Err(Stop::BadStatusLine),
            read_head(b"XTTP/1.1 200 OK", true)
        );
        assert_eq!(
            Err(Stop::TooManyHeaders),
            read_head(&[&b"HTTP/1.1 200 OK\r\n"[..], &fields(100)].concat(), true)
        );
        let most = [&b"HTTP/1.1 200 OK\r\n"[..], &fields(99)].concat();
        assert_eq!(Ok(Some((most.len(), 200))), read_head(&most, true));
        for (input, stop) in [
            (
                &b"HTTP/1.1 103 Early Hints\r\nLink: </x>\r\n"[..],
                Some(Stop::Interim(103)),
            ),
            (b"HTTP/1.1 103", Some(Stop::Interim(103))),
            (b"XTTP/1.1 103", Some(Stop::BadStatusLine)),
            (b"HTTP/1.1 100 Continue\r\n", None),
            (b"", None),
        ] {
            let mut exchange = Exchange::default();
            let mut unended = input.to_vec();
            exchange.capture(&mut unended, false);
            assert_eq!(None, exchange.stop(), "{input:?}");
            exchange.capture(&mut unended, true);
            assert_eq!(stop, exchange.stop(), "{input:?}");
        }
        let mut exchange = Exchange::default();
        let mut input = b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n".to_vec();
        exchange.capture(&mut input, true);
        assert!(exchange.head_read);
        assert_eq!(b"HTTP/1.1 200 \r\n\r\n".to_vec(), input);
        assert_eq!(
            Some(b"2".to_vec()),
            raw_header(&exchange.head, "content-length")
        );
    }

    #[test]
    fn a_status_line_is_read_as_http_client_reads_it() {
        for (line, read) in [
            (&b"HTTP/1.1 103\r\n"[..], Ok(103)),
            (b"HTTP/1.1\xa0103\x85\r\n", Ok(103)),
            (b"HTTP/1.1 1_00 Continue\r\n", Ok(100)),
            (b"HTTP/1.1 +0302 Found\r\n", Ok(302)),
            (b"HTTP/2 100 Continue\r\n", Ok(100)),
            (b"HTTP/1.5 103 Early Hints\r\n", Ok(103)),
            (b"HTTP/0.9 200 OK\r\n", Ok(200)),
            (b"HTTP/2 302 Found\r\n", Err(Stop::UnknownProtocol)),
            (b"XTTP/1.1 100 Continue\r\n", Err(Stop::BadStatusLine)),
            (b"HTTP/1.1\r\n", Err(Stop::BadStatusLine)),
            (b"\r\n", Err(Stop::BadStatusLine)),
            (b"HTTP/1.1 99 Low\r\n", Err(Stop::BadStatusLine)),
            (b"HTTP/1.1 1000 High\r\n", Err(Stop::BadStatusLine)),
            (b"HTTP/1.1 -100 Negative\r\n", Err(Stop::BadStatusLine)),
            (b"HTTP/1.1 1__00 Continue\r\n", Err(Stop::BadStatusLine)),
        ] {
            assert_eq!(read, status_line(line), "{line:?}");
        }
    }

    #[test]
    fn an_invalid_status_line_is_refused_wherever_the_read_splits() {
        let invalid = b"XTTP/1.1 100 Continue\r\n\r\nHTTP/1.1 302 Found\r\n\r\n";
        let mut whole = Exchange::default();
        whole.capture(&mut invalid.to_vec(), false);
        assert_eq!(Some(Stop::BadStatusLine), whole.stop());
        for split in 1..invalid.len() {
            let mut exchange = Exchange::default();
            let mut input = invalid.get(..split).unwrap().to_vec();
            exchange.capture(&mut input, false);
            input.extend_from_slice(invalid.get(split..).unwrap());
            exchange.capture(&mut input, false);
            assert_eq!(Some(Stop::BadStatusLine), exchange.stop(), "{split}");
            assert!(!exchange.head_read, "{split}");
        }
    }

    #[test]
    fn a_103_without_a_reason_stops_the_exchange() {
        let mut exchange = Exchange::default();
        exchange.capture(&mut b"HTTP/1.1 103\r\n\r\n".to_vec(), false);
        assert_eq!(Some(Stop::Interim(103)), exchange.stop());
    }

    fn fields(count: usize) -> Vec<u8> {
        (0..count)
            .flat_map(|index| format!("A{index}: b\r\n").into_bytes())
            .collect()
    }

    fn field_line(length: usize) -> Vec<u8> {
        [&b"A: "[..], &b"b".repeat(length - 5), b"\r\n"].concat()
    }

    #[test]
    fn interim_heads_keep_the_limits_http_client_reads_them_with() {
        for (status_line, read) in [
            (&b"HTTP/1.1 100 Continue\r\n"[..], None),
            (b"HTTP/1.1 103 Early Hints\r\n", Some(Stop::Interim(103))),
        ] {
            let capture = |head: &[u8]| {
                let mut exchange = Exchange::default();
                exchange.capture(
                    &mut [status_line, head, b"HTTP/1.1 302 Found\r\n\r\n"].concat(),
                    false,
                );
                exchange.stop()
            };
            assert_eq!(read, capture(&[&fields(99)[..], b"\r\n"].concat()));
            assert_eq!(
                Some(Stop::TooManyHeaders),
                capture(&[&fields(100)[..], b"\r\n"].concat())
            );
            assert_eq!(read, capture(&[&field_line(65536)[..], b"\r\n"].concat()));
            assert_eq!(
                Some(Stop::LineTooLong),
                capture(&[&field_line(65537)[..], b"\r\n"].concat())
            );
            let mut unended = Exchange::default();
            unended.capture(&mut [status_line, &b"b".repeat(65537)].concat(), false);
            assert_eq!(Some(Stop::LineTooLong), unended.stop());
        }
        let mut long_status = Exchange::default();
        long_status.capture(
            &mut [&b"HTTP/1.1 103 "[..], &b"x".repeat(65522), b"\r\n\r\n"].concat(),
            false,
        );
        assert_eq!(Some(Stop::LineTooLong), long_status.stop());
    }

    #[test]
    fn the_head_read_is_the_first_one_after_any_100_continue() {
        let mut exchange = Exchange::default();
        exchange.capture(
            &mut b"HTTP/1.1 100 Continue\r\n\r\nHTTP/1.1 302 Fo".to_vec(),
            false,
        );
        assert!(!exchange.head_read);
        exchange.capture(
            &mut b"HTTP/1.1 100 Continue\r\n\r\nHTTP/1.1 302 Found\r\nLocation: /x\r\n\r\n"
                .to_vec(),
            false,
        );
        assert!(exchange.head.starts_with(b"HTTP/1.1 302 Found\r\n"));
        assert_eq!(Some(b"/x".to_vec()), raw_header(&exchange.head, "location"));
        let mut early_hints = Exchange::default();
        early_hints.capture(
            &mut b"HTTP/1.1 103 Early Hints\r\n\r\nHTTP/1.1 302 Found\r\n\r\n".to_vec(),
            false,
        );
        assert_eq!(
            b"HTTP/1.1 103 Early Hints\r\n\r\n".to_vec(),
            early_hints.head
        );
        assert_eq!(Some(Stop::Interim(103)), early_hints.stop());
    }

    #[test]
    fn continue_heads_are_counted_across_reads_and_kept_from_ureq() {
        let mut exchange = Exchange::default();
        let mut input = b"HTTP/1.1 100 Continue\r\n\r\n".repeat(99);
        input.extend_from_slice(b"HTTP/1.1 100 Cont");
        exchange.capture(&mut input, false);
        assert_eq!(b"HTTP/1.1 100 Cont".to_vec(), input);
        assert_eq!(None, exchange.stop());
        input.extend_from_slice(b"inue\r\n\r\nHTTP/1.1 302 Found\r\n\r\n");
        exchange.capture(&mut input, false);
        assert_eq!(Some(Stop::TooManyContinues), exchange.stop());
        assert!(!exchange.head_read);
        let mut fewer = Exchange::default();
        let mut input = b"HTTP/1.1 100 Continue\r\n\r\n".repeat(99);
        input.extend_from_slice(b"HTTP/1.1 302 Found\r\n\r\n");
        fewer.capture(&mut input, false);
        assert_eq!(b"HTTP/1.1 200 \r\n\r\n".to_vec(), input);
        assert!(fewer.head_read);
        assert_eq!(Some(302), fewer.status);
        assert_eq!(None, fewer.stop());
    }

    #[test]
    fn a_final_head_reaches_ureq_as_a_bare_200_and_keeps_its_status() {
        for (head, status) in [
            (
                &b"HTTP/1.1 302 Found\r\nTransfer-Encoding: chunked\r\ncontent-length: 5\r\nLocation: /x\r\n\r\n"[..],
                302,
            ),
            (b"HTTP/1.5 +0200 Fine\r\nContent-Length: 2\r\n\r\n", 200),
            (b"HTTP/1.1 204 No Content\r\nTransfer-Encoding: chunked\r\n\r\n", 204),
            (b"HTTP/1.0 999\n\n", 999),
        ] {
            let mut input = [head, b"Content-Length: 1"].concat();
            let mut exchange = Exchange::default();
            exchange.capture(&mut input, false);
            assert_eq!(b"HTTP/1.1 200 \r\n\r\nContent-Length: 1".to_vec(), input);
            assert_eq!(head.to_vec(), exchange.head);
            assert_eq!(Some(status), exchange.status);
        }
    }

    #[test]
    fn header_values_keep_what_the_email_parser_keeps() {
        let head = b"HTTP/1.1 302 Found\r\nX: 1\r\nlocation: \t/ok \t\r\nLocation: /second\r\n\r\nLocation: /body";
        assert_eq!(Some(b"/ok \t".to_vec()), raw_header(head, "Location"));
        assert_eq!(
            Some(Vec::new()),
            raw_header(b"HTTP/1.1 302 Found\r\nURI: \r\n\r\n", "uri")
        );
        assert_eq!(None, raw_header(head, "uri"));
    }

    #[test]
    fn folded_and_broken_lines_are_read_as_the_email_parser_reads_them() {
        for (fields, name, value) in [
            (
                &b"Content-Length:\r\n 2\r\n"[..],
                "content-length",
                Some(&b"2"[..]),
            ),
            (
                b"Transfer-Encoding:\r\n\tchunked\r\n",
                "transfer-encoding",
                Some(b"chunked"),
            ),
            (
                b"Transfer-Encoding: chunked\r\n x\r\n",
                "transfer-encoding",
                Some(b"chunked\r\n x"),
            ),
            (b"Location: /a\r\n /b\n", "location", Some(b"/a\r\n /b")),
            (b"Location: /a\r /b\r\n", "location", Some(b"/a\r /b")),
            (
                b"Content-Length: 2\rLocation: /x\r\n",
                "location",
                Some(b"/x"),
            ),
            (b"Content-Length: 2\r\r\nLocation: /x\r\n", "location", None),
            (b"Bad Field: 1\r\nLocation: /x\r\n", "location", None),
            (b"\xe9: 1\r\nLocation: /x\r\n", "location", None),
            (
                b"From x\r\n /y\r\nLocation: /x\r\n",
                "location",
                Some(b"/x"),
            ),
            (
                b"X: 1\r\nFrom x\r\n /y\r\nLocation: /x\r\n",
                "location",
                Some(b"/x"),
            ),
            (b": 1\r\n /y\r\nLocation: /x\r\n", "location", Some(b"/x")),
            (b" /y\r\nLocation: /x\r\n", "location", Some(b"/x")),
            (b"Location:\r\n\r\n", "location", Some(b"")),
            (b"Location: \t\r\n \r\n", "location", Some(b"")),
        ] {
            let head = [&b"HTTP/1.1 200 OK\r\n"[..], fields, b"\r\n"].concat();
            assert_eq!(
                value.map(<[u8]>::to_vec),
                raw_header(&head, name),
                "{fields:?}"
            );
        }
    }
}
