use betake_adapter_protocol::types::{AdapterError, Cookie, FieldContext, SecretFillKind};
use betake_adapter_protocol::{ElementTarget, FiniteF64};
use betake_core::credentials::{FieldReading, FrameTruth};

use super::fault::{Fault, Step, detached};
use super::reply::{field, int, is_true, list, number, object, target, text};
use super::target::{TOP_FRAME, Target, markers, scoped};
use super::{Host, Page};
use crate::scripts::{FIELD_CONTEXT_SCRIPT, OTP_BOX_SCRIPT, OTP_GROUP_SCRIPT, SECRET_MATCH_SCRIPT};
use crate::wire::json::{Json, Object};

const CONTEXT_FAILURE: &str = "the field could not be read";

pub struct OtpBox {
    pub focused: bool,
    pub occupied: bool,
}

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

impl<H: Host> Page<'_, H> {
    pub async fn otp_box(&mut self, target: &Target) -> Result<Option<OtpBox>, AdapterError> {
        let read = self
            .run(target.frame(), OTP_BOX_SCRIPT, Json::Null, Some(target))
            .await;
        let fields = match read {
            Ok(Json::Object(ref fields)) => fields,
            Ok(Json::Null) | Err(Fault::Stale | Fault::Gone) => return Ok(None),
            Ok(_) => return Err(Fault::Malformed.into_error()),
            Err(fault) => return Err(fault.into_error()),
        };
        let flag = |name| {
            field(fields, name)
                .as_bool()
                .ok_or_else(|| Fault::Malformed.into_error())
        };
        Ok(Some(OtpBox {
            focused: flag("focused")?,
            occupied: flag("occupied")?,
        }))
    }

    pub async fn otp_group(
        &mut self,
        first: &ElementTarget,
        length: usize,
    ) -> Result<Vec<ElementTarget>, AdapterError> {
        let element = scoped(first).ok_or_else(|| detached().into_error())?;
        let frame = element.frame();
        let found = match self
            .run(
                frame,
                OTP_GROUP_SCRIPT,
                Json::from(length as u64),
                Some(&element),
            )
            .await
        {
            Ok(found) => found,
            Err(fault) => {
                return Err(self
                    .element_failure(fault, Some(&element), CONTEXT_FAILURE)
                    .await
                    .into_error());
            }
        };
        let malformed = || Fault::Malformed.into_error();
        let fields = list(&found).ok_or_else(malformed)?;
        if fields.is_empty() {
            return Ok(Vec::new());
        }
        if fields.len() != length || target(&fields[0], frame).as_ref() != Some(&element) {
            return Err(malformed());
        }
        let mut tokens = vec![first.clone()];
        for field in &fields[1..] {
            let token = target(field, frame)
                .filter(|field| field.document() == element.document())
                .and_then(|field| field.token())
                .ok_or_else(malformed)?;
            if tokens.contains(&token) {
                return Err(malformed());
            }
            tokens.push(token);
        }
        Ok(tokens)
    }

    pub async fn secret_matches(
        &mut self,
        fields: &[ElementTarget],
        expected: &str,
        kind: SecretFillKind,
        complete: bool,
    ) -> Result<bool, AdapterError> {
        let targets = fields
            .iter()
            .map(scoped)
            .collect::<Option<Vec<_>>>()
            .ok_or_else(|| detached().into_error())?;
        let first = targets
            .first()
            .ok_or_else(|| Fault::Malformed.into_error())?;
        let totp = kind == SecretFillKind::Totp;
        let arg = Object::new()
            .with("fields", markers(&targets))
            .with("expected", expected)
            .with("totp", totp)
            .with("complete", complete);
        match self
            .run(first.frame(), SECRET_MATCH_SCRIPT, arg.into(), None)
            .await
        {
            Ok(Json::Bool(matches)) => Ok(matches),
            Ok(Json::Null) | Err(Fault::Stale | Fault::Gone) => Ok(complete && totp),
            Ok(_) => Err(Fault::Malformed.into_error()),
            Err(fault) => Err(fault.into_error()),
        }
    }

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
}

#[cfg(test)]
mod tests {
    use super::{cookies, frame_states, reading, sandboxed_ancestry};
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
    fn cookies_parse_whole_or_not_at_all_and_replies_name_their_parts() {
        let found = cookies(&parsed(
            r#"[{"name":"sid","value":"v","domain":".a.example","path":"/","expires":17.5,
                 "secure":true,"httpOnly":true}]"#,
        ))
        .unwrap();
        assert_eq!("sid", found[0].name);
        assert_eq!(Some(17.5), found[0].expires.map(|when| when.get()));
        assert!(cookies(&parsed(r#"[{"name":"sid"}]"#)).is_none());
    }
}
