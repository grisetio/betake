use betake_adapter_protocol::types::{self, FieldPurpose, FormRule, SecretFill};
use betake_adapter_protocol::{ElementTarget, TabId, ops};
use serde_json::json;

use super::slice4_helpers::{at, close_tab, opened_tab};
use crate::firefox_case::{DEFAULT_PROBE, Driver, FixtureServer};
use crate::registry::{
    CaseContext, CaseError, CaseOutcome, EngineScope, Lane, LiveCaseSpec, LiveSuiteSpec,
};

const USERNAME: &str = "ada@example.com";
const PASSWORD: &str = "c0rrect horse é";
const REPORTER: &str = r#"<script>
addEventListener("submit", event => {
  event.preventDefault();
  const form = event.target;
  fetch("/report", {method: "POST", body: JSON.stringify({
    kind: "submit",
    form: form.id,
    username: form.elements.username.value,
    password: form.elements.password.value,
  })});
}, true);
</script>"#;
const PASSWORD_STEP: &str = r#"<!doctype html><meta charset="utf-8"><title>Sign in</title>
<form id="kc-form-login" method="post" action="/login-actions/authenticate">
<input id="username" name="username" type="email" autocomplete="username" value="ada@example.com" readonly>
<input id="password" name="password" type="password" autocomplete="current-password">
<button id="kc-login" type="submit">Sign in</button>
</form>"#;
const RULED_STEP: &str = r#"<!doctype html><meta charset="utf-8"><title>Sign in</title>
<form id="ruled" method="post" action="/session">
<input id="username" name="username" value="ada@example.com" readonly>
<input id="password" name="password" type="password">
</form>
<input id="go" type="submit" value="Continue" readonly>"#;
const READ_ONLY_PASSWORD: &str = r#"<!doctype html><meta charset="utf-8"><title>Sign in</title>
<form method="post" action="/session">
<input id="user" name="username" autocomplete="username">
<input id="pin" name="password" type="password" readonly>
<button id="next" type="submit">Next</button>
</form>"#;
const READ_ONLY_CODE: &str = r#"<!doctype html><meta charset="utf-8"><title>Verify</title>
<form method="post" action="/session">
<input id="code" name="otp" autocomplete="one-time-code" readonly>
<button id="verify" type="submit">Verify</button>
</form>"#;

pub const SUITE: LiveSuiteSpec = LiveSuiteSpec::new(
    "tests.test_live_sign_in_form",
    "LiveSignInFormTests",
    EngineScope::Neutral,
    Lane::Parallel,
    &[
        LiveCaseSpec::new(
            "test_a_read_only_field_is_never_a_field_to_fill",
            a_read_only_field_is_never_a_field_to_fill,
        ),
        LiveCaseSpec::new(
            "test_a_password_step_with_a_read_only_username_fills_and_submits_the_password",
            a_password_step_with_a_read_only_username_fills_and_submits_the_password,
        ),
    ],
);

type Found = [Option<&'static str>; 4];

struct Page {
    path: &'static str,
    ids: &'static [&'static str],
    rules: &'static [(FieldPurpose, &'static str)],
    found: Found,
}

const PAGES: &[Page] = &[
    Page {
        path: "/password-step",
        ids: &["username", "password", "kc-login"],
        rules: &[],
        found: [None, Some("password"), None, Some("kc-login")],
    },
    Page {
        path: "/ruled-step",
        ids: &["username", "password", "go"],
        rules: &[
            (FieldPurpose::Username, "#username"),
            (FieldPurpose::Submit, "#go"),
        ],
        found: [None, Some("password"), None, Some("go")],
    },
    Page {
        path: "/read-only-password",
        ids: &["user", "pin", "next"],
        rules: &[],
        found: [Some("user"), None, None, Some("next")],
    },
    Page {
        path: "/read-only-password-ruled",
        ids: &["user", "pin", "next"],
        rules: &[(FieldPurpose::Password, "#pin")],
        found: [Some("user"), None, None, Some("next")],
    },
    Page {
        path: "/read-only-code",
        ids: &["code", "verify"],
        rules: &[(FieldPurpose::Totp, "#code")],
        found: [None, None, None, Some("verify")],
    },
];

fn served(page: &str) -> String {
    format!("{page}{REPORTER}")
}

struct SignInPages {
    server: FixtureServer,
    driver: Driver,
}

impl Drop for SignInPages {
    fn drop(&mut self) {
        self.server.close();
    }
}

