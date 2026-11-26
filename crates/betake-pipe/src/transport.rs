use std::fmt;
use std::future::Future;
use std::io;
use std::process::ExitStatus;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::unix::pipe;
use tokio::sync::{mpsc, watch};

use crate::error::Disconnect;
use crate::frame::{MAX_MESSAGE_BYTES, Splitter};

const READ_CHUNK_BYTES: usize = 64 * 1024;
pub const EVENT_BACKLOG_BYTES: usize = 64 * 1024 * 1024;
const EXIT_GRACE: Duration = Duration::from_millis(500);
const EXIT_POLL: Duration = Duration::from_millis(5);
const GROUP_GRACE: Duration = Duration::from_secs(1);
const GROUP_POLL_FIRST: Duration = Duration::from_millis(1);
const GROUP_POLL_MOST: Duration = Duration::from_millis(100);

pub type Exit = Result<ExitStatus, io::ErrorKind>;

pub trait Peer: Send + 'static {
    fn exited(&mut self) -> Option<Exit>;
    fn stop(&mut self) -> Exit;
    fn lingering(&self) -> bool;
    fn clean(&mut self);
}

type Shared = Arc<Mutex<dyn Peer>>;

pub fn lock<T: ?Sized>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

async fn blocking<T: Send + 'static>(
    peer: &Shared,
    step: impl FnOnce(&mut dyn Peer) -> T + Send + 'static,
) -> Option<T> {
    let peer = Arc::clone(peer);
    tokio::task::spawn_blocking(move || step(&mut *lock(&peer)))
        .await
        .ok()
}

#[expect(
    clippy::disallowed_methods,
    reason = "teardown must finish on a blocking thread or in drop, where no runtime timer is available"
)]
fn pause(interval: Duration) {
    std::thread::sleep(interval);
}

struct Coordinator {
    peer: Shared,
    claimed: AtomicBool,
    done: watch::Sender<bool>,
}

impl Coordinator {
    fn claim(&self) -> bool {
        !self.claimed.swap(true, Ordering::AcqRel)
    }

    fn settle(&self) {
        let mut peer = lock(&self.peer);
        let _ = peer.stop();
        let mut waited = Duration::ZERO;
        let mut interval = GROUP_POLL_FIRST;
        loop {
            if !peer.lingering() {
                peer.clean();
                break;
            }
            if waited >= GROUP_GRACE {
                break;
            }
            pause(interval);
            waited += interval;
            interval = (interval * 2).min(GROUP_POLL_MOST);
        }
        drop(peer);
        self.done.send_replace(true);
    }
}

#[derive(Clone)]
pub struct Teardown(Arc<Coordinator>);

impl fmt::Debug for Teardown {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("Teardown")
            .field("done", &*self.0.done.borrow())
            .finish_non_exhaustive()
    }
}

impl Teardown {
    pub fn new<P: Peer>(peer: Arc<Mutex<P>>) -> Self {
        Self(Arc::new(Coordinator {
            peer,
            claimed: AtomicBool::new(false),
            done: watch::channel(false).0,
        }))
    }

    pub fn finish_here(&self) {
        if self.0.claim() {
            self.0.settle();
        }
    }

    pub async fn finish(&self) {
        let mut done = self.0.done.subscribe();
        let coordinator = Arc::clone(&self.0);
        drop(tokio::task::spawn_blocking(move || {
            if coordinator.claim() {
                coordinator.settle();
            }
        }));
        drop(done.wait_for(|done| *done).await);
    }

    async fn exit_within(&self, grace: Duration) -> Option<Exit> {
        tokio::time::timeout(grace, async {
            loop {
                if let Some(Some(exit)) = blocking(&self.0.peer, |peer| peer.exited()).await {
                    return exit;
                }
                tokio::time::sleep(EXIT_POLL).await;
            }
        })
        .await
        .ok()
    }
}

#[derive(Debug)]
struct Queued<E> {
    event: E,
    bytes: usize,
}

#[derive(Debug, Clone)]
pub struct Backlog {
    bytes: Arc<AtomicUsize>,
    limit: usize,
}

impl Backlog {
    pub fn new(limit: usize) -> Self {
        Self {
            bytes: Arc::new(AtomicUsize::new(0)),
            limit,
        }
    }

    pub fn queued_bytes(&self) -> usize {
        self.bytes.load(Ordering::Relaxed)
    }

