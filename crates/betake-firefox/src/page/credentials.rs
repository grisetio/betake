use betake_adapter_protocol::types::{
    AdapterError, Cookie, FieldContext, FormRule, PasskeyCredential, SignInChallenge, SignInForm,
};
use betake_adapter_protocol::{ElementTarget, FiniteF64};
use betake_core::credentials::{FieldReading, FrameTruth};

use super::fault::{Fault, Step, detached};
use super::reply::{field, int, is_true, list, number, object, target, text};
use super::target::{TOP_FRAME, Target, scoped};
use super::{Host, Page};
use crate::scripts::{FIELD_CONTEXT_SCRIPT, SIGN_IN_FORM_SCRIPT};
use crate::wire::command::Command;
use crate::wire::json::{Json, Object};

const CONTEXT_FAILURE: &str = "the field could not be read";
const FORM_FAILURE: &str = "the sign-in form could not be read";
const PASSKEY_TTL_MS: u64 = 120_000;

struct FrameState {
    frame: i64,
    parent: Option<i64>,
    url: Option<String>,
    sandboxed: bool,
}

fn sandboxed_ancestry(frames: &[FrameState], frame: i64) -> bool {
    let mut current = frame;
    for _ in 0..=frames.len() {
        let Some(state) = frames.iter().find(|state| state.frame == current) else {
            return true;
        };
        if state.sandboxed {
            return true;
        }
        match state.parent {
            None => return current != TOP_FRAME,
            Some(parent) => current = parent,
        }
    }
    true
}

fn frame_states(found: &Json) -> Vec<FrameState> {
    list(found)
        .unwrap_or_default()
        .iter()
        .filter_map(object)
        .filter_map(|item| {
            Some(FrameState {
                frame: int(field(item, "frame"))?,
                parent: int(field(item, "parent")),
                url: text(field(item, "url")).map(str::to_owned),
                sandboxed: is_true(field(item, "sandboxed")),
            })
        })
        .collect()
}

fn reading(read: &Json) -> Option<FieldReading> {
    FieldReading::of_text(&read.to_text())
}

fn element(frame: i64, value: &Json) -> Option<Option<ElementTarget>> {
    if value.is_null() {
        return Some(None);
    }
    Some(Some(target(value, frame)?.token()?))
}

fn form_of(frame: i64, read: &Json) -> Option<SignInForm> {
    let read = object(read)?;
    let named = field(read, "challenge");
    let challenge = if named.is_null() {
        None
    } else {
        Some(SignInChallenge::from_name(text(named)?)?)
    };
    Some(SignInForm {
        username: element(frame, field(read, "username"))?,
        password: element(frame, field(read, "password"))?,
        totp: element(frame, field(read, "totp"))?,
        submit: element(frame, field(read, "submit"))?,
        challenge,
    })
}

fn has_fields(form: &SignInForm) -> bool {
    form.username.is_some() || form.password.is_some() || form.totp.is_some()
}

fn field_free_rank(top: bool, form: &SignInForm) -> u8 {
    match (&form.challenge, &form.submit) {
        (Some(_), _) => 2,
        (None, Some(_)) if top => 1,
        (None, _) => 0,
    }
}

fn kept_field_free(
    shown: Option<(u8, SignInForm)>,
    top: bool,
    form: SignInForm,
) -> Option<(u8, SignInForm)> {
    let rank = field_free_rank(top, &form);
    match shown {
        Some((held, _)) if held >= rank => shown,
        Some(_) | None if rank > 0 => Some((rank, form)),
        Some(_) | None => shown,
    }
}

fn no_form() -> SignInForm {
    SignInForm {
        username: None,
        password: None,
        totp: None,
        submit: None,
        challenge: None,
    }
}

fn cookie(item: &Object) -> Option<Cookie> {
    let when = field(item, "expires");
    let expires = if when.is_null() {
        None
    } else {
        Some(FiniteF64::new(number(when)?)?)
    };
    Some(Cookie {
        name: text(field(item, "name"))?.to_owned(),
        value: text(field(item, "value"))?.to_owned(),
        domain: text(field(item, "domain"))?.to_owned(),
        path: text(field(item, "path"))?.to_owned(),
        expires,
        secure: field(item, "secure").as_bool()?,
        http_only: field(item, "httpOnly").as_bool()?,
    })
}

pub fn cookies(found: &Json) -> Option<Vec<Cookie>> {
    list(found)?
        .iter()
        .map(|item| object(item).and_then(cookie))
        .collect()
}