impl SignInPages {
    fn set_up(ctx: &mut CaseContext<'_>) -> CaseOutcome<Self> {
        let pages = [
            ("/password-step", served(PASSWORD_STEP)),
            ("/ruled-step", served(RULED_STEP)),
            ("/read-only-password", served(READ_ONLY_PASSWORD)),
            ("/read-only-password-ruled", served(READ_ONLY_PASSWORD)),
            ("/read-only-code", served(READ_ONLY_CODE)),
        ];
        let pages: Vec<(&str, &str)> = pages
            .iter()
            .map(|(path, body)| (*path, body.as_str()))
            .collect();
        let server = FixtureServer::new(DEFAULT_PROBE, &pages)?;
        let driver = ctx.started(None)?;
        Ok(Self { server, driver })
    }

    fn opened(&mut self, path: &str) -> CaseOutcome<TabId> {
        let url = format!("{}{}", self.server.url(), path.trim_start_matches('/'));
        opened_tab(&mut self.driver, &url)
    }

    fn origin(&self) -> String {
        self.server.url().trim_end_matches('/').to_owned()
    }

    fn form(
        &mut self,
        tab: &TabId,
        rules: &[(FieldPurpose, &str)],
    ) -> CaseOutcome<types::SignInForm> {
        let rules = rules
            .iter()
            .map(|(purpose, selector)| FormRule {
                purpose: *purpose,
                selector: (*selector).to_owned(),
            })
            .collect();
        Ok(self.driver.call(
            ops::SignInForm {
                tab_id: tab.clone(),
                rules,
            },
            None,
        )?)
    }

    fn named(
        &mut self,
        tab: &TabId,
        ids: &'static [&'static str],
        form: &types::SignInForm,
    ) -> CaseOutcome<Found> {
        let mut known = Vec::new();
        for id in ids {
            known.push(at(&mut self.driver, tab, &format!("#{id}"))?);
        }
        let slots = [&form.username, &form.password, &form.totp, &form.submit];
        let found: Vec<ElementTarget> = slots.iter().filter_map(|slot| (*slot).clone()).collect();
        let positions = self.driver.call(
            ops::SameElements {
                tab_id: tab.clone(),
                known,
                found,
            },
            None,
        )?;
        let mut positions = positions.into_iter();
        let mut named = [None; 4];
        for (name, slot) in named.iter_mut().zip(slots) {
            if slot.is_none() {
                continue;
            }
            let position = positions.next().flatten();
            *name = position
                .and_then(|position| usize::try_from(position).ok())
                .and_then(|position| ids.get(position).copied());
            if name.is_none() {
                return Err(CaseError::Failed(format!(
                    "the form named an element outside {ids:?}"
                )));
            }
        }
        Ok(named)
    }

    fn fill(
        &mut self,
        tab: &TabId,
        target: ElementTarget,
        text: &str,
        password: bool,
    ) -> CaseOutcome<SecretFill> {
        let origin = self.origin();
        Ok(self.driver.call(
            ops::FillSecret {
                tab_id: tab.clone(),
                target,
                text: text.to_owned(),
                origins: types::FieldOrigins {
                    top_origin: origin.clone(),
                    frame_origin: origin.clone(),
                    form_action_origin: origin,
                },
                password,
            },
            None,
        )?)
    }
}

fn a_read_only_field_is_never_a_field_to_fill(ctx: &mut CaseContext<'_>) -> CaseOutcome {
    let mut pages = SignInPages::set_up(ctx)?;
    for page in PAGES {
        ctx.subtest(page.path, |ctx| {
            let tab = pages.opened(page.path)?;
            let form = pages.form(&tab, page.rules)?;
            let named = pages.named(&tab, page.ids, &form)?;
            close_tab(&mut pages.driver, &tab)?;
            ctx.assert_eq(page.found, named)
        });
    }
    Ok(())
}

fn a_password_step_with_a_read_only_username_fills_and_submits_the_password(
    ctx: &mut CaseContext<'_>,
) -> CaseOutcome {
    let mut pages = SignInPages::set_up(ctx)?;
    let tab = pages.opened("/password-step")?;
    let form = pages.form(&tab, &[])?;
    ctx.assert_true(form.username.is_none(), "the read-only username was picked")?;
    let read_only = at(&mut pages.driver, &tab, "#username")?;
    ctx.assert_eq(
        SecretFill::Untypable.as_str(),
        pages.fill(&tab, read_only, USERNAME, false)?.as_str(),
    )?;
    let (Some(password), Some(submit)) = (form.password, form.submit) else {
        return Err(CaseError::Failed(
            "the password step showed no password field or submit button".into(),
        ));
    };
    ctx.assert_eq(
        SecretFill::Filled.as_str(),
        pages.fill(&tab, password, PASSWORD, true)?.as_str(),
    )?;
    pages.server.clear_reported();
    pages.driver.call(
        ops::Click {
            tab_id: tab.clone(),
            target: submit,
            point: None,
        },
        None,
    )?;
    ctx.assert_eq(
        json!({"kind": "submit", "form": "kc-form-login", "username": USERNAME,
               "password": PASSWORD}),
        pages.server.report()?,
    )
}
