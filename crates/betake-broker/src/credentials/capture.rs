use std::rc::Rc;

use betake_adapter_protocol::types::{
    CaptureCandidate, CaptureCandidateKind, CaptureCandidatesResult, CaptureOrigins,
    CaptureSecretResult, CaptureSecretStatus, CaptureSource, DialogKind,
};
use betake_adapter_protocol::{ElementTarget as EngineTarget, ops};
use betake_core::TabId;
use betake_core::actions::{DialogAnswer, Input};
use betake_core::credentials::{
    CaptureReveal, CaptureSecret, CaptureStatus, FieldRefusal, capture_origins,
    is_masked_secret_placeholder, redact_blind_label,
};
use betake_core::time::Span;
use betake_observation::{
    DescribedElement, ElementDescriptor, ObservedPage, PageSnapshot, Role, Scope, SnapshotDocument,
};
use betake_protocol::{Integer, JsonString, Object, Value};
use thiserror::Error;

use super::secrets::HeldCapture;
use super::vault::{CaptureCheck, CaptureLimits, CaptureSubmission, CaptureVaultError, VaultError};
use crate::broker::Broker;
use crate::convert::{engine_tab, engine_target, observed_target};
use crate::engine::{EngineFailure, call};
use crate::failure::RequestFailure;
use crate::input::{InputRefusal, Marked, without_page_text};
use crate::json::text;
use crate::modals::Spot;
use crate::observation::At;
use crate::workspace::TabLoad;

pub const BLIND_TITLE: &str = "[blind mode]";
pub const BLIND_DIALOG_TEXT: &str = "[redacted in blind mode]";
const HELD_CAPTURE_SECS: u64 = 600;
const CAPTURE_ID_PREFIX: &str = "cap_";
const BLIND_CONTENT: &str = "blind capture mode: this tab's text is hidden";

const INVALID_SESSION: &str = "invalid vault session";
const VAULT_FILLED: &str = "cannot capture a vault-filled field";
const TOO_SHORT: &str = "captured value is shorter than the minimum length";
const TOO_LONG: &str = "captured value exceeds the maximum length";
const NUL_BYTE: &str = "captured value contains a NUL byte";
const LINE_TOO_LONG: &str = "captured value exceeds the vault line limit";
const NOTHING_READ: &str = "the element gave no value";
const ORIGIN_CHANGED: &str = "the element's origin changed before the capture";
const HIDDEN: &str = "the element is not visible";
const OCCLUDED: &str = "something covers the element";
const NOT_HEADLESS: &str = "clipboard capture needs a headless browser; retry with --via dom";
const UNSUPPORTED: &str = "this browser cannot capture from that element";
const PAGE_NOT_HTTPS: &str = "the page is not on an https origin";
const UNCONFIRMED: &str = "latch answered without a valid capture receipt";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum BlindRefusal {
    #[error("this tab is in blind capture mode; run betake capture @REF or betake capture end")]
    BlindTab,
    #[error(
        "this tab is in blind capture mode, which takes a @REF and no --role or --name; list refs with betake snapshot"
    )]
    NamedElement,
    #[error(
        "screenshots are blocked on a document that revealed a secret; navigate away or close the tab first"
    )]
    RevealedPixels,
}

