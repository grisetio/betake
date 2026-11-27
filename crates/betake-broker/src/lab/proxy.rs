use std::cell::{Cell, RefCell};
use std::ffi::OsString;
use std::net::SocketAddrV4;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::rc::Rc;
use std::time::Duration;

use betake_firefox::python_json::{Json, loads};
use betake_lab_targets::TargetSet;
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::net::{TcpStream, UnixStream};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};
use tokio::sync::Notify;

use crate::tasks::Tasks;

const UNIX_OPTION: &str = "--unix";
const UNIX_ENDPOINT: &str = "unix:";
const MARK_HOST: &str = "betake-lab-mark.invalid";
const ANNOUNCE_WAIT: Duration = Duration::from_secs(10);
const MARK_WAIT: Duration = Duration::from_secs(2);
const EXIT_WAIT: Duration = Duration::from_secs(5);

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Endpoint {
    Loopback(SocketAddrV4),
    Unix(PathBuf),
}

impl Endpoint {
    fn parse(line: &str) -> Option<Self> {
        match line.strip_prefix(UNIX_ENDPOINT) {
            Some(path) => Some(Self::Unix(PathBuf::from(path))),
            None => line.parse().ok().map(Self::Loopback),
        }
    }
}

#[derive(Debug, Default)]
struct Records {
    refused: RefCell<Vec<String>>,
    marked: Cell<u16>,
    arrived: Notify,
}

impl Records {
    fn take_line(&self, line: &str) {
        let Some(Json::Object(members)) = loads(line.as_bytes()) else {
            return;
        };
        let field = |name: &str| {
            members
                .iter()
                .find(|(key, _)| key.to_utf8().as_deref() == Some(name))
                .map(|(_, value)| value)
        };
        let host = match field("host") {
            Some(Json::Text(host)) => host.to_utf8(),
            Some(_) | None => None,
        };
        let port = match field("port") {
            Some(Json::Integer(port)) => port.parse::<u16>().ok(),
            Some(_) | None => None,
        };
        let (Some(host), Some(port)) = (host, port) else {
            return;
        };
        if host == MARK_HOST {
            self.marked.set(port);
        } else {
            self.refused.borrow_mut().push(format!("{host}:{port}"));
        }
        self.arrived.notify_waiters();
    }
}

