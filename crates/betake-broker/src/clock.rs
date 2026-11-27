use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::rc::Rc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use betake_core::{Monotonic, MonotonicSource, Wall};
use betake_protocol::{ClockCommand, ClockReading, Integer};
use tokio::sync::{Notify, Semaphore, oneshot};

use crate::adapter_client::EngineLink;
use crate::tasks::{polling_counted, polls};

const MICROS_PER_SECOND: f64 = 1_000_000.0;
const MILLIS_PER_SECOND: f64 = 1_000.0;

#[derive(Debug, Clone, Copy)]
pub struct SystemClock {
    origin: Instant,
}

impl SystemClock {
    #[expect(
        clippy::disallowed_methods,
        reason = "the clock module is where the time is read"
    )]
    fn start() -> Self {
        Self {
            origin: Instant::now(),
        }
    }

    fn monotonic(&self) -> Monotonic {
        Monotonic::from_micros(u64::try_from(self.origin.elapsed().as_micros()).unwrap_or(u64::MAX))
    }

    #[expect(
        clippy::disallowed_methods,
        reason = "the clock module is where the time is read"
    )]
    fn wall() -> Wall {
        let micros = match SystemTime::now().duration_since(UNIX_EPOCH) {
            Ok(since) => i64::try_from(since.as_micros()).unwrap_or(i64::MAX),
            Err(before) => {
                i64::try_from(before.duration().as_micros()).map_or(i64::MIN, |micros| -micros)
            }
        };
        Wall::from_micros(micros)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Reading {
    pub wall: Wall,
    pub monotonic: Monotonic,
}

#[derive(Debug, Clone)]
pub enum Clock {
    System(SystemClock),
    Controllable(Rc<ControllableClock>),
}

impl Clock {
    pub fn system() -> Self {
        Self::System(SystemClock::start())
    }

    pub fn controllable() -> Self {
        Self::Controllable(Rc::new(ControllableClock::new(SystemClock::wall())))
    }

    pub fn controls(&self) -> Option<&Rc<ControllableClock>> {
        match self {
            Self::System(_) => None,
            Self::Controllable(clock) => Some(clock),
        }
    }

    pub fn monotonic(&self) -> Monotonic {
        match self {
            Self::System(clock) => clock.monotonic(),
            Self::Controllable(clock) => clock.monotonic(),
        }
    }

    pub fn wall(&self) -> Wall {
        match self {
            Self::System(_) => SystemClock::wall(),
            Self::Controllable(clock) => clock.wall(),
        }
    }

    pub fn read(&self) -> Reading {
        Reading {
            wall: self.wall(),
            monotonic: self.monotonic(),
        }
    }

    #[expect(
        clippy::disallowed_methods,
        reason = "the clock module is where the system clock is waited on"
    )]
    pub async fn sleep_until(&self, at: Monotonic) {
        match self {
            Self::System(clock) => {
                let remaining = at.saturating_since(clock.monotonic());
                tokio::time::sleep(Duration::from_micros(remaining.as_micros())).await;
            }
            Self::Controllable(clock) => clock.sleep_until(at).await,
        }
    }

    pub fn watch(&self, link: &EngineLink) {
        if let Self::Controllable(clock) = self {
            clock.watch(link);
        }
    }

    #[expect(
        clippy::disallowed_methods,
        reason = "CPU-bound work runs on tokio's blocking pool so the reactor stays free"
    )]
    pub async fn off_reactor<T: Send + 'static>(
        &self,
        work: impl FnOnce() -> T + Send + 'static,
    ) -> Option<T> {
        let _busy = self.busy();
        tokio::task::spawn_blocking(work).await.ok()
    }

    pub fn busy(&self) -> Busy {
        Busy(self.controls().cloned().inspect(|clock| {
            clock.busy.set(clock.busy.get().saturating_add(1));
        }))
    }
}

impl MonotonicSource for Clock {
    fn now(&self) -> Monotonic {
        self.monotonic()
    }
}

#[must_use]
pub struct Busy(Option<Rc<ControllableClock>>);

