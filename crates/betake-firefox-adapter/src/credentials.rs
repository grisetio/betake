use std::rc::Rc;

use betake_adapter_protocol::ops;
use betake_adapter_protocol::types::{Cookie, FieldContext, SecretFill, SignInForm};
use betake_core::credentials::{cookie_in_domain, fill_refusal};
use betake_firefox::page::{self, Page};
use betake_firefox::wire::command::Command as FirefoxCommand;
use betake_firefox::wire::ids::TabHandle;
use betake_firefox::wire::json::Json;

use crate::adapter::Adapter;
use crate::failure::Failure;
use crate::input;
use crate::private::BrowserKind;
use crate::reading::{AdapterPageHost, page_operation};
use crate::request::Request;
use crate::tabs::TabBinding;

const MALFORMED_PASSKEY: &str = "the browser answered the passkey malformed";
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

pub async fn sign_in_form(
    adapter: Rc<Adapter>,
    request: Rc<Request>,
    call: ops::SignInForm,
) -> Result<SignInForm, Failure> {
    page_operation!(adapter, request, call.tab_id, |page| {
        page.sign_in_form(&call.rules)
    })
}

async fn tab_call(
    adapter: &Rc<Adapter>,
    request: &Rc<Request>,
    call: &ops::PresentPasskey,
    command: FirefoxCommand,
) -> Result<Json, Failure> {
    let TabBinding { browser, .. } = adapter.tabs.borrow().binding(&call.tab_id)?;
    let channel = adapter.channel_for(browser)?;
    adapter
        .call_command_on_channel(&channel, request, &command)
        .await
}

struct Authenticator {
    adapter: Rc<Adapter>,
    browser: BrowserKind,
    id: String,
}

impl Drop for Authenticator {
    fn drop(&mut self) {
        self.adapter.send_unasked_on(
            self.browser,
            &FirefoxCommand::PasskeyRemove {
                authenticator: std::mem::take(&mut self.id),
            },
        );
    }
}

pub async fn present_passkey(
    adapter: Rc<Adapter>,
    request: Rc<Request>,
    call: ops::PresentPasskey,
) -> Result<bool, Failure> {
    let TabBinding { browser, .. } = adapter.tabs.borrow().binding(&call.tab_id)?;
    let added = tab_call(
        &adapter,
        &request,
        &call,
        page::passkey_add(&call.credential),
    )
    .await?;
    let authenticator = Authenticator {
        id: page::authenticator(&added).ok_or(Failure::Unexpected(MALFORMED_PASSKEY))?,
        adapter: Rc::clone(&adapter),
        browser,
    };
    let used = async {
        if let Some(trigger) = call.trigger.clone() {
            let click = ops::Click {
                tab_id: call.tab_id.clone(),
                target: trigger,
                point: None,
            };
            input::click(Rc::clone(&adapter), Rc::clone(&request), click).await?;
        }
        let waited = FirefoxCommand::PasskeyUsed {
            authenticator: authenticator.id.clone(),
            credential_id: call.credential.credential_id.clone(),
            sign_count: call.credential.sign_count,
            wait_ms: u64::try_from(call.timeout_ms).unwrap_or(0),
        };
        let found = tab_call(&adapter, &request, &call, waited).await?;
        page::passkey_used(&found).ok_or(Failure::Unexpected(MALFORMED_PASSKEY))
    }
    .await;
    drop(authenticator);
    used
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
