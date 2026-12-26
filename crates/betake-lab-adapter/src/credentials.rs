use std::sync::Arc;

use betake_adapter_protocol::types::{
    CaptureCandidate, CaptureCandidateKind, CaptureCandidatesResult, CaptureOrigins,
    CaptureSecretResult, CaptureSecretStatus, CaptureSource, CaptureVia, Cookie, FieldContext,
    SecretFillKind, SecretFillResult, SecretFillStatus,
};
use betake_adapter_protocol::{ElementTarget, SecretText, ops};
use betake_core::credentials::{
    FieldReading, FrameTruth, Submission, WebOrigin, capture_refusal, check_fill,
    is_masked_secret_placeholder, redact_blind_label,
};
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
const MALFORMED_CONTEXT: &str = "the field reading was malformed";
const MALFORMED_CAPTURE: &str = "the browser returned an invalid capture reply";
const CANDIDATE_LIMIT: usize = 64;

async fn reveal<B: Backend>(runner: &Runner<'_, B>, target: &Target) -> Result<(), Refusal> {
    match runner
        .run(
            target.frame,
            scripts::INPUT_REVEAL,
            Value::Null,
            Some(target),
        )
        .await
    {
        Ok(_) => Ok(()),
        Err(ran) => Err(element_failure(runner, ran, Some(target), CONTEXT_FAILURE).await),
    }
}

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

fn same_origin_ancestry<B: Backend>(runner: &Runner<'_, B>, frame: u32, origin: &str) -> bool {
    runner.ancestry(frame).is_some_and(|chain| {
        chain
            .iter()
            .all(|row| WebOrigin::of_url(&row.url).is_some_and(|seen| seen.to_string() == origin))
    })
}

fn candidate(item: &Value, frame: u32) -> Option<CaptureCandidate> {
    let kind = CaptureCandidateKind::from_name(item.get("kind")?.as_str()?)?;
    let label = match kind {
        CaptureCandidateKind::Input
        | CaptureCandidateKind::Code
        | CaptureCandidateKind::Pre
        | CaptureCandidateKind::Text => None,
        CaptureCandidateKind::Button
        | CaptureCandidateKind::Heading
        | CaptureCandidateKind::Dialog => item
            .get("label")
            .and_then(Value::as_str)
            .and_then(redact_blind_label),
    };
    let length = item.get("byte_len")?;
    let byte_len = if length.is_null() {
        None
    } else {
        Some(length.as_i64().filter(|length| *length >= 0)?)
    };
    Some(CaptureCandidate {
        target: Target::from_wire(item.get("target")?, frame)?.token()?,
        kind,
        byte_len,
        multiline: item.get("multiline")?.as_bool()?,
        masked: item.get("masked")?.as_bool()?,
        command_like: item.get("command_like")?.as_bool()?,
        label,
    })
}

pub(crate) async fn capture_candidates<B: Backend>(
    core: Arc<Shared<B>>,
    call: ops::CaptureCandidates,
) -> Result<CaptureCandidatesResult, Refusal> {
    let runner = Runner::open(&core, &call.tab_id).await?;
    let origin = runner
        .url(TOP_FRAME)
        .and_then(WebOrigin::of_url)
        .map(|origin| origin.to_string());
    let children = runner.frames().filter(|frame| *frame != TOP_FRAME);
    let mut candidates = Vec::new();
    for frame in std::iter::once(TOP_FRAME).chain(children) {
        let remaining = CANDIDATE_LIMIT - candidates.len();
        if remaining == 0 {
            break;
        }
        if frame != TOP_FRAME
            && (!origin
                .as_deref()
                .is_some_and(|expected| same_origin_ancestry(&runner, frame, expected))
                || runner.owner_sandboxed(frame).await?)
        {
            continue;
        }
        let found = match runner
            .run(
                frame,
                scripts::CAPTURE_CANDIDATES,
                json!({"limit": remaining}),
                None,
            )
            .await
        {
            Ok(found) => found,
            Err(Ran::Stale | Ran::Gone) if frame != TOP_FRAME => continue,
            Err(ran) => return Err(element_failure(&runner, ran, None, CONTEXT_FAILURE).await),
        };
        let items = found
            .get("candidates")
            .and_then(Value::as_array)
            .ok_or(Refusal::InvalidReply(MALFORMED_CAPTURE))?;
        for item in items.iter().take(remaining) {
            candidates
                .push(candidate(item, frame).ok_or(Refusal::InvalidReply(MALFORMED_CAPTURE))?);
        }
    }
    Ok(CaptureCandidatesResult { origin, candidates })
}