impl Drop for Busy {
    fn drop(&mut self) {
        if let Some(clock) = self.0.take() {
            clock.busy.set(clock.busy.get().saturating_sub(1));
            if clock.busy.get() == 0 {
                clock.calm.notify_waiters();
            }
        }
    }
}

const CALM_PASSES: u32 = 2;

struct Waiting<'clock> {
    clock: &'clock ControllableClock,
    key: (u64, u64),
}

impl Drop for Waiting<'_> {
    fn drop(&mut self) {
        self.clock.waits.borrow_mut().remove(&self.key);
    }
}

pub struct ControllableClock {
    monotonic_us: Cell<u64>,
    wall_base_us: Cell<i64>,
    wall_since_us: Cell<u64>,
    waits: RefCell<BTreeMap<(u64, u64), oneshot::Sender<()>>>,
    order: Cell<u64>,
    waits_changed: Notify,
    serving: Semaphore,
    busy: Cell<usize>,
    calm: Notify,
    links: RefCell<Vec<EngineLink>>,
}

impl std::fmt::Debug for ControllableClock {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("ControllableClock")
            .field("monotonic_us", &self.monotonic_us.get())
            .finish_non_exhaustive()
    }
}

impl ControllableClock {
    fn new(wall: Wall) -> Self {
        Self {
            monotonic_us: Cell::new(0),
            wall_base_us: Cell::new(wall.as_micros()),
            wall_since_us: Cell::new(0),
            waits: RefCell::new(BTreeMap::new()),
            order: Cell::new(0),
            waits_changed: Notify::new(),
            serving: Semaphore::new(1),
            busy: Cell::new(0),
            calm: Notify::new(),
            links: RefCell::new(Vec::new()),
        }
    }

    fn monotonic(&self) -> Monotonic {
        Monotonic::from_micros(self.monotonic_us.get())
    }

    fn wall(&self) -> Wall {
        let since = self
            .monotonic_us
            .get()
            .saturating_sub(self.wall_since_us.get());
        Wall::from_micros(
            self.wall_base_us
                .get()
                .saturating_add(i64::try_from(since).unwrap_or(i64::MAX)),
        )
    }

    async fn sleep_until(&self, at: Monotonic) {
        let now = self.monotonic_us.get();
        if at.as_micros() <= now {
            tokio::task::yield_now().await;
            return;
        }
        let (sender, receiver) = oneshot::channel();
        let order = self.order.get();
        self.order.set(order.wrapping_add(1));
        let key = (at.as_micros().max(now), order);
        self.waits.borrow_mut().insert(key, sender);
        self.waits_changed.notify_waiters();
        let _waiting = Waiting { clock: self, key };
        let _ = receiver.await;
    }

    fn watch(&self, link: &EngineLink) {
        self.links.borrow_mut().push(link.clone());
    }

    fn pending_us(&self) -> Vec<u64> {
        self.waits
            .borrow()
            .iter()
            .filter(|(_, sender)| !sender.is_closed())
            .map(|((deadline, _), _)| *deadline)
            .collect()
    }

    fn unsynced(&self) -> Option<EngineLink> {
        let mut links = self.links.borrow_mut();
        links.retain(|link| link.ended().is_none());
        links.iter().find(|link| !link.synced()).cloned()
    }

    async fn settle(&self) {
        let mut calm = 0;
        while calm < CALM_PASSES {
            if self.busy.get() > 0 {
                self.calm.notified().await;
                calm = 0;
                continue;
            }
            if let Some(link) = self.unsynced() {
                link.sync().await;
                calm = 0;
                continue;
            }
            let own = u64::from(polling_counted());
            let before = polls();
            tokio::task::yield_now().await;
            let others = polls().wrapping_sub(before).saturating_sub(own);
            let quiet = others == 0 && self.busy.get() == 0 && self.unsynced().is_none();
            calm = if quiet { calm + 1 } else { 0 };
        }
    }