#[derive(Debug, Clone, Copy)]
pub enum BlindAct<'a> {
    Input(&'a Input),
    Dialog(&'a DialogAnswer),
}

#[derive(Debug, Clone, PartialEq)]
struct Reply {
    status: CaptureStatus,
    capture_id: Option<String>,
    origin: Option<String>,
    byte_len: Option<u64>,
    expires_at: Option<i64>,
    source: Option<CaptureSource>,
    label: Option<String>,
    blind: bool,
    held: bool,
    reason: Option<&'static str>,
    candidates: Option<Vec<Value>>,
}

impl Reply {
    fn of(status: CaptureStatus) -> Self {
        Self {
            status,
            capture_id: None,
            origin: None,
            byte_len: None,
            expires_at: None,
            source: None,
            label: None,
            blind: false,
            held: false,
            reason: None,
            candidates: None,
        }
    }

    fn because(status: CaptureStatus, reason: &'static str) -> Self {
        Self {
            reason: Some(reason),
            ..Self::of(status)
        }
    }

    fn held(self) -> Self {
        Self { held: true, ..self }
    }

    fn result(&self) -> Object {
        let mut result = Object::new();
        result.insert("status", text(self.status.name()));
        if let Some(capture_id) = &self.capture_id {
            result.insert("capture_id", text(capture_id.as_str()));
        }
        if let Some(origin) = &self.origin {
            result.insert("origin", text(origin.as_str()));
        }
        if let Some(byte_len) = self.byte_len {
            result.insert("byte_len", Value::Integer(Integer::from(byte_len)));
        }
        if let Some(expires_at) = self.expires_at {
            result.insert("expires_at", Value::Integer(Integer::from(expires_at)));
        }
        if let Some(source) = self.source {
            result.insert("source", text(source.as_str()));
        }
        if let Some(label) = &self.label {
            result.insert("label", text(label.as_str()));
        }
        if self.blind {
            result.insert("blind", Value::Bool(true));
        }
        if self.held {
            result.insert("held", Value::Bool(true));
        }
        if let Some(reason) = self.reason {
            result.insert("reason", text(reason));
        }
        if let Some(candidates) = &self.candidates {
            result.insert("candidates", Value::Array(candidates.clone()));
        }
        if let Some(next) = self.status.next(self.capture_id.as_deref()) {
            result.insert("next", text(next));
        }
        result
    }
}

struct Discovered {
    origin: Option<String>,
    candidates: Vec<Shown>,
}

struct Shown {
    reference: String,
    candidate: CaptureCandidate,
    label: Option<String>,
}

impl Shown {
    fn value(&self) -> Value {
        let candidate = &self.candidate;
        let mut shown = Object::new();
        shown.insert("ref", text(self.reference.as_str()));
        shown.insert("kind", text(candidate.kind.as_str()));
        if let Some(byte_len) = candidate.byte_len {
            shown.insert("byte_len", Value::Integer(Integer::from(byte_len)));
        }
        for (key, set) in [
            ("multiline", candidate.multiline),
            ("masked", candidate.masked),
            ("command_like", candidate.command_like),
        ] {
            if set {
                shown.insert(key, Value::Bool(true));
            }
        }
        if let Some(label) = &self.label {
            shown.insert("label", text(label.as_str()));
        }
        Value::Object(shown)
    }

    fn appeared(&self) -> Value {
        let mut row = Object::new();
        row.insert("role", text(self.candidate.kind.as_str()));
        row.insert("ref", text(self.reference.as_str()));
        row.insert("name", self.label.as_deref().map_or(Value::Null, text));
        Value::Object(row)
    }

    fn line(&self) -> String {
        let candidate = &self.candidate;
        let mut line = format!("  {}  {}", self.reference, candidate.kind.as_str());
        if let Some(byte_len) = candidate.byte_len {
            let shape = if candidate.multiline {
                "multiline"
            } else {
                "single-line"
            };
            line.push_str(&format!("  {byte_len} bytes  {shape}"));
        }
        if candidate.masked {
            line.push_str("  masked");
        }
        if candidate.command_like {
            line.push_str("  command");
        }
        if let Some(label) = &self.label {
            line.push_str(&format!("  \"{label}\""));
        }
        line
    }
}

impl Discovered {
    fn values(&self) -> Vec<Value> {
        self.candidates.iter().map(Shown::value).collect()
    }

    fn revealed(&self, fallback_origin: Option<&str>) -> Reply {
        Reply {
            origin: self
                .origin
                .clone()
                .or_else(|| fallback_origin.map(str::to_owned)),
            blind: true,
            candidates: Some(self.values()),
            ..Reply::of(CaptureStatus::Revealed)
        }
    }
}

fn role_of(kind: CaptureCandidateKind) -> &'static str {
    match kind {
        CaptureCandidateKind::Input => "textbox",
        CaptureCandidateKind::Code | CaptureCandidateKind::Pre => "code",
        CaptureCandidateKind::Button => "button",
        CaptureCandidateKind::Heading => "heading",
        CaptureCandidateKind::Dialog => "dialog",
        CaptureCandidateKind::Text => "generic",
    }
}

