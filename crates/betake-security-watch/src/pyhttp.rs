use std::io::{self, BufRead, BufReader, ErrorKind, Read, Write};

use crate::pynum::{PyInt, parse_int};

const MAX_LINE: usize = 65536;
const MAX_TRAILERS: usize = 100;
const CHUNK_END: u64 = 2;
const CHUNKED: &[u8] = b"chunked";
const READ_TO_END: u64 = 1;
const EMPTY_STATUSES: [u16; 2] = [204, 304];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Framing {
    Chunked,
    Length(u64),
    UntilClose,
}

#[derive(Debug, thiserror::Error)]
pub enum BodyError {
    #[error("the body ended before its framing")]
    IncompleteRead,
    #[error("a body line is longer than http.client reads")]
    LineTooLong,
    #[error("the body has more trailers than http.client reads")]
    TooManyTrailers,
    #[error("a chunk size is a negative read length BufferedReader refuses")]
    NegativeReadLength,
    #[error("a chunk size does not fit an index-sized integer")]
    IndexOverflow,
    #[error(transparent)]
    Io(#[from] io::Error),
}

fn latin1(value: &[u8]) -> String {
    value.iter().copied().map(char::from).collect()
}

pub fn framing(
    status: u16,
    transfer_encoding: Option<&[u8]>,
    content_length: Option<&[u8]>,
) -> Framing {
    if transfer_encoding.is_some_and(|value| value.eq_ignore_ascii_case(CHUNKED)) {
        return Framing::Chunked;
    }
    if EMPTY_STATUSES.contains(&status) {
        return Framing::Length(0);
    }
    content_length
        .filter(|value| !value.is_empty())
        .and_then(|value| parse_int(&latin1(value), 10).ok())
        .filter(|length| !length.is_negative())
        .map_or(Framing::UntilClose, |length| {
            Framing::Length(length.as_u64().unwrap_or(u64::MAX))
        })
}

struct RaggedEof<R>(R);

impl<R: Read> Read for RaggedEof<R> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        match self.0.read(buffer) {
            Err(error) if error.kind() == ErrorKind::UnexpectedEof => Ok(0),
            read => read,
        }
    }
}

fn read_exact(
    body: &mut impl BufRead,
    length: u64,
    into: &mut impl Write,
) -> Result<(), BodyError> {
    let read = io::copy(&mut body.by_ref().take(length), into)?;
    if read < length {
        return Err(BodyError::IncompleteRead);
    }
    Ok(())
}

fn read_line(body: &mut impl BufRead) -> Result<Vec<u8>, BodyError> {
    let mut line = Vec::new();
    body.by_ref()
        .take(u64::try_from(MAX_LINE + 1).unwrap_or(u64::MAX))
        .read_until(b'\n', &mut line)?;
    if line.len() > MAX_LINE {
        return Err(BodyError::LineTooLong);
    }
    Ok(line)
}

fn chunk_size(line: &[u8]) -> Option<PyInt> {
    let length = line.split(|byte| *byte == b';').next()?;
    if !length.is_ascii() {
        return None;
    }
    parse_int(std::str::from_utf8(length).ok()?, 16).ok()
}

fn discard_trailer(body: &mut impl BufRead) -> Result<(), BodyError> {
    let mut trailers = 0;
    loop {
        let line = read_line(body)?;
        if matches!(line.as_slice(), b"" | b"\n" | b"\r\n") {
            return Ok(());
        }
        trailers += 1;
        if trailers > MAX_TRAILERS {
            return Err(BodyError::TooManyTrailers);
        }
    }
}

fn negative_chunk(body: &mut impl BufRead, magnitude: &PyInt) -> BodyError {
    let index_limit = u64::try_from(isize::MIN.unsigned_abs()).unwrap_or(u64::MAX);
    match magnitude.as_u64() {
        Some(READ_TO_END) => match io::copy(body, &mut io::sink()) {
            Ok(_) => BodyError::IncompleteRead,
            Err(error) => BodyError::Io(error),
        },
        Some(magnitude) if magnitude <= index_limit => BodyError::NegativeReadLength,
        _ => BodyError::IndexOverflow,
    }
}

