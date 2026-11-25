use std::fmt;

use betake_protocol::{JsonString, Object, Value};

use super::custody::{EndsAt, HandoffOutcome};
use crate::ids::TabId;
use crate::time::Wall;

const LINK_NEXT: &str = "put the link in your reply with what the person must do there, then end \
                         your turn and wait for their reply in chat; take the tab back only after \
                         they reply";
const UNAVAILABLE_NEXT: &str = "tell the person in your reply why the view cannot open and what \
                                to do about it, then end your turn and wait for their reply in \
                                chat; once they say it is fixed, run handoff again for the link";
const VIEW_UNAVAILABLE: &str = "the live view is unavailable";
const CLOSED_DETAIL: &str = "the tab closed or the browser stopped during the handoff";
const TAB_LIST: &str = "betake tab list";
const FELL_BACK_CODE: &str = "handoff_view_fell_back";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ViewFallback {
    NoCandidates,
    IceTimeout,
    NoH264,
}

impl ViewFallback {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::NoCandidates => "no_candidates",
            Self::IceTimeout => "ice_timeout",
            Self::NoH264 => "no_h264",
        }
    }

    const fn cause(self) -> &'static str {
        match self {
            Self::NoCandidates => "the person's browser blocks WebRTC",
            Self::IceTimeout => {
                "the person's browser could not connect over WebRTC in time, as when a browser \
                 setting, extension, firewall or VPN blocks it"
            }
            Self::NoH264 => "betake's browser could not encode H.264 for it",
        }
    }

    pub(super) const fn detail(self, link: Link) -> FallbackDetail {
        FallbackDetail {
            fallback: self,
            link,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Link {
    Open,
    Gone,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct FallbackDetail {
    fallback: ViewFallback,
    link: Link,
}

impl fmt::Display for FallbackDetail {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            formatter,
            "the view fell back to frames over its WebSocket because {}; ",
            self.fallback.cause()
        )?;
        match (self.fallback, self.link) {
            (ViewFallback::NoH264, _) => {
                formatter.write_str("nothing in the person's browser needs to change")
            }
            (ViewFallback::NoCandidates | ViewFallback::IceTimeout, link) => write!(
                formatter,
                "tell them that allowing WebRTC in that browser, in its settings or an extension \
                 that blocks it, makes the view sharper and quicker {}",
                match link {
                    Link::Open => "once they reload the link",
                    Link::Gone => "the next time they open a handoff link",
                }
            ),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct FallbackNote(pub(super) Option<ViewFallback>);

impl fmt::Display for FallbackNote {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.0 {
            Some(fallback) => write!(formatter, "; {}", fallback.detail(Link::Open)),
            None => Ok(()),
        }
    }
}

pub fn fallback_warning(tab: TabId, fallback: ViewFallback) -> Object {
    let mut warning = Object::new();
    warning.insert("code", text(FELL_BACK_CODE));
    warning.insert(
        "detail",
        text(&format!("tab {tab}: {}", fallback.detail(Link::Open))),
    );
    warning
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Invocation {
    command: &'static str,
    tab: TabId,
    current: bool,
}

impl Invocation {
    pub(super) const fn take_back(tab: TabId, current: bool) -> Self {
        Self {
            command: "betake takeback",
            tab,
            current,
        }
    }

    const fn read(tab: TabId, current: bool) -> Self {
        Self {
            command: "betake read",
            tab,
            current,
        }
    }

    const fn handoff(tab: TabId, current: bool) -> Self {
        Self {
            command: "betake handoff REASON",
            tab,
            current,
        }
    }
}

impl fmt::Display for Invocation {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.command)?;
        if self.current {
            Ok(())
        } else {
            write!(formatter, " --tab {}", self.tab)
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ViewAccess {
    Link(String),
    Unavailable(Option<String>),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ViewEntry {
    pub access: ViewAccess,
    pub warning: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HandoffStarted<'a> {
    pub(super) tab: TabId,
    pub(super) current: bool,
    pub(super) ends_at: EndsAt,
    pub(super) now: Wall,
    pub(super) viewing: bool,
    pub(super) repeated: bool,
    pub(super) entry: &'a ViewEntry,
    pub(super) fallback: Option<ViewFallback>,
}

impl HandoffStarted<'_> {
    pub fn to_object(&self) -> Object {
        let mut report = Object::new();
        report.insert("tab_id", text(&self.tab.to_string()));
        report.insert("ends_at", text(&self.ends_at.stamp().to_string()));
        report.insert("ends", text(&self.ends_at.from(self.now).to_string()));
        report.insert("viewing", Value::Bool(self.viewing));
        if self.repeated {
            report.insert("already_handed_over", Value::Bool(true));
        }
        match &self.entry.access {
            ViewAccess::Link(link) => {
                report.insert("link", text(link));
                report.insert("next", text(LINK_NEXT));
            }
            ViewAccess::Unavailable(reason) => {
                report.insert(
                    "unavailable",
                    text(
                        reason
                            .as_deref()
                            .filter(|reason| !reason.is_empty())
                            .unwrap_or(VIEW_UNAVAILABLE),
                    ),
                );
                report.insert("next", text(UNAVAILABLE_NEXT));
                report.insert(
                    "handoff_again",
                    text(&Invocation::handoff(self.tab, self.current).to_string()),
                );
            }
        }
        report.insert(
            "take_back",
            text(&Invocation::take_back(self.tab, self.current).to_string()),
        );
        if let Some(warning) = &self.entry.warning {
            report.insert("view_warning", text(warning));
        }
        insert_fallback(&mut report, self.fallback, Link::Open);
        report
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StillOpen {
    TakenBack,
    TimedOut,
}

impl StillOpen {
    const fn outcome(self) -> HandoffOutcome {
        match self {
            Self::TakenBack => HandoffOutcome::TakenBack,
            Self::TimedOut => HandoffOutcome::TimedOut,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HandedBack<'a> {
    Closed {
        tab: TabId,
    },
    Returned {
        tab: TabId,
        current: bool,
        outcome: StillOpen,
        url: &'a str,
        title: &'a str,
        view_fallback: Option<ViewFallback>,
    },
}

impl HandedBack<'_> {
    pub fn to_object(&self) -> Object {
        let mut report = Object::new();
        match *self {
            Self::Closed { tab } => {
                report.insert("tab_id", text(&tab.to_string()));
                report.insert("outcome", text(HandoffOutcome::Closed.as_str()));
                report.insert("detail", text(CLOSED_DETAIL));
                report.insert("recovery", Value::Array(vec![text(TAB_LIST)]));
            }
            Self::Returned {
                tab,
                current,
                outcome,
                url,
                title,
                view_fallback,
            } => {
                report.insert("tab_id", text(&tab.to_string()));
                report.insert("outcome", text(outcome.outcome().as_str()));
                report.insert("url", text(url));
                report.insert("title", text(title));
                report.insert(
                    "recovery",
                    Value::Array(vec![text(&Invocation::read(tab, current).to_string())]),
                );
                insert_fallback(&mut report, view_fallback, Link::Gone);
            }
        }
        report
    }
}

fn insert_fallback(report: &mut Object, fallback: Option<ViewFallback>, link: Link) {
    if let Some(fallback) = fallback {
        report.insert("view_fallback", text(fallback.as_str()));
        report.insert(
            "view_fallback_detail",
            text(&fallback.detail(link).to_string()),
        );
    }
}

fn text(value: &str) -> Value {
    Value::String(JsonString::from(value))
}