async fn capture_check<B: Backend>(
    runner: &Runner<'_, B>,
    target: &Target,
    origins: &CaptureOrigins,
) -> Result<Option<CaptureSecretResult>, Refusal> {
    let status = if same_origin_ancestry(runner, target.frame, &origins.frame_origin) {
        capture_refusal(&read_context(runner, target).await?, origins)
    } else {
        Some(CaptureSecretStatus::OriginChanged)
    };
    Ok(status.map(|status| CaptureSecretResult {
        status,
        source: None,
        value: None,
    }))
}

pub(crate) async fn capture_secret<B: Backend>(
    core: Arc<Shared<B>>,
    call: ops::CaptureSecret,
) -> Result<CaptureSecretResult, Refusal> {
    let target = scoped(&call.target)?;
    let _serial = core.input.lock().await;
    let runner = Runner::open(&core, &call.tab_id).await?;
    reveal(&runner, &target).await?;
    if let Some(refused) = capture_check(&runner, &target, &call.origins).await? {
        return Ok(refused);
    }
    let arg = json!({"via": call.via.as_str()});
    let mut read = match runner
        .run(target.frame, scripts::CAPTURE_READ, arg, Some(&target))
        .await
    {
        Ok(read) => read,
        Err(ran) => {
            return Err(element_failure(&runner, ran, Some(&target), CONTEXT_FAILURE).await);
        }
    };
    let malformed = Refusal::InvalidReply(MALFORMED_CAPTURE);
    let value = match read.get_mut("value").map(Value::take) {
        Some(Value::String(text)) => Some(SecretText::new(text)),
        Some(Value::Null) => None,
        _ => return Err(malformed),
    };
    let masked = read
        .get("masked")
        .and_then(Value::as_bool)
        .ok_or_else(|| malformed.clone())?;
    match (read.get("action").and_then(Value::as_str), call.via) {
        (Some("clipboard"), CaptureVia::Auto | CaptureVia::Clipboard)
            if value.is_none() && !masked =>
        {
            return Ok(CaptureSecretResult {
                status: CaptureSecretStatus::Unsupported,
                source: Some(CaptureSource::Clipboard),
                value: None,
            });
        }
        (Some("dom"), CaptureVia::Auto | CaptureVia::Dom) => {}
        _ => return Err(malformed),
    }
    let runner = Runner::open(&core, &call.tab_id).await?;
    if let Some(refused) = capture_check(&runner, &target, &call.origins).await? {
        return Ok(refused);
    }
    let value = value.filter(|text| !text.is_empty());
    let (status, value) = if masked
        || value
            .as_ref()
            .is_some_and(|text| is_masked_secret_placeholder(text.as_str()))
    {
        (CaptureSecretStatus::Masked, None)
    } else if value.is_some() {
        (CaptureSecretStatus::Captured, value)
    } else {
        (CaptureSecretStatus::Empty, None)
    };
    Ok(CaptureSecretResult {
        status,
        source: Some(CaptureSource::Dom),
        value,
    })
}

async fn otp_group<B: Backend>(
    runner: &Runner<'_, B>,
    target: &Target,
    length: usize,
) -> Result<Vec<Target>, Refusal> {
    let found = match runner
        .run(
            target.frame,
            scripts::OTP_GROUP,
            json!(length),
            Some(target),
        )
        .await
    {
        Ok(found) => found,
        Err(ran) => return Err(element_failure(runner, ran, Some(target), CONTEXT_FAILURE).await),
    };
    let malformed = Refusal::InvalidReply("the browser returned an invalid code group");
    let fields = found.as_array().ok_or_else(|| malformed.clone())?;
    if fields.is_empty() {
        return Ok(Vec::new());
    }
    if fields.len() != length
        || Target::from_wire(&fields[0], target.frame).as_ref() != Some(target)
    {
        return Err(malformed);
    }
    let mut group = vec![target.clone()];
    for field in &fields[1..] {
        let field = Target::from_wire(field, target.frame)
            .filter(|field| field.document == target.document && !group.contains(field))
            .ok_or_else(|| malformed.clone())?;
        group.push(field);
    }
    Ok(group)
}

async fn secret_matches<B: Backend>(
    runner: &Runner<'_, B>,
    fields: &[Target],
    expected: &str,
    kind: SecretFillKind,
    complete: bool,
) -> Result<bool, Refusal> {
    let first = fields.first().ok_or(Refusal::Detached)?;
    let totp = kind == SecretFillKind::Totp;
    let arg = json!({
        "fields": fields.iter().map(Target::marker).collect::<Vec<_>>(),
        "expected": expected,
        "totp": totp,
        "complete": complete,
    });
    match runner
        .run(first.frame, scripts::SECRET_MATCH, arg, None)
        .await
    {
        Ok(Value::Bool(matches)) => Ok(matches),
        Ok(Value::Null) | Err(Ran::Stale | Ran::Gone) => Ok(complete && totp),
        Err(Ran::Refused(refusal)) => Err(refusal),
        Err(Ran::Thrown) => Err(Refusal::Page(CONTEXT_FAILURE)),
        Ok(_) | Err(Ran::Malformed) => Err(Refusal::InvalidReply(MALFORMED_CONTEXT)),
    }
}

