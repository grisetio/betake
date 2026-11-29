use std::collections::BTreeMap;
use std::io::{self, Read, Write};
use std::net::{Shutdown, TcpStream};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use serde_json::Value;

use crate::clock;

pub const VIEWER_TIMEOUT: Duration = Duration::from_secs(10);
const WEBSOCKET_KEY: &str = "dGhlIHNhbXBsZSBub25jZQ==";
const FRAME_HEADER_BYTES: usize = 8;
const TEXT: u8 = 0x1;
const BINARY: u8 = 0x2;
const CLOSE: u8 = 0x8;
const CLOSE_NORMAL: u16 = 1000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HttpReply {
    pub status: u16,
    pub headers: BTreeMap<String, String>,
    pub body: Vec<u8>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StreamedFrame {
    pub width: u32,
    pub height: u32,
    pub jpeg: Vec<u8>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Received {
    Message(Value),
    Frame(StreamedFrame),
    Closed(Option<u16>),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Origin<'a> {
    Same,
    Given(&'a str),
    Absent,
}

struct Url<'a> {
    authority: &'a str,
    path: &'a str,
}

fn split_url(url: &str) -> io::Result<Url<'_>> {
    let rest = url
        .strip_prefix("http://")
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, format!("{url} is not http")))?;
    let (authority, path) = match rest.find('/') {
        Some(at) => rest.split_at(at),
        None => (rest, "/"),
    };
    Ok(Url { authority, path })
}

pub fn authority_of(url: &str) -> String {
    split_url(url)
        .map(|parts| parts.authority.to_owned())
        .unwrap_or_default()
}

fn connect(authority: &str) -> io::Result<TcpStream> {
    let stream = TcpStream::connect(authority)?;
    stream.set_read_timeout(Some(VIEWER_TIMEOUT))?;
    stream.set_write_timeout(Some(VIEWER_TIMEOUT))?;
    Ok(stream)
}

fn read_head(stream: &mut TcpStream) -> io::Result<(u16, BTreeMap<String, String>, Vec<u8>)> {
    let mut received = Vec::new();
    let mut chunk = [0_u8; 4096];
    let end = loop {
        if let Some(at) = received.windows(4).position(|window| window == b"\r\n\r\n") {
            break at;
        }
        let read = stream.read(&mut chunk)?;
        if read == 0 {
            return Err(io::Error::new(
                io::ErrorKind::ConnectionAborted,
                format!(
                    "server closed the connection after {} bytes, before a complete head",
                    received.len()
                ),
            ));
        }
        received.extend_from_slice(chunk.get(..read).unwrap_or_default());
    };
    let rest = received.split_off(end + 4);
    let head = String::from_utf8_lossy(received.get(..end).unwrap_or_default()).into_owned();
    let mut lines = head.split("\r\n");
    let status = lines
        .next()
        .and_then(|line| line.split(' ').nth(1))
        .and_then(|status| status.parse().ok())
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, head.clone()))?;
    let headers = lines
        .filter_map(|line| line.split_once(':'))
        .map(|(name, value)| (name.trim().to_ascii_lowercase(), value.trim().to_owned()))
        .collect();
    Ok((status, headers, rest))
}

pub fn http_request(url: &str, host: Option<&str>) -> io::Result<HttpReply> {
    let parts = split_url(url)?;
    let mut stream = connect(parts.authority)?;
    let request = format!(
        "GET {} HTTP/1.1\r\nHost: {}\r\nConnection: close\r\n\r\n",
        parts.path,
        host.unwrap_or(parts.authority)
    );
    stream.write_all(request.as_bytes())?;
    let (status, headers, mut body) = read_head(&mut stream)?;
    stream.read_to_end(&mut body)?;
    Ok(HttpReply {
        status,
        headers,
        body,
    })
}

fn masked_frame(opcode: u8, payload: &[u8], mask: [u8; 4]) -> Vec<u8> {
    let mut frame = vec![0x80 | opcode];
    let length = payload.len();
    if length < 126 {
        frame.push(0x80 | u8::try_from(length).unwrap_or(0));
    } else if let Ok(short) = u16::try_from(length) {
        frame.push(0x80 | 126);
        frame.extend_from_slice(&short.to_be_bytes());
    } else {
        frame.push(0x80 | 127);
        frame.extend_from_slice(&(length as u64).to_be_bytes());
    }
    frame.extend_from_slice(&mask);
    frame.extend(
        payload
            .iter()
            .zip(mask.iter().cycle())
            .map(|(byte, key)| byte ^ key),
    );
    frame
}