fn read_chunks(
    body: &mut impl BufRead,
    mut limit: Option<u64>,
    into: &mut impl Write,
) -> Result<(), BodyError> {
    let mut first = true;
    loop {
        if !first {
            read_exact(body, CHUNK_END, &mut io::sink())?;
        }
        first = false;
        let size = chunk_size(&read_line(body)?).ok_or(BodyError::IncompleteRead)?;
        if size.is_zero() {
            return discard_trailer(body);
        }
        if size.is_negative() {
            return Err(negative_chunk(body, &size.negated()));
        }
        let size = size.as_u64().unwrap_or(u64::MAX);
        match limit {
            Some(left) if left <= size => return read_exact(body, left, into),
            Some(left) => limit = Some(left - size),
            None => {}
        }
        read_exact(body, size, into)?;
    }
}

pub fn drain(body: impl Read, framing: Framing) -> Result<(), BodyError> {
    let mut body = BufReader::new(RaggedEof(body));
    match framing {
        Framing::Chunked => read_chunks(&mut body, None, &mut io::sink()),
        Framing::Length(length) => read_exact(&mut body, length, &mut io::sink()),
        Framing::UntilClose => {
            io::copy(&mut body, &mut io::sink())?;
            Ok(())
        }
    }
}

pub fn read(body: impl Read, framing: Framing, limit: u64) -> Result<Vec<u8>, BodyError> {
    let mut body = BufReader::new(RaggedEof(body));
    let mut payload = Vec::new();
    match framing {
        Framing::Chunked => read_chunks(&mut body, Some(limit), &mut payload)?,
        Framing::Length(length) => {
            io::copy(&mut body.take(length.min(limit)), &mut payload)?;
        }
        Framing::UntilClose => {
            io::copy(&mut body.take(limit), &mut payload)?;
        }
    }
    Ok(payload)
}

#[cfg(test)]
mod tests {
    use super::{BodyError, Framing, drain, framing, read};

    fn chunked(body: &[u8]) -> Result<(), BodyError> {
        drain(body, Framing::Chunked)
    }

    #[test]
    fn framing_is_read_from_the_headers_http_client_reads() {
        assert_eq!(Framing::Chunked, framing(200, Some(b"ChUnKeD"), Some(b"5")));
        assert_eq!(
            Framing::Length(5),
            framing(200, Some(b"gzip, chunked"), Some(b" 5\xa0"))
        );
        assert_eq!(Framing::Length(10), framing(200, None, Some(b"1_0")));
        assert_eq!(Framing::UntilClose, framing(200, None, Some(b"-1")));
        assert_eq!(Framing::UntilClose, framing(200, None, Some(b"five")));
        assert_eq!(Framing::UntilClose, framing(200, None, Some(b"")));
        assert_eq!(Framing::UntilClose, framing(200, Some(b"chunked "), None));
        for status in [204, 304] {
            assert_eq!(Framing::Chunked, framing(status, Some(b"chunked"), None));
            assert_eq!(Framing::Length(0), framing(status, None, Some(b"5")));
            assert_eq!(Framing::Length(0), framing(status, None, None));
        }
    }

