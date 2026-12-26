use betake_adapter_protocol::types::{
    CaptureOrigins, CaptureSecretStatus, FieldContext, FieldOrigins, FormMethod, SecretFillKind,
    SecretFillStatus,
};
use serde_json::{Map, Value};

use super::origin::{OriginPolicy, WebOrigin};

const PASSWORD_INPUT: &str = "password";
const OPAQUE_ORIGIN: &str = "null";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FieldReading {
    pub document_origin: String,
    pub sandboxed: bool,
    pub has_form: bool,
    pub actions: Vec<String>,
    pub methods: Vec<FormMethod>,
    pub input_type: String,
    pub autocomplete: String,
    pub visible: bool,
    pub unoccluded: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FrameTruth<'a> {
    pub top: Option<&'a str>,
    pub frame: Option<&'a str>,
    pub frame_sandboxed: bool,
}

fn texts(read: &Map<String, Value>, key: &str) -> Option<Vec<String>> {
    read.get(key)?
        .as_array()?
        .iter()
        .map(|item| item.as_str().map(str::to_owned))
        .collect()
}

fn origin_text(url: &str) -> Option<String> {
    WebOrigin::of_url(url).map(|origin| origin.to_string())
}

impl FieldReading {
    pub fn of_json(read: &Value) -> Option<Self> {
        let read = read.as_object()?;
        let flag = |key: &str| read.get(key).and_then(Value::as_bool);
        let word = |key: &str| read.get(key).and_then(Value::as_str).map(str::to_owned);
        Some(Self {
            document_origin: word("document_origin")?,
            sandboxed: flag("sandboxed")?,
            has_form: flag("has_form")?,
            actions: texts(read, "actions")?,
            methods: read
                .get("methods")?
                .as_array()?
                .iter()
                .map(|method| FormMethod::from_name(method.as_str()?))
                .collect::<Option<_>>()?,
            input_type: word("input_type")?,
            autocomplete: word("autocomplete")?,
            visible: flag("visible")?,
            unoccluded: flag("unoccluded")?,
        })
    }

    pub fn of_text(read: &str) -> Option<Self> {
        Self::of_json(&serde_json::from_str(read).ok()?)
    }

