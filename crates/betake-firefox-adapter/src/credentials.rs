use std::rc::Rc;

use betake_adapter_protocol::ops;
use betake_adapter_protocol::types::{Cookie, FieldContext, SecretFill};
use betake_core::credentials::{cookie_in_domain, fill_refusal};
use betake_firefox::page::{self, Page};
use betake_firefox::wire::command::Command as FirefoxCommand;
use betake_firefox::wire::ids::TabHandle;

use crate::adapter::Adapter;
use crate::failure::Failure;
use crate::input;
use crate::reading::{AdapterPageHost, page_operation};
use crate::request::Request;
use crate::tabs::TabBinding;

const MALFORMED_COOKIES: &str = "the browser answered the cookies malformed";

async fn read_context(
    adapter: &Rc<Adapter>,
    request: &Rc<Request>,
    call: &ops::FillSecret,
) -> Result<FieldContext, Failure> {
    let tab_id = call.tab_id.clone();
    let target = call.target.clone();
    page_operation!(adapter, request, tab_id, |page| {
        page.field_context(&target, true)
    })
}

pub async fn field_context(
    adapter: Rc<Adapter>,
    request: Rc<Request>,
    call: ops::FieldContext,
) -> Result<FieldContext, Failure> {
    page_operation!(adapter, request, call.tab_id, |page| {
        page.field_context(&call.target, false)
    })
}

pub async fn fill_secret(
    adapter: Rc<Adapter>,
    request: Rc<Request>,
    call: ops::FillSecret,
) -> Result<SecretFill, Failure> {
    let context = read_context(&adapter, &request, &call).await?;
    if let Some(refused) = fill_refusal(&context, &call.origins, call.password) {
        return Ok(refused);
    }
    let fill = ops::Fill {
        tab_id: call.tab_id,
        text: call.text,
        target: call.target,
    };
    match input::fill(adapter, request, fill).await {
        Ok(_) => Ok(SecretFill::Filled),
        Err(Failure::InvalidTarget(_)) => Ok(SecretFill::Untypable),
        Err(other) => Err(other),
    }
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