    #[test]
    fn chunk_lines_are_read_as_http_client_reads_them() {
        assert!(chunked(b"0;valid-extension-longer-than-twenty\r\n\r\n").is_ok());
        assert!(chunked(b"2\r\nabXY1_0\n0123456789abcdef\r\n0x0 \r\nTrailer: a\r\n\r\n").is_ok());
        assert!(chunked(b"0").is_ok());
        assert!(chunked(b"0\r\nTrailer: a\r\n").is_ok());
        for unreadable in [
            &b"ggggggggggggggggggggg\r\n"[..],
            b"g\r\n",
            b"\xff\r\n",
            b"\r\n",
            b"\xef\xbc\x95\r\n",
            b"5\r\nab",
            b"2\r\nab",
            b"-1\r\nabc",
        ] {
            assert!(
                matches!(chunked(unreadable), Err(BodyError::IncompleteRead)),
                "{unreadable:?}"
            );
        }
        for refused in [&b"-2\r\nabc"[..], b"-8000000000000000;x\r\n"] {
            assert!(
                matches!(chunked(refused), Err(BodyError::NegativeReadLength)),
                "{refused:?}"
            );
        }
        for overflowing in [&b"-8000000000000001\r\n"[..], b"-10000000000000000\r\n"] {
            assert!(
                matches!(chunked(overflowing), Err(BodyError::IndexOverflow)),
                "{overflowing:?}"
            );
        }
        for unread in [&b"8000000000000000\r\nabc"[..], b"+5\r\nabc"] {
            assert!(
                matches!(chunked(unread), Err(BodyError::IncompleteRead)),
                "{unread:?}"
            );
        }
        let long_line = [vec![b'1'; 65537], b"\r\n".to_vec()].concat();
        assert!(matches!(chunked(&long_line), Err(BodyError::LineTooLong)));
        let trailers = [&b"0\r\n"[..], &b"T: x\r\n".repeat(101), b"\r\n"].concat();
        assert!(matches!(
            chunked(&trailers),
            Err(BodyError::TooManyTrailers)
        ));
        let most_trailers = [&b"0\r\n"[..], &b"T: x\r\n".repeat(100), b"\r\n"].concat();
        assert!(chunked(&most_trailers).is_ok());
    }

    #[test]
    fn a_length_is_read_in_full() {
        assert!(drain(&b"abc"[..], Framing::Length(3)).is_ok());
        assert!(matches!(
            drain(&b"ab"[..], Framing::Length(3)),
            Err(BodyError::IncompleteRead)
        ));
        assert!(drain(&b"abc"[..], Framing::UntilClose).is_ok());
    }

    #[test]
    fn a_bounded_read_returns_what_http_client_returns() {
        let read_up_to = |body: &[u8], framing, limit| read(body, framing, limit).ok();
        assert_eq!(
            Some(b"ab".to_vec()),
            read_up_to(b"ab", Framing::Length(10), 5)
        );
        assert_eq!(
            Some(b"abc".to_vec()),
            read_up_to(b"abcdef", Framing::Length(3), 5)
        );
        assert_eq!(
            Some(b"abcde".to_vec()),
            read_up_to(b"abcdefg", Framing::Length(9), 5)
        );
        assert_eq!(
            Some(b"abcde".to_vec()),
            read_up_to(b"abcdefg", Framing::UntilClose, 5)
        );
        assert_eq!(
            Some(b"ab".to_vec()),
            read_up_to(b"ab", Framing::UntilClose, 5)
        );
        let chunks = b"2\r\nab\r\n3\r\ncde\r\n0\r\n\r\n";
        assert_eq!(
            Some(b"abcde".to_vec()),
            read_up_to(chunks, Framing::Chunked, 9)
        );
        assert_eq!(
            Some(b"abcd".to_vec()),
            read_up_to(chunks, Framing::Chunked, 4)
        );
        assert_eq!(
            Some(b"ab".to_vec()),
            read_up_to(b"5\r\nabcde", Framing::Chunked, 2)
        );
        assert_eq!(
            Some(b"abc".to_vec()),
            read_up_to(b"8000000000000000\r\nabc", Framing::Chunked, 3)
        );
        for (truncated, limit) in [
            (&b"5\r\nab"[..], 9),
            (b"2\r\nab", 9),
            (b"5\r\nab", 3),
            (b"-1\r\nabc", 9),
        ] {
            assert!(
                matches!(
                    read(truncated, Framing::Chunked, limit),
                    Err(BodyError::IncompleteRead)
                ),
                "{truncated:?}"
            );
        }
        assert!(matches!(
            read(&b"-2\r\nabc"[..], Framing::Chunked, 9),
            Err(BodyError::NegativeReadLength)
        ));
    }
}