struct Reader {
    stream: TcpStream,
    buffer: Vec<u8>,
}

impl Reader {
    fn take(&mut self, count: usize) -> io::Result<Vec<u8>> {
        let mut chunk = [0_u8; 65536];
        while self.buffer.len() < count {
            let read = self.stream.read(&mut chunk)?;
            if read == 0 {
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "viewer connection closed",
                ));
            }
            self.buffer
                .extend_from_slice(chunk.get(..read).unwrap_or_default());
        }
        let rest = self.buffer.split_off(count);
        Ok(std::mem::replace(&mut self.buffer, rest))
    }

    fn next(&mut self) -> io::Result<Received> {
        let prefix = self.take(2)?;
        let (first, second) = (prefix.first().copied(), prefix.get(1).copied());
        let (Some(first), Some(second)) = (first, second) else {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "short prefix"));
        };
        let mut length = u64::from(second & 0x7F);
        if length == 126 {
            let extended = self.take(2)?;
            length = u64::from(u16::from_be_bytes(extended.try_into().unwrap_or_default()));
        } else if length == 127 {
            let extended = self.take(8)?;
            length = u64::from_be_bytes(extended.try_into().unwrap_or_default());
        }
        let payload = self.take(usize::try_from(length).unwrap_or(usize::MAX))?;
        match first & 0x0F {
            CLOSE => {
                let code = payload
                    .get(..2)
                    .map(|code| u16::from_be_bytes([code[0], code[1]]));
                Ok(Received::Closed(code))
            }
            BINARY => {
                let header = payload.get(..FRAME_HEADER_BYTES).unwrap_or_default();
                let word = |at: usize| {
                    header
                        .get(at..at + 4)
                        .and_then(|bytes| bytes.try_into().ok())
                        .map_or(0, u32::from_be_bytes)
                };
                Ok(Received::Frame(StreamedFrame {
                    width: word(0),
                    height: word(4),
                    jpeg: payload
                        .get(FRAME_HEADER_BYTES..)
                        .unwrap_or_default()
                        .to_vec(),
                }))
            }
            TEXT => serde_json::from_slice(&payload)
                .map(Received::Message)
                .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error)),
            _ => self.next(),
        }
    }
}

pub struct ScriptedViewer {
    writer: TcpStream,
    arrivals: Receiver<Received>,
    reader: Option<JoinHandle<()>>,
    ended: bool,
    masks: u32,
    pub close_code: Option<u16>,
}

pub enum Connected {
    Open(ScriptedViewer),
    Refused(u16),
}

impl Connected {
    pub fn refused(&self) -> Option<u16> {
        match self {
            Self::Open(_) => None,
            Self::Refused(status) => Some(*status),
        }
    }
}

impl ScriptedViewer {
    pub fn connect(
        page_url: &str,
        origin: Origin<'_>,
        host: Option<&str>,
    ) -> io::Result<Connected> {
        let parts = split_url(page_url)?;
        let mut lines = vec![
            format!("GET {}ws HTTP/1.1", parts.path),
            format!("Host: {}", host.unwrap_or(parts.authority)),
            "Upgrade: websocket".to_owned(),
            "Connection: keep-alive, Upgrade".to_owned(),
            format!("Sec-WebSocket-Key: {WEBSOCKET_KEY}"),
            "Sec-WebSocket-Version: 13".to_owned(),
        ];
        match origin {
            Origin::Same => lines.push(format!("Origin: http://{}", parts.authority)),
            Origin::Given(origin) => lines.push(format!("Origin: {origin}")),
            Origin::Absent => {}
        }
        let mut stream = connect(parts.authority)?;
        stream.write_all(format!("{}\r\n\r\n", lines.join("\r\n")).as_bytes())?;
        let (status, _, rest) = read_head(&mut stream)?;
        if status != 101 {
            let _ = stream.shutdown(Shutdown::Both);
            return Ok(Connected::Refused(status));
        }
        stream.set_read_timeout(None)?;
        let writer = stream.try_clone()?;
        let (sender, arrivals) = mpsc::channel();
        let reader = thread::spawn(move || {
            let mut reader = Reader {
                stream,
                buffer: rest,
            };
            loop {
                let received = reader.next();
                let closed = !matches!(received, Ok(Received::Message(_) | Received::Frame(_)));
                let sent = sender.send(received.unwrap_or(Received::Closed(None)));
                if closed || sent.is_err() {
                    return;
                }
            }
        });
        Ok(Connected::Open(Self {
            writer,
            arrivals,
            reader: Some(reader),
            ended: false,
            masks: 0,
            close_code: None,
        }))
    }

