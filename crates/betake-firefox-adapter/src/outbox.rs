use std::collections::{BTreeMap, VecDeque};
use std::io::Write;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::thread;

use betake_adapter_protocol::{Encoded, StreamId};
use tokio::sync::Notify;

pub const STREAM_LANE_MESSAGES: usize = 8;

#[derive(Debug)]
struct Item {
    stream: Option<StreamId>,
    encoded: Encoded,
}

#[derive(Debug, Default)]
struct Queue {
    items: VecDeque<Item>,
    queued: BTreeMap<StreamId, usize>,
    closed: bool,
    #[cfg(test)]
    busy: bool,
}

impl Queue {
    fn forget(&mut self, stream: StreamId) {
        if let Some(count) = self.queued.get_mut(&stream) {
            *count -= 1;
            if *count == 0 {
                self.queued.remove(&stream);
            }
        }
    }
}

#[derive(Debug)]
struct Shared {
    queue: Mutex<Queue>,
    ready: Condvar,
    #[cfg(test)]
    idle: Condvar,
    stream_lane: usize,
    drained: Notify,
    broken: Notify,
}

impl Shared {
    fn queue(&self) -> MutexGuard<'_, Queue> {
        self.queue.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn next(&self) -> Option<Encoded> {
        let mut queue = self.queue();
        loop {
            if let Some(item) = queue.items.pop_front() {
                if let Some(stream) = item.stream {
                    queue.forget(stream);
                }
                #[cfg(test)]
                {
                    queue.busy = true;
                }
                return Some(item.encoded);
            }
            #[cfg(test)]
            {
                queue.busy = false;
                self.idle.notify_all();
            }
            if queue.closed {
                return None;
            }
            queue = self
                .ready
                .wait(queue)
                .unwrap_or_else(PoisonError::into_inner);
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StreamPush {
    Queued,
    DisplacedOldest,
    Closed,
}

#[derive(Debug, Clone)]
pub struct Outbox {
    shared: Arc<Shared>,
}

impl Outbox {
    pub fn start(output: impl Write + Send + 'static) -> std::io::Result<Self> {
        Self::start_with_lane(output, STREAM_LANE_MESSAGES)
    }

    pub fn start_with_lane(
        mut output: impl Write + Send + 'static,
        stream_lane: usize,
    ) -> std::io::Result<Self> {
        let shared = Arc::new(Shared {
            queue: Mutex::new(Queue::default()),
            ready: Condvar::new(),
            #[cfg(test)]
            idle: Condvar::new(),
            stream_lane,
            drained: Notify::new(),
            broken: Notify::new(),
        });
        let writer = Arc::clone(&shared);
        thread::Builder::new()
            .name("adapter-output".into())
            .spawn(move || {
                while let Some(encoded) = writer.next() {
                    let written = encoded
                        .chunks()
                        .try_for_each(|chunk| output.write_all(chunk))
                        .and_then(|()| output.flush());
                    if written.is_err() {
                        let mut queue = writer.queue();
                        queue.closed = true;
                        queue.items.clear();
                        queue.queued.clear();
                        #[cfg(test)]
                        {
                            queue.busy = false;
                            writer.idle.notify_all();
                        }
                        drop(queue);
                        writer.broken.notify_one();
                        break;
                    }
                }
                writer.drained.notify_one();
            })?;
        Ok(Self { shared })
    }

    pub fn push(&self, encoded: Encoded) {
        let mut queue = self.shared.queue();
        if queue.closed {
            return;
        }
        queue.items.push_back(Item {
            stream: None,
            encoded,
        });
        drop(queue);
        self.shared.ready.notify_one();
    }

    pub fn push_stream(&self, stream: StreamId, encoded: Encoded) -> StreamPush {
        let mut queue = self.shared.queue();
        if queue.closed {
            return StreamPush::Closed;
        }
        let waiting = queue.queued.get(&stream).copied().unwrap_or(0);
        let displaced = waiting >= self.shared.stream_lane;
        if displaced
            && let Some(oldest) = queue
                .items
                .iter()
                .position(|item| item.stream == Some(stream))
        {
            queue.items.remove(oldest);
            queue.forget(stream);
        }
        *queue.queued.entry(stream).or_insert(0) += 1;
        queue.items.push_back(Item {
            stream: Some(stream),
            encoded,
        });
        drop(queue);
        self.shared.ready.notify_one();
        if displaced {
            StreamPush::DisplacedOldest
        } else {
            StreamPush::Queued
        }
    }

    pub fn purge(&self, stream: StreamId) -> usize {
        let mut queue = self.shared.queue();
        let before = queue.items.len();
        queue.items.retain(|item| item.stream != Some(stream));
        queue.queued.remove(&stream);
        before - queue.items.len()
    }

    pub fn close(&self) {
        self.shared.queue().closed = true;
        self.shared.ready.notify_one();
        #[cfg(test)]
        self.shared.idle.notify_all();
    }

    pub async fn broken(&self) {
        self.shared.broken.notified().await;
    }

    pub async fn drained(&self) {
        self.shared.drained.notified().await;
    }

    #[cfg(test)]
    pub fn wait_idle(&self) {
        let mut queue = self.shared.queue();
        while !queue.closed && (queue.busy || !queue.items.is_empty()) {
            queue = self
                .shared
                .idle
                .wait(queue)
                .unwrap_or_else(PoisonError::into_inner);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc;

    use std::io::Read;

    use betake_adapter_protocol::types::{Frame, StreamEndReason};
    use betake_adapter_protocol::{Bytes, Event, MAX_FRAME_BYTES, TabId};

    use super::*;

    struct Gate {
        open: mpsc::Receiver<()>,
        written: mpsc::Sender<Vec<u8>>,
        current: Vec<u8>,
    }

    impl Write for Gate {
        fn write(&mut self, data: &[u8]) -> std::io::Result<usize> {
            self.current.extend_from_slice(data);
            Ok(data.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            self.open
                .recv()
                .map_err(|_| std::io::Error::from(std::io::ErrorKind::BrokenPipe))?;
            self.written
                .send(std::mem::take(&mut self.current))
                .map_err(|_| std::io::Error::from(std::io::ErrorKind::BrokenPipe))
        }
    }

    fn gated(lane: usize) -> (Outbox, mpsc::Sender<()>, mpsc::Receiver<Vec<u8>>) {
        let (open, gate) = mpsc::channel();
        let (written, read) = mpsc::channel();
        let outbox = Outbox::start_with_lane(
            Gate {
                open: gate,
                written,
                current: Vec::new(),
            },
            lane,
        )
        .unwrap();
        (outbox, open, read)
    }

    fn control(tab: &str) -> Encoded {
        Event::PageClosed {
            tab_id: TabId::new(tab),
        }
        .encode()
        .unwrap()
    }

    fn frame(stream: StreamId, byte: u8) -> Encoded {
        Event::StreamFrame {
            stream,
            frame: Frame {
                jpeg: Bytes::from(vec![byte]),
                width: 1,
                height: 1,
            },
        }
        .encode()
        .unwrap()
    }

    #[test]
    fn a_slow_reader_loses_old_stream_data_but_no_control_message() {
        let (outbox, open, read) = gated(2);
        let stream = StreamId(4);
        let other = StreamId(9);
        outbox.push(control("held-by-the-writer"));
        outbox.push(control("first"));
        let pushes = [
            outbox.push_stream(stream, frame(stream, 1)),
            outbox.push_stream(stream, frame(stream, 2)),
            outbox.push_stream(other, frame(other, 7)),
            outbox.push_stream(stream, frame(stream, 3)),
        ];
        outbox.push(control("second"));
        assert_eq!(
            pushes,
            [
                StreamPush::Queued,
                StreamPush::Queued,
                StreamPush::Queued,
                StreamPush::DisplacedOldest
            ]
        );
        outbox.close();
        let expected = [
            control("held-by-the-writer"),
            control("first"),
            frame(stream, 2),
            frame(other, 7),
            frame(stream, 3),
            control("second"),
        ];
        for message in expected {
            open.send(()).unwrap();
            assert_eq!(read.recv().unwrap(), message.to_vec());
        }
        assert!(read.recv().is_err());
    }

    #[test]
    fn a_purged_stream_writes_nothing_after_its_end() {
        let (outbox, open, read) = gated(8);
        let stream = StreamId(4);
        outbox.push(control("held-by-the-writer"));
        outbox.push_stream(stream, frame(stream, 1));
        outbox.push_stream(stream, frame(stream, 2));
        assert_eq!(outbox.purge(stream), 2);
        let ended = Event::StreamEnded {
            stream,
            reason: StreamEndReason::TabClosed,
        }
        .encode()
        .unwrap();
        outbox.push(ended.clone());
        outbox.close();
        for message in [control("held-by-the-writer"), ended] {
            open.send(()).unwrap();
            assert_eq!(read.recv().unwrap(), message.to_vec());
        }
        assert!(read.recv().is_err());
    }

    #[test]
    fn an_attachment_of_the_largest_size_passes_the_output_pump() {
        let (mut read, write) = std::io::pipe().unwrap();
        let outbox = Outbox::start(write).unwrap();
        let stream = StreamId(1);
        let sent = Event::StreamFrame {
            stream,
            frame: Frame {
                jpeg: Bytes::from(vec![7; MAX_FRAME_BYTES]),
                width: 1,
                height: 1,
            },
        };
        outbox.push(sent.encode().unwrap());
        outbox.push(control("after"));
        outbox.close();

        let mut written = Vec::new();
        read.read_to_end(&mut written).unwrap();
        let mut expected = sent.encode().unwrap().to_vec();
        expected.extend(control("after").to_vec());
        assert!(written == expected);
    }
}