pub fn passkey_add(credential: &PasskeyCredential) -> Command {
    Command::PasskeyAdd {
        rp_id: credential.rp_id.clone(),
        credential_id: credential.credential_id.clone(),
        user_handle: credential.user_handle.clone(),
        private_key: credential.private_key.clone(),
        sign_count: credential.sign_count,
        ttl_ms: PASSKEY_TTL_MS,
    }
}

pub fn authenticator(added: &Json) -> Option<String> {
    object(added)
        .and_then(|added| text(field(added, "authenticator")))
        .map(str::to_owned)
}

pub fn passkey_used(found: &Json) -> Option<bool> {
    object(found).and_then(|found| field(found, "used").as_bool())
}

impl<H: Host> Page<'_, H> {
    pub async fn field_context(
        &mut self,
        target: &ElementTarget,
        reveal: bool,
    ) -> Result<FieldContext, AdapterError> {
        let element = scoped(target)
            .ok_or_else(detached)
            .map_err(Fault::into_error)?;
        if reveal {
            self.host.reveal(&element).await?;
        }
        match self.read_context(&element).await {
            Ok(context) => Ok(context),
            Err(fault) => Err(self
                .element_failure(fault, Some(&element), CONTEXT_FAILURE)
                .await
                .into_error()),
        }
    }

    async fn read_context(&mut self, element: &Target) -> Step<FieldContext> {
        let read = self
            .run(
                element.frame(),
                FIELD_CONTEXT_SCRIPT,
                Json::Null,
                Some(element),
            )
            .await?;
        let reading = reading(&read).ok_or(Fault::Malformed)?;
        let frames = frame_states(&self.frames().await?);
        let url = |frame: i64| {
            frames
                .iter()
                .find(|state| state.frame == frame)
                .and_then(|state| state.url.as_deref())
        };
        let frame_sandboxed = sandboxed_ancestry(&frames, element.frame());
        Ok(reading.context(FrameTruth {
            top: url(TOP_FRAME),
            frame: url(element.frame()),
            frame_sandboxed,
        }))
    }

    pub async fn sign_in_form(&mut self, rules: &[FormRule]) -> Result<SignInForm, AdapterError> {
        let rules: Vec<Json> = rules
            .iter()
            .map(|rule| {
                Json::Object(
                    Object::new()
                        .with("purpose", rule.purpose.as_str())
                        .with("selector", &rule.selector),
                )
            })
            .collect();
        let argument = Json::Object(Object::new().with("rules", rules));
        match self.scan_forms(&argument).await {
            Ok(form) => Ok(form),
            Err(fault) => Err(self
                .element_failure(fault, None, FORM_FAILURE)
                .await
                .into_error()),
        }
    }

    async fn scan_forms(&mut self, argument: &Json) -> Step<SignInForm> {
        let frames = frame_states(&self.frames().await?);
        let mut shown = None;
        for state in frames {
            let read = match self
                .run(state.frame, SIGN_IN_FORM_SCRIPT, argument.clone(), None)
                .await
            {
                Ok(read) => read,
                Err(fault) if fault.in_page() && state.frame != TOP_FRAME => continue,
                Err(fault) => return Err(fault),
            };
            let form = form_of(state.frame, &read).ok_or(Fault::Malformed)?;
            if has_fields(&form) {
                return Ok(form);
            }
            shown = kept_field_free(shown, state.frame == TOP_FRAME, form);
        }
        Ok(shown.map_or_else(no_form, |(_, form)| form))
    }
}

#[cfg(test)]
mod tests {
    use betake_adapter_protocol::types::SignInChallenge;

    use super::{
        authenticator, cookies, form_of, frame_states, kept_field_free, passkey_used, reading,
        sandboxed_ancestry,
    };
    use crate::wire::json::Json;

    fn parsed(text: &str) -> Json {
        Json::parse(text).unwrap()
    }