fn shown_label(label: Option<&str>) -> Option<String> {
    label
        .filter(|label| !is_masked_secret_placeholder(label))
        .and_then(redact_blind_label)
}

fn refused_origins(refusal: FieldRefusal) -> Reply {
    let reason = match refusal {
        FieldRefusal::TopOrigin => PAGE_NOT_HTTPS,
        FieldRefusal::FrameOrigin => "the element's frame is not on the page's own https origin",
        FieldRefusal::Sandboxed => "the element is in a sandboxed or opaque frame",
        FieldRefusal::CrossOriginAction
        | FieldRefusal::GetSubmission
        | FieldRefusal::UnsupportedSubmission => "the element's origins cannot hold a capture",
    };
    Reply::because(CaptureStatus::OriginMismatch, reason)
}

fn unreachable_vault(error: VaultError) -> Reply {
    let reason = match error {
        VaultError::NotConfigured => "no vault socket is configured",
        VaultError::Unreachable => "the vault socket did not answer",
        VaultError::TimedOut => "the vault did not answer in time",
        VaultError::TooLong | VaultError::Malformed => "the vault answered malformed",
    };
    Reply::because(CaptureStatus::VaultUnavailable, reason)
}

fn refused_check(code: Option<&str>) -> Reply {
    Reply::of(match code {
        Some("locked") => CaptureStatus::VaultLocked,
        Some("origin_mismatch") => CaptureStatus::OriginMismatch,
        Some("forbidden" | "denied" | "needs_approval" | "not_found") => CaptureStatus::Denied,
        Some(_) | None => CaptureStatus::VaultUnavailable,
    })
}

fn refused_read(status: CaptureSecretStatus) -> Option<Reply> {
    Some(match status {
        CaptureSecretStatus::Captured => return None,
        CaptureSecretStatus::Empty => Reply::of(CaptureStatus::Empty),
        CaptureSecretStatus::Masked => Reply::of(CaptureStatus::Masked),
        CaptureSecretStatus::OriginChanged => {
            Reply::because(CaptureStatus::OriginMismatch, ORIGIN_CHANGED)
        }
        CaptureSecretStatus::Hidden => Reply::because(CaptureStatus::NotCapturable, HIDDEN),
        CaptureSecretStatus::Occluded => Reply::because(CaptureStatus::NotCapturable, OCCLUDED),
        CaptureSecretStatus::NotHeadless => {
            Reply::because(CaptureStatus::NotCapturable, NOT_HEADLESS)
        }
        CaptureSecretStatus::Unsupported => {
            Reply::because(CaptureStatus::NotCapturable, UNSUPPORTED)
        }
    })
}

fn invalid_value(secret: &str, limits: CaptureLimits) -> Option<&'static str> {
    if secret.len() < limits.min_bytes {
        Some(TOO_SHORT)
    } else if secret.len() > limits.max_bytes {
        Some(TOO_LONG)
    } else if secret.contains('\0') {
        Some(NUL_BYTE)
    } else {
        None
    }
}

fn held_for(limits: CaptureLimits) -> Span {
    let secs = match limits.ttl_secs {
        0 => HELD_CAPTURE_SECS,
        ttl => ttl.min(HELD_CAPTURE_SECS),
    };
    Span::from_secs(secs)
}

fn string_of(answer: &Object, key: &str) -> Option<String> {
    match answer.get(key) {
        Some(Value::String(found)) => found.to_utf8(),
        Some(
            Value::Null
            | Value::Bool(_)
            | Value::Integer(_)
            | Value::Float(_)
            | Value::Array(_)
            | Value::Object(_),
        )
        | None => None,
    }
}

