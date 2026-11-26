use std::collections::VecDeque;
use std::future::{Future, ready};
use std::path::PathBuf;
use std::pin::pin;
use std::task::{Context, Poll, Waker};

use betake_adapter_protocol::types::AdapterError;
use betake_firefox::page::{Host, Target};
use betake_firefox::scripts;
use betake_firefox::wire::command::Command;
use betake_firefox::wire::json::Json;
use serde_json::{Map, Number, Value};

pub const ENGINE_TIMEOUT_MS: u64 = 30_000;

pub fn fixture(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures/firefox/page")
        .join(name)
}

pub fn block_on<T>(future: impl Future<Output = T>) -> T {
    let mut future = pin!(future);
    let mut context = Context::from_waker(Waker::noop());
    match future.as_mut().poll(&mut context) {
        Poll::Ready(value) => value,
        Poll::Pending => {
            panic!("a replayed page operation waited on something besides its replies")
        }
    }
}

fn canonical(value: &Value) -> Value {
    match value {
        Value::Number(number) => number
            .as_f64()
            .and_then(Number::from_f64)
            .map_or(Value::Null, Value::Number),
        Value::Array(items) => Value::Array(items.iter().map(canonical).collect()),
        Value::Object(fields) => Value::Object(
            fields
                .iter()
                .map(|(key, item)| (key.clone(), canonical(item)))
                .collect(),
        ),
        Value::Null | Value::Bool(_) | Value::String(_) => value.clone(),
    }
}

pub fn call_key(command: &Command) -> Value {
    let params: Value = serde_json::from_str(&command.params().to_text()).unwrap();
    let mut key = Map::new();
    key.insert("method".to_owned(), Value::from(command.method().as_str()));
    if let Command::PageRun { source, .. } = command {
        let Value::Object(mut fields) = params else {
            panic!("page_run carries an object");
        };
        if let Some((name, _)) = scripts::ALL.iter().find(|(_, text)| text == source) {
            fields.remove("source");
            key.insert("script".to_owned(), Value::from(*name));
        }
        key.extend(fields);
    } else {
        key.insert("params".to_owned(), params);
    }
    canonical(&Value::Object(key))
}

type Respond = Box<dyn FnMut(&Value, u64) -> Value>;
type Took = Box<dyn FnMut(&Value, u64) -> u64>;

pub struct Replay {
    replies: Vec<(Value, VecDeque<Value>)>,
    respond: Option<Respond>,
    took: Option<Took>,
    now_ms: u64,
    pause_overshoot_ms: u64,
    holding_until_ms: u64,
    pub asked: Vec<Value>,
}

impl Replay {
    pub fn new(calls: &[Value]) -> Self {
        let mut replies: Vec<(Value, VecDeque<Value>)> = Vec::new();
        for call in calls {
            let mut key = call.as_object().unwrap().clone();
            let reply = key.remove("reply").unwrap();
            let key = canonical(&Value::Object(key));
            match replies.iter_mut().find(|(known, _)| *known == key) {
                Some((_, queued)) => queued.push_back(reply),
                None => replies.push((key, VecDeque::from([reply]))),
            }
        }
        Self {
            replies,
            respond: None,
            took: None,
            now_ms: 0,
            pause_overshoot_ms: 0,
            holding_until_ms: 0,
            asked: Vec::new(),
        }
    }

    pub fn answering(respond: impl FnMut(&Value, u64) -> Value + 'static) -> Self {
        Self {
            respond: Some(Box::new(respond)),
            ..Self::new(&[])
        }
    }

    pub fn calls_taking(mut self, took: impl FnMut(&Value, u64) -> u64 + 'static) -> Self {
        self.took = Some(Box::new(took));
        self
    }

    pub fn pauses_overshooting(mut self, ms: u64) -> Self {
        self.pause_overshoot_ms = ms;
        self
    }

    pub fn holding_until(mut self, ms: u64) -> Self {
        self.holding_until_ms = ms;
        self
    }

    pub fn unused(&self) -> Vec<&Value> {
        self.replies
            .iter()
            .filter(|(_, queued)| !queued.is_empty())
            .map(|(key, _)| key)
            .collect()
    }
}

impl Host for Replay {
    fn call(&mut self, command: Command) -> impl Future<Output = Result<Json, AdapterError>> {
        let key = call_key(&command);
        self.asked.push(key.clone());
        let reply = match &mut self.respond {
            Some(respond) => respond(&key, self.now_ms),
            None => self
                .replies
                .iter_mut()
                .find(|(known, _)| *known == key)
                .and_then(|(_, queued)| queued.pop_front())
                .unwrap_or_else(|| panic!("no recorded reply for {key}")),
        };
        if let Some(took) = &mut self.took {
            self.now_ms += took(&key, self.now_ms);
        }
        ready(Ok(Json::parse(&reply.to_string()).unwrap()))
    }

    fn reveal(&mut self, _: &Target) -> impl Future<Output = Result<(), AdapterError>> {
        ready(Ok(()))
    }

    fn pause(&mut self, ms: u64) -> impl Future<Output = ()> {
        self.now_ms += ms.saturating_add(self.pause_overshoot_ms);
        ready(())
    }

    fn now_ms(&self) -> u64 {
        self.now_ms
    }

    fn engine_timeout_ms(&self) -> u64 {
        ENGINE_TIMEOUT_MS
    }

    fn requests_holding(&self) -> usize {
        usize::from(self.now_ms < self.holding_until_ms)
    }
}
