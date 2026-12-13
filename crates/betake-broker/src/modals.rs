use std::collections::{HashMap, HashSet, VecDeque};
use std::rc::Rc;

use betake_adapter_protocol::{ops, types};
use betake_core::modal::{
    Inside, Modal, ModalCover, ModalIdentity, Refusal, classify, describe_dismissed,
    describe_modal, is_dialog_role, refusal,
};
use betake_core::navigation::UNBOUND_ENGINE_TIMEOUT_MS;
use betake_core::refs::{TabHeldRefs, Unpublished};
use betake_core::{Monotonic, SessionId, Span, TabId};
use betake_observation::{DescribedElement, ElementTarget, Ref};
use betake_protocol::{Object, Value};

use crate::adapter_client::EngineLink;
use crate::broker::Broker;
use crate::convert::{engine_tab, engine_target, engine_targets};
use crate::engine::{EngineFailure, call};
use crate::failure::RequestFailure;
use crate::input::{Acting, Marked};
use crate::observation::At;

pub const MODAL_RELEASE_MS: u64 = 2_000;
pub const MODAL_POLL_MS: u64 = 100;
pub const CONSENT_HANDLER_QUIET_MS: u64 = 2_500;
pub const CONSENT_HANDLER_WAIT_MS: u64 = 12_000;
pub const TARGET_READY_GRACE_MS: u64 = 3_000;
const RELEASE_RESERVE_MS: u64 = 500;
const CONSENT_ACT_RESERVE_MS: u64 = MODAL_RELEASE_MS + TARGET_READY_GRACE_MS;
const REMEMBERED_DISMISSALS: usize = 4;
const ESCAPE: &str = "Escape";

type TabKey = (SessionId, TabId);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Dismissal {
    Dismiss,
    Keep,
}

#[derive(Debug, Clone, Default)]
pub struct ModalCheck {
    pub open: Option<Modal>,
    pub dismissed: Vec<Modal>,
    pub holding: Option<Modal>,
}

impl ModalCheck {
    pub fn dismissed_rows(&self) -> Option<Value> {
        (!self.dismissed.is_empty()).then(|| {
            Value::Array(
                self.dismissed
                    .iter()
                    .map(|modal| Value::Object(describe_dismissed(modal)))
                    .collect(),
            )
        })
    }
}

#[derive(Debug, Default)]
pub struct ModalGuard {
    covered: HashSet<TabKey>,
    kept: HashMap<TabKey, Vec<ModalIdentity>>,
    held_under: HashMap<TabKey, Vec<(ModalIdentity, Vec<Ref>)>>,
    dismissed: HashMap<TabKey, VecDeque<Modal>>,
}

impl ModalGuard {
    pub fn keep(&mut self, key: TabKey, modal: &Modal) {
        let kept = self.kept.entry(key).or_default();
        let identity = modal.identity();
        if !kept.contains(&identity) {
            kept.push(identity);
        }
    }

    fn is_kept(&self, key: TabKey, modal: &Modal) -> bool {
        self.kept
            .get(&key)
            .is_some_and(|kept| kept.contains(&modal.identity()))
    }

    fn unkeep(&mut self, key: TabKey, modal: &Modal) {
        if let Some(kept) = self.kept.get_mut(&key) {
            kept.retain(|identity| *identity != modal.identity());
        }
    }

    pub fn opened_over(&mut self, key: TabKey, modal: &Modal, held: Vec<Ref>) {
        let opened = self.held_under.entry(key).or_default();
        let identity = modal.identity();
        opened.retain(|(known, _)| *known != identity);
        opened.push((identity, held));
    }

    pub fn held_under(&self, key: TabKey, modal: &Modal) -> Option<Vec<Ref>> {
        let identity = modal.identity();
        self.held_under.get(&key).and_then(|opened| {
            opened
                .iter()
                .find(|(known, _)| *known == identity)
                .map(|(_, held)| held.clone())
        })
    }

    pub fn forget_tab(&mut self, tab: TabId) {
        self.covered.retain(|key| key.1 != tab);
        self.kept.retain(|key, _| key.1 != tab);
        self.held_under.retain(|key, _| key.1 != tab);
        self.dismissed.retain(|key, _| key.1 != tab);
    }

    pub fn forget_session(&mut self, session: SessionId) {
        self.covered.retain(|key| key.0 != session);
        self.kept.retain(|key, _| key.0 != session);
        self.held_under.retain(|key, _| key.0 != session);
        self.dismissed.retain(|key, _| key.0 != session);
    }

