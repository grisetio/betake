use std::sync::Arc;

use betake_adapter_protocol::types::{
    Cookie, FieldContext, SecretFillKind, SecretFillResult, SecretFillStatus,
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
const MALFORMED_CONTEXT: &str = "the field reading was malformed";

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

pub(crate) async fn fill_secret<B: Backend>(
    core: Arc<Shared<B>>,
    call: ops::FillSecret,
    visible: VisibleInput,
) -> Result<SecretFillResult, Refusal> {
    let mut target = scoped(&call.target)?;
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
    let mut result = SecretFillResult {
        status: SecretFillStatus::NotApplied,
        filled_targets: Vec::new(),
    };
    let context = read_context(&runner, &target).await?;
    if let Some(refused) = fill_refusal(&context, &call.origins, call.kind) {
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
            let context = read_context(&runner, field).await?;
            if let Some(refused) = fill_refusal(&context, &call.origins, call.kind) {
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
