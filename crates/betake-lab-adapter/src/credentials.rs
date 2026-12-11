use std::sync::Arc;

use betake_adapter_protocol::ops;
use betake_adapter_protocol::types::{Cookie, FieldContext, SecretFill};
use betake_core::credentials::{FieldReading, FrameTruth, fill_refusal};
use serde_json::Value;

use crate::backend::Backend;
use crate::input::{self, VisibleInput};
use crate::page::Runner;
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

pub(crate) async fn read_cookies<B: Backend>(
    core: Arc<Shared<B>>,
    call: ops::ReadCookies,
) -> Result<Vec<Cookie>, Refusal> {
    Ok(core.backend.cookies(&call.domain).await?)
}
