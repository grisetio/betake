use std::collections::{BTreeMap, VecDeque};
use std::io::Write;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::thread;

use betake_adapter_protocol::{Encoded, StreamId};
use tokio::sync::Notify;

pub const STREAM_LANE_MESSAGES: usize = 8;

#[derive(Debug)]
struct StreamItem {
    stream: StreamId,
    tag: u8,
    encoded: Encoded,
}

#[derive(Debug, Default)]
struct Queue {
    control: VecDeque<Encoded>,
    streams: VecDeque<StreamItem>,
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
            if let Some(encoded) = queue.control.pop_front() {
                #[cfg(test)]
                {
                    queue.busy = true;
                }
                return Some(encoded);
            }
            if let Some(item) = queue.streams.pop_front() {
                queue.forget(item.stream);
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
    Dropped,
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
                        queue.control.clear();
                        queue.streams.clear();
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
        queue.control.push_back(encoded);
        drop(queue);
        self.shared.ready.notify_one();
    }

    pub fn push_stream(&self, stream: StreamId, encoded: Encoded) -> StreamPush {
        self.push_stream_capped(stream, encoded, self.shared.stream_lane)
    }

    pub fn push_stream_capped(
        &self,
        stream: StreamId,
        encoded: Encoded,
        limit: usize,
    ) -> StreamPush {
        self.push_stream_tagged(stream, encoded, limit, 0, false)
    }

    pub fn push_stream_tagged(
        &self,
        stream: StreamId,
        encoded: Encoded,
        limit: usize,
        tag: u8,
        replace_same_tag_only: bool,
    ) -> StreamPush {
        let limit = limit.max(1);
        let mut queue = self.shared.queue();
        if queue.closed {
            return StreamPush::Closed;
        }
        let mut displaced = false;
        while queue.queued.get(&stream).copied().unwrap_or(0) >= limit {
            let oldest = if replace_same_tag_only {
                queue
                    .streams
                    .iter()
                    .position(|item| item.stream == stream && item.tag == tag)
            } else {
                queue.streams.iter().position(|item| item.stream == stream)
            };
            let Some(oldest) = oldest else {
                return StreamPush::Dropped;
            };
            queue.streams.remove(oldest);
            queue.forget(stream);
            displaced = true;
        }
        *queue.queued.entry(stream).or_insert(0) += 1;
        queue.streams.push_back(StreamItem {
            stream,
            tag,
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

    pub fn stream_queued(&self, stream: StreamId) -> usize {
        self.shared
            .queue()
            .queued
            .get(&stream)
            .copied()
            .unwrap_or(0)
    }

    pub fn purge(&self, stream: StreamId) -> usize {
        let mut queue = self.shared.queue();
        let before = queue.streams.len();
        queue.streams.retain(|item| item.stream != stream);
        queue.queued.remove(&stream);
        before - queue.streams.len()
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
        while !queue.closed
            && (queue.busy || !queue.control.is_empty() || !queue.streams.is_empty())
        {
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
            control("second"),
            frame(stream, 2),
            frame(other, 7),
            frame(stream, 3),
        ];
        for message in expected {
            open.send(()).unwrap();
            assert_eq!(read.recv().unwrap(), message.to_vec());
        }
        assert!(read.recv().is_err());
    }

    #[test]
    fn a_latest_only_lane_keeps_only_the_newest_frame_while_control_goes_first() {
        let (outbox, open, read) = gated(8);
        let stream = StreamId(3);
        outbox.push(control("held-by-the-writer"));
        assert_eq!(
            outbox.push_stream_capped(stream, frame(stream, 1), 1),
            StreamPush::Queued
        );
        assert_eq!(
            outbox.push_stream_capped(stream, frame(stream, 2), 1),
            StreamPush::DisplacedOldest
        );
        assert_eq!(outbox.stream_queued(stream), 1);
        outbox.push(control("priority"));
        outbox.close();
        for message in [
            control("held-by-the-writer"),
            control("priority"),
            frame(stream, 2),
        ] {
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
