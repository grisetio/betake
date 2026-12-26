use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use betake_boundary::broker::vault::{MockVault, VAULT_VARIABLE, socket_in};
use serde_json::json;

use super::slice2_helpers::{at_ref, content};
use super::slice5_helpers::{json_error, os_error};
use crate::fixtures::{HttpServer, Response};
use crate::registry::{CaseContext, CaseOutcome, EngineScope, Lane, LiveCaseSpec, LiveSuiteSpec};

pub const SUITE: LiveSuiteSpec = LiveSuiteSpec::new(
    "tests.test_live_credentials",
    "LiveCredentialsTests",
    EngineScope::Neutral,
    Lane::Parallel,
    &[LiveCaseSpec::new(
        "test_scripted_sign_in_works_but_neither_native_get_path_can_navigate",
        scripted_sign_in_works_but_neither_native_get_path_can_navigate,
    )],
);

const LOGIN: &str = r#"<!doctype html><meta charset="utf-8"><title>Login</title>
<form id="login" action="/fallback">
  <label>Email <input name="user"></label>
  <label>Password <input type="password" name="pass"></label>
  <button>Sign in</button>
  <button>Native fallback</button>
  <button type="button" onclick="this.form.submit()">Direct submit</button>
</form>
<form method="get"><label>Explicit <input type="password" name="other"></label></form>
<form id="posted" method="post"><label>Override <input type="password" name="other"></label></form>
<input type="image" form="posted" alt="Get" formmethod="get">
<form><label>Foreign <input type="password" name="other"></label>
  <button formaction="https://elsewhere.invalid/">Other site</button>
</form>
<p id="result"></p>
<script>
window.betakePage = {guardedDocument: document};
const form = document.getElementById('login');
const result = document.getElementById('result');
form.addEventListener('submit', async event => {
  event.preventDefault();
  const response = await fetch('/session', {method: 'POST', body: new URLSearchParams(new FormData(form))});
  result.textContent = await response.text();
}, {once: true});
let blocked = 0;
document.addEventListener('securitypolicyviolation', event => {
  if (event.effectiveDirective === 'form-action') {
    result.textContent = event.blockedURI.includes('?') ? 'query exposed' : 'blocked ' + ++blocked;
  }
});
</script>"#;

fn scripted_sign_in_works_but_neither_native_get_path_can_navigate(
    ctx: &mut CaseContext<'_>,
) -> CaseOutcome {
    let escaped = Arc::new(AtomicBool::new(false));
    let observed = Arc::clone(&escaped);
    let server = HttpServer::start(
        move |request| {
            if request.path == "/fallback" || !request.query.is_empty() {
                observed.store(true, Ordering::SeqCst);
            }
            Some(match (request.method.as_str(), request.path.as_str()) {
                ("GET", "/login") => Response::html(LOGIN),
                ("POST", "/session")
                    if request.body == b"user=alice%40bank.test&pass=c0rrect+horse" =>
                {
                    Response::text("signed in")
                }
                _ => Response::status(404),
            })
        },
        None,
    )
    .map_err(os_error)?;
    let directory = ctx.root.join("vault");
    let script = betake_boundary::json::parse(r#"{"replies":[
        {"op":"origin.list","reply":{"ok":true,"items":[{"item_id":"fixture","fields":["username","password"]}]},"repeat":true},
        {"op":"fill.resolve","match":{"fields":["username"]},"reply":{"ok":true,"values":{"username":"alice@bank.test"}}},
        {"op":"fill.resolve","match":{"fields":["password"]},"reply":{"ok":true,"values":{"password":"c0rrect horse"}}}
    ]}"#).map_err(json_error)?;
    let vault = MockVault::start(&directory, &script).map_err(os_error)?;
    ctx.broker(true)?;
    let environ = &mut ctx.running_broker()?.environ;
    environ.insert(
        VAULT_VARIABLE.into(),
        socket_in(&directory).display().to_string(),
    );
    environ.insert("BETAKE_VAULT_ALLOW_LOOPBACK_HTTP".into(), "1".into());
    ctx.start_broker()?;
    let session = ctx.session_name("login");
    let url = server.url("/login");
    ctx.session_result(&session, &["tab", "new", &url])?;
    let snapshot = content(&ctx.session_result(&session, &["snapshot"])?);
    for (name, kind) in [("Email", "username"), ("Password", "password")] {
        let field = at_ref(&snapshot, name)?;
        let filled = ctx.session_result(&session, &["fill", &field, "--secret", kind])?;
        ctx.assert_eq(json!({"status":"filled"}), filled)?;
    }
    for (name, status) in [
        ("Explicit", "unsafe_form"),
        ("Override", "unsafe_form"),
        ("Foreign", "origin_mismatch"),
    ] {
        let field = at_ref(&snapshot, name)?;
        let refused = ctx.cli(Some(&session), &["fill", &field, "--secret", "password"])?;
        ctx.assert_eq(Some(1), refused.status)?;
        ctx.assert_contains(&format!("status: {status}"), &refused.stdout)?;
    }
    ctx.assert_eq(4, vault.asked().items().map_or(0, Vec::len))?;
    for (button, outcome) in [
        ("Sign in", "signed in"),
        ("Native fallback", "blocked 1"),
        ("Direct submit", "blocked 2"),
    ] {
        let target = at_ref(&snapshot, button)?;
        ctx.session_result(&session, &["click", &target])?;
        ctx.session_result(&session, &["wait", "--text", outcome, "--timeout", "3s"])?;
        ctx.assert_eq(&url, &ctx.session_result(&session, &["get", "url"])?["url"])?;
    }
    ctx.stop_broker()?;
    ctx.assert_false(
        escaped.load(Ordering::SeqCst),
        "native GET reached the server",
    )
}
