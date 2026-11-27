use std::future::{Future, poll_fn};
use std::pin::Pin;
use std::sync::Arc;
use std::task::Poll;
use std::time::Duration;

use betake_adapter_protocol::ops;
use betake_adapter_protocol::types::{
    ElementMatch, LookupKind, ObservationFailure, PageSnapshot, SnapshotDocument, SnapshotEntries,
    SnapshotEntry, SnapshotNode,
};
use serde_json::{Value, json};
use tokio::time::{Instant, sleep};

use crate::backend::Backend;
use crate::page::{Ran, Runner};
use crate::refusal::Refusal;
use crate::scripts;
use crate::server::Shared;
use crate::target::{TOP_FRAME, Target};
use crate::text::squeezed;
use crate::tree::{Entry, Tree};
use crate::values::{
    ARIA_ROLES, FRAME_READY, INTERACTIVE_ROLES, LABEL_CONTROL_ROLES, VALUE_CARRYING_ROLES,
    WAIT_POLL,
};

pub(crate) async fn all<F: Future>(futures: Vec<F>) -> Vec<F::Output> {
    let mut running: Vec<Pin<Box<F>>> = futures.into_iter().map(Box::pin).collect();
    let mut finished: Vec<Option<F::Output>> = running.iter().map(|_| None).collect();
    poll_fn(|context| {
        let mut waiting = false;
        for (future, output) in running.iter_mut().zip(finished.iter_mut()) {
            if output.is_none() {
                match future.as_mut().poll(context) {
                    Poll::Ready(ready) => *output = Some(ready),
                    Poll::Pending => waiting = true,
                }
            }
        }
        if waiting {
            Poll::Pending
        } else {
            Poll::Ready(())
        }
    })
    .await;
    finished.into_iter().flatten().collect()
}

struct Observed {
    url: String,
    document: String,
    entries: Option<Value>,
}

async fn observed<B: Backend>(
    runner: &Runner<'_, B>,
    frame: u32,
    spec: &Value,
    wait: Option<Duration>,
) -> Result<Observed, Ran> {
    let started = Instant::now();
    loop {
        let Value::Object(mut found) = runner
            .run(frame, scripts::OBSERVE, spec.clone(), None)
            .await?
        else {
            return Err(Ran::Malformed);
        };
        match found.get("ready").and_then(Value::as_bool) {
            Some(true) => {
                let (Some(Value::String(document)), Some(Value::String(url))) =
                    (found.remove("document"), found.remove("url"))
                else {
                    return Err(Ran::Malformed);
                };
                return Ok(Observed {
                    url,
                    document,
                    entries: found.remove("entries"),
                });
            }
            Some(false) => {}
            None => return Err(Ran::Malformed),
        }
        if wait.is_some_and(|wait| started.elapsed() >= wait) {
            return Err(Ran::Gone);
        }
        sleep(WAIT_POLL).await;
    }
}

async fn child<B: Backend>(
    runner: &Runner<'_, B>,
    frame: i64,
    spec: &Value,
) -> Result<Option<(u32, Observed)>, Refusal> {
    let Ok(frame) = u32::try_from(frame) else {
        return Ok(None);
    };
    match observed(runner, frame, spec, Some(FRAME_READY)).await {
        Ok(observed) => Ok(Some((frame, observed))),
        Err(Ran::Stale | Ran::Gone | Ran::Thrown | Ran::Malformed) => Ok(None),
        Err(Ran::Refused(refusal)) => Err(refusal),
    }
}

async fn observe<B: Backend>(
    runner: &Runner<'_, B>,
    lookup: Value,
) -> Result<(Tree, Vec<usize>), Ran> {
    let spec = json!({
        "interactive": INTERACTIVE_ROLES,
        "valueRoles": VALUE_CARRYING_ROLES,
        "lookup": lookup,
    });
    let mut tree = Tree::default();
    let top = observed(runner, TOP_FRAME, &spec, None).await?;
    let roots = tree
        .add(top.entries.as_ref(), TOP_FRAME, &top.document)
        .map_err(|_| Ran::Malformed)?;
    let mut pending = vec![roots.clone()];
    while let Some(level) = pending.pop() {
        let holders = tree.holders(&level);
        let children = all(holders
            .iter()
            .map(|(_, frame)| child(runner, *frame, &spec))
            .collect())
        .await;
        for ((holder, frame), observed) in holders.into_iter().zip(children) {
            let shown = observed?.and_then(|(frame, observed)| {
                let roots = tree
                    .add(observed.entries.as_ref(), frame, &observed.document)
                    .ok()?;
                Some((observed.url, roots))
            });
            match shown {
                Some((url, roots)) => {
                    pending.push(roots.clone());
                    tree.hold(holder, url, roots);
                }
                None => {
                    let url = u32::try_from(frame)
                        .ok()
                        .and_then(|frame| runner.url(frame))
                        .unwrap_or_default();
                    tree.hold(holder, url.to_owned(), Vec::new());
                }
            }
        }
    }
    Ok((tree, roots))
}

