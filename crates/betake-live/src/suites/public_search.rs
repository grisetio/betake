use std::collections::BTreeMap;

use crate::registry::{
    CaseContext, CaseError, CaseOutcome, EngineScope, Lane, LiveCaseSpec, LiveSuiteSpec, shown,
};
use crate::suites::slice3_helpers::search::SEARCH_ENGINES;
use crate::suites::slice3_helpers::{assert_at_least, count_f64, items, text, truthy};

const PUBLIC_ENV: &str = "BETAKE_PUBLIC_SEARCH";
const QUERY: &str = "python programming language";
const PUBLIC_CHECK_TIMEOUT: &str = "90s";

pub const SUITE: LiveSuiteSpec = LiveSuiteSpec::new(
    "tests.test_live_public_search",
    "PublicSearchEngineTests",
    EngineScope::PublicTarget {
        opt_in_env: PUBLIC_ENV,
    },
    Lane::Parallel,
    &[
        LiveCaseSpec::new("test_duckduckgo", duckduckgo),
        LiveCaseSpec::new("test_bing", bing),
    ],
);

fn check(ctx: &mut CaseContext<'_>, name: &str) -> CaseOutcome {
    let (_, host, url_template) = SEARCH_ENGINES
        .iter()
        .find(|(known, _, _)| *known == name)
        .copied()
        .ok_or_else(|| CaseError::error("StopIteration", shown(&name)))?;
    let fields = [
        ("host".to_owned(), host.to_owned()),
        ("url_template".to_owned(), url_template.to_owned()),
    ]
    .into_iter()
    .collect();
    ctx.search_engines = Some(BTreeMap::from([(name.to_owned(), fields)]));
    let result = ctx.with_broker(true, |ctx| {
        let session = ctx.session_name("agent");
        ctx.session_result(
            &session,
            &["search", QUERY, "--timeout", PUBLIC_CHECK_TIMEOUT],
        )
    })?;
    let shown_result = result.to_string();
    ctx.assert_eq_msg(name, &result["engine"], &shown_result)?;
    let results = items(&result["results"]);
    assert_at_least(ctx, count_f64(results.len()), 3.0, &shown_result)?;
    for item in results {
        let url = text(&item["url"]);
        let scheme = url
            .strip_prefix("https://")
            .or_else(|| url.strip_prefix("http://"));
        if scheme.is_none() {
            return ctx.fail(format!(
                "Regex didn't match: '^https?://' not found in {}",
                shown(&url)
            ));
        }
        let netloc = url
            .split('/')
            .nth(2)
            .ok_or_else(|| CaseError::error("IndexError", "list index out of range"))?;
        ctx.assert_not_contains(host, netloc)?;
        ctx.assert_true(truthy(&item["title"]), "")?;
    }
    Ok(())
}

fn duckduckgo(ctx: &mut CaseContext<'_>) -> CaseOutcome {
    check(ctx, "duckduckgo")
}

fn bing(ctx: &mut CaseContext<'_>) -> CaseOutcome {
    check(ctx, "bing")
}