pub struct LabProxy {
    child: RefCell<Option<Child>>,
    input: RefCell<Option<ChildStdin>>,
    endpoint: Endpoint,
    records: Rc<Records>,
    next_mark: Cell<u16>,
    reading: Tasks,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ProxyFailure {
    #[error("the lab proxy could not start: {0}")]
    Spawn(String),
    #[error("the lab proxy did not name where it listens")]
    Silent,
}

async fn read_records(stdout: BufReader<ChildStdout>, records: Rc<Records>) {
    let mut lines = stdout.lines();
    while let Ok(Some(line)) = lines.next_line().await {
        records.take_line(&line);
    }
}

async fn mark_on<S: AsyncRead + AsyncWrite + Unpin>(mut stream: S, number: u16) {
    let request =
        format!("CONNECT {MARK_HOST}:{number} HTTP/1.1\r\nHost: {MARK_HOST}:{number}\r\n\r\n");
    if stream.write_all(request.as_bytes()).await.is_ok() {
        let mut answer = Vec::new();
        drop(stream.read_to_end(&mut answer).await);
    }
}

impl LabProxy {
    #[expect(
        clippy::disallowed_methods,
        reason = "the proxy is a process that runs on real time, so a silent one is given up whatever the broker clock says"
    )]
    pub async fn start(
        program: &Path,
        targets: &TargetSet,
        socket: Option<&Path>,
    ) -> Result<Self, ProxyFailure> {
        let mut arguments: Vec<OsString> = Vec::new();
        if let Some(socket) = socket {
            arguments.push(UNIX_OPTION.into());
            arguments.push(socket.into());
        }
        arguments.extend(targets.entries().map(OsString::from));
        let mut child = Command::new(program)
            .args(arguments)
            .env_clear()
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .kill_on_drop(true)
            .spawn()
            .map_err(|error| ProxyFailure::Spawn(format!("{}: {error}", program.display())))?;
        let input = child.stdin.take();
        let Some(stdout) = child.stdout.take() else {
            return Err(ProxyFailure::Silent);
        };
        let mut stdout = BufReader::new(stdout);
        let mut line = String::new();
        let announced = tokio::time::timeout(ANNOUNCE_WAIT, stdout.read_line(&mut line)).await;
        let endpoint = match announced {
            Ok(Ok(read)) if read > 0 => Endpoint::parse(line.trim_end()),
            Ok(Ok(_) | Err(_)) | Err(_) => None,
        };
        let Some(endpoint) = endpoint else {
            drop(child.start_kill());
            drop(child.wait().await);
            return Err(ProxyFailure::Silent);
        };
        let records = Rc::new(Records::default());
        let reading = Tasks::default();
        reading.spawn(read_records(stdout, Rc::clone(&records)));
        Ok(Self {
            child: RefCell::new(Some(child)),
            input: RefCell::new(input),
            endpoint,
            records,
            next_mark: Cell::new(0),
            reading,
        })
    }

    pub fn endpoint(&self) -> &Endpoint {
        &self.endpoint
    }

    pub fn seen(&self) -> usize {
        self.records.refused.borrow().len()
    }

    #[expect(
        clippy::disallowed_methods,
        reason = "the proxy writes its records on real time, so waiting for one is bounded on real time"
    )]
    pub async fn refused_since(&self, seen: usize) -> Vec<String> {
        let number = self.next_mark.get().checked_add(1).unwrap_or(1);
        self.next_mark.set(number);
        let marked = async {
            loop {
                let arrived = self.records.arrived.notified();
                tokio::pin!(arrived);
                arrived.as_mut().enable();
                if self.records.marked.get() == number {
                    return;
                }
                arrived.await;
            }
        };
        let mark = async {
            match &self.endpoint {
                Endpoint::Loopback(address) => {
                    if let Ok(stream) = TcpStream::connect(address).await {
                        mark_on(stream, number).await;
                    }
                }
                Endpoint::Unix(path) => {
                    if let Ok(stream) = UnixStream::connect(path).await {
                        mark_on(stream, number).await;
                    }
                }
            }
        };
        drop(tokio::time::timeout(MARK_WAIT, async { tokio::join!(marked, mark) }).await);
        let mut hosts: Vec<String> = Vec::new();
        for host in self.records.refused.borrow().iter().skip(seen) {
            if !hosts.contains(host) {
                hosts.push(host.clone());
            }
        }
        hosts
    }

    #[expect(
        clippy::disallowed_methods,
        reason = "the proxy is a process that runs on real time, so a wedged one is killed whatever the broker clock says"
    )]
    pub async fn stop(&self) {
        drop(self.input.borrow_mut().take());
        let child = self.child.borrow_mut().take();
        if let Some(mut child) = child
            && tokio::time::timeout(EXIT_WAIT, child.wait()).await.is_err()
        {
            drop(child.start_kill());
            drop(child.wait().await);
        }
        self.reading.abort_and_drain().await;
    }
}

#[cfg(test)]
mod tests {
    use std::net::{Ipv4Addr, SocketAddrV4};
    use std::path::PathBuf;

    use super::{Endpoint, MARK_HOST, Records};

    #[test]
    fn the_proxy_names_a_loopback_port_or_a_unix_socket() {
        assert_eq!(
            Some(Endpoint::Loopback(SocketAddrV4::new(
                Ipv4Addr::LOCALHOST,
                41234
            ))),
            Endpoint::parse("127.0.0.1:41234")
        );
        assert_eq!(
            Some(Endpoint::Unix(PathBuf::from("/tmp/lab/proxy.sock"))),
            Endpoint::parse("unix:/tmp/lab/proxy.sock")
        );
        assert_eq!(None, Endpoint::parse("listening"));
    }

    #[test]
    fn a_record_is_a_refused_host_and_a_mark_is_not() {
        let records = Records::default();
        records.take_line(r#"{"host":"blocked.example","port":80,"time_ms":1}"#);
        records.take_line(&format!(r#"{{"host":"{MARK_HOST}","port":7,"time_ms":2}}"#));
        records.take_line("not json");
        records.take_line(r#"{"host":"invalid","port":443,"time_ms":3}"#);
        assert_eq!(
            vec!["blocked.example:80".to_owned(), "invalid:443".to_owned()],
            *records.refused.borrow()
        );
        assert_eq!(7, records.marked.get());
    }
}
