use std::sync::Arc;
use std::time::Duration;

use betake_adapter_protocol::types::{
    Cookie, FieldContext, SecretFill, SignInChallenge, SignInForm,
};
use betake_adapter_protocol::{ElementTarget, ops};
use betake_core::credentials::{FieldReading, FrameTruth, fill_refusal};
use serde_json::{Value, json};

use crate::backend::Backend;
use crate::input::{self, VisibleInput};
use crate::page::{Ran, Runner};
use crate::reads::{element_failure, scoped};
use crate::refusal::Refusal;
use crate::scripts;
use crate::server::Shared;
use crate::target::{TOP_FRAME, Target};

const CONTEXT_FAILURE: &str = "the field could not be read";
const FORM_FAILURE: &str = "the sign-in form could not be read";
const MALFORMED_CONTEXT: &str = "the field reading was malformed";
const MALFORMED_FORM: &str = "the sign-in form reading was malformed";

async fn read_context<B: Backend>(
    runner: &Runner<'_, B>,
    target: &Target,
) -> Result<FieldContext, Refusal> {
    let read = match runner
        .run(
            target.frame,
            scripts::FIELD_CONTEXT,
            Value::Null,
            Some(target),
        )
        .await
    {
        Ok(read) => read,
        Err(ran) => return Err(element_failure(runner, ran, Some(target), CONTEXT_FAILURE).await),
    };
    let reading = FieldReading::of_json(&read).ok_or(Refusal::InvalidReply(MALFORMED_CONTEXT))?;
    let frame_sandboxed = runner.owner_sandboxed(target.frame).await?;
    Ok(reading.context(FrameTruth {
        top: runner.url(TOP_FRAME),
        frame: runner.url(target.frame),
        frame_sandboxed,
    }))
}

pub(crate) async fn field_context<B: Backend>(
    core: Arc<Shared<B>>,
    call: ops::FieldContext,
) -> Result<FieldContext, Refusal> {
    let target = scoped(&call.target)?;
    let runner = Runner::open(&core, &call.tab_id).await?;
    read_context(&runner, &target).await
}

pub(crate) async fn fill_secret<B: Backend>(
    core: Arc<Shared<B>>,
    call: ops::FillSecret,
    visible: VisibleInput,
) -> Result<SecretFill, Refusal> {
    let target = scoped(&call.target)?;
    {
        let runner = Runner::open(&core, &call.tab_id).await?;
        if let Err(ran) = runner
            .run(
                target.frame,
                scripts::INPUT_REVEAL,
                Value::Null,
                Some(&target),
            )
            .await
        {
            return Err(element_failure(&runner, ran, Some(&target), CONTEXT_FAILURE).await);
        }
        let context = read_context(&runner, &target).await?;
        if let Some(refused) = fill_refusal(&context, &call.origins, call.password) {
            return Ok(refused);
        }
    }
    let fill = ops::Fill {
        tab_id: call.tab_id,
        text: call.text,
        target: call.target,
    };
    match input::fill(core, fill, visible).await {
        Ok(_) => Ok(SecretFill::Filled),
        Err(Refusal::InvalidTarget(_) | Refusal::InvalidTargetDetail(_)) => {
            Ok(SecretFill::Untypable)
        }
        Err(other) => Err(other),
    }
}

fn element(frame: u32, value: Option<&Value>) -> Option<Option<ElementTarget>> {
    match value {
        None | Some(Value::Null) => Some(None),
        Some(marker) => {
            let marker = marker.as_object()?;
            let handle = marker.get("$element")?.as_str()?;
            let document = marker.get("$document")?.as_str()?;
            Some(Some(Target::new(frame, document, handle)?.token()?))
        }
    }
}

