use std::io::{self, BufRead, BufReader, ErrorKind, Read};

use crate::pynum::{PyInt, parse_int};

const MAX_LINE: usize = 65536;
const MAX_TRAILERS: usize = 100;
const CHUNK_END: u64 = 2;
const CHUNKED: &[u8] = b"chunked";
const READ_TO_END: u64 = 1;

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

pub fn framing(transfer_encoding: Option<&[u8]>, content_length: Option<&[u8]>) -> Framing {
    if transfer_encoding.is_some_and(|value| value.eq_ignore_ascii_case(CHUNKED)) {
        return Framing::Chunked;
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

fn skip(body: &mut impl BufRead, length: u64) -> Result<(), BodyError> {
    let read = io::copy(&mut body.by_ref().take(length), &mut io::sink())?;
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

fn drain_chunks(body: &mut impl BufRead) -> Result<(), BodyError> {
    let mut first = true;
    loop {
        if !first {
            skip(body, CHUNK_END)?;
        }
        first = false;
        let size = chunk_size(&read_line(body)?).ok_or(BodyError::IncompleteRead)?;
        if size.is_zero() {
            return discard_trailer(body);
        }
        if size.is_negative() {
            return Err(negative_chunk(body, &size.negated()));
        }
        skip(body, size.as_u64().unwrap_or(u64::MAX))?;
    }
}

pub fn drain(body: impl Read, framing: Framing) -> Result<(), BodyError> {
    let mut body = BufReader::new(RaggedEof(body));
    match framing {
        Framing::Chunked => drain_chunks(&mut body),
        Framing::Length(length) => skip(&mut body, length),
        Framing::UntilClose => {
            io::copy(&mut body, &mut io::sink())?;
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{BodyError, Framing, drain, framing};

    fn chunked(body: &[u8]) -> Result<(), BodyError> {
        drain(body, Framing::Chunked)
    }

    #[test]
    fn framing_is_read_from_the_headers_http_client_reads() {
        assert_eq!(Framing::Chunked, framing(Some(b"ChUnKeD"), Some(b"5")));
        assert_eq!(
            Framing::Length(5),
            framing(Some(b"gzip, chunked"), Some(b" 5\xa0"))
        );
        assert_eq!(Framing::Length(10), framing(None, Some(b"1_0")));
        assert_eq!(Framing::UntilClose, framing(None, Some(b"-1")));
        assert_eq!(Framing::UntilClose, framing(None, Some(b"five")));
        assert_eq!(Framing::UntilClose, framing(None, Some(b"")));
        assert_eq!(Framing::UntilClose, framing(Some(b"chunked "), None));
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
}
