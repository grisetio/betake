mod clock;
mod loads;
mod machine;
mod recording;

use std::num::NonZeroU64;

use betake_classifier::{Classification, PageClassifier, PageSignals};
use betake_values::CanonicalUrl;

use crate::error_code::{Coded, ErrorCode};
use crate::ids::TabId;
use crate::outcome::OutcomeError;
use crate::site_pacing::{Decision, SiteBreaker, SitePacer, Step};
use crate::site_refusal::SiteRefusal;

pub use clock::{Moment, UNBOUND_ENGINE_TIMEOUT_MS};
pub use loads::{
    ChallengeResolution, MAX_PENDING_LOADS_PER_TAB, PageLoad, PageLoadLog, PageLoadRow,
};
pub use machine::{
    CHALLENGE_DEADLINE_RESERVE_MS, CHALLENGE_POLL_SECONDS, CHALLENGE_READ_BUDGET_SECONDS,
    CHALLENGE_WAIT_SECONDS, CONSENT_WALL_WAIT_SECONDS, Navigation, SETTLE_CEILING_MS,
    SETTLE_QUIET_MS,
};
pub use recording::{
    CLASSIFICATION_BUDGET_SECONDS, Recording, RecordingEffect, RecordingEvent, RecordingProgress,
    RecordingStepped,
};

pub struct World<'a> {
    pub pacer: &'a mut SitePacer,
    pub loads: &'a mut PageLoadLog,
    pub classifier: &'a PageClassifier,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct CallId(u64);

impl CallId {
    pub const fn number(self) -> u64 {
        self.0
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Direction {
    Back,
    Forward,
}

impl Direction {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Back => "back",
            Self::Forward => "forward",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Route {
    Open {
        tab: TabId,
        url: CanonicalUrl,
    },
    Reload {
        tab: TabId,
        showing: String,
    },
    Traverse {
        tab: TabId,
        showing: String,
        direction: Direction,
    },
    NewTab {
        url: CanonicalUrl,
    },
    Restore {
        tab: TabId,
        url: CanonicalUrl,
    },
    SettleChallenge {
        tab: TabId,
        page: Box<Page>,
        landing: Option<Box<Classification>>,
    },
}

impl Route {
    pub fn paced_url(&self) -> &str {
        match self {
            Self::Open { url, .. } | Self::NewTab { url } | Self::Restore { url, .. } => {
                url.as_str()
            }
            Self::Reload { showing, .. } | Self::Traverse { showing, .. } => showing,
            Self::SettleChallenge { page, .. } => &page.url,
        }
    }

    pub const fn address_key(&self) -> &'static str {
        match self {
            Self::Open { .. } | Self::Reload { .. } | Self::Traverse { .. } => "final_url",
            Self::NewTab { .. } | Self::Restore { .. } | Self::SettleChallenge { .. } => "url",
        }
    }

    const fn tab(&self) -> Option<TabId> {
        match self {
            Self::Open { tab, .. }
            | Self::Reload { tab, .. }
            | Self::Traverse { tab, .. }
            | Self::Restore { tab, .. }
            | Self::SettleChallenge { tab, .. } => Some(*tab),
            Self::NewTab { .. } => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Page {
    pub url: String,
    pub title: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Ask {
    OpenTab,
    Navigate {
        tab: TabId,
        url: CanonicalUrl,
    },
    Reload {
        tab: TabId,
    },
    Traverse {
        tab: TabId,
        direction: Direction,
    },
    ReadSignals {
        tab: TabId,
    },
    Url {
        tab: TabId,
    },
    Title {
        tab: TabId,
    },
    ClickChallengeCheckbox {
        tab: TabId,
    },
    Settle {
        tab: TabId,
        quiet_ms: u64,
        timeout_ms: u64,
    },
    RecordNavigation {
        tab: TabId,
        page: Page,
    },
    ShownFile {
        tab: TabId,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Settled<E> {
    Quiet,
    BrowserPage,
    Failed(E),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Answer<E, F> {
    TabOpened(Result<TabId, E>),
    Navigated(Result<Page, E>),
    Signals(Option<PageSignals>),
    Url(Result<String, E>),
    Title(Result<String, E>),
    Clicked(bool),
    Settled(Settled<E>),
    Recorded(Result<(), E>),
    ShownFile(Result<Option<F>, E>),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event<E, F> {
    Tick,
    Paced(Step),
    Answer { call: CallId, answer: Answer<E, F> },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Effect {
    Ask { call: CallId, ask: Ask },
    Abandon(CallId),
    Pace(Decision),
    RecordPacingWait { site: String, waited_ms: NonZeroU64 },
    SaveBreaker { site: String, breaker: SiteBreaker },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum Fault {
    #[error("the navigation got an answer it did not ask for")]
    UnexpectedAnswer,
    #[error("the navigation got a pacing step it did not wait for")]
    UnexpectedPacing,
    #[error("the site breaker reopens outside the representable time range")]
    ReopenTimeOutOfRange,
}

impl Coded for Fault {
    fn code(&self) -> ErrorCode {
        match self {
            Self::UnexpectedAnswer | Self::UnexpectedPacing | Self::ReopenTimeOutOfRange => {
                ErrorCode::UnknownOutcome
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reached<F> {
    pub tab: TabId,
    pub page: Page,
    pub file: Option<F>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Ending<E, F> {
    Reached(Reached<F>),
    Refused(SiteRefusal),
    Failed(E),
    TimedOut,
    Broken(Fault),
}

impl<E, F> Ending<E, F> {
    pub const fn outcome_error(&self) -> Option<OutcomeError> {
        match self {
            Self::TimedOut => Some(OutcomeError::TimedOutAfterInput),
            Self::Broken(_) => Some(OutcomeError::FailedAfterInput),
            Self::Reached(_) | Self::Refused(_) | Self::Failed(_) => None,
        }
    }
}

#[derive(Debug)]
pub enum Progress<E, F> {
    Running(Box<Navigation<E, F>>),
    Ended(Ending<E, F>),
}

#[derive(Debug)]
pub struct Stepped<E, F> {
    pub progress: Progress<E, F>,
    pub effects: Vec<Effect>,
}

#[cfg(test)]
mod tests {
    use super::{Ending, Fault};
    use crate::error_code::Coded;

    #[test]
    fn every_fault_codes_as_its_broken_ending() {
        for fault in [
            Fault::UnexpectedAnswer,
            Fault::UnexpectedPacing,
            Fault::ReopenTimeOutOfRange,
        ] {
            let ending: Ending<(), ()> = Ending::Broken(fault);
            assert_eq!(
                ending.outcome_error().map(|error| error.code()),
                Some(fault.code())
            );
        }
    }
}
