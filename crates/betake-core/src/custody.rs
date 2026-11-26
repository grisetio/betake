use std::collections::BTreeMap;

use crate::handoff_refusal::{HandoffError, RequestedTab};
use crate::ids::TabId;
use crate::session::SessionId;
use crate::time::Wall;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PageSeen {
    Seen,
    AwaitingLook,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum HandoffOutcome {
    TakenBack,
    TimedOut,
    Closed,
}

impl HandoffOutcome {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::TakenBack => "taken_back",
            Self::TimedOut => "timed_out",
            Self::Closed => "closed",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EndedHandoff {
    pub outcome: HandoffOutcome,
    pub view_fallback: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Handoff {
    pub ends_at: Wall,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Custody {
    Agent {
        seen: PageSeen,
        ended: Option<EndedHandoff>,
    },
    Person(Handoff),
    Returning {
        handoff: Handoff,
        outcome: HandoffOutcome,
        awaited_by_take_back: bool,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TakeBack {
    Ended(EndedHandoff),
    AwaitRevocation,
}

impl Custody {
    pub const AGENT: Self = Self::Agent {
        seen: PageSeen::Seen,
        ended: None,
    };

    pub const fn with_person(&self) -> Option<&Handoff> {
        match self {
            Self::Person(handoff) | Self::Returning { handoff, .. } => Some(handoff),
            Self::Agent { .. } => None,
        }
    }

    pub const fn holds_handoff(&self) -> bool {
        match self {
            Self::Person(_) | Self::Returning { .. } | Self::Agent { ended: Some(_), .. } => true,
            Self::Agent { ended: None, .. } => false,
        }
    }

    pub fn hand_over(&mut self, handoff: Handoff) -> Result<(), &Handoff> {
        match self {
            Self::Agent { .. } => {
                *self = Self::Person(handoff);
                Ok(())
            }
            Self::Person(already)
            | Self::Returning {
                handoff: already, ..
            } => Err(already),
        }
    }

    pub fn finish(&mut self, outcome: HandoffOutcome) -> bool {
        match self {
            Self::Person(handoff) => {
                *self = Self::Returning {
                    handoff: handoff.clone(),
                    outcome,
                    awaited_by_take_back: outcome == HandoffOutcome::TakenBack,
                };
                true
            }
            Self::Returning { .. } | Self::Agent { .. } => false,
        }
    }

    pub fn revoked(&mut self, view_fallback: Option<String>) -> Option<EndedHandoff> {
        match *self {
            Self::Returning {
                outcome,
                awaited_by_take_back,
                ..
            } => {
                let ended = EndedHandoff {
                    outcome,
                    view_fallback,
                };
                *self = Self::Agent {
                    seen: PageSeen::AwaitingLook,
                    ended: (!awaited_by_take_back).then(|| ended.clone()),
                };
                Some(ended)
            }
            Self::Person(_) | Self::Agent { .. } => None,
        }
    }

    pub fn close_ended(&mut self) {
        match self {
            Self::Agent {
                ended: Some(ended), ..
            } => {
                *ended = EndedHandoff {
                    outcome: HandoffOutcome::Closed,
                    view_fallback: None,
                };
            }
            Self::Agent { ended: None, .. } | Self::Person(_) | Self::Returning { .. } => {}
        }
    }

    pub fn take_back(&mut self, tab: Option<TabId>) -> Result<TakeBack, HandoffError> {
        match self {
            Self::Person(_) => {
                self.finish(HandoffOutcome::TakenBack);
                Ok(TakeBack::AwaitRevocation)
            }
            Self::Returning {
                awaited_by_take_back,
                ..
            } => {
                *awaited_by_take_back = true;
                Ok(TakeBack::AwaitRevocation)
            }
            Self::Agent { ended, .. } => {
                ended
                    .take()
                    .map(TakeBack::Ended)
                    .ok_or_else(|| HandoffError::NothingToTakeBack {
                        tab: tab.map(RequestedTab::Tab),
                    })
            }
        }
    }

    pub fn require_look(&self) -> Result<(), HandoffError> {
        match self {
            Self::Agent {
                seen: PageSeen::AwaitingLook,
                ..
            } => Err(HandoffError::HandedBack),
            Self::Agent {
                seen: PageSeen::Seen,
                ..
            }
            | Self::Person(_)
            | Self::Returning { .. } => Ok(()),
        }
    }

    pub fn looked(&mut self) {
        match self {
            Self::Agent { seen, .. } => *seen = PageSeen::Seen,
            Self::Person(_) | Self::Returning { .. } => {}
        }
    }

    pub fn withdraw(&mut self) {
        if let Self::Person(_) | Self::Returning { .. } = self {
            *self = Self::Agent {
                seen: PageSeen::AwaitingLook,
                ended: None,
            };
        }
    }

    const fn is_settled(&self) -> bool {
        matches!(
            self,
            Self::Agent {
                seen: PageSeen::Seen,
                ended: None,
            }
        )
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Custodies {
    tabs: BTreeMap<(SessionId, TabId), Custody>,
}

impl Custodies {
    pub fn get(&self, owner: SessionId, tab: TabId) -> Option<&Custody> {
        self.tabs.get(&(owner, tab))
    }

    pub fn iter(&self) -> impl Iterator<Item = (SessionId, TabId, &Custody)> {
        self.tabs
            .iter()
            .map(|(&(owner, tab), custody)| (owner, tab, custody))
    }

    pub fn with_person(&self) -> bool {
        self.tabs
            .values()
            .any(|custody| custody.with_person().is_some())
    }

    pub fn with_person_in(&self, owner: SessionId) -> bool {
        self.tabs
            .iter()
            .any(|(&(entry, _), custody)| entry == owner && custody.with_person().is_some())
    }

    pub fn hand_over(
        &mut self,
        owner: SessionId,
        tab: TabId,
        handoff: Handoff,
    ) -> Result<(), &Handoff> {
        self.tabs
            .entry((owner, tab))
            .or_insert(Custody::AGENT)
            .hand_over(handoff)
    }

    pub fn finish(&mut self, owner: SessionId, tab: TabId, outcome: HandoffOutcome) -> bool {
        self.change(owner, tab, |custody| custody.finish(outcome))
            .unwrap_or(false)
    }

    pub fn revoked(
        &mut self,
        owner: SessionId,
        tab: TabId,
        view_fallback: Option<String>,
    ) -> Option<EndedHandoff> {
        self.change(owner, tab, |custody| custody.revoked(view_fallback))
            .flatten()
    }

    pub fn withdraw(&mut self, owner: SessionId, tab: TabId) {
        self.change(owner, tab, Custody::withdraw);
    }

    pub fn end_matching(
        &mut self,
        matches: impl Fn(SessionId, TabId) -> bool,
    ) -> Vec<(SessionId, TabId)> {
        let mut handed_over = Vec::new();
        for (&(owner, tab), custody) in &mut self.tabs {
            if !matches(owner, tab) {
                continue;
            }
            if custody.with_person().is_some() {
                handed_over.push((owner, tab));
            } else {
                custody.close_ended();
            }
        }
        handed_over
    }

    pub fn target(&self, owner: SessionId, current: Option<TabId>) -> Option<TabId> {
        if let Some(current) = current
            && self.get(owner, current).is_some_and(Custody::holds_handoff)
        {
            return Some(current);
        }
        let mut held = self
            .tabs
            .iter()
            .filter(|&(&(entry, _), custody)| entry == owner && custody.holds_handoff())
            .map(|(&(_, tab), _)| tab);
        match (held.next(), held.next()) {
            (Some(only), None) => Some(only),
            (Some(_), Some(_)) | (None, _) => current,
        }
    }

    pub fn take_back(
        &mut self,
        owner: SessionId,
        tab: Option<TabId>,
    ) -> Result<TakeBack, HandoffError> {
        let Some(id) = tab else {
            return Err(HandoffError::NothingToTakeBack { tab: None });
        };
        self.change(owner, id, |custody| custody.take_back(tab))
            .unwrap_or(Err(HandoffError::NothingToTakeBack {
                tab: Some(RequestedTab::Tab(id)),
            }))
    }

    pub fn require_look(&self, owner: SessionId, tab: TabId) -> Result<(), HandoffError> {
        self.get(owner, tab).map_or(Ok(()), Custody::require_look)
    }

    pub fn awaits_look(&self, owner: SessionId, tab: TabId) -> bool {
        self.require_look(owner, tab).is_err()
    }

    pub fn looked(&mut self, owner: SessionId, tab: TabId) {
        self.change(owner, tab, Custody::looked);
    }

    pub fn clear_looks(&mut self) {
        for custody in self.tabs.values_mut() {
            custody.looked();
        }
        self.tabs.retain(|_, custody| !custody.is_settled());
    }

    pub fn forget(&mut self, owner: SessionId) {
        self.tabs
            .retain(|&(entry, _), custody| entry != owner || custody.with_person().is_some());
    }

    fn change<T>(
        &mut self,
        owner: SessionId,
        tab: TabId,
        change: impl FnOnce(&mut Custody) -> T,
    ) -> Option<T> {
        let custody = self.tabs.get_mut(&(owner, tab))?;
        let changed = change(custody);
        if custody.is_settled() {
            self.tabs.remove(&(owner, tab));
        }
        Some(changed)
    }
}

#[cfg(test)]
mod tests {
    use std::num::NonZeroU64;

    use super::{Custodies, Custody, EndedHandoff, Handoff, HandoffOutcome, PageSeen, TakeBack};
    use crate::handoff_refusal::{HandoffError, RequestedTab};
    use crate::ids::TabId;
    use crate::session::{SessionId, SessionValue};
    use crate::time::Wall;

    const ONE: SessionId = SessionId::DEFAULT;

    fn two() -> SessionId {
        SessionId::for_session(SessionValue::new("two").ok().as_ref())
    }

    fn tab(number: u64) -> TabId {
        TabId::numbered(NonZeroU64::new(number).unwrap_or(NonZeroU64::MIN))
    }

    fn handoff() -> Handoff {
        Handoff {
            ends_at: Wall::from_micros(60_000_000),
        }
    }

    #[test]
    fn a_tab_taken_back_awaits_a_look_and_leaves_no_report() {
        let mut custody = Custody::AGENT;
        assert_eq!(Ok(()), custody.hand_over(handoff()));
        assert_eq!(Err(&handoff()), custody.hand_over(handoff()));
        assert_eq!(Ok(()), custody.require_look());
        assert_eq!(Ok(TakeBack::AwaitRevocation), custody.take_back(None));
        assert_eq!(Err(&handoff()), custody.hand_over(handoff()));
        assert_eq!(
            Some(EndedHandoff {
                outcome: HandoffOutcome::TakenBack,
                view_fallback: Some("tailnet".to_owned()),
            }),
            custody.revoked(Some("tailnet".to_owned()))
        );
        assert!(!custody.holds_handoff());
        assert_eq!(Err(HandoffError::HandedBack), custody.require_look());
        assert_eq!(
            Err(HandoffError::NothingToTakeBack { tab: None }),
            custody.take_back(None)
        );
        custody.looked();
        assert_eq!(Custody::AGENT, custody);
    }

    #[test]
    fn an_ending_the_agent_did_not_ask_for_is_reported_once() {
        let mut custody = Custody::Person(handoff());
        assert!(custody.finish(HandoffOutcome::TimedOut));
        assert!(!custody.finish(HandoffOutcome::Closed));
        assert!(custody.revoked(Some("loopback".to_owned())).is_some());
        assert_eq!(None, custody.revoked(None));
        assert!(custody.holds_handoff());
        custody.looked();
        assert_eq!(
            Ok(TakeBack::Ended(EndedHandoff {
                outcome: HandoffOutcome::TimedOut,
                view_fallback: Some("loopback".to_owned()),
            })),
            custody.take_back(None)
        );
        assert_eq!(Custody::AGENT, custody);
    }

    #[test]
    fn a_take_back_racing_the_timeout_reports_the_timeout_once() {
        let mut custodies = Custodies::default();
        assert_eq!(Ok(()), custodies.hand_over(ONE, tab(1), handoff()));
        assert!(custodies.finish(ONE, tab(1), HandoffOutcome::TimedOut));
        assert_eq!(
            Ok(TakeBack::AwaitRevocation),
            custodies.take_back(ONE, Some(tab(1)))
        );
        assert!(custodies.with_person_in(ONE));
        assert_eq!(Err(&handoff()), custodies.hand_over(ONE, tab(1), handoff()));
        assert_eq!(vec![(ONE, tab(1))], custodies.end_matching(|_, _| true));
        assert!(!custodies.finish(ONE, tab(1), HandoffOutcome::Closed));
        assert_eq!(Some(tab(1)), custodies.target(ONE, None));

        assert_eq!(
            Some(EndedHandoff {
                outcome: HandoffOutcome::TimedOut,
                view_fallback: Some("loopback".to_owned()),
            }),
            custodies.revoked(ONE, tab(1), Some("loopback".to_owned()))
        );
        assert!(!custodies.with_person());
        assert_eq!(None, custodies.target(ONE, None));
        assert_eq!(
            Err(HandoffError::NothingToTakeBack {
                tab: Some(RequestedTab::Tab(tab(1))),
            }),
            custodies.take_back(ONE, Some(tab(1)))
        );
    }

    #[test]
    fn a_browser_stop_turns_a_kept_report_into_closed() {
        let mut custody = Custody::Person(handoff());
        custody.finish(HandoffOutcome::TimedOut);
        custody.close_ended();
        assert!(custody.revoked(Some("loopback".to_owned())).is_some());
        custody.close_ended();
        assert_eq!(
            Custody::Agent {
                seen: PageSeen::AwaitingLook,
                ended: Some(EndedHandoff {
                    outcome: HandoffOutcome::Closed,
                    view_fallback: None,
                }),
            },
            custody
        );
    }

    #[test]
    fn take_back_aims_at_the_current_tab_or_the_only_held_one() {
        let mut custodies = Custodies::default();
        assert_eq!(None, custodies.target(ONE, None));
        assert_eq!(Some(tab(1)), custodies.target(ONE, Some(tab(1))));
        assert_eq!(Ok(()), custodies.hand_over(ONE, tab(2), handoff()));
        assert_eq!(Ok(()), custodies.hand_over(two(), tab(5), handoff()));
        assert_eq!(Some(tab(2)), custodies.target(ONE, Some(tab(1))));
        assert_eq!(Some(tab(2)), custodies.target(ONE, None));
        assert_eq!(Ok(()), custodies.hand_over(ONE, tab(3), handoff()));
        assert_eq!(Some(tab(1)), custodies.target(ONE, Some(tab(1))));
        assert_eq!(None, custodies.target(ONE, None));
        assert_eq!(Some(tab(3)), custodies.target(ONE, Some(tab(3))));
        assert_eq!(
            Err(HandoffError::NothingToTakeBack { tab: None }),
            custodies.take_back(ONE, None)
        );
        assert_eq!(
            Err(HandoffError::NothingToTakeBack {
                tab: Some(RequestedTab::Tab(tab(1))),
            }),
            custodies.take_back(ONE, Some(tab(1)))
        );
    }

    #[test]
    fn ending_handoffs_names_the_open_ones_and_closes_kept_reports() {
        let mut custodies = Custodies::default();
        assert_eq!(Ok(()), custodies.hand_over(ONE, tab(1), handoff()));
        assert_eq!(Ok(()), custodies.hand_over(ONE, tab(2), handoff()));
        assert!(custodies.finish(ONE, tab(2), HandoffOutcome::TimedOut));
        assert!(
            custodies
                .revoked(ONE, tab(2), Some("loopback".to_owned()))
                .is_some()
        );
        assert_eq!(Ok(()), custodies.hand_over(two(), tab(3), handoff()));

        assert_eq!(
            vec![(ONE, tab(1))],
            custodies.end_matching(|owner, _| owner == ONE)
        );
        assert_eq!(
            Ok(TakeBack::Ended(EndedHandoff {
                outcome: HandoffOutcome::Closed,
                view_fallback: None,
            })),
            custodies.take_back(ONE, Some(tab(2)))
        );
        assert!(custodies.awaits_look(ONE, tab(2)));
        assert!(custodies.with_person_in(two()));
    }

    #[test]
    fn forgetting_a_session_keeps_the_tabs_still_with_the_person() {
        let mut custodies = Custodies::default();
        assert_eq!(Ok(()), custodies.hand_over(ONE, tab(1), handoff()));
        assert_eq!(Ok(()), custodies.hand_over(ONE, tab(2), handoff()));
        custodies.finish(ONE, tab(2), HandoffOutcome::Closed);
        assert!(custodies.revoked(ONE, tab(2), None).is_some());
        assert_eq!(Ok(()), custodies.hand_over(two(), tab(3), handoff()));
        assert_eq!(
            Ok(TakeBack::AwaitRevocation),
            custodies.take_back(two(), Some(tab(3)))
        );
        assert!(custodies.revoked(two(), tab(3), None).is_some());

        custodies.forget(ONE);
        assert!(custodies.with_person_in(ONE));
        assert!(custodies.get(ONE, tab(2)).is_none());
        assert!(custodies.awaits_look(two(), tab(3)));

        custodies.clear_looks();
        assert_eq!(Ok(()), custodies.require_look(two(), tab(3)));
        assert_eq!(1, custodies.iter().count());
    }

    #[test]
    fn a_handoff_the_view_could_not_admit_leaves_no_report() {
        let mut custodies = Custodies::default();
        assert_eq!(Ok(()), custodies.hand_over(ONE, tab(1), handoff()));
        custodies.withdraw(ONE, tab(1));
        assert!(!custodies.with_person());
        assert_eq!(
            Err(HandoffError::HandedBack),
            custodies.require_look(ONE, tab(1))
        );
        assert_eq!(
            Err(HandoffError::NothingToTakeBack {
                tab: Some(RequestedTab::Tab(tab(1))),
            }),
            custodies.take_back(ONE, Some(tab(1)))
        );
        custodies.looked(ONE, tab(1));
        assert!(custodies.get(ONE, tab(1)).is_none());
    }

    #[test]
    fn a_take_back_that_stopped_waiting_leaves_no_report() {
        let mut custodies = Custodies::default();
        assert_eq!(Ok(()), custodies.hand_over(ONE, tab(1), handoff()));
        assert_eq!(
            Ok(TakeBack::AwaitRevocation),
            custodies.take_back(ONE, Some(tab(1)))
        );
        assert_eq!(
            Some(EndedHandoff {
                outcome: HandoffOutcome::TakenBack,
                view_fallback: None,
            }),
            custodies.revoked(ONE, tab(1), None)
        );
        assert_eq!(None, custodies.target(ONE, None));
        assert_eq!(
            Err(HandoffError::NothingToTakeBack {
                tab: Some(RequestedTab::Tab(tab(1))),
            }),
            custodies.take_back(ONE, Some(tab(1)))
        );
        assert!(custodies.awaits_look(ONE, tab(1)));
    }

    #[test]
    fn a_view_fallback_set_while_the_viewer_is_revoked_reaches_the_report() {
        let mut custodies = Custodies::default();
        assert_eq!(Ok(()), custodies.hand_over(ONE, tab(1), handoff()));
        assert_eq!(Ok(()), custodies.hand_over(ONE, tab(2), handoff()));
        assert!(custodies.finish(ONE, tab(1), HandoffOutcome::TimedOut));
        assert_eq!(
            Ok(TakeBack::AwaitRevocation),
            custodies.take_back(ONE, Some(tab(2)))
        );
        assert!(!custodies.finish(ONE, tab(1), HandoffOutcome::Closed));

        let late = EndedHandoff {
            outcome: HandoffOutcome::TimedOut,
            view_fallback: Some("no_h264".to_owned()),
        };
        assert_eq!(
            Some(late.clone()),
            custodies.revoked(ONE, tab(1), Some("no_h264".to_owned()))
        );
        assert_eq!(
            Some(EndedHandoff {
                outcome: HandoffOutcome::TakenBack,
                view_fallback: Some("no_h264".to_owned()),
            }),
            custodies.revoked(ONE, tab(2), Some("no_h264".to_owned()))
        );
        assert_eq!(
            Ok(TakeBack::Ended(late)),
            custodies.take_back(ONE, Some(tab(1)))
        );
    }
}
