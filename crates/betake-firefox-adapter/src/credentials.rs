use std::rc::Rc;

use betake_adapter_protocol::types::{
    Cookie, FieldContext, SecretFillKind, SecretFillResult, SecretFillStatus,
};
use betake_adapter_protocol::{ElementTarget, ops};
use betake_core::credentials::{cookie_in_domain, fill_refusal};
use betake_firefox::page::{self, Page};
use betake_firefox::wire::command::Command as FirefoxCommand;
use betake_firefox::wire::error::ExtensionError;
use betake_firefox::wire::ids::TabHandle;

use crate::adapter::Adapter;
use crate::failure::Failure;
use crate::input;
use crate::reading::{AdapterPageHost, page_operation};
use crate::request::Request;
use crate::tabs::TabBinding;

const MALFORMED_COOKIES: &str = "the browser answered the cookies malformed";

pub async fn field_context(
    adapter: Rc<Adapter>,
    request: Rc<Request>,
    call: ops::FieldContext,
) -> Result<FieldContext, Failure> {
    page_operation!(adapter, request, call.tab_id, |page| {
        page.field_context(&call.target, false)
    })
}

fn record_fill(
    filled: &mut Vec<ElementTarget>,
    field: &mut ElementTarget,
    replacement: Option<ElementTarget>,
) {
    if !filled.contains(field) {
        filled.push(field.clone());
    }
    if let Some(replacement) = replacement {
        if !filled.contains(&replacement) {
            filled.push(replacement.clone());
        }
        *field = replacement;
    }
}

pub async fn fill_secret(
    adapter: Rc<Adapter>,
    request: Rc<Request>,
    call: ops::FillSecret,
) -> Result<SecretFillResult, Failure> {
    let input = input::Input::open(&adapter, &request, &call.tab_id)?;
    let mut host = input.page_host();
    let mut page = Page::new(&mut host, input.tab().clone());
    let mut result = SecretFillResult {
        status: SecretFillStatus::NotApplied,
        filled_targets: Vec::new(),
    };
    let context = page
        .field_context(&call.target, true)
        .await
        .map_err(Failure::Page)?;
    if let Some(refused) = fill_refusal(&context, &call.origins, call.kind) {
        result.status = refused;
        return Ok(result);
    }
    let length = call.text.chars().count();
    let mut fields = if call.kind == SecretFillKind::Totp && (4..=8).contains(&length) {
        page.otp_group(&call.target, length)
            .await
            .map_err(Failure::Page)?
    } else {
        Vec::new()
    };
    if fields.is_empty() {
        let fill = ops::Fill {
            tab_id: call.tab_id,
            text: call.text.clone(),
            target: call.target.clone(),
        };
        let mut field = call.target;
        let replacement = match input::fill(adapter, request, fill).await {
            Ok(replacement) => replacement,
            Err(Failure::InvalidTarget(_)) => {
                result.status = SecretFillStatus::Untypable;
                return Ok(result);
            }
            Err(other) => return Err(other),
        };
        record_fill(&mut result.filled_targets, &mut field, replacement);
        fields.push(field);
    } else {
        for field in &fields[1..] {
            let context = page
                .field_context(field, false)
                .await
                .map_err(Failure::Page)?;
            if let Some(refused) = fill_refusal(&context, &call.origins, call.kind) {
                result.status = refused;
                return Ok(result);
            }
        }
        for (index, (field, digit)) in fields.iter_mut().zip(call.text.chars()).enumerate() {
            let replacement = match input.type_digit(&mut page, field, digit).await {
                Ok(replacement) => replacement,
                Err(Failure::InvalidTarget(_)) => {
                    result.status = SecretFillStatus::Untypable;
                    return Ok(result);
                }
                Err(
                    Failure::Detached
                    | Failure::Extension(
                        ExtensionError::Stale
                        | ExtensionError::FocusMoved
                        | ExtensionError::FocusChanged { .. },
                    ),
                ) => return Ok(result),
                Err(other) => return Err(other),
            };
            record_fill(&mut result.filled_targets, field, replacement);
            if index + 1 < length
                && !page
                    .secret_matches(
                        std::slice::from_ref(field),
                        &digit.to_string(),
                        call.kind,
                        false,
                    )
                    .await
                    .map_err(Failure::Page)?
            {
                return Ok(result);
            }
        }
    }
    if page
        .secret_matches(&fields, &call.text, call.kind, true)
        .await
        .map_err(Failure::Page)?
    {
        result.status = SecretFillStatus::Filled;
    }
    Ok(result)
}

pub async fn read_cookies(
    adapter: Rc<Adapter>,
    request: Rc<Request>,
    call: ops::ReadCookies,
) -> Result<Vec<Cookie>, Failure> {
    let channel = adapter.channel()?;
    let found = adapter
        .call_command_on_channel(
            &channel,
            &request,
            &FirefoxCommand::CookiesRead {
                domain: call.domain.clone(),
            },
        )
        .await?;
    let cookies = page::cookies(&found).ok_or(Failure::Unexpected(MALFORMED_COOKIES))?;
    Ok(cookies
        .into_iter()
        .filter(|cookie| cookie_in_domain(&cookie.domain, &call.domain))
        .collect())
}