    pub fn channel<E>(&self) -> (EventSender<E>, EventReceiver<E>) {
        let (sender, receiver) = mpsc::unbounded_channel();
        (
            EventSender {
                sender,
                backlog: self.clone(),
            },
            EventReceiver {
                receiver,
                backlog: self.clone(),
                on_drop: None,
            },
        )
    }
}

#[derive(Debug)]
pub struct EventSender<E> {
    sender: mpsc::UnboundedSender<Queued<E>>,
    backlog: Backlog,
}

impl<E> EventSender<E> {
    pub fn send(&self, event: E, bytes: usize) -> Result<(), Disconnect> {
        if self.sender.is_closed() {
            return Ok(());
        }
        let limit = self.backlog.limit;
        let queued = self.backlog.bytes.fetch_add(bytes, Ordering::Relaxed);
        if queued.saturating_add(bytes) > limit {
            self.backlog.bytes.fetch_sub(bytes, Ordering::Relaxed);
            return Err(Disconnect::Backlog { limit });
        }
        if self.sender.send(Queued { event, bytes }).is_err() {
            self.backlog.bytes.fetch_sub(bytes, Ordering::Relaxed);
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ChannelClosed;

pub struct EventReceiver<E> {
    receiver: mpsc::UnboundedReceiver<Queued<E>>,
    backlog: Backlog,
    on_drop: Option<Box<dyn FnOnce() + Send + Sync>>,
}

impl<E> fmt::Debug for EventReceiver<E> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("EventReceiver")
            .field("backlog", &self.backlog)
            .finish_non_exhaustive()
    }
}

impl<E> EventReceiver<E> {
    pub fn set_on_drop(&mut self, on_drop: impl FnOnce() + Send + Sync + 'static) {
        self.on_drop = Some(Box::new(on_drop));
    }

    pub async fn recv(&mut self) -> Option<E> {
        let queued = self.receiver.recv().await?;
        self.backlog
            .bytes
            .fetch_sub(queued.bytes, Ordering::Relaxed);
        Some(queued.event)
    }

    pub fn try_recv(&mut self) -> Result<Option<E>, ChannelClosed> {
        match self.receiver.try_recv() {
            Ok(queued) => {
                self.backlog
                    .bytes
                    .fetch_sub(queued.bytes, Ordering::Relaxed);
                Ok(Some(queued.event))
            }
            Err(mpsc::error::TryRecvError::Empty) => Ok(None),
            Err(mpsc::error::TryRecvError::Disconnected) => Err(ChannelClosed),
        }
    }
}

impl<E> Drop for EventReceiver<E> {
    fn drop(&mut self) {
        if let Some(on_drop) = self.on_drop.take() {
            on_drop();
        }
        self.receiver.close();
        while let Ok(queued) = self.receiver.try_recv() {
            self.backlog
                .bytes
                .fetch_sub(queued.bytes, Ordering::Relaxed);
        }
    }
}

pub trait Handler: Send + Sync + 'static {
    fn on_message(&self, message: &[u8]) -> Result<(), Disconnect>;
    fn on_disconnect(&self, reason: Disconnect);
}

#[derive(Clone)]
pub struct PipeTransport {
    outgoing: mpsc::UnboundedSender<Vec<u8>>,
    shutdown: watch::Sender<bool>,
    teardown: Teardown,
}

impl fmt::Debug for PipeTransport {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("PipeTransport")
            .field("teardown", &self.teardown)
            .finish_non_exhaustive()
    }
}

impl PipeTransport {
    pub fn start<H: Handler>(
        commands: pipe::Sender,
        replies: pipe::Receiver,
        teardown: Teardown,
        handler: Arc<H>,
    ) -> Self {
        let (shutdown, ended) = watch::channel(false);
        let (outgoing, queued) = mpsc::unbounded_channel();
        tokio::spawn(read(
            replies,
            Arc::clone(&handler),
            shutdown.clone(),
            teardown.clone(),
        ));
        tokio::spawn(write(
            commands,
            queued,
            ended,
            handler,
            shutdown.clone(),
            teardown.clone(),
        ));
        Self {
            outgoing,
            shutdown,
            teardown,
        }
    }

    pub fn send(&self, message: Vec<u8>) {
        drop(self.outgoing.send(message));
    }

    pub fn stop_writing(&self) {
        self.shutdown.send_replace(true);
    }

    pub async fn finish(&self) {
        self.teardown.finish().await;
    }
}

