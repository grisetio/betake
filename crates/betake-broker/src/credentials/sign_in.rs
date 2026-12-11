use std::rc::Rc;

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use betake_adapter_protocol::types::{FieldContext, FieldOrigins, SecretFill};
use betake_adapter_protocol::{ElementTarget as EngineTarget, ops};
use betake_core::TabId;
use betake_core::credentials::{FieldRefusal, SecretKind, SignIn, SignInStatus, field_origins};
use betake_protocol::{JsonString, Object, Value};

use super::vault::{Pending, VaultError};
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
const ELLIPSIS: char = '\u{2026}';
const NONCE_BYTES: usize = 32;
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

#[derive(Debug, Clone, PartialEq, Eq)]
struct Candidate {
    item: String,
    name: Option<String>,
}

impl Candidate {
    fn shown(&self) -> Value {
        let mut shown = Object::new();
        shown.insert("item", text(self.item.as_str()));
        if let Some(name) = &self.name {
            shown.insert("name", text(name.as_str()));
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

#[derive(Debug, Clone, PartialEq, Eq)]
struct Item {
    id: String,
    name: Option<String>,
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

fn is_bidi_control(character: char) -> bool {
    matches!(
        character,
        '\u{061c}' | '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}'
    )
}

fn shown_name(name: &str) -> Option<String> {
    let mut words = String::new();
    for word in name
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
    if words.chars().count() <= LONGEST_NAME {
        return Some(words);
    }
    let mut cut: String = words.chars().take(LONGEST_NAME - 1).collect();
    cut.truncate(cut.trim_end().len());
    cut.push(ELLIPSIS);
    Some(cut)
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
            })
        })
        .collect()
}

fn candidates(items: Vec<Item>) -> Vec<Candidate> {
    let ids: Vec<String> = items.iter().map(|item| item.id.clone()).collect();
    short_ids(&ids)
        .into_iter()
        .zip(items)
        .map(|(item, found)| Candidate {
            item,
            name: found.name,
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
        None => Err(Outcome {
            candidates: candidates(items),
            ..Outcome::of(SignInStatus::AmbiguousItem)
        }),
    }
}

fn refusal(answer: &Object) -> Outcome {
    let listed = items_in(answer, "candidates");
    let status = match word(answer, "code").as_deref() {
        Some("locked") => SignInStatus::VaultLocked,
        Some("needs_approval") => SignInStatus::NeedsApproval,
        Some("denied" | "forbidden") => SignInStatus::Denied,
        Some("no_totp") => SignInStatus::TotpMissing,
        Some("origin_mismatch") => SignInStatus::OriginMismatch,
        Some("not_found") if !listed.is_empty() => SignInStatus::AmbiguousItem,
        Some("not_found") => SignInStatus::OriginMismatch,
        Some(_) | None => SignInStatus::VaultUnavailable,
    };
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
            session_id: self.vault_session(at.session),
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

    async fn resolve_once(
        &self,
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
            match self.vault.ask("resolve_fill", request).await {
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
                        SignInStatus::TotpMissing => {
                            if was_active {
                                self.vault.hold_active_nonce(key.clone(), nonce);
                            } else {
                                self.vault.hold_pending_nonce(key.clone(), nonce);
                            }
                        }
                        SignInStatus::VaultLocked | SignInStatus::VaultUnavailable => {}
                        SignInStatus::Filled
                        | SignInStatus::Denied
                        | SignInStatus::OriginMismatch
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
        choose(items_in(&answer, "items"), signing.sign_in.item.as_deref())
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
            origin: origins.top_origin.clone(),
            item: item.id.clone(),
        };
        let answer = match self.resolve_once(&key, fields).await? {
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
        let item = match self.vault_item(signing, &origins).await {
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
}

#[cfg(test)]
mod tests {
    use betake_core::credentials::SignInStatus;
    use betake_protocol::{JsonString, Object, Value, decode_payload};

    use super::{Item, Outcome, choose, items_in, refusal, short_ids, shown_name};

    fn item(id: &str, name: Option<&str>) -> Item {
        Item {
            id: id.to_owned(),
            name: name.map(str::to_owned),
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
            vec![item("bw-1", Some("Bank of Secrets")), item("bw-2", None)],
            items_in(&answer, "items")
        );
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