    pub fn set_aside(&mut self, key: TabKey) {
        self.covered.remove(&key);
    }

    fn uncovered(&mut self, key: TabKey) {
        self.kept.remove(&key);
        self.held_under.remove(&key);
    }

    fn reopened(&mut self, key: TabKey, modal: &Modal) {
        if let Some(remembered) = self.dismissed.get_mut(&key) {
            let identity = modal.identity();
            remembered.retain(|known| known.identity() != identity);
        }
    }

    fn remember_dismissed(&mut self, key: TabKey, modal: Modal) {
        let remembered = self.dismissed.entry(key).or_default();
        if remembered.len() == REMEMBERED_DISMISSALS {
            remembered.pop_front();
        }
        remembered.push_back(modal);
    }

    fn dismissed_newest_first(&self, key: TabKey) -> Vec<Modal> {
        self.dismissed
            .get(&key)
            .map(|remembered| remembered.iter().rev().cloned().collect())
            .unwrap_or_default()
    }
}

fn blocking(state: &types::Inertness) -> bool {
    state.dialogs.iter().any(Option::is_some)
}

pub(crate) fn expired(failure: &RequestFailure) -> bool {
    matches!(
        failure,
        RequestFailure::Engine(EngineFailure::DeadlineExpired) | RequestFailure::Deadline
    )
}

#[derive(Clone, Copy)]
pub struct Spot<'a> {
    pub session: SessionId,
    pub tab: TabId,
    pub link: &'a EngineLink,
}

impl Broker {
    pub fn engine_timeout_ms(&self, session: SessionId) -> u64 {
        self.current_deadline(session)
            .map_or(UNBOUND_ENGINE_TIMEOUT_MS, |deadline| {
                deadline.remaining_ms(self.clock.monotonic())
            })
    }