fn integer_of(answer: &Object, key: &str) -> Option<i64> {
    match answer.get(key) {
        Some(Value::Integer(found)) => found.as_i64(),
        Some(
            Value::Null
            | Value::Bool(_)
            | Value::Float(_)
            | Value::String(_)
            | Value::Array(_)
            | Value::Object(_),
        )
        | None => None,
    }
}

fn origins_of(held: &HeldCapture) -> CaptureOrigins {
    CaptureOrigins {
        top_origin: held.origin.clone(),
        frame_origin: held.frame_origin.clone(),
    }
}

impl Broker {
    fn capture_session(&self, at: At<'_>) -> Option<String> {
        let session_id = self.vault_session_of(at);
        (!session_id.trim().is_empty()).then_some(session_id)
    }

    async fn capture_target(
        &self,
        at: At<'_>,
        tab: TabId,
        reference: &JsonString,
    ) -> Result<EngineTarget, RequestFailure> {
        self.run_scoped_ref(at, tab, reference, |target| async move {
            engine_target(&target).ok_or_else(|| EngineFailure::Unexpected.into())
        })
        .await
    }

    async fn target_origins(
        &self,
        at: At<'_>,
        tab: TabId,
        target: &EngineTarget,
    ) -> Result<Result<CaptureOrigins, Reply>, RequestFailure> {
        let context = call(
            at.link,
            ops::FieldContext {
                tab_id: engine_tab(tab),
                target: target.clone(),
            },
            at.deadline().as_ref(),
        )
        .await?;
        Ok(capture_origins(&context, self.vault_settings.policy).map_err(refused_origins))
    }

    async fn listed_candidates(
        &self,
        at: At<'_>,
        tab: TabId,
    ) -> Result<CaptureCandidatesResult, RequestFailure> {
        Ok(call(
            at.link,
            ops::CaptureCandidates {
                tab_id: engine_tab(tab),
            },
            at.deadline().as_ref(),
        )
        .await?)
    }

    fn admitted_origins(&self, origin: Option<&str>) -> Result<CaptureOrigins, FieldRefusal> {
        let origin = origin
            .and_then(|origin| self.vault_settings.policy.admitted(origin))
            .ok_or(FieldRefusal::TopOrigin)?
            .to_string();
        Ok(CaptureOrigins {
            top_origin: origin.clone(),
            frame_origin: origin,
        })
    }

    async fn preflight(
        &self,
        origins: &CaptureOrigins,
        session_id: &str,
    ) -> Result<CaptureLimits, Reply> {
        match self.vault.capture_check(origins, session_id).await {
            Ok(CaptureCheck::Ready(limits)) if limits.available_slots == 0 => {
                Err(Reply::of(CaptureStatus::QuotaReached))
            }
            Ok(CaptureCheck::Ready(limits)) => Ok(limits),
            Ok(CaptureCheck::Refused(code)) => Err(refused_check(code.as_deref())),
            Err(error) => Err(unreachable_vault(error)),
        }
    }

    fn publish_candidates(
        &self,
        at: At<'_>,
        listed: Vec<CaptureCandidate>,
        known: &betake_core::refs::TabHeldRefs,
        document: betake_core::refs::Document,
    ) -> Result<Vec<Shown>, RequestFailure> {
        let empty = ObservedPage::check(PageSnapshot {
            url: String::new(),
            document: SnapshotDocument::default(),
        })
        .map_err(|_| EngineFailure::Unexpected)?;
        let survey = document.survey(&empty, Scope::Page);
        let mut kept = Vec::with_capacity(listed.len());
        let mut elements = Vec::with_capacity(listed.len());
        for candidate in listed {
            let Some(target) = observed_target(candidate.target.clone()) else {
                continue;
            };
            let label = shown_label(candidate.label.as_deref());
            let role = Role::new(role_of(candidate.kind)).ok_or(EngineFailure::Unexpected)?;
            elements.push(DescribedElement {
                descriptor: ElementDescriptor {
                    role,
                    name: label.clone(),
                    path: None,
                    unique: false,
                },
                target: Some(target),
                reportable: true,
                states: Vec::new(),
            });
            kept.push((candidate, label));
        }
        let refs = self
            .with_refs(at.session, |refs| {
                refs.attach(&survey, &elements, known, false)
            })
            .map_err(|_| EngineFailure::Unexpected)?;
        Ok(refs
            .into_iter()
            .zip(kept)
            .filter_map(|(reference, (candidate, label))| {
                Some(Shown {
                    reference: reference?.to_string(),
                    candidate,
                    label,
                })
            })
            .collect())
    }