async fn read<H: Handler>(
    mut replies: pipe::Receiver,
    handler: Arc<H>,
    shutdown: watch::Sender<bool>,
    teardown: Teardown,
) {
    let mut splitter = Splitter::new(MAX_MESSAGE_BYTES);
    let mut chunk = vec![0; READ_CHUNK_BYTES];
    let failure = loop {
        let count = match replies.read(&mut chunk).await {
            Ok(0) => break None,
            Ok(count) => count,
            Err(error) => break Some(Disconnect::Pipe(error.kind())),
        };
        let received = chunk.get(..count).unwrap_or_default();
        let handled = splitter
            .feed(received)
            .map_err(Disconnect::Malformed)
            .and_then(|messages| {
                messages
                    .iter()
                    .try_for_each(|message| handler.on_message(message))
            });
        if let Err(reason) = handled {
            break Some(reason);
        }
    };
    let reason = match failure {
        Some(reason) => reason,
        None => match teardown.exit_within(EXIT_GRACE).await {
            Some(Ok(status)) => Disconnect::Exited(status),
            Some(Err(kind)) => Disconnect::Unreaped(kind),
            None => Disconnect::PipeClosed,
        },
    };
    handler.on_disconnect(reason);
    shutdown.send_replace(true);
    teardown.finish().await;
}

async fn until_ended<T>(
    ended: &mut watch::Receiver<bool>,
    work: impl Future<Output = T>,
) -> Option<T> {
    tokio::select! {
        biased;
        _ = ended.wait_for(|ended| *ended) => None,
        output = work => Some(output),
    }
}

async fn write<H: Handler>(
    mut commands: pipe::Sender,
    mut queued: mpsc::UnboundedReceiver<Vec<u8>>,
    mut ended: watch::Receiver<bool>,
    handler: Arc<H>,
    shutdown: watch::Sender<bool>,
    teardown: Teardown,
) {
    let failure = loop {
        let Some(Some(message)) = until_ended(&mut ended, queued.recv()).await else {
            return;
        };
        match until_ended(&mut ended, commands.write_all(&message)).await {
            None => return,
            Some(Ok(())) => {}
            Some(Err(error)) => break error,
        }
    };
    handler.on_disconnect(Disconnect::Pipe(failure.kind()));
    shutdown.send_replace(true);
    teardown.finish().await;
}

#[cfg(test)]
mod tests {
    use std::io;
    use std::sync::{Arc, Mutex, mpsc};
    use std::time::Duration;

    use super::{Exit, Peer, Teardown, lock};

    const PROMPT: Duration = Duration::from_secs(5);
    const HELD: Duration = Duration::from_secs(2);

    #[derive(Debug, Default)]
    struct Fake {
        stops: usize,
        lingering: bool,
        released: bool,
    }

    impl Peer for Fake {
        fn exited(&mut self) -> Option<Exit> {
            None
        }

        fn stop(&mut self) -> Exit {
            self.stops += 1;
            Err(io::ErrorKind::Unsupported)
        }

        fn lingering(&self) -> bool {
            self.lingering
        }

        fn clean(&mut self) {
            self.released = true;
        }
    }

    #[tokio::test(flavor = "current_thread")]
    async fn teardown_runs_once_and_keeps_the_profile_while_a_group_member_outlives_its_budget() {
        let peer = Arc::new(Mutex::new(Fake {
            lingering: true,
            ..Fake::default()
        }));
        let teardown = Teardown::new(Arc::clone(&peer));

        tokio::time::timeout(PROMPT, async {
            tokio::join!(teardown.finish(), teardown.finish());
        })
        .await
        .unwrap();
        teardown.finish_here();

        let fake = lock(&peer);
        assert_eq!(1, fake.stops);
        assert!(!fake.released);
    }

    #[test]
    fn the_owner_still_tears_down_when_a_cancelled_finish_never_reached_the_blocking_pool() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .max_blocking_threads(1)
            .build()
            .unwrap();
        let peer = Arc::new(Mutex::new(Fake::default()));
        let teardown = Teardown::new(Arc::clone(&peer));
        let (release, released) = mpsc::channel::<()>();
        drop(runtime.spawn_blocking(move || released.recv_timeout(HELD)));

        let cancelled = runtime.block_on(async {
            tokio::time::timeout(Duration::from_millis(50), teardown.finish()).await
        });
        assert!(cancelled.is_err());
        runtime.shutdown_timeout(Duration::ZERO);
        release.send(()).unwrap();
        teardown.finish_here();

        let fake = lock(&peer);
        assert_eq!(1, fake.stops);
        assert!(fake.released);
    }
}
