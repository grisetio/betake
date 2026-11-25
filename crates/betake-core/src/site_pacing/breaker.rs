use super::time::UnixSeconds;

pub const BREAKER_INITIAL_COOLDOWN_SECONDS: i64 = 10 * 60;
pub const BREAKER_MAX_COOLDOWN_SECONDS: i64 = 24 * 60 * 60;
pub const BREAKER_RESET_SECONDS: i64 = 24 * 60 * 60;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct BreakerLevel(i64);

impl BreakerLevel {
    pub const FIRST: Self = Self(1);
    pub const CEILING: Self = Self(9);

    pub const fn new(level: i64) -> Option<Self> {
        if level > 0 { Some(Self(level)) } else { None }
    }

    pub const fn get(self) -> i64 {
        self.0
    }

    pub fn cooldown_seconds(self) -> i64 {
        u32::try_from(self.0 - 1)
            .ok()
            .and_then(|doublings| 2_i64.checked_pow(doublings))
            .and_then(|factor| BREAKER_INITIAL_COOLDOWN_SECONDS.checked_mul(factor))
            .map_or(BREAKER_MAX_COOLDOWN_SECONDS, |seconds| {
                seconds.min(BREAKER_MAX_COOLDOWN_SECONDS)
            })
    }

    fn escalated(self) -> Self {
        Self(self.0.saturating_add(1).min(Self::CEILING.0))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct SiteBreaker {
    level: BreakerLevel,
    reopens_at: UnixSeconds,
}

impl SiteBreaker {
    pub const fn new(level: BreakerLevel, reopens_at: UnixSeconds) -> Self {
        Self { level, reopens_at }
    }

    pub const fn level(self) -> BreakerLevel {
        self.level
    }

    pub const fn reopens_at(self) -> UnixSeconds {
        self.reopens_at
    }

    fn opened(level: BreakerLevel, now: UnixSeconds) -> Self {
        Self::new(level, now.saturating_add(level.cooldown_seconds()))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BreakerPhase {
    Clear,
    Cooling(SiteBreaker),
    Reopened(SiteBreaker),
    Lapsed(SiteBreaker),
}

impl BreakerPhase {
    pub fn of(breaker: Option<SiteBreaker>, now: UnixSeconds) -> Self {
        match breaker {
            None => Self::Clear,
            Some(breaker) if now < breaker.reopens_at => Self::Cooling(breaker),
            Some(breaker) => match now.checked_since(breaker.reopens_at) {
                Some(quiet) if quiet < BREAKER_RESET_SECONDS => Self::Reopened(breaker),
                Some(_) | None => Self::Lapsed(breaker),
            },
        }
    }

    pub fn challenged(self, now: UnixSeconds) -> Challenge {
        match self {
            Self::Cooling(breaker) => Challenge::InForce(breaker),
            Self::Reopened(breaker) => {
                Challenge::Opened(SiteBreaker::opened(breaker.level.escalated(), now))
            }
            Self::Clear | Self::Lapsed(_) => {
                Challenge::Opened(SiteBreaker::opened(BreakerLevel::FIRST, now))
            }
        }
    }

    pub const fn cooling(self) -> Option<SiteBreaker> {
        match self {
            Self::Cooling(breaker) => Some(breaker),
            Self::Clear | Self::Reopened(_) | Self::Lapsed(_) => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Challenge {
    InForce(SiteBreaker),
    Opened(SiteBreaker),
}

impl Challenge {
    pub const fn breaker(self) -> SiteBreaker {
        match self {
            Self::InForce(breaker) | Self::Opened(breaker) => breaker,
        }
    }
}