    async fn blind_candidates(&self, at: At<'_>, tab: TabId) -> Result<Discovered, RequestFailure> {
        let listed = self.listed_candidates(at, tab).await?;
        self.publish_discovered(at, tab, listed).await
    }

    async fn publish_discovered(
        &self,
        at: At<'_>,
        tab: TabId,
        listed: betake_adapter_protocol::types::CaptureCandidatesResult,
    ) -> Result<Discovered, RequestFailure> {
        let origin = listed
            .origin
            .as_deref()
            .and_then(|origin| self.vault_settings.policy.admitted(origin))
            .map(|origin| origin.to_string());
        let targets: Vec<_> = listed
            .candidates
            .iter()
            .filter_map(|candidate| observed_target(candidate.target.clone()))
            .collect();
        let document = self.with_refs(at.session, |refs| refs.document(tab));
        let known = self.held(at, document, &targets).await?;
        let candidates = self.publish_candidates(at, listed.candidates, &known, document)?;
        Ok(Discovered { origin, candidates })
    }

    async fn reveal_here(
        &self,
        at: At<'_>,
        tab: TabId,
        session_id: &str,
    ) -> Result<Reply, RequestFailure> {
        let listed = self.listed_candidates(at, tab).await?;
        let origins = match self.admitted_origins(listed.origin.as_deref()) {
            Ok(origins) => origins,
            Err(refusal) => return Ok(refused_origins(refusal)),
        };
        if let Err(reply) = self.preflight(&origins, session_id).await {
            return Ok(reply);
        }
        self.secrets.borrow_mut().enter_blind(tab);
        let discovered = self.publish_discovered(at, tab, listed).await?;
        Ok(discovered.revealed(Some(&origins.top_origin)))
    }

    pub async fn page_capture_reveal(
        self: &Rc<Self>,
        at: At<'_>,
        tab: Option<&JsonString>,
        reveal: &CaptureReveal,
    ) -> Result<Object, RequestFailure> {
        let shown = self
            .resolve(
                at.session,
                tab,
                TabLoad::Restored,
                at.link,
                at.deadline().as_ref(),
            )
            .await?;
        let tab = shown.id;
        let Some(session_id) = self.capture_session(at) else {
            return Ok(Reply::because(CaptureStatus::Denied, INVALID_SESSION).result());
        };
        let Some(reference) = &reveal.reference else {
            return Ok(self.reveal_here(at, tab, &session_id).await?.result());
        };
        let target = self.capture_target(at, tab, reference).await?;
        let origins = match self.target_origins(at, tab, &target).await? {
            Ok(origins) => origins,
            Err(reply) => return Ok(reply.result()),
        };
        if let Err(reply) = self.preflight(&origins, &session_id).await {
            return Ok(reply.result());
        }
        self.secrets.borrow_mut().enter_blind(tab);
        self.send_input(
            at.session,
            at.link,
            tab,
            ops::Click {
                tab_id: engine_tab(tab),
                target,
                point: None,
            },
            Marked::Visible,
        )
        .await
        .map_err(|failure| without_page_text(reference, failure.into()))?;
        self.settle_blind(at, tab).await?;
        let discovered = self.blind_candidates(at, tab).await?;
        Ok(discovered.revealed(Some(&origins.top_origin)).result())
    }