    fn fire_next(&self, target_us: u64) -> bool {
        let mut waits = self.waits.borrow_mut();
        waits.retain(|_, sender| !sender.is_closed());
        let Some(deadline_us) = waits
            .keys()
            .next()
            .map(|(deadline, _)| *deadline)
            .filter(|deadline| *deadline <= target_us)
        else {
            return false;
        };
        self.monotonic_us
            .set(self.monotonic_us.get().max(deadline_us));
        let due: Vec<(u64, u64)> = waits
            .keys()
            .take_while(|(deadline, _)| *deadline == deadline_us)
            .copied()
            .collect();
        for key in due {
            if let Some(sender) = waits.remove(&key) {
                let _ = sender.send(());
            }
        }
        true
    }

    async fn advance(&self, target_us: u64) {
        while self.fire_next(target_us) {
            self.settle().await;
        }
        self.monotonic_us.set(target_us);
    }

    pub async fn answer(&self, command: ClockCommand) -> ClockReading {
        let mut serving = self.serving.acquire().await.ok();
        self.settle().await;
        match command {
            ClockCommand::Read { until_wait_us } => {
                while let Some(until) = until_wait_us
                    && !self.pending_us().contains(&until.get())
                {
                    drop(serving.take());
                    self.waits_changed.notified().await;
                    serving = self.serving.acquire().await.ok();
                    self.settle().await;
                }
            }
            ClockCommand::Advance { us } => {
                self.advance(self.monotonic_us.get().saturating_add(us.get()))
                    .await;
            }
            ClockCommand::SetWall { wall_us } => {
                self.wall_base_us
                    .set(i64::try_from(wall_us.get()).unwrap_or(i64::MAX));
                self.wall_since_us.set(self.monotonic_us.get());
            }
        }
        let reading = ClockReading {
            monotonic_us: Integer::from(self.monotonic_us.get()),
            wall_us: Integer::from(self.wall().as_micros()),
            waits_us: self.pending_us().into_iter().map(Integer::from).collect(),
        };
        drop(serving);
        reading
    }
}

fn seconds(monotonic: Monotonic) -> f64 {
    monotonic.as_micros() as f64 / MICROS_PER_SECOND
}

fn whole(scaled: f64) -> i64 {
    if scaled > 0.0 {
        scaled.trunc() as i64
    } else {
        0
    }
}

pub fn elapsed_micros(from: Monotonic, to: Monotonic) -> i64 {
    whole((seconds(to) - seconds(from)) * MICROS_PER_SECOND)
}

pub fn elapsed_millis(from: Monotonic, to: Monotonic) -> i64 {
    whole((seconds(to) - seconds(from)) * MILLIS_PER_SECOND)
}

#[cfg(test)]
mod tests {
    use betake_core::Monotonic;
    use betake_protocol::{ClockCommand, ClockStep};

    use super::{Clock, elapsed_micros, elapsed_millis};
    use crate::race::{First, first};

    #[test]
    fn a_wait_given_up_leaves_no_deadline_behind() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .build()
            .expect("runtime");
        runtime.block_on(async {
            let clock = Clock::controllable();
            let controls = clock.controls().expect("a controllable clock");
            let later = Monotonic::from_micros(5_000_000);
            let given_up = first(clock.sleep_until(later), std::future::ready(())).await;
            assert!(matches!(given_up, First::Right(())));
            assert!(controls.waits.borrow().is_empty());
            let reading = controls
                .answer(ClockCommand::Advance {
                    us: ClockStep::new(1).expect("a step"),
                })
                .await;
            assert!(reading.waits_us.is_empty());
        });
    }

    #[test]
    fn spans_are_cut_the_way_python_cuts_a_difference_of_float_seconds() {
        let from = Monotonic::from_micros(1_780_106_012_127_733);
        let to = Monotonic::from_micros(1_780_106_012_657_112);
        assert_eq!(529_378, elapsed_micros(from, to));
        assert_eq!(529, elapsed_millis(from, to));
        assert_eq!(0, elapsed_micros(to, from));
        assert_eq!(0, elapsed_millis(to, from));
    }
}