fn failed(ran: Ran) -> Refusal {
    match ran {
        Ran::Stale => Refusal::Observation(ObservationFailure::TargetDetached),
        Ran::Gone | Ran::Thrown | Ran::Malformed => {
            Refusal::Observation(ObservationFailure::AccessibilityCapture)
        }
        Ran::Refused(refusal) => refusal,
    }
}

fn document(entries: Vec<SnapshotEntry>) -> Result<SnapshotDocument, Refusal> {
    SnapshotEntries::new(entries)
        .map(|entries| SnapshotDocument { entries })
        .map_err(|_| Refusal::Observation(ObservationFailure::AccessibilityCapture))
}

fn whole(mut parts: Vec<SnapshotEntry>) -> Vec<SnapshotEntry> {
    let mut top = parts.iter().filter(|part| part.depth() == 0);
    if let (Some(SnapshotEntry::Node(SnapshotNode { role, .. })), None) = (top.next(), top.next())
        && role == "document"
    {
        return parts;
    }
    for part in &mut parts {
        match part {
            SnapshotEntry::Node(node) => node.depth += 1,
            SnapshotEntry::Frame(frame) => frame.depth += 1,
        }
    }
    parts.insert(
        0,
        SnapshotEntry::Node(SnapshotNode {
            depth: 0,
            role: "document".to_owned(),
            name: None,
            states: Vec::new(),
            target: None,
            interactive: false,
        }),
    );
    parts
}

pub(crate) async fn capture<B: Backend>(
    core: Arc<Shared<B>>,
    call: ops::Capture,
) -> Result<PageSnapshot, Refusal> {
    let runner = Runner::open(&core, &call.tab_id).await?;
    let (mut tree, roots) = observe(&runner, Value::Null).await.map_err(failed)?;
    let entries = match &call.target {
        None => whole(tree.parts(&roots)),
        Some(token) => {
            let detached = Refusal::Observation(ObservationFailure::TargetDetached);
            let Some(target) = Target::parse(token) else {
                return Err(detached);
            };
            match tree.find(&roots, &target) {
                Some(entry) => tree.parts(&[entry]),
                None if runner.connected(&target).await.map_err(failed)? => Vec::new(),
                None => return Err(detached),
            }
        }
    };
    Ok(PageSnapshot {
        url: core.tabs().get(&call.tab_id)?.url.clone(),
        document: document(entries)?,
    })
}

pub(crate) async fn find<B: Backend>(
    core: Arc<Shared<B>>,
    call: ops::Find,
) -> Result<Vec<ElementMatch>, Refusal> {
    if call.limit.is_some_and(|limit| limit <= 0) {
        return Err(Refusal::Observation(ObservationFailure::MalformedCapture));
    }
    let wanted_role = squeezed(&call.query).to_lowercase();
    let wanted_name = call
        .name
        .as_deref()
        .map(|name| squeezed(name).to_lowercase());
    let (lookup, by_role, by_label) = match call.kind {
        LookupKind::Role if !ARIA_ROLES.contains(&wanted_role.as_str()) => return Ok(Vec::new()),
        LookupKind::Role => (
            json!({"kind": "role", "query": wanted_role, "name": wanted_name}),
            true,
            false,
        ),
        LookupKind::Label => (
            json!({"kind": "label", "query": call.query, "name": null}),
            false,
            true,
        ),
        LookupKind::Text => (
            json!({"kind": "text", "query": call.query, "name": null}),
            false,
            false,
        ),
    };
    let runner = Runner::open(&core, &call.tab_id).await?;
    let (mut tree, roots) = observe(&runner, lookup).await.map_err(failed)?;
    let candidate = |entry: &Entry| {
        (!by_role || entry.role == wanted_role)
            && (!by_label || LABEL_CONTROL_ROLES.contains(&entry.role.as_str()))
    };
    Ok(tree.matches(
        &roots,
        call.kind,
        &call.query,
        wanted_name.as_deref(),
        candidate,
        call.limit,
    ))
}

pub(crate) async fn resolve_url<B: Backend>(
    core: Arc<Shared<B>>,
    call: ops::ResolveUrl,
) -> Result<Option<String>, Refusal> {
    let Some(target) = Target::parse(&call.target) else {
        return Err(Refusal::Observation(ObservationFailure::MalformedCapture));
    };
    let runner = Runner::open(&core, &call.tab_id).await?;
    if !runner.connected(&target).await.map_err(failed)? {
        return Err(Refusal::Observation(ObservationFailure::TargetDetached));
    }
    match runner
        .run(target.frame, scripts::LINK_URL, Value::Null, Some(&target))
        .await
        .map_err(failed)?
    {
        Value::Null => Ok(None),
        Value::String(url) => Ok(Some(url)),
        Value::Bool(_) | Value::Number(_) | Value::Array(_) | Value::Object(_) => Err(
            Refusal::Observation(ObservationFailure::AccessibilityCapture),
        ),
    }
}