fn record_fill(
    filled: &mut Vec<ElementTarget>,
    field: &mut Target,
    original: ElementTarget,
    replacement: Option<ElementTarget>,
) -> Result<(), Refusal> {
    if !filled.contains(&original) {
        filled.push(original);
    }
    if let Some(replacement) = replacement {
        *field = scoped(&replacement)?;
        if !filled.contains(&replacement) {
            filled.push(replacement);
        }
    }
    Ok(())
}

async fn prepare_secret<B: Backend>(
    runner: &Runner<'_, B>,
    target: &Target,
    call: &ops::FillSecret,
) -> Result<Option<SecretFillStatus>, Refusal> {
    let context = read_context(runner, target).await?;
    match check_fill(&context, &call.origins, call.kind) {
        Err(status) => Ok(Some(status)),
        Ok(Submission::Allow) => Ok(None),
        Ok(Submission::BlockNative) => {
            match runner
                .run(
                    target.frame,
                    scripts::GUARD_FORM,
                    Value::Bool(true),
                    Some(target),
                )
                .await
            {
                Ok(Value::Bool(true)) => Ok(None),
                Ok(_) => Ok(Some(SecretFillStatus::UnsafeForm)),
                Err(ran) => Err(element_failure(runner, ran, Some(target), CONTEXT_FAILURE).await),
            }
        }
    }
}

pub(crate) async fn fill_secret<B: Backend>(
    core: Arc<Shared<B>>,
    call: ops::FillSecret,
    visible: VisibleInput,
) -> Result<SecretFillResult, Refusal> {
    let mut target = scoped(&call.target)?;
    let runner = Runner::open(&core, &call.tab_id).await?;
    reveal(&runner, &target).await?;
    let mut result = SecretFillResult {
        status: SecretFillStatus::NotApplied,
        filled_targets: Vec::new(),
    };
    if let Some(refused) = prepare_secret(&runner, &target, &call).await? {
        result.status = refused;
        return Ok(result);
    }
    let length = call.text.chars().count();
    let mut fields = if call.kind == SecretFillKind::Totp && (4..=8).contains(&length) {
        otp_group(&runner, &target, length).await?
    } else {
        Vec::new()
    };
    if fields.is_empty() {
        let fill = ops::Fill {
            tab_id: call.tab_id,
            text: call.text.clone(),
            target: call.target.clone(),
        };
        let replacement = match input::fill(Arc::clone(&core), fill, visible).await {
            Ok(replacement) => replacement,
            Err(Refusal::InvalidTarget(_) | Refusal::InvalidTargetDetail(_)) => {
                result.status = SecretFillStatus::Untypable;
                return Ok(result);
            }
            Err(other) => return Err(other),
        };
        record_fill(
            &mut result.filled_targets,
            &mut target,
            call.target,
            replacement,
        )?;
        fields.push(target);
    } else {
        let mut serial = Arc::clone(&core.input).lock_owned().await;
        for field in &fields[1..] {
            if let Some(refused) = prepare_secret(&runner, field, &call).await? {
                result.status = refused;
                return Ok(result);
            }
        }
        for (index, (field, digit)) in fields.iter_mut().zip(call.text.chars()).enumerate() {
            let original = field
                .token()
                .ok_or(Refusal::InvalidReply(MALFORMED_CONTEXT))?;
            let replacement;
            (serial, replacement) = match input::type_digit(
                &core,
                &call.tab_id,
                &runner,
                &visible,
                serial,
                field,
                digit,
            )
            .await
            {
                Ok(sent) => sent,
                Err(Refusal::InvalidTarget(_) | Refusal::InvalidTargetDetail(_)) => {
                    result.status = SecretFillStatus::Untypable;
                    return Ok(result);
                }
                Err(Refusal::Detached) => return Ok(result),
                Err(other) => return Err(other),
            };
            record_fill(&mut result.filled_targets, field, original, replacement)?;
            if index + 1 < length
                && !secret_matches(
                    &runner,
                    std::slice::from_ref(field),
                    &digit.to_string(),
                    call.kind,
                    false,
                )
                .await?
            {
                return Ok(result);
            }
        }
    }
    if secret_matches(&runner, &fields, &call.text, call.kind, true).await? {
        result.status = SecretFillStatus::Filled;
    }
    Ok(result)
}

pub(crate) async fn read_cookies<B: Backend>(
    core: Arc<Shared<B>>,
    call: ops::ReadCookies,
) -> Result<Vec<Cookie>, Refusal> {
    Ok(core.backend.cookies(&call.domain).await?)
}
