use std::io::{self, Read, Write};
use std::os::unix::fs::DirBuilderExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::JoinHandle;
use std::time::Duration;

use crate::clock;
use crate::json::{self, Value};

pub const VAULT_VARIABLE: &str = "BETAKE_VAULT_SOCKET";
const SOCKET_NAME: &str = "betake.sock";
const LINE_LIMIT: usize = 65_536;
const NONCE_LENGTH: usize = 43;
const NONCE: &str = "<nonce>";
const ACCEPT_POLL: Duration = Duration::from_millis(5);
const READ_TIMEOUT: Duration = Duration::from_secs(10);

pub fn socket_in(directory: &Path) -> PathBuf {
    directory.join(SOCKET_NAME)
}

struct Reply {
    op: String,
    matched: Vec<(String, Value)>,
    reply: Vec<(String, Value)>,
    repeat: bool,
    used: bool,
}

fn replies(script: &Value) -> Vec<Reply> {
    script
        .get("replies")
        .and_then(Value::items)
        .into_iter()
        .flatten()
        .filter_map(|reply| {
            Some(Reply {
                op: reply.get("op")?.as_str()?.to_owned(),
                matched: reply
                    .get("match")
                    .and_then(Value::entries)
                    .cloned()
                    .unwrap_or_default(),
                reply: reply.get("reply")?.entries()?.clone(),
                repeat: matches!(reply.get("repeat"), Some(Value::Bool(true))),
                used: false,
            })
        })
        .collect()
}

fn nonce_shaped(text: &str) -> bool {
    text.len() == NONCE_LENGTH
        && text
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
}

fn normalized(request: &Value) -> Value {
    let Some(entries) = request.entries() else {
        return request.clone();
    };
    Value::Object(
        entries
            .iter()
            .map(|(key, value)| {
                let shaped = key == "nonce" && value.as_str().is_some_and(nonce_shaped);
                let value = if shaped {
                    Value::text(NONCE)
                } else {
                    value.clone()
                };
                (key.clone(), value)
            })
            .collect(),
    )
}

fn read_line(stream: &mut UnixStream) -> Option<Vec<u8>> {
    let mut line = Vec::new();
    let mut byte = [0_u8; 1];
    loop {
        match stream.read(&mut byte) {
            Ok(1) if byte == *b"\n" => return Some(line),
            Ok(1) if line.len() < LINE_LIMIT => line.extend_from_slice(&byte),
            Ok(_) | Err(_) => return None,
        }
    }
}

fn answer(stream: &mut UnixStream, script: &mut [Reply], asked: &Mutex<Vec<Value>>) {
    if stream.set_read_timeout(Some(READ_TIMEOUT)).is_err() {
        return;
    }
    let Some(line) = read_line(stream) else {
        return;
    };
    let request =
        json::parse_bytes(&line).unwrap_or_else(|_| Value::text(&String::from_utf8_lossy(&line)));
    asked
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .push(normalized(&request));
    let op = request
        .get("op")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let found = script.iter_mut().find(|reply| {
        !reply.used
            && reply.op == op
            && reply
                .matched
                .iter()
                .all(|(key, wanted)| request.get(key).is_some_and(|seen| seen.equals(wanted)))
    });
    let Some(found) = found else {
        return;
    };
    found.used = !found.repeat;
    let mut reply = vec![
        ("v".to_owned(), Value::Int(json::Integer::Small(1))),
        (
            "id".to_owned(),
            request.get("id").cloned().unwrap_or(Value::Null),
        ),
    ];
    for (key, value) in &found.reply {
        Value::insert(&mut reply, key, value.clone());
    }
    let mut written = Value::Object(reply).compact().into_bytes();
    written.push(b'\n');
    let _ = stream.write_all(&written);
}

pub struct MockVault {
    stop: Arc<AtomicBool>,
    asked: Arc<Mutex<Vec<Value>>>,
    thread: Option<JoinHandle<()>>,
}

impl MockVault {
    pub fn start(directory: &Path, script: &Value) -> io::Result<Self> {
        std::fs::DirBuilder::new().mode(0o700).create(directory)?;
        let listener = UnixListener::bind(socket_in(directory))?;
        listener.set_nonblocking(true)?;
        let stop = Arc::new(AtomicBool::new(false));
        let asked = Arc::new(Mutex::new(Vec::new()));
        let mut script = replies(script);
        let thread = {
            let stop = Arc::clone(&stop);
            let asked = Arc::clone(&asked);
            std::thread::spawn(move || {
                while !stop.load(Ordering::SeqCst) {
                    match listener.accept() {
                        Ok((mut stream, _)) => {
                            if stream.set_nonblocking(false).is_ok() {
                                answer(&mut stream, &mut script, &asked);
                            }
                        }
                        Err(_) => clock::sleep(ACCEPT_POLL),
                    }
                }
            })
        };
        Ok(Self {
            stop,
            asked,
            thread: Some(thread),
        })
    }

    pub fn asked(&self) -> Value {
        Value::Array(
            self.asked
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .clone(),
        )
    }
}

impl Drop for MockVault {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use std::io::{Read, Write};
    use std::os::unix::net::UnixStream;

    use super::{MockVault, socket_in};
    use crate::json;
    use crate::scratch::Scratch;

    fn ask(directory: &std::path::Path, line: &str) -> String {
        let mut stream = UnixStream::connect(socket_in(directory)).expect("connected");
        stream.write_all(line.as_bytes()).expect("written");
        let mut answer = String::new();
        stream.read_to_string(&mut answer).expect("answer");
        answer
    }

    #[test]
    fn the_mock_vault_answers_by_op_and_match_and_records_every_request() {
        let scratch = Scratch::new("bvt-").expect("scratch");
        let directory = scratch.path().join("vault");
        let script = json::parse(
            r#"{"replies":[{"op":"list_for_origin","match":{"origin":"https://a.test"},"reply":{"ok":true,"items":[]}},{"op":"resolve_fill","reply":{"ok":false,"code":"denied"},"repeat":true}]}"#,
        )
        .expect("script");
        let vault = MockVault::start(&directory, &script).expect("vault");
        let nonce = "A".repeat(43);
        assert_eq!(
            "{\"v\":1,\"id\":\"req-1\",\"ok\":true,\"items\":[]}\n",
            ask(
                &directory,
                "{\"v\":1,\"id\":\"req-1\",\"op\":\"list_for_origin\",\"origin\":\"https://a.test\"}\n"
            )
        );
        assert_eq!(
            "",
            ask(
                &directory,
                "{\"v\":1,\"id\":\"req-2\",\"op\":\"list_for_origin\",\"origin\":\"https://a.test\"}\n"
            )
        );
        let line =
            format!("{{\"v\":1,\"id\":\"req-3\",\"op\":\"resolve_fill\",\"nonce\":\"{nonce}\"}}\n");
        assert!(ask(&directory, &line).contains("denied"));
        assert!(ask(&directory, &line).contains("denied"));
        let asked = vault.asked();
        assert_eq!(4, asked.items().map_or(0, Vec::len));
        let shown = asked.compact();
        assert!(shown.contains("<nonce>"), "{shown}");
        assert!(!shown.contains(&nonce), "{shown}");
        drop(vault);
    }
}