    #[test]
    fn frames_carry_their_sandbox_flag_and_a_missing_flag_is_not_sandboxed() {
        let states = frame_states(&parsed(
            r#"[{"frame":0,"parent":null,"url":"https://a.example/","sandboxed":false},
                {"frame":9,"parent":0,"url":"about:srcdoc","sandboxed":true},
                {"frame":"bad"}]"#,
        ));
        assert_eq!(2, states.len());
        assert!(states[1].sandboxed);
        assert_eq!(Some("about:srcdoc"), states[1].url.as_deref());
    }

    #[test]
    fn a_frame_below_a_sandboxed_or_unknown_frame_counts_as_sandboxed() {
        let states = frame_states(&parsed(
            r#"[{"frame":0,"parent":null,"url":"https://a.example/","sandboxed":false},
                {"frame":1,"parent":0,"url":"https://a.example/box","sandboxed":true},
                {"frame":2,"parent":1,"url":"https://a.example/leaf","sandboxed":false},
                {"frame":3,"parent":0,"url":"https://a.example/plain","sandboxed":false},
                {"frame":4,"parent":7,"url":"https://a.example/lost","sandboxed":false},
                {"frame":5,"parent":null,"url":"https://a.example/root","sandboxed":false}]"#,
        ));
        assert!(!sandboxed_ancestry(&states, 0));
        assert!(!sandboxed_ancestry(&states, 3));
        assert!(sandboxed_ancestry(&states, 2));
        assert!(sandboxed_ancestry(&states, 4));
        assert!(sandboxed_ancestry(&states, 5));
        assert!(sandboxed_ancestry(&states, 9));
    }

    #[test]
    fn a_field_reading_crosses_from_the_wire_json() {
        let read = parsed(
            r#"{"document_origin":"https://a.example","sandboxed":false,"has_form":false,
                "actions":[],"methods":[],"input_type":"password","autocomplete":"",
                "visible":true,"unoccluded":true}"#,
        );
        assert_eq!("password", reading(&read).unwrap().input_type);
        assert!(reading(&parsed("{}")).is_none());
    }

    #[test]
    fn a_form_reading_names_its_elements_in_their_frame() {
        let form = form_of(
            3,
            &parsed(
                r#"{"username":{"$element":"e1","$document":"d1"},"password":null,
                    "totp":null,"submit":null,"challenge":"app_push"}"#,
            ),
        )
        .unwrap();
        assert_eq!(r#"[3, "d1", "e1"]"#, form.username.unwrap().as_str());
        assert_eq!(Some(SignInChallenge::AppPush), form.challenge);
        assert!(form_of(0, &parsed(r#"{"challenge":"sms"}"#)).is_none());
    }

    #[test]
    fn cookies_parse_whole_or_not_at_all_and_replies_name_their_parts() {
        let found = cookies(&parsed(
            r#"[{"name":"sid","value":"v","domain":".a.example","path":"/","expires":17.5,
                 "secure":true,"httpOnly":true}]"#,
        ))
        .unwrap();
        assert_eq!("sid", found[0].name);
        assert_eq!(Some(17.5), found[0].expires.map(|when| when.get()));
        assert!(cookies(&parsed(r#"[{"name":"sid"}]"#)).is_none());
        assert_eq!(
            Some("passkey-1".to_owned()),
            authenticator(&parsed(r#"{"authenticator":"passkey-1"}"#))
        );
        assert_eq!(Some(true), passkey_used(&parsed(r#"{"used":true}"#)));
    }

    #[test]
    fn a_form_without_fields_is_kept_for_its_challenge_or_its_top_frame_submit() {
        let read = |text: &str, frame: i64| form_of(frame, &parsed(text)).unwrap();
        let nothing = read(
            r#"{"username":null,"password":null,"totp":null,"submit":null,"challenge":null}"#,
            0,
        );
        let framed = read(
            r#"{"username":null,"password":null,"totp":null,"submit":{"$element":"4","$document":"d"},"challenge":null}"#,
            1,
        );
        let passkey = read(
            r#"{"username":null,"password":null,"totp":null,"submit":{"$element":"5","$document":"d"},"challenge":null}"#,
            0,
        );
        let push = read(
            r#"{"username":null,"password":null,"totp":null,"submit":null,"challenge":"app_push"}"#,
            2,
        );
        let kept = [(true, nothing), (false, framed)]
            .into_iter()
            .fold(None, |shown, (top, form)| kept_field_free(shown, top, form));
        assert!(kept.is_none());
        let kept = kept_field_free(kept, true, passkey.clone());
        assert_eq!(Some(&passkey), kept.as_ref().map(|(_, form)| form));
        let kept = kept_field_free(kept, false, push.clone());
        assert_eq!(Some(&push), kept.as_ref().map(|(_, form)| form));
        let kept = kept_field_free(kept, true, passkey);
        assert_eq!(Some(&push), kept.as_ref().map(|(_, form)| form));
    }
}
