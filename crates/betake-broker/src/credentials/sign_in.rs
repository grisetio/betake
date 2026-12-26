use std::rc::Rc;

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use betake_adapter_protocol::types::{
    FieldContext, FieldOrigins, SecretFillKind, SecretFillStatus,
};
use betake_adapter_protocol::{ElementTarget as EngineTarget, ops};
use betake_core::TabId;
use betake_core::credentials::{FieldRefusal, SecretKind, SignIn, SignInStatus, field_origins};
use betake_core::time::Span;
use betake_protocol::{Integer, JsonString, Object, Value};

use super::Secrets;
use super::vault::{ANSWER_MS, Pending, VaultError};
use crate::broker::Broker;
use crate::convert::{engine_tab, engine_target};
use crate::engine::{EngineFailure, call};
use crate::failure::RequestFailure;
use crate::input::Marked;
use crate::json::text;
use crate::observation::At;
use crate::workspace::TabLoad;

const SHORT_ID: usize = 8;
const LONGEST_NAME: usize = 64;
const LONGEST_FIELD_NAME: usize = 32;
const MOST_FIELDS: usize = 32;
const LONGEST_HOST: usize = 253;
const LONGEST_REVISION: usize = 32;
const ELLIPSIS: char = '\u{2026}';
const NONCE_BYTES: usize = 32;
const PASSWORD_INPUT: &str = "password";
const USERNAME: &str = "username";
const PASSWORD: &str = "password";
const TOTP: &str = "totp";
const CUSTOM_FIELD: &str = "field:";
const FILL_RESERVE_MS: u64 = 20_000;
const DEFAULT_WAIT_TIMEOUT_SECS: u64 = 35;
const MAX_WAIT_TIMEOUT_SECS: u64 = 300;
const TOTP_SCRUB_TTL: Span = Span::from_secs(120);

const PAGE_NOT_HTTPS: &str = "the page is not on an https origin";
const NO_ITEM: &str = "the vault has no item for this origin";
const ITEM_ELSEWHERE: &str = "the vault answered for another item or origin";
const NO_FIELD: &str = "the vault item has no value for that field";
const TOTP_ON_OTHER_ITEM: &str =
    "that item has no authenticator code, but another matching item does";
const NOT_PASSWORD: &str = "a password goes only into a password field";
const HIDDEN: &str = "the field is not visible";
const OCCLUDED: &str = "something covers the field";
const UNTYPABLE: &str = "the field does not take text";
const NOT_APPLIED: &str = "the field did not accept the value";
const ORIGIN_CHANGED: &str = "the field's origins changed before the fill";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum MatchKind {
    Exact,
    Parent,
    Sibling,
}

impl MatchKind {
    fn parse(found: &str) -> Option<Self> {
        match found {
            "exact" => Some(Self::Exact),
            "parent" => Some(Self::Parent),
            "sibling" => Some(Self::Sibling),
            _ => None,
        }
    }

