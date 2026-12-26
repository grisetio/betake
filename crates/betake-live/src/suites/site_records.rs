use serde_json::Value;

use super::slice1_helpers::{rows, text_of};
use super::slice3_helpers::assert_succeeded;
use crate::registry::{CaseContext, CaseError, CaseOutcome};

fn result_of(ctx: &CaseContext<'_>, session: &str, arguments: &[&str]) -> CaseOutcome<Value> {
    let completed = ctx.cli(Some(session), arguments)?;
    assert_succeeded(ctx, &completed)?;
    let payload: Value = serde_json::from_str(&completed.stdout)
        .map_err(|error| CaseError::error("JSONDecodeError", error))?;
    Ok(payload["result"].clone())
}

pub fn page_loads(ctx: &CaseContext<'_>, session: &str) -> CaseOutcome<Vec<Value>> {
    let result = result_of(ctx, session, &["logs", "--full", "--json"])?;
    Ok(rows(&result["records"])
        .iter()
        .rev()
        .filter(|record| record["event_type"] == "page.load")
        .cloned()
        .collect())
}

pub fn loads_of_class(
    ctx: &CaseContext<'_>,
    session: &str,
    page_class: &str,
) -> CaseOutcome<Vec<Value>> {
    Ok(page_loads(ctx, session)?
        .into_iter()
        .filter(|record| record["page_class"] == page_class)
        .collect())
}

pub fn only<T: Clone>(ctx: &CaseContext<'_>, items: &[T]) -> CaseOutcome<T> {
    match items {
        [one] => Ok(one.clone()),
        _ => ctx.fail(format!("expected one item, found {}", items.len())),
    }
}

pub fn detection_report(ctx: &CaseContext<'_>, session: &str) -> CaseOutcome<Value> {
    result_of(ctx, session, &["detection", "report", "--json"])
}

pub fn cooldown_sites(ctx: &CaseContext<'_>, session: &str) -> CaseOutcome<Vec<String>> {
    Ok(rows(&detection_report(ctx, session)?["cooldowns"])
        .iter()
        .map(|cooldown| text_of(&cooldown["site"]))
        .collect())
}