    pub fn at_now<'a>(
        &self,
        session: SessionId,
        link: &'a EngineLink,
        acting: &'a Option<Rc<Acting>>,
    ) -> At<'a> {
        At {
            session,
            generation: self.lifecycle.borrow().generation(),
            link,
            acting: acting.as_deref(),
            vault_session: None,
        }
    }

    pub async fn spot_call<C: ops::Call>(
        &self,
        spot: Spot<'_>,
        operation: C,
    ) -> Result<C::Output, EngineFailure> {
        let deadline = self.current_deadline(spot.session);
        call(spot.link, operation, deadline.as_ref()).await
    }

    pub async fn spot_survey(
        &self,
        spot: Spot<'_>,
        target: Option<&ElementTarget>,
    ) -> Result<betake_core::refs::TabSurvey, RequestFailure> {
        let acting = self.acting(spot.session);
        let at = self.at_now(spot.session, spot.link, &acting);
        self.survey(at, spot.tab, target).await
    }

    pub async fn spot_same(
        &self,
        spot: Spot<'_>,
        known: &[ElementTarget],
        found: &[ElementTarget],
    ) -> Result<Vec<Option<i64>>, RequestFailure> {
        let (Some(known), Some(found)) = (engine_targets(known), engine_targets(found)) else {
            return Err(EngineFailure::Unexpected.into());
        };
        Ok(self
            .spot_call(
                spot,
                ops::SameElements {
                    tab_id: engine_tab(spot.tab),
                    known,
                    found,
                },
            )
            .await?)
    }

    async fn inertness(
        &self,
        spot: Spot<'_>,
        dialogs: &[ElementTarget],
    ) -> Result<types::Inertness, RequestFailure> {
        let dialogs = engine_targets(dialogs).ok_or(EngineFailure::Unexpected)?;
        Ok(self
            .spot_call(
                spot,
                ops::Inertness {
                    tab_id: engine_tab(spot.tab),
                    dialogs,
                },
            )
            .await?)
    }

    pub async fn check_modals(
        &self,
        spot: Spot<'_>,
        dismissal: Dismissal,
        acting_on: Option<&ElementTarget>,
    ) -> Result<ModalCheck, RequestFailure> {
        let engine = engine_tab(spot.tab);
        if spot
            .link
            .with_mirrors(|mirrors| mirrors.open_dialog(&engine).is_some())
        {
            return Ok(ModalCheck::default());
        }
        let dismissal = if self.handed_back(spot.session, spot.tab) {
            Dismissal::Keep
        } else {
            dismissal
        };
        match self.modal_before(spot, dismissal, acting_on).await {
            Ok(check) => Ok(check),
            Err(failure) if expired(&failure) => Err(failure),
            Err(_) => Ok(ModalCheck::default()),
        }
    }

    fn note_checked(&self, spot: Spot<'_>, modal: Option<&Modal>) {
        self.modal_checked
            .borrow_mut()
            .insert(spot.session, (spot.tab, modal.cloned()));
    }

    async fn modal_before(
        &self,
        spot: Spot<'_>,
        dismissal: Dismissal,
        acting_on: Option<&ElementTarget>,
    ) -> Result<ModalCheck, RequestFailure> {
        let key = (spot.session, spot.tab);
        self.note_checked(spot, None);
        let Some(mut modal) = self.inspect_modal(spot).await? else {
            self.release_modal(spot).await?;
            return Ok(ModalCheck {
                holding: self.holder(spot, acting_on).await?,
                ..ModalCheck::default()
            });
        };
        self.modal_guard.borrow_mut().reopened(key, &modal);
        self.note_checked(spot, Some(&modal));
        let kept = self.modal_guard.borrow().is_kept(key, &modal);
        let held = match acting_on {
            Some(target)
                if dismissal == Dismissal::Dismiss
                    && !kept
                    && (modal.dismissible() || modal.refusable()) =>
            {
                self.holds(spot, &modal, target).await?
            }
            Some(_) | None => false,
        };
        if dismissal == Dismissal::Keep
            || !(modal.dismissible() || modal.refusable())
            || kept
            || held
        {
            return Ok(ModalCheck {
                open: Some(modal),
                ..ModalCheck::default()
            });
        }
        if modal.refusable() {
            let (current, unattended) = self.unattended(spot, &modal).await?;
            self.note_checked(spot, current.as_ref());
            let Some(current) = current else {
                self.release_modal(spot).await?;
                return Ok(ModalCheck {
                    holding: self.holder(spot, acting_on).await?,
                    ..ModalCheck::default()
                });
            };
            if !unattended {
                return Ok(ModalCheck {
                    open: Some(current),
                    ..ModalCheck::default()
                });
            }
            modal = current;
        }
        self.modal_guard.borrow_mut().keep(key, &modal);
        if modal.refusable() {
            if !self.refused(spot, &modal).await? {
                return Ok(ModalCheck {
                    open: Some(modal),
                    ..ModalCheck::default()
                });
            }
        } else if let Some(close) = &modal.close {
            self.press_element(spot, close).await?;
        } else {
            self.send_input(
                spot.session,
                spot.link,
                spot.tab,
                ops::Press {
                    tab_id: engine_tab(spot.tab),
                    key: ESCAPE.to_owned(),
                    target: None,
                },
                Marked::Unmarked,
            )
            .await?;
        }
        if !self
            .modal_released(spot, modal.dialog.target.as_ref())
            .await?
        {
            return Ok(ModalCheck {
                open: Some(modal),
                ..ModalCheck::default()
            });
        }
        {
            let mut guard = self.modal_guard.borrow_mut();
            guard.unkeep(key, &modal);
            guard.remember_dismissed(key, modal.clone());
        }
        let remaining = self.inspect_modal(spot).await?;
        self.note_checked(spot, remaining.as_ref());
        let holding = if remaining.is_some() {
            None
        } else {
            self.holder(spot, acting_on).await?
        };
        Ok(ModalCheck {
            open: remaining,
            dismissed: vec![modal],
            holding,
        })
    }

    async fn unattended(
        &self,
        spot: Spot<'_>,
        modal: &Modal,
    ) -> Result<(Option<Modal>, bool), RequestFailure> {
        let budget_ms = CONSENT_HANDLER_WAIT_MS.min(
            self.engine_timeout_ms(spot.session)
                .saturating_sub(CONSENT_ACT_RESERVE_MS),
        );
        let give_up_at = self
            .clock
            .monotonic()
            .saturating_add(Span::from_millis(budget_ms));
        let mut quiet_since: Option<Monotonic> = None;
        let mut current = Some(modal.clone());
        loop {
            let now = self.clock.monotonic();
            let busy = self
                .spot_call(
                    spot,
                    ops::ConsentHandlerBusy {
                        tab_id: engine_tab(spot.tab),
                    },
                )
                .await?;
            if busy {
                quiet_since = None;
            } else {
                let since = *quiet_since.get_or_insert(now);
                if now.saturating_since(since) >= Span::from_millis(CONSENT_HANDLER_QUIET_MS) {
                    return Ok((current, true));
                }
            }
            if now >= give_up_at {
                return Ok((current, false));
            }
            self.clock
                .sleep_until(give_up_at.min(now.saturating_add(Span::from_millis(MODAL_POLL_MS))))
                .await;
            current = self.inspect_modal(spot).await?;
            match &current {
                Some(found) if found.identity() == modal.identity() && found.refusable() => {}
                Some(_) | None => return Ok((current, false)),
            }
        }
    }

    async fn refused(&self, spot: Spot<'_>, modal: &Modal) -> Result<bool, RequestFailure> {
        let Some(refusal) = &modal.refusal else {
            return Ok(false);
        };
        match self.refuse(spot, refusal).await {
            Ok(refused) => Ok(refused),
            Err(failure) if expired(&failure) => Err(failure),
            Err(RequestFailure::Engine(
                EngineFailure::Unexpected | EngineFailure::Observation(_),
            )) => Err(EngineFailure::Unexpected.into()),
            Err(_) => Ok(false),
        }
    }

    async fn refuse(&self, spot: Spot<'_>, refusal: &Refusal) -> Result<bool, RequestFailure> {
        if let Some(reject) = &refusal.reject
            && !reject.states.iter().any(|state| state == "disabled")
            && !self.layered(spot, refusal, reject).await?
        {
            self.press_element(spot, reject).await?;
            return Ok(true);
        }
        if refusal.options.is_empty() && !refusal.settled() {
            return Ok(false);
        }
        for option in &refusal.options {
            self.press_element(spot, option).await?;
        }
        let Some(current) = self.inspect_modal(spot).await? else {
            return Ok(true);
        };
        let save = current
            .refusal
            .filter(Refusal::settled)
            .and_then(|left| left.save);
        let Some(save) = save else {
            return Ok(false);
        };
        self.press_element(spot, &save).await?;
        Ok(true)
    }

    async fn press_element(
        &self,
        spot: Spot<'_>,
        element: &DescribedElement,
    ) -> Result<(), RequestFailure> {
        let target = element
            .target
            .as_ref()
            .and_then(engine_target)
            .ok_or(EngineFailure::Unexpected)?;
        self.send_input(
            spot.session,
            spot.link,
            spot.tab,
            ops::Click {
                tab_id: engine_tab(spot.tab),
                target,
                point: None,
            },
            Marked::Unmarked,
        )
        .await?;
        Ok(())
    }

    async fn layered(
        &self,
        spot: Spot<'_>,
        refusal: &Refusal,
        element: &DescribedElement,
    ) -> Result<bool, RequestFailure> {
        let Some(target) = element.target.as_ref().and_then(engine_target) else {
            return Err(EngineFailure::Unexpected.into());
        };
        for layer in &refusal.layers {
            let Some(layer) = layer.as_ref().and_then(engine_target) else {
                return Err(EngineFailure::Unexpected.into());
            };
            let behind = self
                .spot_call(
                    spot,
                    ops::BehindDialog {
                        tab_id: engine_tab(spot.tab),
                        dialog: layer,
                        targets: vec![target.clone()],
                    },
                )
                .await?;
            if behind.first().copied().unwrap_or(false) {
                return Ok(true);
            }
        }
        Ok(false)
    }

    async fn holder(
        &self,
        spot: Spot<'_>,
        target: Option<&ElementTarget>,
    ) -> Result<Option<Modal>, RequestFailure> {
        let Some(target) = target else {
            return Ok(None);
        };
        let remembered = self
            .modal_guard
            .borrow()
            .dismissed_newest_first((spot.session, spot.tab));
        for modal in remembered {
            if self.holds(spot, &modal, target).await? {
                return Ok(Some(modal));
            }
        }
        Ok(None)
    }

    async fn holds(
        &self,
        spot: Spot<'_>,
        modal: &Modal,
        target: &ElementTarget,
    ) -> Result<bool, RequestFailure> {
        let inside = modal.held_targets();
        let matches = self
            .spot_same(spot, &inside, std::slice::from_ref(target))
            .await?;
        Ok(matches.first().copied().flatten().is_some())
    }

    pub async fn modal_hides(
        &self,
        spot: Spot<'_>,
        modal: &Modal,
        target: &ElementTarget,
    ) -> Result<bool, RequestFailure> {
        let hidden = self.hides(spot, modal, target).await;
        match hidden {
            Ok(hidden) => Ok(hidden),
            Err(failure) if expired(&failure) => Err(failure),
            Err(_) => Ok(false),
        }
    }

    async fn hides(
        &self,
        spot: Spot<'_>,
        modal: &Modal,
        target: &ElementTarget,
    ) -> Result<bool, RequestFailure> {
        let Some(dialog) = modal.dialog.target.as_ref() else {
            return Ok(false);
        };
        let (Some(dialog), Some(target)) = (engine_target(dialog), engine_target(target)) else {
            return Err(EngineFailure::Unexpected.into());
        };
        let behind = self
            .spot_call(
                spot,
                ops::BehindDialog {
                    tab_id: engine_tab(spot.tab),
                    dialog,
                    targets: vec![target],
                },
            )
            .await?;
        Ok(behind.first().copied().unwrap_or(false))
    }

    pub async fn modal_close_ref(
        &self,
        spot: Spot<'_>,
        modal: &Modal,
    ) -> Result<Option<Ref>, RequestFailure> {
        match self.close_ref(spot, modal).await {
            Ok(reference) => Ok(reference),
            Err(failure) if expired(&failure) => Err(failure),
            Err(_) => Ok(None),
        }
    }

    pub async fn close_ref(
        &self,
        spot: Spot<'_>,
        modal: &Modal,
    ) -> Result<Option<Ref>, RequestFailure> {
        let Some(offered) = modal.offered() else {
            return Ok(None);
        };
        let listed: Vec<ElementTarget> = offered.target.iter().cloned().collect();
        let acting = self.acting(spot.session);
        let at = self.at_now(spot.session, spot.link, &acting);
        let document = self.with_refs(spot.session, |refs| refs.document(spot.tab));
        let held = if document.tab() == modal.survey.tab() {
            self.held(at, document, &listed).await?
        } else {
            TabHeldRefs::none(document)
        };
        let attached = self.with_refs(spot.session, |refs| {
            refs.attach(&modal.survey, std::slice::from_ref(offered), &held, false)
        });
        Ok(attached
            .ok()
            .and_then(|refs| refs.into_iter().next().flatten()))
    }

    pub async fn include_close<T>(
        &self,
        spot: Spot<'_>,
        prepared: &mut Unpublished<T>,
        modal: &Modal,
    ) -> Result<Option<Ref>, RequestFailure> {
        let Some(offered) = modal.offered() else {
            return Ok(None);
        };
        let Some(target) = offered.target.clone() else {
            return Ok(None);
        };
        let listed: Vec<(Ref, ElementTarget)> = prepared.refs().to_vec();
        if !listed.is_empty() {
            let known: Vec<ElementTarget> =
                listed.iter().map(|(_, target)| target.clone()).collect();
            let matches = self
                .spot_same(spot, &known, std::slice::from_ref(&target))
                .await?;
            if let Some(index) = matches
                .first()
                .copied()
                .flatten()
                .and_then(|index| usize::try_from(index).ok())
            {
                return Ok(listed.get(index).map(|(reference, _)| *reference));
            }
        }
        let descriptor = offered.descriptor.clone();
        Ok(Some(self.with_refs(spot.session, |refs| {
            refs.include(prepared, target, descriptor)
        })))
    }

    pub async fn modal_notice(
        &self,
        spot: Spot<'_>,
        check: &ModalCheck,
    ) -> Result<Object, RequestFailure> {
        let mut notice = Object::new();
        if let Some(rows) = check.dismissed_rows() {
            notice.insert("modal_dismissed", rows);
        }
        if let Some(open) = &check.open {
            let close = self.modal_close_ref(spot, open).await?;
            notice.insert("modal", Value::Object(describe_modal(open, close)));
        }
        Ok(notice)
    }

    pub async fn prepared_modal_notice<T>(
        &self,
        spot: Spot<'_>,
        prepared: &mut Unpublished<T>,
        check: &ModalCheck,
    ) -> Result<Object, RequestFailure> {
        let mut notice = Object::new();
        if let Some(rows) = check.dismissed_rows() {
            notice.insert("modal_dismissed", rows);
        }
        if let Some(open) = &check.open {
            let close = match self.include_close(spot, prepared, open).await {
                Ok(close) => close,
                Err(failure) if expired(&failure) => return Err(failure),
                Err(_) => None,
            };
            notice.insert("modal", Value::Object(describe_modal(open, close)));
        }
        Ok(notice)
    }

    pub async fn inspect_modal(&self, spot: Spot<'_>) -> Result<Option<Modal>, RequestFailure> {
        let key = (spot.session, spot.tab);
        if !blocking(&self.inertness(spot, &[]).await?) {
            self.modal_guard.borrow_mut().uncovered(key);
            return Ok(None);
        }
        let survey = self.spot_survey(spot, None).await?;
        let dialogs: Vec<&DescribedElement> = survey
            .elements()
            .iter()
            .filter(|element| is_dialog_role(&element.descriptor.role) && element.target.is_some())
            .collect();
        if dialogs.is_empty() {
            return Ok(None);
        }
        let targets: Vec<ElementTarget> = dialogs
            .iter()
            .filter_map(|dialog| dialog.target.clone())
            .collect();
        let state = self.inertness(spot, &targets).await?;
        if state.dialogs.len() != dialogs.len() {
            return Err(EngineFailure::Unexpected.into());
        }
        let covering: Vec<(&DescribedElement, ModalCover)> = dialogs
            .iter()
            .zip(&state.dialogs)
            .filter_map(|(dialog, cover)| {
                cover.as_ref().map(|cover| {
                    (
                        *dialog,
                        ModalCover {
                            inert_controls: cover.inert_controls,
                            escapable: cover.escapable,
                        },
                    )
                })
            })
            .collect();
        let Some((dialog, cover)) = covering.last().copied() else {
            self.modal_guard.borrow_mut().uncovered(key);
            return Ok(None);
        };
        self.modal_guard.borrow_mut().covered.insert(key);
        let inside = self.spot_survey(spot, dialog.target.as_ref()).await?;
        let mut modal = {
            let pacing = self.pacing.borrow();
            classify(
                dialog,
                cover,
                &Inside {
                    elements: inside.elements(),
                    frame_urls: inside.frame_urls(),
                },
                &survey,
                |url| pacing.challenge_frame_vendor(url),
            )
        };
        if !modal.consent {
            return Ok(Some(modal));
        }
        let mut layers = Vec::new();
        for (other, _) in covering.iter().take(covering.len().saturating_sub(1)) {
            let surveyed = self.spot_survey(spot, other.target.as_ref()).await?;
            layers.push((*other, surveyed));
        }
        let mut listed: Vec<(&DescribedElement, &[DescribedElement])> = layers
            .iter()
            .map(|(other, surveyed)| (*other, surveyed.elements()))
            .collect();
        listed.push((dialog, inside.elements()));
        modal.refusal = refusal(&listed);
        Ok(Some(modal))
    }

    pub async fn release_modal(&self, spot: Spot<'_>) -> Result<bool, RequestFailure> {
        let key = (spot.session, spot.tab);
        if !self.modal_guard.borrow_mut().covered.remove(&key) {
            return Ok(false);
        }
        self.modal_released(spot, None).await?;
        Ok(true)
    }

    async fn modal_released(
        &self,
        spot: Spot<'_>,
        dialog: Option<&ElementTarget>,
    ) -> Result<bool, RequestFailure> {
        let budget_ms = MODAL_RELEASE_MS.min(
            self.engine_timeout_ms(spot.session)
                .saturating_sub(RELEASE_RESERVE_MS),
        );
        let give_up_at = self
            .clock
            .monotonic()
            .saturating_add(Span::from_millis(budget_ms));
        let dialogs: Vec<ElementTarget> = dialog.into_iter().cloned().collect();
        loop {
            let state = self.inertness(spot, &dialogs).await?;
            let gone = match dialog {
                None => true,
                Some(_) => state
                    .dialogs
                    .first()
                    .ok_or(EngineFailure::Unexpected)?
                    .is_none(),
            };
            if gone && (state.inert_controls == 0 || (dialog.is_none() && blocking(&state))) {
                return Ok(true);
            }
            let now = self.clock.monotonic();
            if now >= give_up_at {
                return Ok(gone);
            }
            self.clock
                .sleep_until(give_up_at.min(now.saturating_add(Span::from_millis(MODAL_POLL_MS))))
                .await;
        }
    }
}
