use std::io;

use tokio::io::{AsyncRead, AsyncWrite, AsyncWriteExt};

use crate::inbound::Inbound;

const MAX_CHUNK_LINE: usize = 4 * 1024;
const MAX_TRAILER_BYTES: usize = 16 * 1024;
const MAX_SIZE_DIGITS: usize = 16;
const LINE_END: &[u8] = b"\r\n";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Framing {
    Empty,
    Length(u64),
    Chunked,
    UntilClose,
}

#[derive(Debug, thiserror::Error)]
pub(crate) enum Broken {
    #[error(transparent)]
    Io(#[from] io::Error),
    #[error("the body ended early")]
    Ended,
    #[error("the chunked body is malformed")]
    Chunk,
}

pub(crate) async fn relay<R, W>(
    from: &mut Inbound<R>,
    to: &mut W,
    framing: Framing,
) -> Result<(), Broken>
where
    R: AsyncRead + Unpin,
    W: AsyncWrite + Unpin,
{
    match framing {
        Framing::Empty => Ok(()),
        Framing::Length(length) => exactly(from, to, length).await,
        Framing::Chunked => chunked(from, to).await,
        Framing::UntilClose => loop {
            to.write_all(from.buffered()).await?;
            from.consume(from.buffered().len());
            if from.fill().await? == 0 {
                return Ok(());
            }
        },
    }
}

async fn exactly<R, W>(from: &mut Inbound<R>, to: &mut W, length: u64) -> Result<(), Broken>
where
    R: AsyncRead + Unpin,
    W: AsyncWrite + Unpin,
{
    let mut left = length;
    while left > 0 {
        if from.buffered().is_empty() && from.fill().await? == 0 {
            return Err(Broken::Ended);
        }
        let available = u64::try_from(from.buffered().len()).unwrap_or(u64::MAX);
        let taken = usize::try_from(left.min(available)).unwrap_or(usize::MAX);
        to.write_all(from.buffered().get(..taken).unwrap_or_default())
            .await?;
        from.consume(taken);
        left -= u64::try_from(taken).unwrap_or(left);
    }
    Ok(())
}

async fn chunked<R, W>(from: &mut Inbound<R>, to: &mut W) -> Result<(), Broken>
where
    R: AsyncRead + Unpin,
    W: AsyncWrite + Unpin,
{
    loop {
        let size = chunk_size(&line(from).await?).ok_or(Broken::Chunk)?;
        if size == 0 {
            let mut trailers = 0;
            loop {
                let trailer = line(from).await?;
                if trailer.is_empty() {
                    break;
                }
                trailers += trailer.len();
                if trailers > MAX_TRAILER_BYTES || !trailer.contains(&b':') {
                    return Err(Broken::Chunk);
                }
            }
            to.write_all(b"0\r\n\r\n").await?;
            return Ok(());
        }
        to.write_all(format!("{size:x}\r\n").as_bytes()).await?;
        exactly(from, to, size).await?;
        if !line(from).await?.is_empty() {
            return Err(Broken::Chunk);
        }
        to.write_all(LINE_END).await?;
    }
}

async fn line<R: AsyncRead + Unpin>(from: &mut Inbound<R>) -> Result<Vec<u8>, Broken> {
    loop {
        if let Some(end) = from.buffered().iter().position(|byte| *byte == b'\n') {
            if end > MAX_CHUNK_LINE {
                return Err(Broken::Chunk);
            }
            let line = from
                .buffered()
                .get(..end)
                .and_then(|line| line.strip_suffix(b"\r"))
                .filter(|line| !line.contains(&b'\r'))
                .map(<[u8]>::to_vec)
                .ok_or(Broken::Chunk)?;
            from.consume(end + 1);
            return Ok(line);
        }
        if from.buffered().len() > MAX_CHUNK_LINE {
            return Err(Broken::Chunk);
        }
        if from.fill().await? == 0 {
            return Err(Broken::Ended);
        }
    }
}

fn chunk_size(line: &[u8]) -> Option<u64> {
    let digits = line
        .iter()
        .take_while(|byte| byte.is_ascii_hexdigit())
        .count();
    let (size, extension) = line.split_at_checked(digits)?;
    if digits == 0 || digits > MAX_SIZE_DIGITS {
        return None;
    }
    let plain_extension = extension.is_empty()
        || (extension.starts_with(b";")
            && extension
                .iter()
                .all(|byte| *byte == b'\t' || (*byte >= b' ' && *byte != 0x7f)));
    if !plain_extension {
        return None;
    }
    u64::from_str_radix(std::str::from_utf8(size).ok()?, 16).ok()
}

#[cfg(test)]
mod tests {
    use tokio::io::AsyncReadExt;