pub(crate) fn form_of(frame: u32, read: &Value) -> Option<SignInForm> {
    let read = read.as_object()?;
    let challenge = match read.get("challenge") {
        None | Some(Value::Null) => None,
        Some(named) => Some(SignInChallenge::from_name(named.as_str()?)?),
    };
    Some(SignInForm {
        username: element(frame, read.get("username"))?,
        password: element(frame, read.get("password"))?,
        totp: element(frame, read.get("totp"))?,
        submit: element(frame, read.get("submit"))?,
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

pub(crate) async fn sign_in_form<B: Backend>(
    core: Arc<Shared<B>>,
    call: ops::SignInForm,
) -> Result<SignInForm, Refusal> {
    let runner = Runner::open(&core, &call.tab_id).await?;
    let rules: Vec<Value> = call
        .rules
        .iter()
        .map(|rule| json!({"purpose": rule.purpose.as_str(), "selector": rule.selector}))
        .collect();
    let argument = json!({ "rules": rules });
    let mut shown = None;
    for frame in runner.frame_indices() {
        let read = match runner
            .run(frame, scripts::SIGN_IN_FORM, argument.clone(), None)
            .await
        {
            Ok(read) => read,
            Err(Ran::Refused(refusal)) => return Err(refusal),
            Err(Ran::Stale | Ran::Gone | Ran::Thrown | Ran::Malformed) if frame != TOP_FRAME => {
                continue;
            }
            Err(ran) => return Err(element_failure(&runner, ran, None, FORM_FAILURE).await),
        };
        let form = form_of(frame, &read).ok_or(Refusal::InvalidReply(MALFORMED_FORM))?;
        if has_fields(&form) {
            return Ok(form);
        }
        shown = kept_field_free(shown, frame == TOP_FRAME, form);
    }
    Ok(shown.map(|(_, form)| form).unwrap_or(SignInForm {
        username: None,
        password: None,
        totp: None,
        submit: None,
        challenge: None,
    }))
}

pub(crate) async fn present_passkey<B: Backend>(
    core: Arc<Shared<B>>,
    call: ops::PresentPasskey,
    visible: VisibleInput,
) -> Result<bool, Refusal> {
    let page = core.page(&call.tab_id)?;
    let wait = Duration::from_millis(u64::try_from(call.timeout_ms).unwrap_or(0));
    let shared = Arc::clone(&core);
    core.run_to_end(async move {
        let handle = shared.backend.add_passkey(page, &call.credential).await?;
        let asserted = async {
            if let Some(trigger) = call.trigger.clone() {
                let click = ops::Click {
                    tab_id: call.tab_id.clone(),
                    target: trigger,
                    point: None,
                };
                input::click(Arc::clone(&shared), click, visible).await?;
            }
            Ok::<bool, Refusal>(
                shared
                    .backend
                    .passkey_asserted(page, &handle, call.credential.sign_count, wait)
                    .await?,
            )
        }
        .await;
        let removed = shared.backend.remove_passkey(page, handle).await;
        let asserted = asserted?;
        removed?;
        Ok(asserted)
    })
    .await
    .unwrap_or(Err(Refusal::Stopped))
}

pub(crate) async fn read_cookies<B: Backend>(
    core: Arc<Shared<B>>,
    call: ops::ReadCookies,
) -> Result<Vec<Cookie>, Refusal> {
    Ok(core.backend.cookies(&call.domain).await?)
}

#[cfg(test)]
mod tests {
    use betake_adapter_protocol::types::SignInChallenge;
    use serde_json::json;

    use super::{form_of, kept_field_free};

    #[test]
    fn a_form_reading_names_its_elements_in_their_frame() {
        let form = form_of(
            2,
            &json!({
                "username": {"$element": "7", "$document": "d0c"},
                "password": null,
                "totp": null,
                "submit": {"$element": "9", "$document": "d0c"},
                "challenge": "app_push",
            }),
        )
        .unwrap();
        assert_eq!(
            Some("2:d0c:7"),
            form.username.as_ref().map(|target| target.as_str())
        );
        assert_eq!(None, form.password);
        assert_eq!(Some(SignInChallenge::AppPush), form.challenge);
        assert_eq!(None, form_of(0, &json!({"challenge": "unknown"})));
    }

    #[test]
    fn a_form_without_fields_is_kept_for_its_challenge_or_its_top_frame_submit() {
        let read = |frame: u32, value: serde_json::Value| form_of(frame, &value).unwrap();
        let empty = json!({"username": null, "password": null, "totp": null, "submit": null,
                           "challenge": null});
        let with = |key: &str, value: serde_json::Value| {
            let mut form = empty.clone();
            form[key] = value;
            form
        };
        let button = |handle: &str| json!({"$element": handle, "$document": "d"});
        let nothing = read(0, empty.clone());
        let framed = read(1, with("submit", button("4")));
        let passkey = read(0, with("submit", button("5")));
        let push = read(2, with("challenge", json!("app_push")));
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
