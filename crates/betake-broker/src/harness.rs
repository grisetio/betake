use betake_core::browser::{Browser, Refusal};
use betake_core::{GateError, SessionId};
use betake_protocol::{HarnessOperation, Object, Value};

use crate::broker::Broker;
use crate::failure::RequestFailure;

impl Broker {
    pub async fn run_harness(
        &self,
        operation: HarnessOperation,
        session: SessionId,
    ) -> Result<Object, RequestFailure> {
        match operation {
            HarnessOperation::EndSession => {
                self.end_session(session).await?;
                Ok(Object::new())
            }
            HarnessOperation::CheckBrowser => {
                let healthy = matches!(self.lifecycle.borrow().browser(), Browser::Running { .. })
                    && self.healthy().await;
                let mut result = Object::new();
                result.insert("healthy", Value::Bool(healthy));
                Ok(result)
            }
        }
    }

    async fn end_session(&self, session: SessionId) -> Result<(), RequestFailure> {
        let has_loaded = self.tabs.borrow().loaded_workspaces().contains(&session);
        if has_loaded && !self.tabs_can_be_closed() {
            return Err(Refusal::Gate(GateError::NotRunning).into());
        }
        let turns = self.turns.borrow_mut().of(session);
        let _turn = turns.acquire_owned().await;
        let has_loaded = self.tabs.borrow().loaded_workspaces().contains(&session);
        self.forget_tabs(session, has_loaded).await?;
        self.drop_session(session);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::rc::Rc;

    use betake_core::Command;
    use serde_json::{Value, json};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::UnixStream;

    use crate::broker::Broker;
    use crate::broker::tests::on_broker;
    use crate::connection::serve;
    use crate::workspace::tests::{Scripted, ask, created, scenario_harness, session, succeeded};

    fn frame(json: &str) -> Vec<u8> {
        let mut frame = u32::try_from(json.len())
            .expect("short")
            .to_be_bytes()
            .to_vec();
        frame.extend_from_slice(json.as_bytes());
        frame
    }

    async fn read_json(stream: &mut UnixStream) -> Value {
        let mut prefix = [0; 4];
        stream.read_exact(&mut prefix).await.expect("prefix");
        let mut payload = vec![0; usize::try_from(u32::from_be_bytes(prefix)).expect("length")];
        stream.read_exact(&mut payload).await.expect("payload");
        serde_json::from_slice(&payload).expect("JSON")
    }

    async fn harness_call(broker: &Rc<Broker>, session: Option<&str>, operation: &str) -> Value {
        let (mut client, server) = UnixStream::pair().expect("pair");
        broker.connections.spawn(serve(Rc::clone(broker), server));
        let mut hello =
            json!({"type": "hello", "protocol": {"major": 1, "minors": [0]}, "role": "harness"});
        if let Some(session) = session {
            hello["session"] = json!(session);
        }
        client
            .write_all(&frame(&hello.to_string()))
            .await
            .expect("hello");
        let first = read_json(&mut client).await;
        if first["type"] != "welcome" {
            return first;
        }
        let request = json!({
            "type": "request",
            "request_id": "h1",
            "operation": operation,
            "arguments": {},
        });
        client
            .write_all(&frame(&request.to_string()))
            .await
            .expect("request");
        read_json(&mut client).await
    }

    #[test]
    fn harness_role_is_refused_without_isolated_test_root() {
        on_broker("harness-refused", |broker, _| async move {
            let reply = harness_call(&broker, None, "harness.check_browser").await;
            assert_eq!(
                json!({
                    "type": "error",
                    "error": {
                        "code": "protocol_violation",
                        "detail": "invalid_handshake: the harness role needs a broker launched in an isolated test root"
                    }
                }),
                reply
            );
        });
    }

    #[test]
    fn harness_checks_browser_health_and_ends_a_session() {
        let script = Scripted::new(
            "harness-ops",
            &json!([
                {"operation": "start", "result": null},
                created("tab-1"),
                {"operation": "check_health", "result": null},
                {"operation": "close_tab", "result": null},
                {"operation": "stop", "result": null}
            ]),
        );
        scenario_harness(&script, |broker| async move {
            let before = harness_call(&broker, None, "harness.check_browser").await;
            assert_eq!(json!({"healthy": false}), before["result"]);

            let opened = ask(
                &broker,
                session("live"),
                "open-tab",
                Command::TabNew {
                    private: false,
                    url: None,
                },
            )
            .await;
            let _ = succeeded(&opened);

            let running = harness_call(&broker, None, "harness.check_browser").await;
            assert_eq!(json!({"healthy": true}), running["result"]);

            let ended = harness_call(&broker, Some("live"), "harness.end_session").await;
            assert_eq!("succeeded", ended["status"]);
            assert_eq!(json!({}), ended["result"]);
            assert!(
                broker
                    .tabs
                    .borrow()
                    .workspace_tab_ids(session("live"))
                    .is_empty()
            );
        });
    }

    #[test]
    fn harness_end_session_propagates_close_tab_failure() {
        let script = Scripted::new(
            "harness-end-session-fails",
            &json!([
                {"operation": "start", "result": null},
                created("tab-1"),
                {"operation": "close_tab", "error": {"kind": "failed", "code": "browser_crashed", "detail": "gone"}},
                {"operation": "stop", "result": null}
            ]),
        );
        scenario_harness(&script, |broker| async move {
            let opened = ask(
                &broker,
                session("live"),
                "open-tab",
                Command::TabNew {
                    private: false,
                    url: None,
                },
            )
            .await;
            let _ = succeeded(&opened);

            let ended = harness_call(&broker, Some("live"), "harness.end_session").await;
            assert_eq!("error", ended["type"]);
            assert_eq!("browser_crashed", ended["error"]["code"]);
            assert!(
                !broker
                    .tabs
                    .borrow()
                    .workspace_tab_ids(session("live"))
                    .is_empty()
            );
        });
    }
}
