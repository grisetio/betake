use std::io::{self, Read};
use std::thread;

use betake_adapter_protocol::{Bytes, BytesMut};
use tokio::sync::mpsc;

const READ_BYTES: usize = 1 << 16;
const WAITING_CHUNKS: usize = 16;

pub fn read_input(mut input: impl Read + Send + 'static) -> io::Result<mpsc::Receiver<Bytes>> {
    let (chunks, received) = mpsc::channel(WAITING_CHUNKS);
    thread::Builder::new()
        .name("adapter-input".into())
        .spawn(move || {
            loop {
                let mut chunk = BytesMut::zeroed(READ_BYTES);
                match input.read(&mut chunk) {
                    Ok(0) => return,
                    Ok(read) => {
                        chunk.truncate(read);
                        if chunks.blocking_send(chunk.freeze()).is_err() {
                            return;
                        }
                    }
                    Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                    Err(_) => return,
                }
            }
        })?;
    Ok(received)
}
