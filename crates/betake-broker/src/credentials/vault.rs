use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::path::PathBuf;

use betake_adapter_protocol::SecretText;
use betake_adapter_protocol::types::CaptureOrigins;
use betake_core::SessionId;
use betake_core::time::Span;
use betake_protocol::{Integer, JsonString, Object, Value, decode_payload};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::UnixStream;
use zeroize::{Zeroize, Zeroizing};

use crate::clock::Clock;
use crate::json::compact;
use crate::race::{First, first};

pub const VAULT_LINE_LIMIT: usize = 65_536;
const VAULT_VERSION: i64 = 1;
pub(crate) const ANSWER_MS: u64 = 15_000;
const READ_CHUNK: usize = 4096;

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum VaultError {
    #[error("no vault socket is configured")]
    NotConfigured,
    #[error("the vault socket did not answer")]
    Unreachable,
    #[error("the vault did not answer in time")]
    TimedOut,
    #[error("the vault answered past the line limit")]
    TooLong,
    #[error("the vault answered a malformed line")]
    Malformed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum CaptureVaultError {
    #[error("no vault socket is configured")]
    NotConfigured,
    #[error("the vault socket did not answer")]
    Unreachable,
    #[error("the captured value exceeds the vault line limit")]
    LineTooLong,
    #[error("the vault did not confirm a capture it may have received")]
    Ambiguous,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Pending {
    pub session: SessionId,
    pub vault_session: String,
    pub origin: String,
    pub item: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CaptureLimits {
    pub min_bytes: usize,
    pub max_bytes: usize,
    pub ttl_secs: u64,
    pub available_slots: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CaptureCheck {
    Ready(CaptureLimits),
    Refused(Option<String>),
}

pub struct CaptureSubmission<'a> {
    pub origins: &'a CaptureOrigins,
    pub session_id: &'a str,
    pub tab_id: &'a str,
    pub label: Option<&'a str>,
    pub value: &'a SecretText,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HeldNonce {
    pub value: String,
    pub active: bool,
}

pub struct VaultClient {
    socket: Option<PathBuf>,
    clock: Clock,
    asked: Cell<u64>,
    pending: RefCell<HashMap<Pending, HeldNonce>>,
}

async fn exchange(socket: &PathBuf, line: &[u8]) -> Result<Vec<u8>, VaultError> {
    let mut stream = UnixStream::connect(socket)
        .await
        .map_err(|_| VaultError::Unreachable)?;
    stream
        .write_all(line)
        .await
        .map_err(|_| VaultError::Unreachable)?;
    read_answer(&mut stream).await
}

async fn read_answer(stream: &mut UnixStream) -> Result<Vec<u8>, VaultError> {
    let mut answer = Vec::new();
    let mut chunk = [0_u8; READ_CHUNK];
    loop {
        let read = stream
            .read(&mut chunk)
            .await
            .map_err(|_| VaultError::Unreachable)?;
        let Some(received) = chunk.get(..read) else {
            return Err(VaultError::Malformed);
        };
        if read == 0 {
            return Err(VaultError::Unreachable);
        }
        if let Some(end) = received.iter().position(|byte| *byte == b'\n') {
            answer.extend_from_slice(received.get(..end).unwrap_or_default());
            return if answer.len() > VAULT_LINE_LIMIT {
                Err(VaultError::TooLong)
            } else {
                Ok(answer)
            };
        }
        answer.extend_from_slice(received);
        if answer.len() > VAULT_LINE_LIMIT {
            return Err(VaultError::TooLong);
        }
    }
}

fn escaped_len(text: &str) -> usize {
    text.chars()
        .map(|character| match character {
            '"' | '\\' | '\n' | '\r' | '\t' | '\u{8}' | '\u{c}' => 2,
            '\0'..='\u{1f}' => 6,
            other => other.len_utf8(),
        })
        .sum::<usize>()
        + 2
}

fn push_escaped(line: &mut Vec<u8>, text: &str) {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    line.push(b'"');
    let mut encoded = [0_u8; 4];
    for character in text.chars() {
        match character {
            '"' => line.extend_from_slice(b"\\\""),
            '\\' => line.extend_from_slice(b"\\\\"),
            '\n' => line.extend_from_slice(b"\\n"),
            '\r' => line.extend_from_slice(b"\\r"),
            '\t' => line.extend_from_slice(b"\\t"),
            '\u{8}' => line.extend_from_slice(b"\\b"),
            '\u{c}' => line.extend_from_slice(b"\\f"),
            '\0'..='\u{1f}' => {
                let code = usize::from(u8::try_from(u32::from(character)).unwrap_or(0));
                line.extend_from_slice(b"\\u00");
                line.push(HEX.get(code >> 4).copied().unwrap_or(b'0'));
                line.push(HEX.get(code & 0xf).copied().unwrap_or(b'0'));
            }
            other => line.extend_from_slice(other.encode_utf8(&mut encoded).as_bytes()),
        }
    }
    encoded.zeroize();
    line.push(b'"');
}

fn capture_line(id: &str, submission: &CaptureSubmission<'_>) -> Option<Zeroizing<Vec<u8>>> {
    let mut fields: Vec<(&str, &str)> = vec![
        ("id", id),
        ("op", "capture_secret"),
        ("origin", &submission.origins.top_origin),
        ("frame_origin", &submission.origins.frame_origin),
        ("session_id", submission.session_id),
        ("tab_id", submission.tab_id),
    ];
    if let Some(label) = submission.label {
        fields.push(("label", label));
    }
    fields.push(("value", submission.value.as_str()));
    let opening = format!("{{\"v\":{VAULT_VERSION}");
    let length = opening.len()
        + fields
            .iter()
            .map(|(key, value)| 2 + escaped_len(key) + escaped_len(value))
            .sum::<usize>()
        + 2;
    if length > VAULT_LINE_LIMIT {
        return None;
    }
    let mut line = Zeroizing::new(Vec::with_capacity(length));
    line.extend_from_slice(opening.as_bytes());
    for (key, value) in fields {
        line.push(b',');
        push_escaped(&mut line, key);
        line.push(b':');
        push_escaped(&mut line, value);
    }
    line.extend_from_slice(b"}\n");
    (line.len() == length).then_some(line)
}

fn count(answer: &Object, key: &str) -> Option<u64> {
    match answer.get(key) {
        Some(Value::Integer(number)) => number.as_i64().and_then(|n| u64::try_from(n).ok()),
        Some(
            Value::Null
            | Value::Bool(_)
            | Value::Float(_)
            | Value::String(_)
            | Value::Array(_)
            | Value::Object(_),
        )
        | None => None,
    }
}

fn code_of(answer: &Object) -> Option<String> {
    match answer.get("code") {
        Some(Value::String(code)) => code.to_utf8(),
        Some(
            Value::Null
            | Value::Bool(_)
            | Value::Integer(_)
            | Value::Float(_)
            | Value::Array(_)
            | Value::Object(_),
        )
        | None => None,
    }
}

fn limits(answer: &Object) -> Option<CaptureLimits> {
    let size = |key| count(answer, key).and_then(|found| usize::try_from(found).ok());
    Some(CaptureLimits {
        min_bytes: size("min_bytes")?,
        max_bytes: size("max_bytes")?,
        ttl_secs: count(answer, "ttl_secs")?,
        available_slots: size("available_slots")?,
    })
}

fn answers(answer: &Object, id: &str) -> bool {
    let echoed = matches!(answer.get("id"), Some(Value::String(echoed)) if echoed.to_utf8().as_deref() == Some(id));
    version_of(answer) == Some(VAULT_VERSION) && echoed
}

fn version_of(answer: &Object) -> Option<i64> {
    match answer.get("v") {
        Some(Value::Integer(version)) => version.as_i64(),
        Some(
            Value::Null
            | Value::Bool(_)
            | Value::Float(_)
            | Value::String(_)
            | Value::Array(_)
            | Value::Object(_),
        )
        | None => None,
    }
}

impl VaultClient {
    pub fn new(socket: Option<PathBuf>, clock: Clock) -> Self {
        Self {
            socket,
            clock,
            asked: Cell::new(0),
            pending: RefCell::new(HashMap::new()),
        }
    }

    pub fn held_nonce(&self, key: &Pending) -> Option<HeldNonce> {
        self.pending.borrow().get(key).cloned()
    }

    pub fn hold_pending_nonce(&self, key: Pending, value: String) {
        self.pending.borrow_mut().insert(
            key,
            HeldNonce {
                value,
                active: false,
            },
        );
    }

    pub fn hold_active_nonce(&self, key: Pending, value: String) {
        self.pending.borrow_mut().insert(
            key,
            HeldNonce {
                value,
                active: true,
            },
        );
    }

    pub fn release_nonce(&self, key: &Pending) {
        self.pending.borrow_mut().remove(key);
    }

    fn next_id(&self) -> String {
        let number = self.asked.get().saturating_add(1);
        self.asked.set(number);
        format!("req-{number}")
    }

    pub async fn capture_check(
        &self,
        origins: &CaptureOrigins,
        session_id: &str,
    ) -> Result<CaptureCheck, VaultError> {
        let mut fields = Object::new();
        fields.insert(
            "origin",
            Value::String(JsonString::from(origins.top_origin.as_str())),
        );
        fields.insert(
            "frame_origin",
            Value::String(JsonString::from(origins.frame_origin.as_str())),
        );
        fields.insert("session_id", Value::String(JsonString::from(session_id)));
        let answer = self.ask("capture_check", fields).await?;
        if answer.get("ok") == Some(&Value::Bool(true)) {
            return limits(&answer)
                .map(CaptureCheck::Ready)
                .ok_or(VaultError::Malformed);
        }
        Ok(CaptureCheck::Refused(code_of(&answer)))
    }

    pub async fn capture_secret(
        &self,
        submission: &CaptureSubmission<'_>,
    ) -> Result<Object, CaptureVaultError> {
        let socket = self
            .socket
            .as_ref()
            .ok_or(CaptureVaultError::NotConfigured)?;
        let id = self.next_id();
        let line = capture_line(&id, submission).ok_or(CaptureVaultError::LineTooLong)?;
        let _busy = self.clock.busy();
        let until = self
            .clock
            .monotonic()
            .saturating_add(Span::from_millis(ANSWER_MS));
        let connected = first(UnixStream::connect(socket), self.clock.sleep_until(until)).await;
        let mut stream = match connected {
            First::Left(Ok(stream)) => stream,
            First::Left(Err(_)) | First::Right(()) => return Err(CaptureVaultError::Unreachable),
        };
        let talked = async {
            stream
                .write_all(&line)
                .await
                .map_err(|_| VaultError::Unreachable)?;
            read_answer(&mut stream).await
        };
        let answered = match first(talked, self.clock.sleep_until(until)).await {
            First::Left(Ok(answered)) => answered,
            First::Left(Err(_)) | First::Right(()) => return Err(CaptureVaultError::Ambiguous),
        };
        drop(line);
        let answer = decode_payload(&answered).map_err(|_| CaptureVaultError::Ambiguous)?;
        if !answers(&answer, &id) {
            return Err(CaptureVaultError::Ambiguous);
        }
        Ok(answer)
    }

    pub async fn ask(&self, op: &str, fields: Object) -> Result<Object, VaultError> {
        let _busy = self.clock.busy();
        self.ask_with_timeout(op, fields, Span::from_millis(ANSWER_MS))
            .await
    }

    pub async fn ask_with_timeout(
        &self,
        op: &str,
        fields: Object,
        timeout: Span,
    ) -> Result<Object, VaultError> {
        let socket = self.socket.as_ref().ok_or(VaultError::NotConfigured)?;
        let id = self.next_id();
        let mut request = Object::new();
        request.insert("v", Value::Integer(Integer::from(VAULT_VERSION)));
        request.insert("id", Value::String(JsonString::from(id.as_str())));
        request.insert("op", Value::String(JsonString::from(op)));
        for (key, value) in fields.iter() {
            request.insert(key.clone(), value.clone());
        }
        let mut line = compact(&request).ok_or(VaultError::Malformed)?;
        if line.len() > VAULT_LINE_LIMIT {
            return Err(VaultError::TooLong);
        }
        line.push(b'\n');
        let until = self.clock.monotonic().saturating_add(timeout);
        let answered = match first(exchange(socket, &line), self.clock.sleep_until(until)).await {
            First::Left(answered) => answered?,
            First::Right(()) => return Err(VaultError::TimedOut),
        };
        let answer = decode_payload(&answered).map_err(|_| VaultError::Malformed)?;
        if !answers(&answer, &id) {
            return Err(VaultError::Malformed);
        }
        Ok(answer)
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::rc::Rc;

    use betake_core::time::Span;
    use betake_protocol::{ClockCommand, ClockStep, JsonString, Microseconds, Object, Value};
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
    use tokio::net::UnixListener;

    use super::{VAULT_LINE_LIMIT, VaultClient, VaultError};
    use crate::clock::Clock;
    use crate::tasks::Tasks;

    fn socket(name: &str) -> PathBuf {
        let directory =
            std::env::temp_dir().join(format!("betake-vault-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&directory);
        std::fs::create_dir_all(&directory).expect("directory");
        directory.join("v.sock")
    }

    async fn serve_once(listener: UnixListener, answer: impl Fn(&str) -> Vec<u8>) -> String {
        let (stream, _) = listener.accept().await.expect("accept");
        let (reader, mut writer) = stream.into_split();
        let mut line = String::new();
        BufReader::new(reader)
            .read_line(&mut line)
            .await
            .expect("line");
        writer.write_all(&answer(&line)).await.expect("answer");
        line
    }

    fn run<T>(work: impl std::future::Future<Output = T>) -> T {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("runtime")
            .block_on(tokio::task::LocalSet::new().run_until(work))
    }

    fn fields() -> Object {
        let mut fields = Object::new();
        fields.insert(
            "origin",
            Value::String(JsonString::from("https://a.example")),
        );
        fields
    }

    #[test]
    fn a_request_is_one_versioned_line_and_the_answer_must_echo_its_id() {
        let path = socket("echo");
        run(async {
            let listener = UnixListener::bind(&path).expect("bind");
            let client = VaultClient::new(Some(path.clone()), Clock::system());
            let served = serve_once(listener, |_| {
                b"{\"v\":1,\"id\":\"req-1\",\"ok\":true,\"items\":[]}\n".to_vec()
            });
            let (answer, line) = tokio::join!(client.ask("list_for_origin", fields()), served);
            assert_eq!(
                "{\"v\":1,\"id\":\"req-1\",\"op\":\"list_for_origin\",\"origin\":\"https://a.example\"}\n",
                line
            );
            assert_eq!(Some(&Value::Bool(true)), answer.expect("answer").get("ok"));
        });
    }

    #[test]
    fn a_wrong_id_an_oversized_line_or_no_socket_fails_without_a_payload() {
        let path = socket("wrong");
        run(async {
            let listener = UnixListener::bind(&path).expect("bind");
            let client = VaultClient::new(Some(path.clone()), Clock::system());
            let served = serve_once(listener, |_| {
                b"{\"v\":1,\"id\":\"req-9\",\"ok\":true}\n".to_vec()
            });
            let (answer, _) = tokio::join!(client.ask("list_for_origin", fields()), served);
            assert_eq!(Err(VaultError::Malformed), answer);
        });
        let path = socket("long");
        run(async {
            let listener = UnixListener::bind(&path).expect("bind");
            let client = VaultClient::new(Some(path.clone()), Clock::system());
            let served = serve_once(listener, |_| vec![b'x'; VAULT_LINE_LIMIT + 2]);
            let (answer, _) = tokio::join!(client.ask("list_for_origin", fields()), served);
            assert_eq!(Err(VaultError::TooLong), answer);
        });
        run(async {
            let client = VaultClient::new(Some(socket("absent")), Clock::system());
            assert_eq!(
                Err(VaultError::Unreachable),
                client.ask("list_for_origin", fields()).await
            );
            let unset = VaultClient::new(None, Clock::system());
            assert_eq!(
                Err(VaultError::NotConfigured),
                unset.ask("list_for_origin", fields()).await
            );
        });
    }

    #[test]
    fn a_waiting_ask_answers_in_time_and_times_out_only_when_its_own_span_passes() {
        let path = socket("wait-answered");
        run(async {
            let listener = UnixListener::bind(&path).expect("bind");
            let client = VaultClient::new(Some(path.clone()), Clock::system());
            let served = serve_once(listener, |_| {
                b"{\"v\":1,\"id\":\"req-1\",\"ok\":true}\n".to_vec()
            });
            let (answer, _) = tokio::join!(
                client.ask_with_timeout("resolve_fill", fields(), Span::from_secs(50)),
                served
            );
            assert_eq!(Some(&Value::Bool(true)), answer.expect("answer").get("ok"));
        });
        let path = socket("wait-silent");
        run(async {
            let listener = UnixListener::bind(&path).expect("bind");
            let serving = Tasks::default();
            serving.spawn(async move {
                let (stream, _) = listener.accept().await.expect("accept");
                std::future::pending::<()>().await;
                drop(stream);
            });
            let clock = Clock::controllable();
            let controls = Rc::clone(clock.controls().expect("a controllable clock"));
            let client = VaultClient::new(Some(path.clone()), clock);
            let span_us = 50_000_000;
            let stepping = async {
                controls
                    .answer(ClockCommand::Read {
                        until_wait_us: Microseconds::new(span_us),
                    })
                    .await;
                let before = controls
                    .answer(ClockCommand::Advance {
                        us: ClockStep::new(span_us - 1).expect("a step"),
                    })
                    .await;
                assert_eq!(1, before.waits_us.len());
                controls
                    .answer(ClockCommand::Advance {
                        us: ClockStep::new(1).expect("a step"),
                    })
                    .await;
            };
            let (answer, ()) = tokio::join!(
                client.ask_with_timeout("resolve_fill", fields(), Span::from_micros(span_us)),
                stepping
            );
            assert_eq!(Err(VaultError::TimedOut), answer);
        });
    }
}
