use std::rc::Rc;

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use betake_adapter_protocol::types::{
    FieldContext, FieldOrigins, PasskeyCredential, SecretFill, SignInChallenge, SignInForm,
};
use betake_adapter_protocol::{ElementTarget as EngineTarget, ops};
use betake_core::credentials::{
    FieldRefusal, SecretKind, SignIn, SignInGoal, SignInStatus, WebOrigin, field_origins,
};
use betake_core::{Capability, Span, TabId};
use betake_protocol::{JsonString, Object, Value};

use super::forms::{read_forms, rules_in};
use super::vault::{Pending, Resolution, VaultError};
use crate::broker::Broker;
use crate::convert::{engine_tab, engine_target};
use crate::engine::{EngineFailure, call};
use crate::failure::RequestFailure;
use crate::input::Marked;
use crate::json::text;
use crate::observation::At;
use crate::workspace::TabLoad;

const SHORT_ID: usize = 8;
const POLL_MS: u64 = 500;
const PASSKEY_WAIT_MS: i64 = 10_000;
const NONCE_BYTES: usize = 32;
const ENTER: &str = "Enter";
const PASSWORD_INPUT: &str = "password";
const USERNAME: &str = "username";
const PASSWORD: &str = "password";
const TOTP: &str = "totp";

const PAGE_NOT_HTTPS: &str = "the page is not on an https origin";
const NO_ITEM: &str = "the vault has no item for this origin";
const ITEM_ELSEWHERE: &str = "the vault answered for another item or origin";
const NO_FIELD: &str = "the vault item has no value for that field";
const NOT_PASSWORD: &str = "a password goes only into a password field";
const HIDDEN: &str = "the field is not visible";
const OCCLUDED: &str = "something covers the field";
const UNTYPABLE: &str = "the field does not take text";
const ORIGIN_CHANGED: &str = "the field's origins changed before the fill";
const NO_FIELDS: &str = "the page shows no sign-in field and no passkey sign-in";
const NO_PASSKEY: &str = "the page did not ask for the passkey";
const MOVED_AWAY: &str = "the sign-in moved to another origin";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Outcome {
    status: SignInStatus,
    request_id: Option<String>,
    candidates: Vec<String>,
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

    pub fn result(&self) -> Object {
        let mut result = Object::new();
        result.insert("status", text(self.status.name()));
        if let Some(request_id) = &self.request_id {
            result.insert("request_id", text(request_id.as_str()));
        }
        if !self.candidates.is_empty() {
            result.insert(
                "candidates",
                Value::Array(
                    self.candidates
                        .iter()
                        .map(|candidate| text(candidate.as_str()))
                        .collect(),
                ),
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

#[derive(Debug, Clone, PartialEq, Eq)]
struct Item {
    id: String,
    fields: Vec<String>,
    has_passkey: bool,
}

impl Item {
    fn has(&self, field: &str) -> bool {
        self.fields.iter().any(|known| known == field)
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

fn items_of(answer: &Object) -> Vec<Item> {
    objects(answer, "items")
        .iter()
        .filter_map(|item| {
            Some(Item {
                id: word(item, "item_id").filter(|id| !id.is_empty())?,
                fields: words(item, "fields"),
                has_passkey: flag(item, "has_passkey"),
            })
        })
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
        None => {
            let ids: Vec<String> = items.iter().map(|item| item.id.clone()).collect();
            Err(Outcome {
                candidates: short_ids(&ids),
                ..Outcome::of(SignInStatus::AmbiguousItem)
            })
        }
    }
}

fn refusal(answer: &Object) -> Outcome {
    let candidates: Vec<String> = objects(answer, "candidates")
        .iter()
        .filter_map(|candidate| word(candidate, "item_id"))
        .collect();
    let status = match word(answer, "code").as_deref() {
        Some("locked") => SignInStatus::VaultLocked,
        Some("needs_approval") => SignInStatus::NeedsApproval,
        Some("denied" | "forbidden") => SignInStatus::Denied,
        Some("no_totp") => SignInStatus::TotpMissing,
        Some("origin_mismatch") => SignInStatus::OriginMismatch,
        Some("not_found") if !candidates.is_empty() => SignInStatus::AmbiguousItem,
        Some("not_found") => SignInStatus::OriginMismatch,
        Some(_) | None => SignInStatus::VaultUnavailable,
    };
    Outcome {
        request_id: word(answer, "request_id")
            .filter(|_| status == SignInStatus::NeedsApproval)
            .filter(|id| !id.is_empty()),
        candidates: if status == SignInStatus::AmbiguousItem {
            short_ids(&candidates)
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
        FieldRefusal::GetSubmission => "the form submits with GET",
    };
    Outcome::because(SignInStatus::OriginMismatch, reason)
}

fn refused_fill(fill: SecretFill) -> Option<Outcome> {
    let (status, reason) = match fill {
        SecretFill::Filled => return None,
        SecretFill::OriginChanged => (SignInStatus::OriginMismatch, ORIGIN_CHANGED),
        SecretFill::NotPassword => (SignInStatus::NotSignIn, NOT_PASSWORD),
        SecretFill::Hidden => (SignInStatus::NotSignIn, HIDDEN),
        SecretFill::Occluded => (SignInStatus::NotSignIn, OCCLUDED),
        SecretFill::Untypable => (SignInStatus::NotSignIn, UNTYPABLE),
    };
    Some(Outcome::because(status, reason))
}

fn nonce() -> Result<String, RequestFailure> {
    let mut bytes = [0_u8; NONCE_BYTES];
    getrandom::fill(&mut bytes).map_err(|_| RequestFailure::from(EngineFailure::Unexpected))?;
    Ok(URL_SAFE_NO_PAD.encode(bytes))
}

fn string(value: &str) -> Value {
    Value::String(JsonString::from(value))
}

fn strings(values: &[&str]) -> Value {
    Value::Array(values.iter().map(|value| string(value)).collect())
}

fn has_fields(form: &SignInForm) -> bool {
    form.username.is_some() || form.password.is_some() || form.totp.is_some()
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
    pub async fn page_sign_in(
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
            session_id: at.session.to_string(),
        };
        let outcome = match &sign_in.goal {
            SignInGoal::Login => self.log_in(&signing).await?,
            SignInGoal::Fill { reference, secret } => {
                self.fill_one(&signing, reference, secret).await?
            }
        };
        Ok(outcome.result())
    }

    async fn vault_answer(&self, op: &str, fields: Object) -> Result<Object, Outcome> {
        match self.vault.ask(op, fields).await {
            Ok(answer) if flag(&answer, "ok") => Ok(answer),
            Ok(answer) => Err(refusal(&answer)),
            Err(error) => Err(unreachable_vault(error)),
        }
    }

    async fn resolve_once(
        &self,
        op: &str,
        key: Pending,
        mut fields: Object,
    ) -> Result<Result<Object, Outcome>, RequestFailure> {
        let nonce = match self.vault.pending_nonce(&key) {
            Some(pending) => pending,
            None => nonce()?,
        };
        fields.insert("nonce", string(&nonce));
        let answer = self.vault_answer(op, fields).await;
        let status = answer.as_ref().err().map(|outcome| outcome.status);
        if status == Some(SignInStatus::NeedsApproval) {
            self.vault.hold_nonce(key, nonce);
        } else if !matches!(
            status,
            Some(SignInStatus::VaultLocked | SignInStatus::VaultUnavailable)
        ) {
            self.vault.release_nonce(&key);
        }
        Ok(answer)
    }

    async fn vault_item(
        &self,
        signing: &Signing<'_>,
        origins: &FieldOrigins,
    ) -> Result<Item, Outcome> {
        let mut fields = Object::new();
        fields.insert("origin", string(&origins.top_origin));
        fields.insert("frame_origin", string(&origins.frame_origin));
        fields.insert("session_id", string(&signing.session_id));
        let answer = self.vault_answer("list_for_origin", fields).await?;
        choose(items_of(&answer), signing.sign_in.item.as_deref())
    }

    async fn resolve_values(
        &self,
        signing: &Signing<'_>,
        item: &Item,
        origins: &FieldOrigins,
        wanted: &[&str],
        purpose: &str,
    ) -> Result<Result<Values, Outcome>, RequestFailure> {
        let mut fields = Object::new();
        fields.insert("origin", string(&origins.top_origin));
        fields.insert("frame_origin", string(&origins.frame_origin));
        fields.insert("form_action_origin", string(&origins.form_action_origin));
        fields.insert("item_id", string(&item.id));
        fields.insert("fields", strings(wanted));
        fields.insert("purpose", string(purpose));
        fields.insert("session_id", string(&signing.session_id));
        fields.insert("tab_id", string(&signing.tab.to_string()));
        let key = Pending {
            session: signing.session_id.clone(),
            origin: origins.top_origin.clone(),
            item: item.id.clone(),
            resolution: Resolution::Fill,
        };
        let answer = match self.resolve_once("resolve_fill", key, fields).await? {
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
        {
            let mut secrets = self.secrets.borrow_mut();
            let scrub_values = words(&answer, "scrub_values");
            secrets.learn(scrub_values.iter().map(String::as_str));
            secrets.learn(
                [&resolved.username, &resolved.password, &resolved.totp]
                    .into_iter()
                    .flatten()
                    .map(String::as_str),
            );
            secrets.learn(resolved.custom.iter().map(|(_, value)| value.as_str()));
        }
        let same_item = word(&answer, "item_id").is_none_or(|id| id == item.id);
        let same_origin = word(&answer, "origin").is_none_or(|origin| origin == origins.top_origin);
        if !same_item || !same_origin {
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

    async fn sign_in_form(
        &self,
        signing: &Signing<'_>,
        origin: &str,
    ) -> Result<SignInForm, RequestFailure> {
        let rules = rules_in(&read_forms(self.vault_settings.forms.as_deref()), origin);
        Ok(call(
            signing.at.link,
            ops::SignInForm {
                tab_id: engine_tab(signing.tab),
                rules,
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
        password: bool,
    ) -> Result<SecretFill, RequestFailure> {
        let filled = self
            .send_input(
                signing.at.session,
                signing.at.link,
                signing.tab,
                ops::FillSecret {
                    tab_id: engine_tab(signing.tab),
                    target: target.clone(),
                    text: secret,
                    origins: origins.clone(),
                    password,
                },
                Marked::Visible,
            )
            .await?;
        if filled == SecretFill::Filled {
            self.secrets.borrow_mut().filled(signing.tab, target);
        }
        Ok(filled)
    }

    async fn clear_filled(&self, signing: &Signing<'_>) {
        let filled = self.secrets.borrow().filled_in(signing.tab);
        for target in filled {
            let cleared = self
                .send_input(
                    signing.at.session,
                    signing.at.link,
                    signing.tab,
                    ops::Fill {
                        tab_id: engine_tab(signing.tab),
                        text: String::new(),
                        target: target.clone(),
                    },
                    Marked::Visible,
                )
                .await;
            if cleared.is_ok() {
                self.secrets.borrow_mut().unfill(signing.tab, &target);
            }
        }
    }

    async fn submit_sign_in(
        &self,
        signing: &Signing<'_>,
        form: &SignInForm,
        last: &EngineTarget,
    ) -> Result<(), RequestFailure> {
        match &form.submit {
            Some(button) => {
                self.send_input(
                    signing.at.session,
                    signing.at.link,
                    signing.tab,
                    ops::Click {
                        tab_id: engine_tab(signing.tab),
                        target: button.clone(),
                        point: None,
                    },
                    Marked::Visible,
                )
                .await?;
            }
            None => {
                self.send_input(
                    signing.at.session,
                    signing.at.link,
                    signing.tab,
                    ops::Press {
                        tab_id: engine_tab(signing.tab),
                        key: ENTER.to_owned(),
                        target: Some(last.clone()),
                    },
                    Marked::Visible,
                )
                .await?;
            }
        }
        Ok(())
    }

    async fn checked_origins(
        &self,
        signing: &Signing<'_>,
        target: &EngineTarget,
    ) -> Result<Result<FieldOrigins, Outcome>, RequestFailure> {
        let context = self.field_context(signing, target).await?;
        Ok(field_origins(&context, self.vault_settings.policy).map_err(refused_origins))
    }

    async fn fill_one(
        &self,
        signing: &Signing<'_>,
        reference: &JsonString,
        kind: &SecretKind,
    ) -> Result<Outcome, RequestFailure> {
        let target = self
            .run_scoped_ref(signing.at, signing.tab, reference, |target| async move {
                engine_target(&target).ok_or_else(|| EngineFailure::Unexpected.into())
            })
            .await?;
        let context = self.field_context(signing, &target).await?;
        let origins = match field_origins(&context, self.vault_settings.policy) {
            Ok(origins) => origins,
            Err(refused) => return Ok(refused_origins(refused)),
        };
        if kind.is_password() && context.input_type != PASSWORD_INPUT {
            return Ok(Outcome::because(SignInStatus::NotSignIn, NOT_PASSWORD));
        }
        let item = match self.vault_item(signing, &origins).await {
            Ok(item) => item,
            Err(outcome) => return Ok(outcome),
        };
        let field = kind.vault_field();
        let purpose = signing.purpose(&format!("fill {field}"), &origins.top_origin);
        let mut values = match self
            .resolve_values(signing, &item, &origins, &[field.as_str()], &purpose)
            .await?
        {
            Ok(values) => values,
            Err(outcome) => return Ok(outcome),
        };
        let Some(secret) = values.take(kind) else {
            return Ok(match kind {
                SecretKind::Totp => Outcome::of(SignInStatus::TotpMissing),
                SecretKind::Username | SecretKind::Password | SecretKind::Field(_) => {
                    Outcome::because(SignInStatus::Denied, NO_FIELD)
                }
            });
        };
        let filled = self
            .put_secret(signing, &target, secret, &origins, kind.is_password())
            .await?;
        Ok(refused_fill(filled).unwrap_or_else(|| Outcome::of(SignInStatus::Filled)))
    }

    async fn log_in(&self, signing: &Signing<'_>) -> Result<Outcome, RequestFailure> {
        let url = call(
            signing.at.link,
            ops::GetUrl {
                tab_id: engine_tab(signing.tab),
            },
            signing.at.deadline().as_ref(),
        )
        .await?;
        let Some(page) = self.vault_settings.policy.admitted(&url) else {
            return Ok(Outcome::because(
                SignInStatus::OriginMismatch,
                PAGE_NOT_HTTPS,
            ));
        };
        let origin = page.to_string();
        let form = self.sign_in_form(signing, &origin).await?;
        let anchor = form
            .password
            .as_ref()
            .or(form.username.as_ref())
            .or(form.totp.as_ref())
            .cloned();
        let Some(anchor) = anchor else {
            return self.log_in_without_fields(signing, &page, &form).await;
        };
        let origins = match self.checked_origins(signing, &anchor).await? {
            Ok(origins) => origins,
            Err(outcome) => return Ok(outcome),
        };
        let item = match self.vault_item(signing, &origins).await {
            Ok(item) => item,
            Err(outcome) => return Ok(outcome),
        };
        let mut wanted: Vec<&str> = Vec::new();
        if form.username.is_some() && item.has(USERNAME) {
            wanted.push(USERNAME);
        }
        if item.has(PASSWORD) {
            wanted.push(PASSWORD);
        }
        let code_shown = form.totp.is_some() && form.password.is_none();
        if code_shown && form.challenge == Some(SignInChallenge::DeliveredCode) {
            return Ok(Outcome::of(SignInStatus::DeliveredCode));
        }
        if form.totp.is_some() && item.has(TOTP) {
            wanted.push(TOTP);
        }
        if wanted.is_empty() {
            return Ok(if form.totp.is_some() {
                Outcome::of(SignInStatus::TotpMissing)
            } else {
                Outcome::because(SignInStatus::NotSignIn, NO_FIELD)
            });
        }
        let purpose = signing.purpose("sign in", &origins.top_origin);
        let values = match self
            .resolve_values(signing, &item, &origins, &wanted, &purpose)
            .await?
        {
            Ok(values) => values,
            Err(outcome) => return Ok(outcome),
        };
        let signed = self
            .fill_and_submit(signing, &form, &item, &origins, &origin, values)
            .await;
        if signed.is_err() {
            self.clear_filled(signing).await;
        }
        signed
    }

    async fn fill_and_submit(
        &self,
        signing: &Signing<'_>,
        form: &SignInForm,
        item: &Item,
        origins: &FieldOrigins,
        origin: &str,
        mut values: Values,
    ) -> Result<Outcome, RequestFailure> {
        let mut last = None;
        let slots = [
            (&form.username, SecretKind::Username),
            (&form.password, SecretKind::Password),
            (&form.totp, SecretKind::Totp),
        ];
        for (slot, kind) in slots {
            let Some(target) = slot else {
                continue;
            };
            let Some(secret) = values.take(&kind) else {
                continue;
            };
            let filled = self
                .put_secret(signing, target, secret, origins, kind.is_password())
                .await?;
            if let Some(refused) = refused_fill(filled) {
                self.clear_filled(signing).await;
                return Ok(refused);
            }
            last = Some(target.clone());
        }
        let Some(last) = last else {
            return Ok(Outcome::because(SignInStatus::NotSignIn, NO_FIELD));
        };
        self.submit_sign_in(signing, form, &last).await?;
        self.await_sign_in(signing, item, origins, origin, values)
            .await
    }

    async fn log_in_without_fields(
        &self,
        signing: &Signing<'_>,
        page: &WebOrigin,
        form: &SignInForm,
    ) -> Result<Outcome, RequestFailure> {
        match form.challenge {
            Some(SignInChallenge::AppPush) => return Ok(Outcome::of(SignInStatus::AppPush)),
            Some(SignInChallenge::DeliveredCode) => {
                return Ok(Outcome::of(SignInStatus::DeliveredCode));
            }
            Some(SignInChallenge::Totp) | None => {}
        }
        if !signing
            .at
            .link
            .capabilities()
            .contains(Capability::Passkeys)
        {
            return Ok(Outcome::because(SignInStatus::NotSignIn, NO_FIELDS));
        }
        let origin = page.to_string();
        let origins = FieldOrigins {
            top_origin: origin.clone(),
            frame_origin: origin.clone(),
            form_action_origin: origin.clone(),
        };
        let item = match self.vault_item(signing, &origins).await {
            Ok(item) => item,
            Err(outcome) => return Ok(outcome),
        };
        if !item.has_passkey {
            return Ok(Outcome::because(SignInStatus::NotSignIn, NO_FIELDS));
        }
        let mut fields = Object::new();
        fields.insert("origin", string(&origin));
        fields.insert("rp_id", string(page.host()));
        fields.insert("item_id", string(&item.id));
        fields.insert("purpose", string(&signing.purpose("sign in", &origin)));
        fields.insert("session_id", string(&signing.session_id));
        let key = Pending {
            session: signing.session_id.clone(),
            origin: origin.clone(),
            item: item.id.clone(),
            resolution: Resolution::Passkey,
        };
        let answer = match self.resolve_once("resolve_passkey", key, fields).await? {
            Ok(answer) => answer,
            Err(outcome) => return Ok(outcome),
        };
        let credential = (|| {
            Some(PasskeyCredential {
                rp_id: word(&answer, "rp_id")?,
                credential_id: word(&answer, "credential_id_b64url")?,
                user_handle: word(&answer, "user_handle_b64url")?,
                private_key: word(&answer, "private_key_pkcs8_b64url")?,
                sign_count: match answer.get("sign_count") {
                    Some(Value::Integer(count)) => count.as_i64()?,
                    Some(
                        Value::Null
                        | Value::Bool(_)
                        | Value::Float(_)
                        | Value::String(_)
                        | Value::Array(_)
                        | Value::Object(_),
                    )
                    | None => 0,
                },
            })
        })();
        let Some(credential) = credential else {
            return Ok(unreachable_vault(VaultError::Malformed));
        };
        self.secrets.borrow_mut().learn([
            credential.private_key.as_str(),
            credential.user_handle.as_str(),
        ]);
        let rp_matches = credential.rp_id == page.host()
            || page
                .host()
                .strip_suffix(credential.rp_id.as_str())
                .is_some_and(|prefix| prefix.ends_with('.'));
        if !rp_matches {
            return Ok(Outcome::because(
                SignInStatus::OriginMismatch,
                ITEM_ELSEWHERE,
            ));
        }
        let asserted = self
            .send_input(
                signing.at.session,
                signing.at.link,
                signing.tab,
                ops::PresentPasskey {
                    tab_id: engine_tab(signing.tab),
                    credential,
                    trigger: form.submit.clone(),
                    timeout_ms: PASSKEY_WAIT_MS,
                },
                Marked::Visible,
            )
            .await?;
        Ok(if asserted {
            Outcome::of(SignInStatus::SignedIn)
        } else {
            Outcome::because(SignInStatus::NotSignIn, NO_PASSKEY)
        })
    }

    async fn pause(&self) {
        let until = self
            .clock
            .monotonic()
            .saturating_add(Span::from_millis(POLL_MS));
        self.clock.sleep_until(until).await;
    }

    async fn await_sign_in(
        &self,
        signing: &Signing<'_>,
        item: &Item,
        origins: &FieldOrigins,
        origin: &str,
        mut held: Values,
    ) -> Result<Outcome, RequestFailure> {
        let wait = Span::from_millis(self.vault_settings.autosubmit_ms);
        let mut give_up = self.clock.monotonic().saturating_add(wait);
        loop {
            self.pause().await;
            let url = call(
                signing.at.link,
                ops::GetUrl {
                    tab_id: engine_tab(signing.tab),
                },
                signing.at.deadline().as_ref(),
            )
            .await?;
            let here = self.vault_settings.policy.admitted(&url);
            if here.as_ref().map(ToString::to_string).as_deref() != Some(origin) {
                self.clear_filled(signing).await;
                return Ok(if here.is_some() || WebOrigin::of_url(&url).is_some() {
                    Outcome::of(SignInStatus::SignedIn)
                } else {
                    Outcome::because(SignInStatus::OriginMismatch, MOVED_AWAY)
                });
            }
            let form = self.sign_in_form(signing, origin).await?;
            if !has_fields(&form) {
                return Ok(match form.challenge {
                    Some(SignInChallenge::AppPush) => Outcome::of(SignInStatus::AppPush),
                    Some(SignInChallenge::DeliveredCode) => {
                        Outcome::of(SignInStatus::DeliveredCode)
                    }
                    Some(SignInChallenge::Totp) => Outcome::of(SignInStatus::TotpMissing),
                    None => Outcome::of(SignInStatus::SignedIn),
                });
            }
            let fresh = |slot: &Option<EngineTarget>| {
                slot.clone().filter(|target| {
                    !self
                        .secrets
                        .borrow()
                        .is_filled(signing.tab, target.as_str())
                })
            };
            if let Some(password) = fresh(&form.password) {
                let Some(secret) = held.password.take() else {
                    self.clear_filled(signing).await;
                    return Ok(Outcome::of(SignInStatus::AutosubmitFailed));
                };
                let checked = match self.checked_origins(signing, &password).await? {
                    Ok(checked) if checked.top_origin == origins.top_origin => checked,
                    Ok(_) => {
                        self.clear_filled(signing).await;
                        return Ok(Outcome::because(SignInStatus::OriginMismatch, MOVED_AWAY));
                    }
                    Err(outcome) => {
                        self.clear_filled(signing).await;
                        return Ok(outcome);
                    }
                };
                let filled = self
                    .put_secret(signing, &password, secret, &checked, true)
                    .await?;
                if let Some(refused) = refused_fill(filled) {
                    self.clear_filled(signing).await;
                    return Ok(refused);
                }
                self.submit_sign_in(signing, &form, &password).await?;
                give_up = self.clock.monotonic().saturating_add(wait);
                continue;
            }
            if form.password.is_none()
                && let Some(code) = fresh(&form.totp)
            {
                if form.challenge == Some(SignInChallenge::DeliveredCode) {
                    self.clear_filled(signing).await;
                    return Ok(Outcome::of(SignInStatus::DeliveredCode));
                }
                if !item.has(TOTP) {
                    self.clear_filled(signing).await;
                    return Ok(Outcome::of(SignInStatus::TotpMissing));
                }
                let checked = match self.checked_origins(signing, &code).await? {
                    Ok(checked) if checked.top_origin == origins.top_origin => checked,
                    Ok(_) => {
                        self.clear_filled(signing).await;
                        return Ok(Outcome::because(SignInStatus::OriginMismatch, MOVED_AWAY));
                    }
                    Err(outcome) => {
                        self.clear_filled(signing).await;
                        return Ok(outcome);
                    }
                };
                let secret = match held.totp.take() {
                    Some(secret) => secret,
                    None => {
                        let purpose = signing.purpose("sign in", &checked.top_origin);
                        let mut fresh_values = match self
                            .resolve_values(signing, item, &checked, &[TOTP], &purpose)
                            .await?
                        {
                            Ok(values) => values,
                            Err(outcome) => {
                                self.clear_filled(signing).await;
                                return Ok(outcome);
                            }
                        };
                        let Some(secret) = fresh_values.totp.take() else {
                            self.clear_filled(signing).await;
                            return Ok(Outcome::of(SignInStatus::TotpMissing));
                        };
                        secret
                    }
                };
                let filled = self
                    .put_secret(signing, &code, secret, &checked, false)
                    .await?;
                if let Some(refused) = refused_fill(filled) {
                    self.clear_filled(signing).await;
                    return Ok(refused);
                }
                self.submit_sign_in(signing, &form, &code).await?;
                give_up = self.clock.monotonic().saturating_add(wait);
                continue;
            }
            if self.clock.monotonic() >= give_up {
                self.clear_filled(signing).await;
                return Ok(Outcome::of(SignInStatus::AutosubmitFailed));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use betake_core::credentials::SignInStatus;
    use betake_protocol::{JsonString, Object, Value, decode_payload};

    use super::{Item, Outcome, choose, items_of, refusal, short_ids};

    fn item(id: &str) -> Item {
        Item {
            id: id.to_owned(),
            fields: vec!["username".to_owned(), "password".to_owned()],
            has_passkey: false,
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
    fn an_item_is_picked_by_id_or_unique_prefix_and_otherwise_listed_by_id_only() {
        assert_eq!(Ok(item("only")), choose(vec![item("only")], None));
        let two = || vec![item("aaaaaaaa-1"), item("bbbbbbbb-2")];
        assert_eq!(Ok(item("bbbbbbbb-2")), choose(two(), Some("bbbb")));
        let ambiguous = choose(two(), None).expect_err("ambiguous");
        assert_eq!(SignInStatus::AmbiguousItem, ambiguous.status);
        assert_eq!(
            vec!["aaaaaaaa".to_owned(), "bbbbbbbb".to_owned()],
            ambiguous.candidates
        );
        let unknown = choose(two(), Some("zz")).expect_err("unknown");
        assert_eq!(SignInStatus::AmbiguousItem, unknown.status);
        assert_eq!(
            SignInStatus::OriginMismatch,
            choose(Vec::new(), None).expect_err("none").status
        );
    }

    #[test]
    fn vault_items_keep_ids_fields_and_passkeys_but_never_names() {
        let answer = decode_payload(
            br#"{"ok":true,"items":[{"item_id":"bw-1","name":"Bank of Secrets","fields":["username"],"has_passkey":true},{"name":"no id"}]}"#,
        )
        .expect("answer");
        let items = items_of(&answer);
        assert_eq!(1, items.len());
        assert!(items[0].has_passkey);
        assert!(items[0].has("username"));
        assert!(!format!("{items:?}").contains("Bank"));
    }

    #[test]
    fn a_vault_refusal_maps_to_one_status_and_drops_names_and_messages() {
        let answer = |text: &[u8]| decode_payload(text).expect("answer");
        let approval = refusal(&answer(
            br#"{"ok":false,"code":"needs_approval","request_id":"r_7","message":"approve Bank of Secrets"}"#,
        ));
        assert_eq!(SignInStatus::NeedsApproval, approval.status);
        assert_eq!(Some("r_7".to_owned()), approval.request_id);
        assert!(!shown(&approval).contains("Bank"));
        assert!(shown(&approval).contains("latch wait r_7"));
        let candidates = refusal(&answer(
            br#"{"ok":false,"code":"not_found","candidates":[{"item_id":"aaaaaaaaaa","name":"Mail"},{"item_id":"bbbbbbbbbb","name":"Work"}]}"#,
        ));
        assert_eq!(SignInStatus::AmbiguousItem, candidates.status);
        assert!(!shown(&candidates).contains("Mail"));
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
