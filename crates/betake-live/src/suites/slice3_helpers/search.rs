use crate::registry::{CaseContext, CaseOutcome};

pub fn ordered_search_broker<T>(
    ctx: &mut CaseContext<'_>,
    engines: &[(&str, String, String)],
    body: impl FnOnce(&mut CaseContext<'_>) -> CaseOutcome<T>,
) -> CaseOutcome<T> {
    let records = engines
        .iter()
        .map(|(name, host, url_template)| {
            let fields = [
                ("host".to_owned(), host.clone()),
                ("url_template".to_owned(), url_template.clone()),
            ]
            .into_iter()
            .collect();
            ((*name).to_owned(), fields)
        })
        .collect();
    ctx.search_engines = Some(records);
    ctx.broker(true)?;
    ctx.start_broker()?;
    let result = body(ctx);
    let kept = ctx.running_broker()?.kept;
    if kept {
        return result;
    }
    let stopped = ctx.stop_broker();
    let value = result?;
    stopped.map(|()| value)
}

pub const SEARCH_ENGINES: &[(&str, &str, &str)] = &[
    (
        "duckduckgo",
        "duckduckgo.com",
        "https://duckduckgo.com/?q={query}",
    ),
    (
        "bing",
        "bing.com",
        "https://www.bing.com/search?q={query}&mkt=en-US&setlang=en-US",
    ),
];

pub fn engine_fixture(name: &str) -> Option<&'static [u8]> {
    match name {
        "duckduckgo" => Some(include_bytes!(
            "../../../../../fixtures/search-engines/duckduckgo.html"
        )),
        "bing" => Some(include_bytes!(
            "../../../../../fixtures/search-engines/bing.html"
        )),
        _ => None,
    }
}

pub fn local_engines(origin: &str) -> Vec<(&'static str, String, String)> {
    SEARCH_ENGINES
        .iter()
        .map(|(name, _, _)| {
            (
                *name,
                "127.0.0.1".to_owned(),
                format!("{origin}/engine/{name}?q={{query}}"),
            )
        })
        .collect()
}
