use std::io;

use tokio::io::{AsyncRead, AsyncReadExt};

const READ_SIZE: usize = 16 * 1024;

pub(crate) struct Inbound<R> {
    reader: R,
    buffer: Vec<u8>,
}

#[derive(Debug)]
pub(crate) enum Short {
    Ended,
    Full,
    Failed,
}

impl<R: AsyncRead + Unpin> Inbound<R> {
    pub(crate) fn new(reader: R) -> Self {
        Self {
            reader,
            buffer: Vec::new(),
        }
    }

    pub(crate) fn buffered(&self) -> &[u8] {
        &self.buffer
    }

    pub(crate) fn consume(&mut self, length: usize) {
        self.buffer.drain(..length.min(self.buffer.len()));
    }

    pub(crate) fn into_reader(self) -> R {
        self.reader
    }

    pub(crate) async fn fill(&mut self) -> io::Result<usize> {
        self.buffer.reserve(READ_SIZE);
        self.reader.read_buf(&mut self.buffer).await
    }

    pub(crate) async fn until<T>(
        &mut self,
        limit: usize,
        mut parse: impl FnMut(&[u8]) -> Option<T>,
    ) -> Result<T, Short> {
        loop {
            if let Some(parsed) = parse(&self.buffer) {
                return Ok(parsed);
            }
            let room = limit.saturating_sub(self.buffer.len());
            if room == 0 {
                return Err(Short::Full);
            }
            let room = u64::try_from(room).map_err(|_| Short::Full)?;
            match (&mut self.reader)
                .take(room)
                .read_buf(&mut self.buffer)
                .await
            {
                Ok(0) => return Err(Short::Ended),
                Ok(_) => {}
                Err(_) => return Err(Short::Failed),
            }
        }
    }
}