    async fn settle_blind(&self, at: At<'_>, tab: TabId) -> Result<(), RequestFailure> {
        let spot = Spot {
            session: at.session,
            tab,
            link: at.link,
        };
        match self.settle_after(spot).await {
            Err(RequestFailure::Engine(EngineFailure::DeadlineExpired)) => {
                Err(EngineFailure::DeadlineExpired.into())
            }
            Ok(()) | Err(_) => Ok(()),
        }
    }

    pub async fn page_capture_end(
        self: &Rc<Self>,
        at: At<'_>,
        tab: Option<&JsonString>,
    ) -> Result<Object, RequestFailure> {
        let shown = self
            .resolve(
                at.session,
                tab,
                TabLoad::Restored,
                at.link,
                at.deadline().as_ref(),
            )
            .await?;
        let mut secrets = self.secrets.borrow_mut();
        secrets.leave_blind(shown.id);
        Ok(Reply {
            held: secrets.has_held_capture(shown.id),
            ..Reply::of(CaptureStatus::Ended)
        }
        .result())
    }

    pub async fn page_capture_secret(
        self: &Rc<Self>,
        at: At<'_>,
        tab: Option<&JsonString>,
        capture: &CaptureSecret,
    ) -> Result<Object, RequestFailure> {
        let shown = self
            .resolve(
                at.session,
                tab,
                TabLoad::Restored,
                at.link,
                at.deadline().as_ref(),
            )
            .await?;
        let tab = shown.id;
        let Some(session_id) = self.capture_session(at) else {
            return Ok(Reply::because(CaptureStatus::Denied, INVALID_SESSION).result());
        };
        let reply = match &capture.reference {
            None => self.capture_here(at, tab, &session_id, capture).await?,
            Some(reference) => {
                self.capture_from(at, tab, &session_id, capture, reference)
                    .await?
            }
        };
        Ok(reply.result())
    }

    async fn capture_here(
        &self,
        at: At<'_>,
        tab: TabId,
        session_id: &str,
        capture: &CaptureSecret,
    ) -> Result<Reply, RequestFailure> {
        let held = self.secrets.borrow_mut().take_held_capture(tab);
        if let Some(mut held) = held {
            if let Some(label) = &capture.label {
                held.label = Some(label.clone());
            }
            return Ok(match self.preflight(&origins_of(&held), session_id).await {
                Ok(_) => self.submit_capture(tab, session_id, held).await,
                Err(reply) => {
                    self.secrets.borrow_mut().hold_capture(tab, held);
                    self.with_blind(tab, reply.held())
                }
            });
        }
        if self.secrets.borrow().is_blind(tab) {
            let discovered = self.blind_candidates(at, tab).await?;
            return Ok(discovered.revealed(None));
        }
        self.reveal_here(at, tab, session_id).await
    }

    fn with_blind(&self, tab: TabId, reply: Reply) -> Reply {
        Reply {
            blind: self.secrets.borrow().is_blind(tab),
            ..reply
        }
    }