    pub fn context(self, truth: FrameTruth<'_>) -> FieldContext {
        let top_origin = truth.top.and_then(origin_text);
        let frame_origin = truth.frame.and_then(origin_text);
        let agrees = frame_origin.as_deref() == Some(self.document_origin.as_str());
        let action = self.has_form.then(|| {
            let origins: Vec<String> = self
                .actions
                .iter()
                .map(|action| origin_text(action).unwrap_or_else(|| OPAQUE_ORIGIN.to_owned()))
                .collect();
            origins
                .iter()
                .find(|origin| Some(origin.as_str()) != frame_origin.as_deref())
                .or_else(|| origins.first())
                .cloned()
                .unwrap_or_else(|| OPAQUE_ORIGIN.to_owned())
        });
        let method = if self.has_form {
            [
                FormMethod::Get,
                FormMethod::Dialog,
                FormMethod::DefaultGet,
                FormMethod::Post,
            ]
            .into_iter()
            .find(|method| self.methods.contains(method))
        } else {
            None
        };
        FieldContext {
            sandboxed: self.sandboxed || truth.frame_sandboxed || !agrees,
            form_action_origin: action,
            form_method: method,
            top_origin,
            frame_origin,
            input_type: self.input_type,
            autocomplete: self.autocomplete,
            visible: self.visible,
            unoccluded: self.unoccluded,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum FieldRefusal {
    #[error("the page's origin is opaque, not https, or not allowed")]
    TopOrigin,
    #[error("the field's frame is not on the page's own https origin")]
    FrameOrigin,
    #[error("the field is in a sandboxed frame")]
    Sandboxed,
    #[error("the field's form submits to another origin")]
    CrossOriginAction,
    #[error("the field's form submits with GET")]
    GetSubmission,
    #[error("the form has no supported submission method")]
    UnsupportedSubmission,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Submission {
    Allow,
    BlockNative,
}

fn submission(context: &FieldContext) -> Result<Submission, FieldRefusal> {
    match (context.form_action_origin.is_some(), context.form_method) {
        (false, None) | (true, Some(FormMethod::Post)) => Ok(Submission::Allow),
        (true, Some(FormMethod::DefaultGet)) => Ok(Submission::BlockNative),
        (_, Some(FormMethod::Get)) => Err(FieldRefusal::GetSubmission),
        (_, Some(FormMethod::Dialog))
        | (false, Some(FormMethod::Post | FormMethod::DefaultGet))
        | (true, None) => Err(FieldRefusal::UnsupportedSubmission),
    }
}

pub fn field_origins(
    context: &FieldContext,
    policy: OriginPolicy,
) -> Result<FieldOrigins, FieldRefusal> {
    let admitted = |origin: &Option<String>| origin.as_deref().and_then(|url| policy.admitted(url));
    let top = admitted(&context.top_origin).ok_or(FieldRefusal::TopOrigin)?;
    let frame = admitted(&context.frame_origin)
        .filter(|frame| *frame == top)
        .ok_or(FieldRefusal::FrameOrigin)?;
    if context.sandboxed {
        return Err(FieldRefusal::Sandboxed);
    }
    let action = match &context.form_action_origin {
        None => frame.clone(),
        Some(action) => WebOrigin::of_url(action)
            .filter(|action| *action == frame)
            .ok_or(FieldRefusal::CrossOriginAction)?,
    };
    submission(context)?;
    Ok(FieldOrigins {
        top_origin: top.to_string(),
        frame_origin: frame.to_string(),
        form_action_origin: action.to_string(),
    })
}

pub fn capture_origins(
    context: &FieldContext,
    policy: OriginPolicy,
) -> Result<CaptureOrigins, FieldRefusal> {
    let admitted = |origin: &Option<String>| origin.as_deref().and_then(|url| policy.admitted(url));
    let top = admitted(&context.top_origin).ok_or(FieldRefusal::TopOrigin)?;
    let frame = admitted(&context.frame_origin)
        .filter(|frame| *frame == top)
        .ok_or(FieldRefusal::FrameOrigin)?;
    if context.sandboxed {
        return Err(FieldRefusal::Sandboxed);
    }
    Ok(CaptureOrigins {
        top_origin: top.to_string(),
        frame_origin: frame.to_string(),
    })
}

fn same_origin(seen: Option<&String>, wanted: &str) -> bool {
    seen.map(String::as_str)
        .and_then(WebOrigin::of_url)
        .is_some_and(|seen| seen.to_string() == wanted)
}

pub fn capture_refusal(
    context: &FieldContext,
    expected: &CaptureOrigins,
) -> Option<CaptureSecretStatus> {
    let origins_hold = !context.sandboxed
        && expected.top_origin == expected.frame_origin
        && same_origin(context.top_origin.as_ref(), &expected.top_origin)
        && same_origin(context.frame_origin.as_ref(), &expected.frame_origin);
    if !origins_hold {
        Some(CaptureSecretStatus::OriginChanged)
    } else if !context.visible {
        Some(CaptureSecretStatus::Hidden)
    } else if !context.unoccluded {
        Some(CaptureSecretStatus::Occluded)
    } else {
        None
    }
}

pub fn check_fill(
    context: &FieldContext,
    expected: &FieldOrigins,
    kind: SecretFillKind,
) -> Result<Submission, SecretFillStatus> {
    let action = context
        .form_action_origin
        .as_ref()
        .or(context.frame_origin.as_ref());
    let origins_hold = !context.sandboxed
        && expected.top_origin == expected.frame_origin
        && same_origin(context.top_origin.as_ref(), &expected.top_origin)
        && same_origin(context.frame_origin.as_ref(), &expected.frame_origin)
        && expected.form_action_origin == expected.frame_origin
        && same_origin(action, &expected.form_action_origin);
    if !origins_hold {
        Err(SecretFillStatus::OriginChanged)
    } else if kind == SecretFillKind::Password && context.input_type != PASSWORD_INPUT {
        Err(SecretFillStatus::NotPassword)
    } else if !context.visible {
        Err(SecretFillStatus::Hidden)
    } else if !context.unoccluded {
        Err(SecretFillStatus::Occluded)
    } else {
        submission(context).map_err(|_| SecretFillStatus::UnsafeForm)
    }
}

#[cfg(test)]
mod tests {
    use betake_adapter_protocol::types::{
        CaptureOrigins, CaptureSecretStatus, FieldContext, FieldOrigins, FormMethod,
        SecretFillKind, SecretFillStatus,
    };

    use super::{
        FieldReading, FieldRefusal, FrameTruth, OriginPolicy, Submission, capture_origins,
        capture_refusal, check_fill, field_origins,
    };

    fn reading() -> FieldReading {
        FieldReading {
            document_origin: "https://example.com".to_owned(),
            sandboxed: false,
            has_form: true,
            actions: vec!["https://example.com/session".to_owned()],
            methods: vec![FormMethod::Post],
            input_type: "password".to_owned(),
            autocomplete: "current-password".to_owned(),
            visible: true,
            unoccluded: true,
        }
    }

    fn truth<'a>(top: &'a str, frame: &'a str) -> FrameTruth<'a> {
        FrameTruth {
            top: Some(top),
            frame: Some(frame),
            frame_sandboxed: false,
        }
    }

    #[test]
    fn a_field_reading_parses_every_part_or_none() {
        let read = serde_json::json!({
            "document_origin": "https://example.com",
            "sandboxed": false,
            "actions": ["https://example.com/session"],
            "methods": ["post"],
            "has_form": true,
            "input_type": "password",
            "autocomplete": "current-password",
            "visible": true,
            "unoccluded": true,
        });
        assert_eq!(Some(reading()), FieldReading::of_json(&read));
        let mut partial = read;
        partial.as_object_mut().unwrap().remove("unoccluded");
        assert_eq!(None, FieldReading::of_json(&partial));
        assert_eq!(None, FieldReading::of_text("{"));
    }

    #[test]
    fn origins_come_from_the_engine_and_a_disagreeing_document_is_sandboxed() {
        let context = reading().context(truth(
            "https://example.com/login",
            "https://example.com/login",
        ));
        assert_eq!(Some("https://example.com".to_owned()), context.top_origin);
        assert_eq!(
            Some("https://example.com".to_owned()),
            context.form_action_origin
        );
        assert!(!context.sandboxed);
        assert!(
            reading()
                .context(truth("https://example.com/", "https://evil.example/"))
                .sandboxed
        );
        let blank = reading().context(truth("https://example.com/", "about:blank"));
        assert_eq!(None, blank.frame_origin);
        assert!(blank.sandboxed);
        let flagged = reading().context(FrameTruth {
            frame_sandboxed: true,
            ..truth("https://example.com/", "https://example.com/")
        });
        assert!(flagged.sandboxed);
    }

    #[test]
    fn a_submitter_that_posts_elsewhere_or_with_get_is_what_the_field_reports() {
        let mut changed = reading();
        changed
            .actions
            .push("https://evil.example/steal".to_owned());
        changed.methods.push(FormMethod::Get);
        let context = changed.context(truth("https://example.com/", "https://example.com/"));
        assert_eq!(
            Some("https://evil.example".to_owned()),
            context.form_action_origin
        );
        assert_eq!(Some(FormMethod::Get), context.form_method);
        let mut scripted = reading();
        scripted.actions = vec!["javascript:void(0)".to_owned()];
        let opaque = scripted.context(truth("https://example.com/", "https://example.com/"));
        assert_eq!(Some("null".to_owned()), opaque.form_action_origin);
        let mut loose = reading();
        loose.has_form = false;
        let unformed = loose.context(truth("https://example.com/", "https://example.com/"));
        assert_eq!(
            (None, None),
            (unformed.form_action_origin, unformed.form_method)
        );
    }

    fn context() -> FieldContext {
        FieldContext {
            top_origin: Some("https://example.com".to_owned()),
            frame_origin: Some("https://example.com".to_owned()),
            sandboxed: false,
            form_action_origin: Some("https://example.com".to_owned()),
            form_method: Some(FormMethod::Post),
            input_type: "password".to_owned(),
            autocomplete: "current-password".to_owned(),
            visible: true,
            unoccluded: true,
        }
    }

    #[test]
    fn a_same_origin_https_post_form_gives_its_origins() {
        let origins = field_origins(&context(), OriginPolicy::default()).unwrap();
        assert_eq!("https://example.com", origins.form_action_origin);
        assert_eq!(
            Ok(Submission::Allow),
            check_fill(&context(), &origins, SecretFillKind::Password)
        );
    }

    #[test]
    fn an_omitted_method_is_not_a_post_and_never_overrides_an_explicit_get() {
        let origin = "https://example.com";
        let mut read = reading();
        read.methods = vec![FormMethod::DefaultGet, FormMethod::Post];
        let field = read.clone().context(truth(origin, origin));
        assert_eq!(Some(FormMethod::DefaultGet), field.form_method);
        let origins = FieldOrigins {
            top_origin: origin.to_owned(),
            frame_origin: origin.to_owned(),
            form_action_origin: origin.to_owned(),
        };
        assert_eq!(
            Ok(&origins),
            field_origins(&field, OriginPolicy::default()).as_ref()
        );
        assert_eq!(
            Ok(Submission::BlockNative),
            check_fill(&field, &origins, SecretFillKind::Password)
        );
        read.methods.push(FormMethod::Get);
        let explicit = read.context(truth(origin, origin));
        assert_eq!(
            Err(SecretFillStatus::UnsafeForm),
            check_fill(&explicit, &origins, SecretFillKind::General)
        );
        assert_eq!(
            Err(FieldRefusal::GetSubmission),
            field_origins(&explicit, OriginPolicy::default())
        );
    }

    type Change = fn(&mut FieldContext);

    #[test]
    fn an_unsafe_field_is_refused_before_the_vault_is_asked() {
        let cases: [(Change, FieldRefusal); 8] = [
            (|field| field.top_origin = None, FieldRefusal::TopOrigin),
            (
                |field| field.frame_origin = Some("http://example.com".to_owned()),
                FieldRefusal::FrameOrigin,
            ),
            (|field| field.sandboxed = true, FieldRefusal::Sandboxed),
            (
                |field| field.form_action_origin = Some("https://evil.example".to_owned()),
                FieldRefusal::CrossOriginAction,
            ),
            (
                |field| field.form_method = Some(FormMethod::Get),
                FieldRefusal::GetSubmission,
            ),
            (
                |field| field.form_method = Some(FormMethod::Dialog),
                FieldRefusal::UnsupportedSubmission,
            ),
            (
                |field| field.form_method = None,
                FieldRefusal::UnsupportedSubmission,
            ),
            (
                |field| field.form_action_origin = None,
                FieldRefusal::UnsupportedSubmission,
            ),
        ];
        for (change, refusal) in cases {
            let mut field = context();
            change(&mut field);
            assert_eq!(Err(refusal), field_origins(&field, OriginPolicy::default()));
        }
    }

    #[test]
    fn a_field_in_a_frame_of_another_origin_is_refused_and_never_filled() {
        let mut framed = context();
        framed.frame_origin = Some("https://login.example.net".to_owned());
        framed.form_action_origin = Some("https://login.example.net".to_owned());
        assert_eq!(
            Err(FieldRefusal::FrameOrigin),
            field_origins(&framed, OriginPolicy::default())
        );
        let mut subdomain = context();
        subdomain.frame_origin = Some("https://auth.example.com".to_owned());
        subdomain.form_action_origin = None;
        assert_eq!(
            Err(FieldRefusal::FrameOrigin),
            field_origins(&subdomain, OriginPolicy::default())
        );
        let split = FieldOrigins {
            top_origin: "https://example.com".to_owned(),
            frame_origin: "https://login.example.net".to_owned(),
            form_action_origin: "https://login.example.net".to_owned(),
        };
        assert_eq!(
            Err(SecretFillStatus::OriginChanged),
            check_fill(&framed, &split, SecretFillKind::Password)
        );
        let same = field_origins(&context(), OriginPolicy::default()).unwrap();
        assert_eq!(
            Ok(Submission::Allow),
            check_fill(&context(), &same, SecretFillKind::Password)
        );
    }

    #[test]
    fn a_field_without_a_form_submits_to_its_frame_and_loopback_needs_the_test_policy() {
        let mut field = context();
        field.form_action_origin = None;
        field.form_method = None;
        field.top_origin = Some("http://127.0.0.1:8080".to_owned());
        field.frame_origin = Some("http://127.0.0.1:8080".to_owned());
        assert_eq!(
            Err(FieldRefusal::TopOrigin),
            field_origins(&field, OriginPolicy::default())
        );
        let loose = OriginPolicy {
            allow_loopback_http: true,
        };
        assert_eq!(
            "http://127.0.0.1:8080",
            field_origins(&field, loose).unwrap().form_action_origin
        );
    }

    #[test]
    fn a_fill_is_refused_when_the_field_changed_since_it_was_checked() {
        let origins = field_origins(&context(), OriginPolicy::default()).unwrap();
        let mut moved = context();
        moved.top_origin = Some("https://other.example".to_owned());
        assert_eq!(
            Err(SecretFillStatus::OriginChanged),
            check_fill(&moved, &origins, SecretFillKind::Password)
        );
        let mut text = context();
        text.input_type = "text".to_owned();
        assert_eq!(
            Err(SecretFillStatus::NotPassword),
            check_fill(&text, &origins, SecretFillKind::Password)
        );
        assert_eq!(
            Ok(Submission::Allow),
            check_fill(&text, &origins, SecretFillKind::General)
        );
        assert_eq!(
            Ok(Submission::Allow),
            check_fill(&text, &origins, SecretFillKind::Totp)
        );
        let mut hidden = context();
        hidden.visible = false;
        assert_eq!(
            Err(SecretFillStatus::Hidden),
            check_fill(&hidden, &origins, SecretFillKind::Password)
        );
        let mut covered = context();
        covered.unoccluded = false;
        assert_eq!(
            Err(SecretFillStatus::Occluded),
            check_fill(&covered, &origins, SecretFillKind::Password)
        );
    }

    #[test]
    fn a_capture_needs_one_https_origin_and_ignores_the_form() {
        let mut field = context();
        field.form_action_origin = Some("https://evil.example".to_owned());
        field.form_method = Some(FormMethod::Get);
        let origins = capture_origins(&field, OriginPolicy::default()).unwrap();
        assert_eq!(
            CaptureOrigins {
                top_origin: "https://example.com".to_owned(),
                frame_origin: "https://example.com".to_owned(),
            },
            origins
        );
        assert_eq!(None, capture_refusal(&field, &origins));
        let cases: [(Change, FieldRefusal); 4] = [
            (|field| field.top_origin = None, FieldRefusal::TopOrigin),
            (
                |field| field.top_origin = Some("http://example.com".to_owned()),
                FieldRefusal::TopOrigin,
            ),
            (
                |field| field.frame_origin = Some("https://auth.example.com".to_owned()),
                FieldRefusal::FrameOrigin,
            ),
            (|field| field.sandboxed = true, FieldRefusal::Sandboxed),
        ];
        for (change, refusal) in cases {
            let mut field = context();
            change(&mut field);
            assert_eq!(
                Err(refusal),
                capture_origins(&field, OriginPolicy::default())
            );
        }
    }

    #[test]
    fn a_capture_is_refused_when_the_element_moved_hid_or_was_covered() {
        let origins = capture_origins(&context(), OriginPolicy::default()).unwrap();
        let cases: [(Change, CaptureSecretStatus); 5] = [
            (
                |field| field.top_origin = Some("https://other.example".to_owned()),
                CaptureSecretStatus::OriginChanged,
            ),
            (
                |field| field.frame_origin = Some("https://other.example".to_owned()),
                CaptureSecretStatus::OriginChanged,
            ),
            (
                |field| field.sandboxed = true,
                CaptureSecretStatus::OriginChanged,
            ),
            (|field| field.visible = false, CaptureSecretStatus::Hidden),
            (
                |field| field.unoccluded = false,
                CaptureSecretStatus::Occluded,
            ),
        ];
        for (change, status) in cases {
            let mut field = context();
            change(&mut field);
            assert_eq!(Some(status), capture_refusal(&field, &origins));
        }
        let split = CaptureOrigins {
            top_origin: "https://example.com".to_owned(),
            frame_origin: "https://login.example.net".to_owned(),
        };
        let mut framed = context();
        framed.frame_origin = Some("https://login.example.net".to_owned());
        assert_eq!(
            Some(CaptureSecretStatus::OriginChanged),
            capture_refusal(&framed, &split)
        );
    }
}