    const fn name(self) -> &'static str {
        match self {
            Self::Exact => "exact",
            Self::Parent => "parent",
            Self::Sibling => "sibling",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Candidate {
    item: String,
    listed: Item,
}

impl Candidate {
    fn shown(&self) -> Value {
        let listed = &self.listed;
        let mut shown = Object::new();
        shown.insert("item", text(self.item.as_str()));
        if let Some(name) = &listed.name {
            shown.insert("name", text(name.as_str()));
        }
        if let Some(kind) = listed.match_kind {
            shown.insert("match_kind", text(kind.name()));
        }
        if let Some(host) = &listed.saved_host {
            shown.insert("saved_host", text(host.as_str()));
        }
        if let Some(fields) = listed.fields.as_ref().filter(|fields| !fields.is_empty()) {
            shown.insert(
                "fields",
                Value::Array(fields.iter().map(|field| text(field.as_str())).collect()),
            );
        }
        if listed.has_passkey {
            shown.insert("has_passkey", Value::Bool(true));
        }
        if listed.requires_approval {
            shown.insert("requires_approval", Value::Bool(true));
        }
        if let Some(revision) = &listed.revision_date {
            shown.insert("revision_date", text(revision.as_str()));
        }
        Value::Object(shown)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Outcome {
    status: SignInStatus,
    request_id: Option<String>,
    candidates: Vec<Candidate>,
    reason: Option<&'static str>,
}

impl Outcome {
    fn of(status: SignInStatus) -> Self {
        Self {
            status,
            request_id: None,
            candidates: Vec::new(),
            reason: None,
        }
    }

    fn because(status: SignInStatus, reason: &'static str) -> Self {
        Self {
            reason: Some(reason),
            ..Self::of(status)
        }
    }

    fn missing(kind: &SecretKind) -> Self {
        match kind {
            SecretKind::Totp => Self::of(SignInStatus::TotpMissing),
            SecretKind::Username | SecretKind::Password | SecretKind::Field(_) => {
                Self::because(SignInStatus::Denied, NO_FIELD)
            }
        }
    }

    fn elsewhere(items: Vec<Item>) -> Self {
        Self {
            candidates: candidates(items),
            reason: Some(TOTP_ON_OTHER_ITEM),
            ..Self::of(SignInStatus::AmbiguousItem)
        }
    }

    pub fn result(&self) -> Object {
        let mut result = Object::new();
        result.insert("status", text(self.status.name()));
        if let Some(request_id) = &self.request_id {
            result.insert("request_id", text(request_id.as_str()));
        }
        if !self.candidates.is_empty() {
            result.insert(
                "candidates",
                Value::Array(self.candidates.iter().map(Candidate::shown).collect()),
            );
        }
        if let Some(reason) = self.reason {
            result.insert("reason", text(reason));
        }
        if let Some(next) = self.status.next(self.request_id.as_deref()) {
            result.insert("next", text(next));
        }
        result
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct Item {
    id: String,
    name: Option<String>,
    fields: Option<Vec<String>>,
    has_passkey: bool,
    requires_approval: bool,
    match_kind: Option<MatchKind>,
    saved_host: Option<String>,
    revision_date: Option<String>,
}

impl Item {
    fn lists(&self, field: &str) -> bool {
        self.fields
            .as_ref()
            .is_some_and(|fields| fields.iter().any(|listed| listed == field))
    }

    fn may_hold(&self, kind: &SecretKind, field: &str) -> bool {
        match &self.fields {
            None => true,
            Some(fields) => {
                listed_field(field).is_some_and(|listed| self.lists(&listed))
                    || (matches!(kind, SecretKind::Field(_)) && fields.len() >= MOST_FIELDS)
            }
        }
    }
}

#[derive(Default)]
struct Values {
    username: Option<String>,
    password: Option<String>,
    totp: Option<String>,
    custom: Vec<(String, String)>,
}

impl Values {
    fn take(&mut self, kind: &SecretKind) -> Option<String> {
        match kind {
            SecretKind::Username => self.username.take(),
            SecretKind::Password => self.password.take(),
            SecretKind::Totp => self.totp.take(),
            SecretKind::Field(name) => {
                let at = self.custom.iter().position(|(known, _)| known == name)?;
                Some(self.custom.swap_remove(at).1)
            }
        }
    }

    fn learn_into(&self, secrets: &mut Secrets, scrub_values: &[String]) {
        let permanent: Vec<&str> = self
            .password
            .iter()
            .map(String::as_str)
            .chain(self.custom.iter().map(|(_, value)| value.as_str()))
            .collect();
        let echoed_only = |value: &str| {
            !permanent.contains(&value)
                && (self.username.as_deref() == Some(value) || self.totp.as_deref() == Some(value))
        };
        secrets.learn(
            permanent.iter().copied().chain(
                scrub_values
                    .iter()
                    .map(String::as_str)
                    .filter(|value| !echoed_only(value)),
            ),
        );
        if let Some(totp) = self
            .totp
            .as_deref()
            .filter(|totp| !permanent.contains(totp))
        {
            secrets.learn_expiring([totp], TOTP_SCRUB_TTL);
        }
    }
}

fn word(object: &Object, key: &str) -> Option<String> {
    match object.get(key) {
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

fn words(object: &Object, key: &str) -> Vec<String> {
    match object.get(key) {
        Some(Value::Array(items)) => items
            .iter()
            .filter_map(|item| match item {
                Value::String(found) => found.to_utf8(),
                Value::Null
                | Value::Bool(_)
                | Value::Integer(_)
                | Value::Float(_)
                | Value::Array(_)
                | Value::Object(_) => None,
            })
            .collect(),
        Some(
            Value::Null
            | Value::Bool(_)
            | Value::Integer(_)
            | Value::Float(_)
            | Value::String(_)
            | Value::Object(_),
        )
        | None => Vec::new(),
    }
}

fn objects(object: &Object, key: &str) -> Vec<Object> {
    match object.get(key) {
        Some(Value::Array(items)) => items
            .iter()
            .filter_map(|item| match item {
                Value::Object(found) => Some(found.clone()),
                Value::Null
                | Value::Bool(_)
                | Value::Integer(_)
                | Value::Float(_)
                | Value::String(_)
                | Value::Array(_) => None,
            })
            .collect(),
        Some(
            Value::Null
            | Value::Bool(_)
            | Value::Integer(_)
            | Value::Float(_)
            | Value::String(_)
            | Value::Object(_),
        )
        | None => Vec::new(),
    }
}

fn flag(object: &Object, key: &str) -> bool {
    object.get(key) == Some(&Value::Bool(true))
}

fn is_bidi_control(character: char) -> bool {
    matches!(
        character,
        '\u{061c}' | '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}'
    )
}

fn one_line(found: &str, longest: usize) -> Option<String> {
    let mut words = String::new();
    for word in found
        .split(|character: char| {
            character.is_whitespace() || character.is_control() || is_bidi_control(character)
        })
        .filter(|word| !word.is_empty())
    {
        if !words.is_empty() {
            words.push(' ');
        }
        words.push_str(word);
    }
    if words.is_empty() {
        return None;
    }
    if words.chars().count() <= longest {
        return Some(words);
    }
    let mut cut: String = words.chars().take(longest - 1).collect();
    cut.truncate(cut.trim_end().len());
    cut.push(ELLIPSIS);
    Some(cut)
}

fn shown_name(name: &str) -> Option<String> {
    one_line(name, LONGEST_NAME)
}

fn listed_field(field: &str) -> Option<String> {
    match field {
        USERNAME | PASSWORD | TOTP => Some(field.to_owned()),
        _ => {
            let name = one_line(field.strip_prefix(CUSTOM_FIELD)?, LONGEST_FIELD_NAME)?;
            Some(format!("{CUSTOM_FIELD}{name}"))
        }
    }
}

fn listed_fields(item: &Object) -> Option<Vec<String>> {
    if !matches!(item.get("fields"), Some(Value::Array(_))) {
        return None;
    }
    let mut fields: Vec<String> = Vec::new();
    for field in words(item, "fields")
        .iter()
        .filter_map(|field| listed_field(field))
    {
        if fields.len() == MOST_FIELDS {
            break;
        }
        if !fields.contains(&field) {
            fields.push(field);
        }
    }
    Some(fields)
}

fn saved_host(host: &str) -> Option<String> {
    let valid = (1..=LONGEST_HOST).contains(&host.len())
        && host.chars().all(|character| {
            character.is_ascii_alphanumeric() || matches!(character, '.' | '-' | ':' | '[' | ']')
        });
    valid.then(|| host.to_ascii_lowercase())
}

fn revision_date(revision: &str) -> Option<String> {
    let bytes = revision.as_bytes();
    let digits = |range: std::ops::Range<usize>| {
        bytes
            .get(range)
            .is_some_and(|found| found.iter().all(u8::is_ascii_digit))
    };
    let valid = revision.len() <= LONGEST_REVISION
        && digits(0..4)
        && bytes.get(4) == Some(&b'-')
        && digits(5..7)
        && bytes.get(7) == Some(&b'-')
        && digits(8..10)
        && bytes.iter().skip(10).all(|byte| {
            byte.is_ascii_digit() || matches!(byte, b'T' | b':' | b'.' | b'-' | b'+' | b'Z')
        });
    valid.then(|| revision.to_owned())
}

fn short_ids(ids: &[String]) -> Vec<String> {
    let longest = ids.iter().map(|id| id.chars().count()).max().unwrap_or(0);
    let cut = |id: &String, length: usize| id.chars().take(length).collect::<String>();
    let length = (SHORT_ID..=longest.max(SHORT_ID))
        .find(|length| {
            let mut seen: Vec<String> = ids.iter().map(|id| cut(id, *length)).collect();
            seen.sort_unstable();
            seen.dedup();
            seen.len() == ids.len()
        })
        .unwrap_or(longest);
    ids.iter().map(|id| cut(id, length)).collect()
}

fn items_in(answer: &Object, key: &str) -> Vec<Item> {
    objects(answer, key)
        .iter()
        .filter_map(|item| {
            Some(Item {
                id: word(item, "item_id").filter(|id| !id.is_empty())?,
                name: word(item, "name").as_deref().and_then(shown_name),
                fields: listed_fields(item),
                has_passkey: flag(item, "has_passkey"),
                requires_approval: flag(item, "requires_approval"),
                match_kind: word(item, "match_kind")
                    .as_deref()
                    .and_then(MatchKind::parse),
                saved_host: word(item, "saved_host").as_deref().and_then(saved_host),
                revision_date: word(item, "revision_date")
                    .as_deref()
                    .and_then(revision_date),
            })
        })
        .collect()
}

fn candidates(items: Vec<Item>) -> Vec<Candidate> {
    let ids: Vec<String> = items.iter().map(|item| item.id.clone()).collect();
    short_ids(&ids)
        .into_iter()
        .zip(items)
        .map(|(item, listed)| Candidate { item, listed })
        .collect()
}

fn choose(mut items: Vec<Item>, wanted: Option<&str>) -> Result<Item, Outcome> {
    if items.is_empty() {
        return Err(Outcome::because(SignInStatus::OriginMismatch, NO_ITEM));
    }
    let picked = match wanted {
        Some(wanted) => {
            let exact = items.iter().position(|item| item.id == wanted);
            let prefixed: Vec<usize> = items
                .iter()
                .enumerate()
                .filter(|(_, item)| !wanted.is_empty() && item.id.starts_with(wanted))
                .map(|(at, _)| at)
                .collect();
            exact.or(match prefixed.as_slice() {
                [only] => Some(*only),
                _ => None,
            })
        }
        None if items.len() == 1 => Some(0),
        None => None,
    };
    match picked {
        Some(at) => Ok(items.swap_remove(at)),
        None => Err(Outcome {
            candidates: candidates(items),
            ..Outcome::of(SignInStatus::AmbiguousItem)
        }),
    }
}

fn refusal(answer: &Object) -> Outcome {
    let listed = items_in(answer, "candidates");
    let code = word(answer, "code");
    let status = match code.as_deref() {
        Some("locked") => SignInStatus::VaultLocked,
        Some("needs_approval") => SignInStatus::NeedsApproval,
        Some("denied" | "forbidden") => SignInStatus::Denied,
        Some("no_totp") if !listed.is_empty() => SignInStatus::AmbiguousItem,
        Some("no_totp") => SignInStatus::TotpMissing,
        Some("origin_mismatch") => SignInStatus::OriginMismatch,
        Some("not_found") if !listed.is_empty() => SignInStatus::AmbiguousItem,
        Some("not_found") => SignInStatus::OriginMismatch,
        Some(_) | None => SignInStatus::VaultUnavailable,
    };
    if status == SignInStatus::AmbiguousItem && code.as_deref() == Some("no_totp") {
        return Outcome::elsewhere(listed);
    }
    Outcome {
        request_id: word(answer, "request_id")
            .filter(|_| status == SignInStatus::NeedsApproval)
            .filter(|id| !id.is_empty()),
        candidates: if status == SignInStatus::AmbiguousItem {
            candidates(listed)
        } else {
            Vec::new()
        },
        ..Outcome::of(status)
    }
}

fn unreachable_vault(error: VaultError) -> Outcome {
    let reason = match error {
        VaultError::NotConfigured => "no vault socket is configured",
        VaultError::Unreachable => "the vault socket did not answer",
        VaultError::TimedOut => "the vault did not answer in time",
        VaultError::TooLong | VaultError::Malformed => "the vault answered malformed",
    };
    Outcome::because(SignInStatus::VaultUnavailable, reason)
}

fn refused_origins(refusal: FieldRefusal) -> Outcome {
    let reason = match refusal {
        FieldRefusal::TopOrigin => PAGE_NOT_HTTPS,
        FieldRefusal::FrameOrigin => "the field's frame is not on the page's own https origin",
        FieldRefusal::Sandboxed => "the field is in a sandboxed or opaque frame",
        FieldRefusal::CrossOriginAction => "the form submits to another origin",
        FieldRefusal::GetSubmission => {
            return Outcome::because(SignInStatus::UnsafeForm, "the form submits with GET");
        }
        FieldRefusal::UnsupportedSubmission => {
            return Outcome::because(
                SignInStatus::UnsafeForm,
                "the form has no supported submission method",
            );
        }
    };
    Outcome::because(SignInStatus::OriginMismatch, reason)
}

fn refused_fill(status: SecretFillStatus) -> Option<Outcome> {
    let (status, reason) = match status {
        SecretFillStatus::Filled => return None,
        SecretFillStatus::OriginChanged => (SignInStatus::OriginMismatch, ORIGIN_CHANGED),
        SecretFillStatus::UnsafeForm => (
            SignInStatus::UnsafeForm,
            "the browser cannot prevent unsafe form submission",
        ),
        SecretFillStatus::NotPassword => (SignInStatus::NotSignIn, NOT_PASSWORD),
        SecretFillStatus::Hidden => (SignInStatus::NotSignIn, HIDDEN),
        SecretFillStatus::Occluded => (SignInStatus::NotSignIn, OCCLUDED),
        SecretFillStatus::Untypable => (SignInStatus::NotSignIn, UNTYPABLE),
        SecretFillStatus::NotApplied => (SignInStatus::NotSignIn, NOT_APPLIED),
    };
    Some(Outcome::because(status, reason))
}

fn refused_before_input(status: SecretFillStatus) -> bool {
    match status {
        SecretFillStatus::OriginChanged
        | SecretFillStatus::UnsafeForm
        | SecretFillStatus::NotPassword
        | SecretFillStatus::Hidden
        | SecretFillStatus::Occluded
        | SecretFillStatus::Untypable => true,
        SecretFillStatus::Filled | SecretFillStatus::NotApplied => false,
    }
}

fn fill_kind(kind: &SecretKind) -> SecretFillKind {
    match kind {
        SecretKind::Password => SecretFillKind::Password,
        SecretKind::Totp => SecretFillKind::Totp,
        SecretKind::Username | SecretKind::Field(_) => SecretFillKind::General,
    }
}

fn nonce() -> Result<String, RequestFailure> {
    let mut bytes = [0_u8; NONCE_BYTES];
    getrandom::fill(&mut bytes).map_err(|_| RequestFailure::from(EngineFailure::Unexpected))?;
    Ok(URL_SAFE_NO_PAD.encode(bytes))
}

fn string(value: &str) -> Value {
    Value::String(JsonString::from(value))
}

struct Signing<'a> {
    at: At<'a>,
    tab: TabId,
    sign_in: &'a SignIn,
    session_id: String,
}

impl Signing<'_> {
    fn purpose(&self, what: &str, origin: &str) -> String {
        self.sign_in
            .purpose
            .clone()
            .filter(|purpose| !purpose.trim().is_empty())
            .unwrap_or_else(|| format!("{what} on {origin}"))
    }
}

impl Broker {
    pub async fn page_fill_secret(
        self: &Rc<Self>,
        at: At<'_>,
        tab: Option<&JsonString>,
        sign_in: &SignIn,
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
        let signing = Signing {
            at,
            tab: shown.id,
            sign_in,
            session_id: self.vault_session_of(at),
        };
        Ok(self.fill_one(&signing).await?.result())
    }

    async fn vault_answer(&self, op: &str, fields: Object) -> Result<Object, Outcome> {
        match self.vault.ask(op, fields).await {
            Ok(answer) if flag(&answer, "ok") => Ok(answer),
            Ok(answer) => Err(refusal(&answer)),
            Err(error) => Err(unreachable_vault(error)),
        }
    }

    fn wait_secs(&self, at: At<'_>) -> Option<u64> {
        let Some(deadline) = at.deadline() else {
            return Some(DEFAULT_WAIT_TIMEOUT_SECS);
        };
        let budget_ms = deadline
            .remaining_ms(self.clock.monotonic())
            .saturating_sub(FILL_RESERVE_MS);
        (budget_ms >= 1_000).then(|| (budget_ms / 1_000).min(MAX_WAIT_TIMEOUT_SECS))
    }

    async fn resolve_once(
        &self,
        at: At<'_>,
        key: &Pending,
        fields: Object,
    ) -> Result<Result<Object, Outcome>, RequestFailure> {
        let mut held = self.vault.held_nonce(key);
        let mut retried_stale_active = false;
        loop {
            let (nonce, was_active) = match held.take() {
                Some(existing) => (existing.value, existing.active),
                None => (nonce()?, false),
            };
            let mut request = fields.clone();
            request.insert("nonce", string(&nonce));
            if !was_active {
                self.vault.hold_pending_nonce(key.clone(), nonce.clone());
            }
            let asked = match self.wait_secs(at) {
                Some(wait) => {
                    request.insert("wait_timeout_secs", Value::Integer(Integer::from(wait)));
                    let timeout = Span::from_millis(wait.saturating_mul(1_000) + ANSWER_MS);
                    self.vault
                        .ask_with_timeout("fill.resolve", request, timeout)
                        .await
                }
                None => self.vault.ask("fill.resolve", request).await,
            };
            match asked {
                Ok(answer) if flag(&answer, "ok") => {
                    self.vault.hold_active_nonce(key.clone(), nonce);
                    return Ok(Ok(answer));
                }
                Ok(answer) => {
                    let raw_code = word(&answer, "code");
                    if was_active && !retried_stale_active && raw_code.as_deref() == Some("denied")
                    {
                        self.vault.release_nonce(key);
                        retried_stale_active = true;
                        continue;
                    }
                    let outcome = refusal(&answer);
                    match outcome.status {
                        SignInStatus::NeedsApproval => {
                            self.vault.hold_pending_nonce(key.clone(), nonce);
                        }
                        SignInStatus::TotpMissing
                        | SignInStatus::VaultLocked
                        | SignInStatus::VaultUnavailable => {}
                        SignInStatus::AmbiguousItem if raw_code.as_deref() == Some("no_totp") => {}
                        SignInStatus::Filled
                        | SignInStatus::Denied
                        | SignInStatus::OriginMismatch
                        | SignInStatus::UnsafeForm
                        | SignInStatus::NotSignIn
                        | SignInStatus::AmbiguousItem => {
                            self.vault.release_nonce(key);
                        }
                    }
                    return Ok(Err(outcome));
                }
                Err(error) => return Ok(Err(unreachable_vault(error))),
            }
        }
    }

    async fn listed_items(
        &self,
        signing: &Signing<'_>,
        origins: &FieldOrigins,
        field: Option<&str>,
    ) -> Result<Vec<Item>, Outcome> {
        let mut fields = Object::new();
        fields.insert("origin", string(&origins.top_origin));
        fields.insert("frame_origin", string(&origins.frame_origin));
        fields.insert("session_id", string(&signing.session_id));
        if let Some(field) = field {
            fields.insert("fields", Value::Array(vec![string(field)]));
        }
        let answer = self.vault_answer("origin.list", fields).await?;
        Ok(items_in(&answer, "items"))
    }

    async fn vault_item(
        &self,
        signing: &Signing<'_>,
        origins: &FieldOrigins,
        kind: &SecretKind,
    ) -> Result<Item, Outcome> {
        if let Some(wanted) = signing.sign_in.item.as_deref() {
            let items = self.listed_items(signing, origins, None).await?;
            return choose(items, Some(wanted));
        }
        let field = kind.vault_field();
        let holding: Vec<Item> = self
            .listed_items(signing, origins, Some(&field))
            .await?
            .into_iter()
            .filter(|item| item.may_hold(kind, &field))
            .collect();
        if !holding.is_empty() {
            return choose(holding, None);
        }
        if self.listed_items(signing, origins, None).await?.is_empty() {
            Err(Outcome::because(SignInStatus::OriginMismatch, NO_ITEM))
        } else {
            Err(Outcome::missing(kind))
        }
    }

    async fn totp_elsewhere(
        &self,
        signing: &Signing<'_>,
        origins: &FieldOrigins,
        item: &Item,
    ) -> Outcome {
        let others: Vec<Item> = self
            .listed_items(signing, origins, Some(TOTP))
            .await
            .unwrap_or_default()
            .into_iter()
            .filter(|other| other.id != item.id && other.lists(TOTP))
            .collect();
        if others.is_empty() {
            Outcome::of(SignInStatus::TotpMissing)
        } else {
            Outcome::elsewhere(others)
        }
    }

    async fn resolve_values(
        &self,
        signing: &Signing<'_>,
        item: &Item,
        origins: &FieldOrigins,
        field: &str,
        purpose: &str,
    ) -> Result<Result<Values, Outcome>, RequestFailure> {
        let mut fields = Object::new();
        fields.insert("origin", string(&origins.top_origin));
        fields.insert("frame_origin", string(&origins.frame_origin));
        fields.insert("form_action_origin", string(&origins.form_action_origin));
        fields.insert("item_id", string(&item.id));
        fields.insert("fields", Value::Array(vec![string(field)]));
        fields.insert("purpose", string(purpose));
        fields.insert("session_id", string(&signing.session_id));
        fields.insert("tab_id", string(&signing.tab.to_string()));
        let key = Pending {
            session: signing.at.session,
            vault_session: signing.session_id.clone(),
            origin: origins.top_origin.clone(),
            item: item.id.clone(),
        };
        let answer = match self.resolve_once(signing.at, &key, fields).await? {
            Ok(answer) => answer,
            Err(outcome) => return Ok(Err(outcome)),
        };
        let values = match answer.get("values") {
            Some(Value::Object(values)) => values.clone(),
            Some(
                Value::Null
                | Value::Bool(_)
                | Value::Integer(_)
                | Value::Float(_)
                | Value::String(_)
                | Value::Array(_),
            )
            | None => Object::new(),
        };
        let custom: Vec<(String, String)> = match values.get("custom") {
            Some(Value::Object(custom)) => custom
                .iter()
                .filter_map(|(name, value)| match value {
                    Value::String(found) => Some((name.to_utf8()?, found.to_utf8()?)),
                    Value::Null
                    | Value::Bool(_)
                    | Value::Integer(_)
                    | Value::Float(_)
                    | Value::Array(_)
                    | Value::Object(_) => None,
                })
                .collect(),
            Some(
                Value::Null
                | Value::Bool(_)
                | Value::Integer(_)
                | Value::Float(_)
                | Value::String(_)
                | Value::Array(_),
            )
            | None => Vec::new(),
        };
        let resolved = Values {
            username: word(&values, USERNAME),
            password: word(&values, PASSWORD),
            totp: word(&values, TOTP),
            custom,
        };
        resolved.learn_into(
            &mut self.secrets.borrow_mut(),
            &words(&answer, "scrub_values"),
        );
        let same_item = word(&answer, "item_id").is_none_or(|id| id == item.id);
        let same_origin = word(&answer, "origin").is_none_or(|origin| origin == origins.top_origin);
        if !same_item || !same_origin {
            self.vault.release_nonce(&key);
            return Ok(Err(Outcome::because(
                SignInStatus::OriginMismatch,
                ITEM_ELSEWHERE,
            )));
        }
        Ok(Ok(resolved))
    }

    async fn field_context(
        &self,
        signing: &Signing<'_>,
        target: &EngineTarget,
    ) -> Result<FieldContext, RequestFailure> {
        Ok(call(
            signing.at.link,
            ops::FieldContext {
                tab_id: engine_tab(signing.tab),
                target: target.clone(),
            },
            signing.at.deadline().as_ref(),
        )
        .await?)
    }

    async fn put_secret(
        &self,
        signing: &Signing<'_>,
        target: &EngineTarget,
        secret: String,
        origins: &FieldOrigins,
        kind: SecretFillKind,
    ) -> Result<SecretFillStatus, RequestFailure> {
        let was_filled = {
            let mut secrets = self.secrets.borrow_mut();
            let was_filled = secrets.is_filled(signing.tab, target.as_str());
            secrets.filled(signing.tab, target);
            was_filled
        };
        let result = self
            .send_input(
                signing.at.session,
                signing.at.link,
                signing.tab,
                ops::FillSecret {
                    tab_id: engine_tab(signing.tab),
                    target: target.clone(),
                    text: secret,
                    origins: origins.clone(),
                    kind,
                },
                Marked::Visible,
            )
            .await?;
        let mut secrets = self.secrets.borrow_mut();
        for filled in &result.filled_targets {
            secrets.filled(signing.tab, filled);
        }
        if !was_filled && result.filled_targets.is_empty() && refused_before_input(result.status) {
            secrets.unfilled(signing.tab, target);
        }
        Ok(result.status)
    }

    async fn fill_one(&self, signing: &Signing<'_>) -> Result<Outcome, RequestFailure> {
        let kind = &signing.sign_in.secret;
        let target = self
            .run_scoped_ref(
                signing.at,
                signing.tab,
                &signing.sign_in.reference,
                |target| async move {
                    engine_target(&target).ok_or_else(|| EngineFailure::Unexpected.into())
                },
            )
            .await?;
        let context = self.field_context(signing, &target).await?;
        let origins = match field_origins(&context, self.vault_settings.policy) {
            Ok(origins) => origins,
            Err(refused) => return Ok(refused_origins(refused)),
        };
        if kind.is_password() && context.input_type != PASSWORD_INPUT {
            return Ok(Outcome::because(SignInStatus::NotSignIn, NOT_PASSWORD));
        }
        let item = match self.vault_item(signing, &origins, kind).await {
            Ok(item) => item,
            Err(outcome) => return Ok(outcome),
        };
        let field = kind.vault_field();
        let purpose = signing.purpose(&format!("fill {field}"), &origins.top_origin);
        let mut values = match self
            .resolve_values(signing, &item, &origins, &field, &purpose)
            .await?
        {
            Ok(values) => values,
            Err(outcome) if outcome.status == SignInStatus::TotpMissing => {
                return Ok(self.totp_elsewhere(signing, &origins, &item).await);
            }
            Err(outcome) => return Ok(outcome),
        };
        let Some(secret) = values.take(kind) else {
            return Ok(match kind {
                SecretKind::Totp => self.totp_elsewhere(signing, &origins, &item).await,
                SecretKind::Username | SecretKind::Password | SecretKind::Field(_) => {
                    Outcome::missing(kind)
                }
            });
        };
        let filled = self
            .put_secret(signing, &target, secret, &origins, fill_kind(kind))
            .await?;
        Ok(refused_fill(filled).unwrap_or_else(|| Outcome::of(SignInStatus::Filled)))
    }
}

#[cfg(test)]
mod tests {
    use betake_core::credentials::{SecretKind, SignInStatus};
    use betake_protocol::{JsonString, Object, Value, decode_payload};

    use super::{
        Item, MatchKind, Outcome, TOTP_ON_OTHER_ITEM, choose, items_in, refusal, short_ids,
        shown_name,
    };

    fn item(id: &str, name: Option<&str>) -> Item {
        Item {
            id: id.to_owned(),
            name: name.map(str::to_owned),
            ..Item::default()
        }
    }

    fn shown(outcome: &Outcome) -> String {
        String::from_utf8(crate::json::compact(&outcome.result()).expect("json")).expect("utf8")
    }

    #[test]
    fn short_ids_are_the_shortest_unique_prefixes_of_at_least_eight() {
        let ids = vec![
            "3f2a91c0-1111".to_owned(),
            "3f2a91c0-2222".to_owned(),
            "9b".to_owned(),
        ];
        assert_eq!(
            vec![
                "3f2a91c0-1".to_owned(),
                "3f2a91c0-2".to_owned(),
                "9b".to_owned()
            ],
            short_ids(&ids)
        );
        assert_eq!(
            vec!["abcdefgh".to_owned()],
            short_ids(&["abcdefghijkl".to_owned()])
        );
    }

    #[test]
    fn an_item_is_picked_by_id_or_unique_prefix_and_otherwise_listed_with_its_name() {
        assert_eq!(
            Ok(item("only", None)),
            choose(vec![item("only", None)], None)
        );
        let two = || {
            vec![
                item("aaaaaaaa-1", Some("dash.cloudflare.com")),
                item("bbbbbbbb-2", None),
            ]
        };
        assert_eq!(Ok(item("bbbbbbbb-2", None)), choose(two(), Some("bbbb")));
        assert_eq!(
            Ok(item("aaaaaaaa-1", Some("dash.cloudflare.com"))),
            choose(two(), Some("aaaaaaaa-1"))
        );
        let ambiguous = choose(two(), None).expect_err("ambiguous");
        assert_eq!(
            r#"{"status":"ambiguous_item","candidates":[{"item":"aaaaaaaa","name":"dash.cloudflare.com"},{"item":"bbbbbbbb"}],"next":"run this command again with --item and one of the candidates"}"#,
            shown(&ambiguous)
        );
        let unknown = choose(two(), Some("zz")).expect_err("unknown");
        assert_eq!(SignInStatus::AmbiguousItem, unknown.status);
        let shared = choose(
            vec![item("cccc-1", None), item("cccc-2", None)],
            Some("cccc"),
        )
        .expect_err("shared prefix");
        assert_eq!(SignInStatus::AmbiguousItem, shared.status);
        assert_eq!(
            SignInStatus::OriginMismatch,
            choose(Vec::new(), None).expect_err("none").status
        );
    }

    #[test]
    fn a_name_is_one_line_of_words_cut_to_sixty_four_characters() {
        assert_eq!(
            Some("latch: betake.cloudflare".to_owned()),
            shown_name("  latch:\n\tbetake.cloudflare \r\n")
        );
        assert_eq!(
            Some("Bank evil".to_owned()),
            shown_name("Bank\u{202e}\u{0007}evil")
        );
        assert_eq!(None, shown_name(" \n\u{200f} "));
        let long = "é".repeat(80);
        let cut = shown_name(&long).expect("name");
        assert_eq!(64, cut.chars().count());
        assert!(cut.ends_with('\u{2026}'));
        assert_eq!(
            Some(format!("{}\u{2026}", "a".repeat(62))),
            shown_name(&format!("{} bcd", "a".repeat(62)))
        );
        assert_eq!(Some("x".repeat(64)), shown_name(&"x".repeat(64)));
    }

    #[test]
    fn vault_items_keep_their_ids_and_shown_names_and_drop_items_without_an_id() {
        let answer = decode_payload(
            br#"{"ok":true,"items":[{"item_id":"bw-1","name":"Bank\nof Secrets","fields":["username"],"has_passkey":true},{"item_id":"bw-2","name":7},{"name":"no id"}]}"#,
        )
        .expect("answer");
        assert_eq!(
            vec![
                Item {
                    fields: Some(vec!["username".to_owned()]),
                    has_passkey: true,
                    ..item("bw-1", Some("Bank of Secrets"))
                },
                item("bw-2", None)
            ],
            items_in(&answer, "items")
        );
    }

    #[test]
    fn item_metadata_is_kept_when_well_formed_and_dropped_when_not() {
        let answer = decode_payload(
            br#"{"ok":true,"items":[
                {"item_id":"bw-1","fields":["username","password","totp","password",
                  "field:pin\u202e\ncode","field:","field: \n","notes",7,"field:a"],
                 "has_passkey":true,"requires_approval":true,"match_kind":"parent",
                 "saved_host":"Login.Bank.test:8443","source":"static",
                 "revision_date":"2026-11-02T14:30:00.123+01:00"},
                {"item_id":"bw-2","fields":"password","has_passkey":"yes",
                 "requires_approval":1,"match_kind":"Exact","saved_host":"bank test",
                 "revision_date":"2026-1-02"},
                {"item_id":"bw-3","fields":[],"match_kind":"sibling","saved_host":"",
                 "revision_date":"2026-11-02 14:30"},
                {"item_id":"bw-4","match_kind":"domain","saved_host":"[::1]",
                 "revision_date":"2026-11-02T14:30:00.000000000000000000Z"}]}"#,
        )
        .expect("answer");
        let items = items_in(&answer, "items");
        assert_eq!(
            Item {
                id: "bw-1".to_owned(),
                name: None,
                fields: Some(
                    ["username", "password", "totp", "field:pin code", "field:a"]
                        .map(str::to_owned)
                        .to_vec()
                ),
                has_passkey: true,
                requires_approval: true,
                match_kind: Some(MatchKind::Parent),
                saved_host: Some("login.bank.test:8443".to_owned()),
                revision_date: Some("2026-11-02T14:30:00.123+01:00".to_owned()),
            },
            items[0]
        );
        assert_eq!(item("bw-2", None), items[1]);
        assert_eq!(
            Item {
                fields: Some(Vec::new()),
                match_kind: Some(MatchKind::Sibling),
                ..item("bw-3", None)
            },
            items[2]
        );
        assert_eq!(
            Item {
                saved_host: Some("[::1]".to_owned()),
                ..item("bw-4", None)
            },
            items[3]
        );
    }

    #[test]
    fn field_lists_are_cut_to_thirty_two_names_of_thirty_two_characters() {
        let many: Vec<String> = (0..40).map(|at| format!("\"field:f{at}\"")).collect();
        let long = format!("\"field:{}\"", "n".repeat(40));
        let answer = decode_payload(
            format!(
                r#"{{"items":[{{"item_id":"a","fields":[{}]}},{{"item_id":"b","fields":[{long}]}}]}}"#,
                many.join(",")
            )
            .as_bytes(),
        )
        .expect("answer");
        let items = items_in(&answer, "items");
        let fields = items[0].fields.clone().expect("fields");
        assert_eq!(32, fields.len());
        assert_eq!(Some(&"field:f31".to_owned()), fields.last());
        assert_eq!(
            Some(vec![format!("field:{}\u{2026}", "n".repeat(31))]),
            items[1].fields
        );
    }

    #[test]
    fn an_item_may_hold_a_field_it_lists_or_any_field_when_its_list_is_unknown_or_full() {
        let long = format!("field:{}", "n".repeat(40));
        let listing = |fields: &[&str]| Item {
            fields: Some(fields.iter().map(|field| (*field).to_owned()).collect()),
            ..item("bw-1", None)
        };
        let answer = decode_payload(
            format!(r#"{{"items":[{{"item_id":"bw-1","fields":["password","{long}"]}}]}}"#)
                .as_bytes(),
        )
        .expect("answer");
        let decoded = items_in(&answer, "items").remove(0);
        let custom = |name: &str| SecretKind::Field(name.to_owned());
        assert!(decoded.may_hold(&custom(&"n".repeat(40)), &long));
        assert!(decoded.may_hold(&SecretKind::Password, "password"));
        assert!(!decoded.may_hold(&SecretKind::Totp, "totp"));
        assert!(item("bw-2", None).may_hold(&SecretKind::Totp, "totp"));
        let full: Vec<String> = (0..32).map(|at| format!("field:f{at}")).collect();
        let full = listing(&full.iter().map(String::as_str).collect::<Vec<_>>());
        assert!(full.may_hold(&custom("pin"), "field:pin"));
        assert!(!full.may_hold(&SecretKind::Totp, "totp"));
    }

    #[test]
    fn a_candidate_shows_only_metadata_that_tells_items_apart() {
        let listed = Item {
            fields: Some(vec!["password".to_owned(), "totp".to_owned()]),
            has_passkey: true,
            requires_approval: false,
            match_kind: Some(MatchKind::Exact),
            saved_host: Some("bank.test".to_owned()),
            revision_date: Some("2026-11-02T14:30:00Z".to_owned()),
            ..item("aaaaaaaa-1", Some("Personal"))
        };
        let bare = Item {
            fields: Some(Vec::new()),
            ..item("bbbbbbbb-2", None)
        };
        let ambiguous = choose(vec![listed, bare], None).expect_err("ambiguous");
        assert_eq!(
            r#"{"status":"ambiguous_item","candidates":[{"item":"aaaaaaaa","name":"Personal","match_kind":"exact","saved_host":"bank.test","fields":["password","totp"],"has_passkey":true,"revision_date":"2026-11-02T14:30:00Z"},{"item":"bbbbbbbb"}],"next":"run this command again with --item and one of the candidates"}"#,
            shown(&ambiguous)
        );
    }

    #[test]
    fn no_totp_with_candidates_points_at_the_items_that_hold_a_code() {
        let answer = decode_payload(
            br#"{"ok":false,"code":"no_totp","candidates":[{"item_id":"bw-22222222-bbbb","name":"Work","fields":["password","totp"]}]}"#,
        )
        .expect("answer");
        let outcome = refusal(&answer);
        assert_eq!(SignInStatus::AmbiguousItem, outcome.status);
        assert_eq!(Some(TOTP_ON_OTHER_ITEM), outcome.reason);
        assert_eq!(
            r#"{"status":"ambiguous_item","candidates":[{"item":"bw-22222","name":"Work","fields":["password","totp"]}],"reason":"that item has no authenticator code, but another matching item does","next":"run this command again with --item and one of the candidates"}"#,
            shown(&outcome)
        );
        let bare =
            decode_payload(br#"{"ok":false,"code":"no_totp","candidates":[]}"#).expect("answer");
        assert_eq!(SignInStatus::TotpMissing, refusal(&bare).status);
        assert_eq!(None, refusal(&bare).reason);
    }

    #[test]
    fn a_vault_refusal_maps_to_one_status_and_keeps_only_candidate_names() {
        let answer = |text: &[u8]| decode_payload(text).expect("answer");
        let approval = refusal(&answer(
            br#"{"ok":false,"code":"needs_approval","request_id":"r_7","message":"approve Bank of Secrets"}"#,
        ));
        assert_eq!(SignInStatus::NeedsApproval, approval.status);
        assert_eq!(Some("r_7".to_owned()), approval.request_id);
        assert!(!shown(&approval).contains("Bank"));
        assert!(shown(&approval).contains("latch wait r_7"));
        let candidates = refusal(&answer(
            br#"{"ok":false,"code":"not_found","message":"pick Mail or Work","candidates":[{"item_id":"aaaaaaaaaa","name":"Mail"},{"item_id":"bbbbbbbbbb","name":"Work"}]}"#,
        ));
        assert_eq!(
            r#"{"status":"ambiguous_item","candidates":[{"item":"aaaaaaaa","name":"Mail"},{"item":"bbbbbbbb","name":"Work"}],"next":"run this command again with --item and one of the candidates"}"#,
            shown(&candidates)
        );
        let codes = [
            ("locked", SignInStatus::VaultLocked),
            ("denied", SignInStatus::Denied),
            ("forbidden", SignInStatus::Denied),
            ("no_totp", SignInStatus::TotpMissing),
            ("origin_mismatch", SignInStatus::OriginMismatch),
            ("not_found", SignInStatus::OriginMismatch),
            ("broker_error", SignInStatus::VaultUnavailable),
            ("surprise", SignInStatus::VaultUnavailable),
        ];
        for (code, status) in codes {
            let mut refused = Object::new();
            refused.insert("ok", Value::Bool(false));
            refused.insert("code", Value::String(JsonString::from(code)));
            assert_eq!(status, refusal(&refused).status, "{code}");
        }
    }
}