    async fn capture_from(
        &self,
        at: At<'_>,
        tab: TabId,
        session_id: &str,
        capture: &CaptureSecret,
        reference: &JsonString,
    ) -> Result<Reply, RequestFailure> {
        let target = self.capture_target(at, tab, reference).await?;
        if self.secrets.borrow().is_filled(tab, target.as_str()) {
            return Ok(Reply::because(CaptureStatus::NotCapturable, VAULT_FILLED));
        }
        let origins = match self.target_origins(at, tab, &target).await? {
            Ok(origins) => origins,
            Err(reply) => return Ok(reply),
        };
        let limits = match self.preflight(&origins, session_id).await {
            Ok(limits) => limits,
            Err(reply) => return Ok(reply),
        };
        self.secrets.borrow_mut().mark_pixel_redacted(tab);
        let CaptureSecretResult {
            status,
            source,
            value,
        } = self
            .send_input(
                at.session,
                at.link,
                tab,
                ops::CaptureSecret {
                    tab_id: engine_tab(tab),
                    target: target.clone(),
                    origins: origins.clone(),
                    via: capture.via,
                },
                Marked::Visible,
            )
            .await?;
        if let Some(refused) = refused_read(status) {
            return Ok(self.with_blind(tab, refused));
        }
        let (Some(secret), Some(source)) = (value, source) else {
            return Ok(self.with_blind(tab, Reply::because(CaptureStatus::Empty, NOTHING_READ)));
        };
        if secret.as_str().trim().is_empty() {
            return Ok(self.with_blind(tab, Reply::of(CaptureStatus::Empty)));
        }
        if is_masked_secret_placeholder(secret.as_str()) {
            return Ok(self.with_blind(tab, Reply::of(CaptureStatus::Masked)));
        }
        self.secrets.borrow_mut().learn_captured(secret.as_str());
        if let Some(reason) = invalid_value(secret.as_str(), limits) {
            return Ok(self.with_blind(tab, Reply::because(CaptureStatus::InvalidValue, reason)));
        }
        if source == CaptureSource::Dom {
            self.secrets.borrow_mut().captured_target(tab, &target);
        }
        let held = HeldCapture {
            value: secret,
            origin: origins.top_origin,
            frame_origin: origins.frame_origin,
            source,
            label: capture.label.clone(),
            expires_at: self.clock.monotonic().saturating_add(held_for(limits)),
        };
        Ok(self.submit_capture(tab, session_id, held).await)
    }

    async fn submit_capture(&self, tab: TabId, session_id: &str, held: HeldCapture) -> Reply {
        self.secrets.borrow_mut().take_held_capture(tab);
        let origins = origins_of(&held);
        let tab_id = tab.to_string();
        let submitted = {
            let submission = CaptureSubmission {
                origins: &origins,
                session_id,
                tab_id: &tab_id,
                label: held.label.as_deref(),
                value: &held.value,
            };
            self.vault.capture_secret(&submission).await
        };
        let reply = match submitted {
            Err(CaptureVaultError::LineTooLong) => {
                Reply::because(CaptureStatus::InvalidValue, LINE_TOO_LONG)
            }
            Err(CaptureVaultError::Ambiguous) => Reply::of(CaptureStatus::CaptureUnknown),
            Err(CaptureVaultError::NotConfigured) => {
                return self.hold(tab, held, unreachable_vault(VaultError::NotConfigured));
            }
            Err(CaptureVaultError::Unreachable) => {
                return self.hold(tab, held, unreachable_vault(VaultError::Unreachable));
            }
            Ok(answer) if answer.get("ok") == Some(&Value::Bool(true)) => {
                self.receipt(&answer, &held)
            }
            Ok(answer) => match string_of(&answer, "code").as_deref() {
                Some("origin_mismatch") => Reply::of(CaptureStatus::OriginMismatch),
                Some("denied") => Reply::of(CaptureStatus::Denied),
                Some("forbidden") => match self.vault.capture_check(&origins, session_id).await {
                    Ok(CaptureCheck::Ready(limits)) if limits.available_slots == 0 => {
                        return self.hold(tab, held, Reply::of(CaptureStatus::QuotaReached));
                    }
                    Ok(CaptureCheck::Ready(_) | CaptureCheck::Refused(_)) => {
                        Reply::of(CaptureStatus::Denied)
                    }
                    Err(error) => return self.hold(tab, held, unreachable_vault(error)),
                },
                Some("locked") => {
                    return self.hold(tab, held, Reply::of(CaptureStatus::VaultLocked));
                }
                Some(_) | None => {
                    return self.hold(tab, held, Reply::of(CaptureStatus::VaultUnavailable));
                }
            },
        };
        self.with_blind(tab, reply)
    }

    fn hold(&self, tab: TabId, held: HeldCapture, reply: Reply) -> Reply {
        self.secrets.borrow_mut().hold_capture(tab, held);
        self.with_blind(tab, reply.held())
    }

