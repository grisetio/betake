use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::ffi::OsString;
use std::net::SocketAddrV4;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::rc::Rc;
use std::time::Duration;

use betake_firefox::python_json::{Json, loads};
use betake_lab_targets::TargetSet;
use tokio::io::{
    AsyncBufRead, AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader,
};
use tokio::net::{TcpStream, UnixStream};
use tokio::process::{Child, ChildStdin, Command};
use tokio::sync::Notify;

use crate::tasks::Tasks;

const UNIX_OPTION: &str = "--unix";
const UNIX_ENDPOINT: &str = "unix:";
const MARK_HOST: &str = "betake-lab-mark.invalid";
const ANNOUNCE_WAIT: Duration = Duration::from_secs(10);
const MARK_WAIT: Duration = Duration::from_secs(2);
const EXIT_WAIT: Duration = Duration::from_secs(5);
const MOST_REFUSED: usize = 64;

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
    marked: RefCell<HashSet<u16>>,
    ended: Cell<bool>,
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
            self.marked.borrow_mut().insert(port);
        } else {
            let refused = format!("{host}:{port}");
            let mut kept = self.refused.borrow_mut();
            if kept.len() < MOST_REFUSED && !kept.contains(&refused) {
                kept.push(refused);
            }
        }
        self.arrived.notify_waiters();
    }

    fn end(&self) {
        self.ended.set(true);
        self.arrived.notify_waiters();
    }

    fn reached(&self, mark: u16) -> bool {
        self.ended.get() || self.marked.borrow_mut().remove(&mark)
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

async fn read_records(stdout: impl AsyncBufRead + Unpin, records: Rc<Records>) {
    let mut lines = stdout.lines();
    while let Ok(Some(line)) = lines.next_line().await {
        records.take_line(&line);
    }
    records.end();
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
        Ok(Self::listening(endpoint, Some(child), input, stdout))
    }

    fn listening(
        endpoint: Endpoint,
        child: Option<Child>,
        input: Option<ChildStdin>,
        output: impl AsyncBufRead + Unpin + 'static,
    ) -> Self {
        let records = Rc::new(Records::default());
        let reading = Tasks::default();
        reading.spawn(read_records(output, Rc::clone(&records)));
        Self {
            child: RefCell::new(child),
            input: RefCell::new(input),
            endpoint,
            records,
            next_mark: Cell::new(0),
            reading,
        }
    }

    pub fn endpoint(&self) -> &Endpoint {
        &self.endpoint
    }

    pub async fn flush(&self) {
        self.settle().await;
        self.records.refused.borrow_mut().clear();
    }

    pub async fn refused(&self) -> Vec<String> {
        self.settle().await;
        std::mem::take(&mut *self.records.refused.borrow_mut())
    }

    #[expect(
        clippy::disallowed_methods,
        reason = "the proxy writes its records on real time, so waiting for one is bounded on real time"
    )]
    async fn settle(&self) {
        let number = self.next_mark.get().checked_add(1).unwrap_or(1);
        self.next_mark.set(number);
        self.records.marked.borrow_mut().remove(&number);
        let marked = async {
            loop {
                let arrived = self.records.arrived.notified();
                tokio::pin!(arrived);
                arrived.as_mut().enable();
                if self.records.reached(number) {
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
    use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4};
    use std::path::PathBuf;
    use std::time::Duration;

    use tokio::io::{AsyncReadExt, AsyncWriteExt, BufReader, DuplexStream};
    use tokio::net::{TcpListener, TcpStream};

    use super::{Endpoint, LabProxy, MARK_HOST, MOST_REFUSED, Records};
    use crate::tasks::Tasks;

    fn refusal(host: &str, port: u16) -> String {
        format!("{{\"host\":\"{host}\",\"port\":{port},\"time_ms\":1}}\n")
    }

    fn served<T>(work: impl Future<Output = T>) -> T {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        tokio::task::LocalSet::new().block_on(&runtime, work)
    }

    async fn marked_on(mut connection: TcpStream) -> Option<u16> {
        let mut head = Vec::new();
        while !head.ends_with(b"\r\n\r\n") {
            let mut byte = [0_u8; 1];
            if connection.read(&mut byte).await.ok()? == 0 {
                return None;
            }
            head.extend_from_slice(&byte);
        }
        let head = String::from_utf8(head).ok()?;
        let target = head.split_whitespace().nth(1)?;
        target
            .strip_prefix(MARK_HOST)?
            .strip_prefix(':')?
            .parse()
            .ok()
    }

    async fn fake_proxy(
        listener: TcpListener,
        mut records: DuplexStream,
        mut before_mark: impl FnMut(u16) -> String,
    ) {
        while let Ok((connection, _)) = listener.accept().await {
            let Some(number) = marked_on(connection).await else {
                continue;
            };
            let lines = format!("{}{}", before_mark(number), refusal(MARK_HOST, number));
            if records.write_all(lines.as_bytes()).await.is_err() {
                return;
            }
        }
    }

    fn loopback(listener: &TcpListener) -> Endpoint {
        match listener.local_addr().unwrap() {
            SocketAddr::V4(address) => Endpoint::Loopback(address),
            SocketAddr::V6(_) => panic!("the test binds 127.0.0.1"),
        }
    }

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
    fn a_record_is_a_refused_host_once_and_a_mark_is_not() {
        let records = Records::default();
        records.take_line(r#"{"host":"blocked.example","port":80,"time_ms":1}"#);
        records.take_line(&format!(r#"{{"host":"{MARK_HOST}","port":7,"time_ms":2}}"#));
        records.take_line("not json");
        records.take_line(r#"{"host":"invalid","port":443,"time_ms":3}"#);
        records.take_line(r#"{"host":"blocked.example","port":80,"time_ms":4}"#);
        assert_eq!(
            vec!["blocked.example:80".to_owned(), "invalid:443".to_owned()],
            *records.refused.borrow()
        );
        assert!(!records.reached(6));
        assert!(records.reached(7));
        assert!(!records.reached(7));
    }

    #[test]
    fn a_mark_that_arrives_before_its_waiter_is_still_reached() {
        let records = Records::default();
        records.take_line(&format!(r#"{{"host":"{MARK_HOST}","port":2,"time_ms":1}}"#));
        records.take_line(&format!(r#"{{"host":"{MARK_HOST}","port":1,"time_ms":2}}"#));
        assert!(records.reached(1));
        assert!(records.reached(2));
    }

    #[test]
    fn the_refused_hosts_kept_are_bounded() {
        let records = Records::default();
        for port in 1..=200_u16 {
            records.take_line(&format!(
                r#"{{"host":"h.example","port":{port},"time_ms":1}}"#
            ));
        }
        assert_eq!(MOST_REFUSED, records.refused.borrow().len());
    }

    #[test]
    #[expect(
        clippy::disallowed_methods,
        reason = "the test measures how long a waiter takes to wake"
    )]
    fn a_proxy_whose_output_ends_wakes_its_waiter_at_once() {
        let (refused, took) = served(async {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let endpoint = loopback(&listener);
            drop(listener);
            let (output, mut records) = tokio::io::duplex(4096);
            records
                .write_all(refusal("late.example", 443).as_bytes())
                .await
                .unwrap();
            drop(records);
            let proxy = LabProxy::listening(endpoint, None, None, BufReader::new(output));
            let started = std::time::Instant::now();
            let refused = proxy.refused().await;
            let took = started.elapsed();
            proxy.stop().await;
            (refused, took)
        });
        assert_eq!(vec!["late.example:443".to_owned()], refused);
        assert!(took < Duration::from_secs(1), "{took:?}");
    }

    #[test]
    fn refusals_from_before_a_command_stay_out_of_its_blocked_list() {
        let refused = served(async {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let endpoint = loopback(&listener);
            let (output, mut records) = tokio::io::duplex(4096);
            records
                .write_all(refusal("startup.example", 443).as_bytes())
                .await
                .unwrap();
            let proxy = LabProxy::listening(endpoint, None, None, BufReader::new(output));
            let faking = Tasks::default();
            faking.spawn(fake_proxy(listener, records, |number| {
                if number == 2 {
                    refusal("page.example", 80)
                } else {
                    String::new()
                }
            }));
            proxy.flush().await;
            let refused = proxy.refused().await;
            faking.abort_and_drain().await;
            proxy.stop().await;
            refused
        });
        assert_eq!(vec!["page.example:80".to_owned()], refused);
    }
}