    use super::{Framing, relay};
    use crate::inbound::Inbound;

    type Case = (&'static [u8], Framing, &'static [u8], &'static [u8]);

    fn relayed(input: &[u8], framing: Framing) -> Option<(Vec<u8>, Vec<u8>)> {
        let runtime = tokio::runtime::Builder::new_current_thread().build().ok()?;
        runtime.block_on(async {
            let mut from = Inbound::new(input);
            let mut to = Vec::new();
            relay(&mut from, &mut to, framing).await.ok()?;
            let mut rest = from.buffered().to_vec();
            from.into_reader().read_to_end(&mut rest).await.ok()?;
            Some((to, rest))
        })
    }

    #[test]
    fn a_body_ends_where_its_framing_says_and_the_rest_stays_unread() {
        let cases: [Case; 6] = [
            (b"hello world", Framing::Length(5), b"hello", b" world"),
            (b"GET /next", Framing::Empty, b"", b"GET /next"),
            (b"all of it", Framing::UntilClose, b"all of it", b""),
            (
                b"5\r\nhello\r\n0\r\n\r\nGET /next",
                Framing::Chunked,
                b"5\r\nhello\r\n0\r\n\r\n",
                b"GET /next",
            ),
            (
                b"5;name=value\r\nhello\r\nA\r\n0123456789\r\n0\r\nExpires: never\r\n\r\n",
                Framing::Chunked,
                b"5\r\nhello\r\na\r\n0123456789\r\n0\r\n\r\n",
                b"",
            ),
            (b"0000\r\n\r\n", Framing::Chunked, b"0\r\n\r\n", b""),
        ];
        for (input, framing, body, rest) in cases {
            assert_eq!(
                Some((body.to_vec(), rest.to_vec())),
                relayed(input, framing),
                "{:?}",
                String::from_utf8_lossy(input)
            );
        }
    }

    fn relayed_in_two_reads(input: &[u8], split: usize, framing: Framing) -> Option<Vec<u8>> {
        let runtime = tokio::runtime::Builder::new_current_thread().build().ok()?;
        runtime.block_on(async {
            let (first, second) = input.split_at_checked(split)?;
            let mut from = Inbound::new(first.chain(second));
            let mut to = Vec::new();
            relay(&mut from, &mut to, framing).await.ok()?;
            Some(to)
        })
    }

    #[test]
    fn a_chunk_line_is_held_to_its_limit_however_its_bytes_arrive() {
        for (extension, accepted) in [(4093, true), (4094, false)] {
            let mut input = format!("5;{}", "x".repeat(extension)).into_bytes();
            let line = input.len() + 1;
            input.extend_from_slice(b"\r\nhello\r\n0\r\n\r\n");
            let expected = accepted.then(|| b"5\r\nhello\r\n0\r\n\r\n".to_vec());
            assert_eq!(
                expected,
                relayed(&input, Framing::Chunked).map(|(body, _)| body),
                "{line}"
            );
            for split in [line - 1, line, line + 1] {
                assert_eq!(
                    expected,
                    relayed_in_two_reads(&input, split, Framing::Chunked),
                    "{line} {split}"
                );
            }
        }
        let trailer = format!("0\r\nX-Long: {}\r\n\r\n", "x".repeat(4096));
        assert_eq!(None, relayed(trailer.as_bytes(), Framing::Chunked));
    }

    #[test]
    fn a_body_that_ends_early_or_frames_its_chunks_loosely_is_refused() {
        let cases: [(&[u8], Framing); 12] = [
            (b"hell", Framing::Length(5)),
            (b"5\r\nhello\r\n", Framing::Chunked),
            (b"5\nhello\r\n0\r\n\r\n", Framing::Chunked),
            (b"5\r\nhello\n0\r\n\r\n", Framing::Chunked),
            (b"5\r\nhelloXX0\r\n\r\n", Framing::Chunked),
            (b"5 \r\nhello\r\n0\r\n\r\n", Framing::Chunked),
            (b" 5\r\nhello\r\n0\r\n\r\n", Framing::Chunked),
            (b"+5\r\nhello\r\n0\r\n\r\n", Framing::Chunked),
            (b"0x5\r\nhello\r\n0\r\n\r\n", Framing::Chunked),
            (b"10000000000000000\r\n", Framing::Chunked),
            (b"0\r\nno colon\r\n\r\n", Framing::Chunked),
            (b"5\r\r\nhello\r\n0\r\n\r\n", Framing::Chunked),
        ];
        for (input, framing) in cases {
            assert_eq!(
                None,
                relayed(input, framing),
                "{:?}",
                String::from_utf8_lossy(input)
            );
        }
    }
}