    fn receipt(&self, answer: &Object, held: &HeldCapture) -> Reply {
        let capture_id = string_of(answer, "capture_id")
            .filter(|id| id.len() > CAPTURE_ID_PREFIX.len() && id.starts_with(CAPTURE_ID_PREFIX));
        let same_origin = string_of(answer, "origin").as_deref() == Some(held.origin.as_str());
        let byte_len = integer_of(answer, "byte_len")
            .and_then(|length| u64::try_from(length).ok())
            .filter(|length| usize::try_from(*length).ok() == Some(held.value.len()));
        let expires_at = integer_of(answer, "expires_at");
        match (capture_id, same_origin, byte_len, expires_at) {
            (Some(capture_id), true, Some(byte_len), Some(expires_at)) => Reply {
                capture_id: Some(capture_id),
                origin: Some(held.origin.clone()),
                byte_len: Some(byte_len),
                expires_at: Some(expires_at),
                source: Some(held.source),
                label: held.label.clone(),
                ..Reply::of(CaptureStatus::Captured)
            },
            (None | Some(_), _, _, _) => Reply::because(CaptureStatus::CaptureUnknown, UNCONFIRMED),
        }
    }

    pub async fn blind_discovery(&self, at: At<'_>, tab: TabId) -> Result<Object, RequestFailure> {
        let discovered = self.blind_candidates(at, tab).await?;
        let mut lines = vec![BLIND_CONTENT.to_owned()];
        if !discovered.candidates.is_empty() {
            lines.push("candidates:".to_owned());
            lines.extend(discovered.candidates.iter().map(Shown::line));
        }
        if let Some(next) = CaptureStatus::Revealed.next(None) {
            lines.push(format!("next: {next}"));
        }
        let mut result = Object::new();
        result.insert("content", text(lines.join("\n")));
        result.insert("truncated", Value::Bool(false));
        result.insert("blind", Value::Bool(true));
        if let Some(origin) = &discovered.origin {
            result.insert("origin", text(origin.as_str()));
        }
        result.insert("candidates", Value::Array(discovered.values()));
        Ok(result)
    }

    pub async fn blind_action(
        &self,
        at: At<'_>,
        tab: TabId,
        act: BlindAct<'_>,
    ) -> Result<Object, RequestFailure> {
        match act {
            BlindAct::Input(input) => self.drive_blind(at, tab, input).await?,
            BlindAct::Dialog(answer) => self.answer_blind(at, tab, answer).await?,
        }
        self.settle_blind(at, tab).await?;
        let mut result = Object::new();
        result.insert("changed", Value::Bool(true));
        result.insert("blind", Value::Bool(true));
        match self.blind_candidates(at, tab).await {
            Ok(discovered) => {
                result.insert(
                    "appeared",
                    Value::Array(discovered.candidates.iter().map(Shown::appeared).collect()),
                );
                result.insert("candidates", Value::Array(discovered.values()));
            }
            Err(RequestFailure::Engine(EngineFailure::DeadlineExpired)) => {
                return Err(EngineFailure::DeadlineExpired.into());
            }
            Err(_) => {}
        }
        Ok(result)
    }

    async fn answer_blind(
        &self,
        at: At<'_>,
        tab: TabId,
        answer: &DialogAnswer,
    ) -> Result<(), RequestFailure> {
        let engine = engine_tab(tab);
        let open = at
            .link
            .with_mirrors(|mirrors| mirrors.open_dialog(&engine).cloned());
        let Some(dialog) = open else {
            return Err(InputRefusal::NoDialog.into());
        };
        let (accept, reply) = match answer {
            DialogAnswer::Accept { text } => (true, text.clone()),
            DialogAnswer::Dismiss => (false, None),
        };
        if reply.is_some() && dialog.kind != DialogKind::Prompt {
            return Err(InputRefusal::PromptOnly.into());
        }
        if let Some(acting) = at.acting {
            acting.mark_started();
        }
        call(
            at.link,
            ops::AnswerDialog {
                tab_id: engine,
                accept,
                text: reply,
            },
            at.deadline().as_ref(),
        )
        .await?;
        Ok(())
    }
}

#[cfg(test)]
#[path = "capture_tests.rs"]
mod tests;
