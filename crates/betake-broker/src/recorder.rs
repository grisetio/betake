use std::path::Path;

use betake_core::Wall;
use betake_journal::{
    BrokerPhase, Context, Event, Journal, JournalError, Kind, Record, RetentionPolicy, Scope,
    SiteBreaker, Timestamp, UsageCount, Uuid,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Latched;

pub struct Recorder {
    journal: Option<Journal>,
    instance: Uuid,
    latched: bool,
}

fn timestamp(now: Wall) -> Result<Timestamp, JournalError> {
    Timestamp::from_unix_micros(now.as_micros()).map_err(JournalError::from)
}

impl Recorder {
    pub fn open(directory: &Path, instance: Uuid, now: Wall) -> Result<Self, JournalError> {
        let mut journal = Journal::open(directory, timestamp(now)?, RetentionPolicy::default())?;
        let started = Event::new(Self::system(instance), Kind::Broker(BrokerPhase::Started))
            .map_err(JournalError::from)
            .and_then(|event| journal.append(&event, &[], timestamp(now)?));
        match started {
            Ok(_) => Ok(Self {
                journal: Some(journal),
                instance,
                latched: false,
            }),
            Err(error) => {
                journal.close();
                Err(error)
            }
        }
    }

    fn system(instance: Uuid) -> Context {
        Context {
            broker: instance,
            scope: Scope::System,
            trace: None,
            generation: None,
        }
    }

    pub fn instance(&self) -> Uuid {
        self.instance
    }

    pub fn is_latched(&self) -> bool {
        self.latched
    }

    pub fn journal(&mut self) -> Option<&mut Journal> {
        self.journal.as_mut()
    }

    pub fn breakers(&mut self) -> Result<Vec<SiteBreaker>, JournalError> {
        self.journal
            .as_mut()
            .map_or(Ok(Vec::new()), Journal::breaker_states)
    }

    pub fn close(&mut self) {
        if let Some(journal) = self.journal.take() {
            journal.close();
        }
    }

    fn write(
        &mut self,
        context: Context,
        kind: Kind,
        counts: &[UsageCount],
        now: Wall,
    ) -> Result<Record, JournalError> {
        let event = Event::new(context, kind)?;
        let journal = self.journal.as_mut().ok_or(JournalError::FileUnavailable)?;
        journal.append(&event, counts, timestamp(now)?)
    }

    pub fn latch(&mut self, now: Wall) {
        if self.latched {
            return;
        }
        self.latched = true;
        let _ = self.write(
            Self::system(self.instance),
            Kind::Broker(BrokerPhase::JournalFailed),
            &[],
            now,
        );
    }

    pub fn append(
        &mut self,
        context: Context,
        kind: Kind,
        counts: &[UsageCount],
        now: Wall,
    ) -> Result<Record, Latched> {
        if self.latched {
            return Err(Latched);
        }
        self.write(context, kind, counts, now).map_err(|_| {
            self.latch(now);
            Latched
        })
    }

    pub fn save_breaker(&mut self, breaker: &SiteBreaker, now: Wall) {
        if self.latched {
            return;
        }
        let Some(journal) = self.journal.as_mut() else {
            return;
        };
        if journal.save_breaker(breaker).is_err() {
            self.latch(now);
        }
    }

    pub fn record_pacing_wait(&mut self, site: &str, wait_ms: i64, now: Wall) {
        if self.latched {
            return;
        }
        let Some(journal) = self.journal.as_mut() else {
            return;
        };
        let recorded = timestamp(now).and_then(|at| journal.record_pacing_wait(site, wait_ms, at));
        if recorded.is_err() {
            self.latch(now);
        }
    }

    pub fn stop(&mut self, now: Wall) {
        if !self.latched {
            let _ = self.write(
                Self::system(self.instance),
                Kind::Broker(BrokerPhase::CleanStopped),
                &[],
                now,
            );
        }
        self.close();
    }
}