    pub fn open(page_url: &str) -> io::Result<Self> {
        match Self::connect(page_url, Origin::Same, None)? {
            Connected::Open(viewer) => Ok(viewer),
            Connected::Refused(status) => Err(io::Error::new(
                io::ErrorKind::ConnectionRefused,
                format!("the view refused the viewer with {status}"),
            )),
        }
    }

    fn mask(&mut self) -> [u8; 4] {
        self.masks = self.masks.wrapping_mul(1_103_515_245).wrapping_add(12_345);
        self.masks.to_be_bytes()
    }

    fn send_frame(&mut self, opcode: u8, payload: &[u8]) -> io::Result<()> {
        let mask = self.mask();
        self.writer.write_all(&masked_frame(opcode, payload, mask))
    }

    pub fn send(&mut self, message: &Value) -> io::Result<()> {
        self.send_frame(TEXT, message.to_string().as_bytes())
    }

    pub fn receive_within(&mut self, timeout: Duration) -> io::Result<Received> {
        match self.arrivals.recv_timeout(timeout) {
            Ok(Received::Closed(code)) => {
                self.close_code = code;
                Ok(Received::Closed(code))
            }
            Ok(received) => Ok(received),
            Err(RecvTimeoutError::Timeout) => Err(io::Error::new(
                io::ErrorKind::TimedOut,
                format!("nothing arrived in {timeout:?}"),
            )),
            Err(RecvTimeoutError::Disconnected) => Ok(Received::Closed(self.close_code)),
        }
    }

    pub fn receive(&mut self) -> io::Result<Received> {
        self.receive_within(VIEWER_TIMEOUT)
    }

    pub fn receive_frame(&mut self) -> io::Result<StreamedFrame> {
        let deadline = clock::now() + VIEWER_TIMEOUT;
        loop {
            let left = deadline.saturating_duration_since(clock::now());
            if left.is_zero() {
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    format!("no frame arrived in {VIEWER_TIMEOUT:?}"),
                ));
            }
            match self.receive_within(left)? {
                Received::Frame(frame) => return Ok(frame),
                Received::Message(_) => {}
                Received::Closed(_) => {
                    return Err(io::Error::new(
                        io::ErrorKind::UnexpectedEof,
                        "viewer closed before a frame arrived",
                    ));
                }
            }
        }
    }

    pub fn receive_message(&mut self, kind: &str, timeout: Duration) -> io::Result<Value> {
        let deadline = clock::now() + timeout;
        loop {
            let left = deadline.saturating_duration_since(clock::now());
            if left.is_zero() {
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    format!("{kind:?} did not arrive in {timeout:?}"),
                ));
            }
            match self.receive_within(left)? {
                Received::Message(message) if message["type"] == kind => return Ok(message),
                Received::Message(_) | Received::Frame(_) => {}
                Received::Closed(_) => {
                    return Err(io::Error::new(
                        io::ErrorKind::UnexpectedEof,
                        format!("viewer closed before {kind:?} arrived"),
                    ));
                }
            }
        }
    }

    pub fn end(&mut self) {
        if self.ended {
            return;
        }
        self.ended = true;
        let _ = self.send_frame(CLOSE, &CLOSE_NORMAL.to_be_bytes());
    }

    pub fn close(&mut self) {
        self.end();
        let _ = self.writer.shutdown(Shutdown::Both);
        if let Some(reader) = self.reader.take() {
            let _ = reader.join();
        }
    }
}

impl Drop for ScriptedViewer {
    fn drop(&mut self) {
        self.close();
    }
}

#[cfg(test)]
mod tests {
    use super::{CLOSE, TEXT, authority_of, masked_frame, split_url};

    #[test]
    fn a_link_splits_into_its_authority_and_path() {
        let url = "http://127.0.0.1:4100/h/token/";
        assert_eq!("127.0.0.1:4100", authority_of(url));
        assert_eq!("/h/token/", split_url(url).unwrap().path);
        assert!(split_url("https://example.test/").is_err());
    }

    #[test]
    fn a_frame_from_the_viewer_is_masked_and_sized() {
        let frame = masked_frame(TEXT, b"hi", [1, 2, 3, 4]);
        assert_eq!(vec![0x81, 0x82, 1, 2, 3, 4, b'h' ^ 1, b'i' ^ 2], frame);
        let long = masked_frame(CLOSE, &[0; 300], [0; 4]);
        assert_eq!([0x88, 0x80 | 126, 1, 44], long[..4]);
    }
}
