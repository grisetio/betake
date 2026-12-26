use betake_adapter_protocol::{TabId, ops};
use betake_core::Span;
use betake_protocol::{Object, Value};

use crate::broker::Broker;
use crate::engine::call;
use crate::failure::RequestFailure;
use crate::observation::{At, integer, milliseconds};

const QUIET_MS: u64 = 500;
const SETTLE_TIMEOUT_MS: u64 = 3_000;
const REQUEST_HOLD: Span = Span::from_secs(10);
const REQUEST_POLL: Span = Span::from_millis(100);

impl Broker {
    pub(crate) async fn wait_idle(
        &self,
        at: At<'_>,
        tab: &TabId,
    ) -> Result<Object, RequestFailure> {
        let quiet = Span::from_millis(QUIET_MS);
        loop {
            let started = self.clock.monotonic();
            let loading = |now| {
                at.link
                    .with_mirrors(|mirrors| mirrors.requests_in_flight(tab, REQUEST_HOLD, now) > 0)
            };
            if loading(started) {
                self.clock
                    .sleep_until(started.saturating_add(REQUEST_POLL))
                    .await;
                continue;
            }
            call(
                at.link,
                ops::Settle {
                    tab_id: tab.clone(),
                    include_frames: true,
                    quiet_ms: milliseconds(QUIET_MS),
                    timeout_ms: milliseconds(SETTLE_TIMEOUT_MS),
                },
                at.deadline().as_ref(),
            )
            .await?;
            let settled = self.clock.monotonic();
            let since_change = at
                .link
                .with_mirrors(|mirrors| mirrors.since_request_change(tab, settled));
            if loading(settled) || since_change.is_some_and(|since| since < quiet) {
                self.clock.sleep_until(started.saturating_add(quiet)).await;
                continue;
            }
            let mut result = Object::new();
            let open = at.link.with_mirrors(|mirrors| mirrors.open_requests(tab));
            if open > 0 {
                result.insert("open_requests", integer(open));
            }
            if settled.saturating_since(started) >= Span::from_millis(SETTLE_TIMEOUT_MS) {
                result.insert("changing", Value::Bool(true));
            }
            return Ok(result);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::rc::Rc;

    use betake_core::Command;
    use serde_json::{Value, json};

    use crate::broker::Broker;
    use crate::json::compact;
    use crate::requests::Recorded;
    use crate::workspace::tests::{
        Scripted, advance, ask_within, created, failed, scenario, session, settle, succeeded,
    };

    const SECOND_US: u64 = 1_000_000;

    fn network(event: &str, request: &str) -> Value {
        json!({"event": format!("network_request_{event}"),
               "data": {"tab_id": "tab-1", "request": request}})
    }

    fn quiet(repeat: bool, send: &[Value]) -> Value {
        json!({"operation": "settle", "result": null, "send": send, "repeat": repeat})
    }

    fn script(name: &str, waits: Vec<Value>) -> Scripted {
        let mut replies = vec![
            json!({"operation": "start", "result": null}),
            created("tab-1"),
            json!({"operation": "inertness", "repeat": true,
                   "result": {"dialogs": [], "inert_controls": 0}}),
        ];
        replies.extend(waits);
        replies.push(json!({"operation": "stop", "result": null}));
        Scripted::able(name, &["core", "observe"], &Value::Array(replies))
    }

    async fn waited(broker: &Rc<Broker>, us: u64) -> Rc<Recorded> {
        let waiting = ask_within(
            broker,
            session("idle"),
            "r1",
            Command::PageWaitIdle { tab: None },
            Some(30_000),
        );
        let alongside = async {
            settle(broker).await;
            advance(broker, us).await;
            settle(broker).await;
        };
        tokio::join!(waiting, alongside).0
    }

    fn result(waited: &Rc<Recorded>) -> Value {
        serde_json::from_slice(&compact(succeeded(waited)).unwrap()).unwrap()
    }

    fn settles(script: &Scripted) -> usize {
        let asked = script.asked();
        asked.iter().filter(|call| call[0] == "settle").count()
    }

    #[test]
    fn a_page_with_no_requests_is_idle_after_one_settle() {
        let script = script("idle-static", vec![quiet(false, &[])]);
        scenario(&script, |broker| async move {
            assert_eq!(result(&waited(&broker, 1).await), json!({}));
        });
        let settled = script.asked().into_iter().find(|call| call[0] == "settle");
        assert_eq!(
            settled.unwrap()[1],
            json!({"tab_id": "tab-1", "include_frames": true, "quiet_ms": 500, "timeout_ms": 3_000})
        );
    }

    #[test]
    fn a_request_that_ran_during_the_settle_starts_the_quiet_time_again() {
        let ran = [network("started", "a"), network("ended", "a")];
        let script = script("idle-restarts", vec![quiet(false, &ran), quiet(false, &[])]);
        scenario(&script, |broker| async move {
            assert_eq!(result(&waited(&broker, SECOND_US / 2).await), json!({}));
        });
        assert_eq!(settles(&script), 2);
    }

    #[test]
    fn a_request_stops_holding_the_wait_after_ten_seconds_and_is_counted() {
        let script = script(
            "idle-poll",
            vec![
                quiet(false, &[network("started", "poll")]),
                quiet(false, &[]),
            ],
        );
        scenario(&script, |broker| async move {
            let started = broker.clock.monotonic();
            let waited = waited(&broker, 10 * SECOND_US).await;
            assert_eq!(result(&waited), json!({"open_requests": 1}));
            let elapsed = broker.clock.monotonic().saturating_since(started);
            assert_eq!(elapsed.as_micros(), 10 * SECOND_US);
        });
        assert_eq!(settles(&script), 2);
    }

    #[test]
    fn a_page_that_never_stops_loading_fails_the_wait_at_its_timeout() {
        let ran = [network("started", "a"), network("ended", "a")];
        let script = script("idle-never", vec![quiet(true, &ran)]);
        scenario(&script, |broker| async move {
            assert_eq!(
                failed(waited(&broker, 30 * SECOND_US).await.as_ref()),
                (
                    "wait_timeout".to_owned(),
                    "the page kept loading for the whole wait; read shows what it has so far"
                        .to_owned()
                )
            );
        });
        assert_eq!(settles(&script), 61);
    }
}
