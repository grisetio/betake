use std::fs::File;
use std::io::{self, IsTerminal, Write};
use std::os::fd::AsFd;
use std::os::unix::fs::MetadataExt;

use crate::text::Text;

const TEXT_CHUNK_BYTES: usize = 8192;
const DEFAULT_BUFFER_BYTES: usize = 8192;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum To {
    Out,
    Err,
}

struct Buffered {
    raw: Box<dyn Write>,
    buffer: Vec<u8>,
    size: usize,
}

impl Buffered {
    fn write(&mut self, data: &[u8]) -> io::Result<()> {
        if data.len() <= self.size.saturating_sub(self.buffer.len()) {
            self.buffer.extend_from_slice(data);
            return Ok(());
        }
        self.flush()?;
        if data.len() > self.size {
            self.raw.write_all(data)
        } else {
            self.buffer.extend_from_slice(data);
            Ok(())
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        if self.buffer.is_empty() {
            return Ok(());
        }
        let buffered = std::mem::take(&mut self.buffer);
        self.raw.write_all(&buffered)
    }
}

struct TextStream {
    buffered: Buffered,
    pending: Vec<u8>,
    line_buffering: bool,
}

impl TextStream {
    fn new(raw: Box<dyn Write>, buffer_bytes: usize, line_buffering: bool) -> Self {
        Self {
            buffered: Buffered {
                raw,
                buffer: Vec::new(),
                size: buffer_bytes,
            },
            pending: Vec::new(),
            line_buffering,
        }
    }

    fn write(&mut self, bytes: &[u8], has_line_break: bool) -> io::Result<()> {
        let flush_now = self.line_buffering && has_line_break;
        if !self.pending.is_empty() && self.pending.len() + bytes.len() > TEXT_CHUNK_BYTES {
            self.write_pending()?;
        }
        self.pending.extend_from_slice(bytes);
        if self.pending.len() >= TEXT_CHUNK_BYTES || flush_now {
            self.write_pending()?;
        }
        if flush_now {
            self.buffered.flush()?;
        }
        Ok(())
    }

    fn write_pending(&mut self) -> io::Result<()> {
        if self.pending.is_empty() {
            return Ok(());
        }
        let pending = std::mem::take(&mut self.pending);
        self.buffered.write(&pending)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.write_pending()?;
        self.buffered.flush()
    }
}

pub struct Streams {
    out: TextStream,
    err: TextStream,
    failed: bool,
}

fn unbuffered(descriptor: impl AsFd) -> io::Result<(File, usize)> {
    let file = File::from(descriptor.as_fd().try_clone_to_owned()?);
    let block = file
        .metadata()
        .ok()
        .and_then(|metadata| usize::try_from(metadata.blksize()).ok())
        .filter(|block| *block > 1)
        .unwrap_or(DEFAULT_BUFFER_BYTES);
    Ok((file, block))
}

impl Streams {
    pub fn standard() -> io::Result<Self> {
        let (out, out_block) = unbuffered(io::stdout())?;
        let (err, err_block) = unbuffered(io::stderr())?;
        Ok(Self::over(
            Box::new(out),
            out_block,
            io::stdout().is_terminal(),
            Box::new(err),
            err_block,
        ))
    }

    pub fn over(
        out: Box<dyn Write>,
        out_buffer_bytes: usize,
        out_is_terminal: bool,
        err: Box<dyn Write>,
        err_buffer_bytes: usize,
    ) -> Self {
        Self {
            out: TextStream::new(out, out_buffer_bytes, out_is_terminal),
            err: TextStream::new(err, err_buffer_bytes, true),
            failed: false,
        }
    }

    pub fn write(&mut self, to: To, text: &Text) {
        if self.failed || text.is_empty() {
            return;
        }
        let written = match to {
            To::Out => self
                .out
                .write(&text.encode_for_stdout(), text.has_line_break()),
            To::Err => self
                .err
                .write(&text.encode_for_stderr(), text.has_line_break()),
        };
        self.failed = written.is_err();
    }

    pub fn out(&mut self, text: &Text) {
        self.write(To::Out, text);
    }

    pub fn err(&mut self, text: &Text) {
        self.write(To::Err, text);
    }

    pub fn finish(mut self) -> bool {
        if !self.failed {
            self.failed = self.out.flush().is_err() || self.err.flush().is_err();
        }
        !self.failed
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::io::{self, Write};
    use std::rc::Rc;

    use super::Streams;
    use crate::text::Text;

    #[derive(Clone)]
    struct Shared(Rc<RefCell<Vec<u8>>>, &'static [u8]);

    impl Write for Shared {
        fn write(&mut self, data: &[u8]) -> io::Result<usize> {
            let mut written = self.0.borrow_mut();
            written.extend_from_slice(self.1);
            written.extend_from_slice(data);
            Ok(data.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    fn merged(terminal: bool, writes: &[(bool, &str)]) -> String {
        let log = Rc::new(RefCell::new(Vec::new()));
        let mut streams = Streams::over(
            Box::new(Shared(Rc::clone(&log), b"O:")),
            16,
            terminal,
            Box::new(Shared(Rc::clone(&log), b"E:")),
            16,
        );
        for (to_out, line) in writes {
            if *to_out {
                streams.out(&Text::from(*line));
            } else {
                streams.err(&Text::from(*line));
            }
        }
        assert!(streams.finish());
        let merged = log.borrow().clone();
        String::from_utf8(merged).unwrap()
    }

    #[test]
    fn a_pipe_gets_stderr_lines_before_buffered_stdout() {
        assert_eq!(
            "E:more\nO:row 1\nrow 2\n",
            merged(
                false,
                &[(true, "row 1\n"), (true, "row 2\n"), (false, "more\n")]
            )
        );
    }

    #[test]
    fn a_terminal_gets_each_line_as_it_is_written() {
        assert_eq!(
            "O:row 1\nE:more\nO:row 2\n",
            merged(
                true,
                &[(true, "row 1\n"), (false, "more\n"), (true, "row 2\n")]
            )
        );
    }

    #[test]
    fn a_closed_reader_fails_the_run() {
        struct Gone;
        impl Write for Gone {
            fn write(&mut self, _data: &[u8]) -> io::Result<usize> {
                Err(io::Error::from(io::ErrorKind::BrokenPipe))
            }

            fn flush(&mut self) -> io::Result<()> {
                Ok(())
            }
        }
        let mut streams = Streams::over(Box::new(Gone), 16, false, Box::new(io::sink()), 16);
        streams.out(&Text::from("title\n"));
        assert!(!streams.finish());
    }
}
