use std::future::Future;
use std::io::{self, BufRead, BufReader, Write};
use std::net::{Ipv4Addr, SocketAddr};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use betake_lab_proxy::{Listener, Proxy, Resolve, block_on};
use betake_lab_targets::TargetSet;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream, UnixStream};
use tokio::runtime::Builder;
use tokio::sync::Notify;

const ESTABLISHED: &str = "HTTP/1.1 200 Connection Established\r\n\r\n";
const REPLY: &str = "HTTP/1.1 200 OK\r\nContent-Length: 5\r\n\r\nfirst";
const RELAYED: &str = "HTTP/1.1 200 OK\r\nContent-Length: 5\r\nConnection: close\r\n\r\nfirst";
const SWITCHED: &str = "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\n\
    Connection: Upgrade\r\nSec-WebSocket-Accept: s3pPLMBiTxaQ9kYGzzhZRbK+xOo=\r\n\r\n";
const PATIENCE: Duration = Duration::from_secs(20);

#[derive(Clone, Default)]
struct Shared(Arc<Mutex<Vec<u8>>>);

impl Shared {
    fn text(&self) -> String {
        self.0
            .lock()
            .map(|bytes| String::from_utf8_lossy(&bytes).into_owned())
            .unwrap_or_default()
    }

    async fn lines(&self, count: usize) -> String {
        loop {
            let text = self.text();
            if text.lines().count() >= count {
                return text;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    }
}

impl Write for Shared {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.0
            .lock()
            .map_err(|_| io::Error::other("poisoned"))?
            .extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[derive(Clone)]
struct Names {
    looked_up: Shared,
    answers: Vec<(&'static str, SocketAddr)>,
    otherwise: SocketAddr,
}

impl Names {
    fn answering(answer: SocketAddr) -> Self {
        Self {
            looked_up: Shared::default(),
            answers: Vec::new(),
            otherwise: answer,
        }
    }

    fn nowhere() -> Self {
        Self::answering(SocketAddr::from((Ipv4Addr::LOCALHOST, 1)))
    }

    fn with(mut self, name: &'static str, answer: SocketAddr) -> Self {
        self.answers.push((name, answer));
        self
    }
}

impl Resolve for Names {
    async fn lookup(&self, name: &str, port: u16) -> io::Result<Vec<SocketAddr>> {
        writeln!(self.looked_up.clone(), "{name}:{port}")?;
        let answer = self
            .answers
            .iter()
            .find(|(listed, _)| *listed == name)
            .map_or(self.otherwise, |(_, answer)| *answer);
        Ok(vec![answer])
    }
}

#[derive(Clone, Default)]
struct Fixture {
    received: Shared,
    connections: Arc<AtomicUsize>,
}

async fn fixture(reply: &str) -> io::Result<(u16, Fixture)> {
    let reply = reply.to_owned();
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
    let port = listener.local_addr()?.port();
    let fixture = Fixture::default();
    let seen = fixture.clone();
    tokio::spawn(async move {
        while let Ok((mut peer, _)) = listener.accept().await {
            seen.connections.fetch_add(1, Ordering::SeqCst);
            let mut received = seen.received.clone();
            let reply = reply.clone();
            tokio::spawn(async move {
                let mut chunk = [0u8; 1024];
                let mut replied = false;
                while let Ok(read) = peer.read(&mut chunk).await {
                    if read == 0 || received.write_all(&chunk[..read]).is_err() {
                        break;
                    }
                    if !replied {
                        replied = true;
                        let _ = peer.write_all(reply.as_bytes()).await;
                    }
                }
            });
        }
    });
    Ok((port, fixture))
}

async fn start(listener: Listener, targets: &str, names: Names) -> io::Result<Shared> {
    let records = Shared::default();
    let targets = TargetSet::from_configuration(Some(targets)).map_err(io::Error::other)?;
    tokio::spawn(Proxy::run(
        listener,
        targets,
        names,
        Box::new(records.clone()),
        || 7,
    ));
    Ok(records)
}

async fn proxy(targets: &str, names: Names) -> io::Result<(SocketAddr, Shared)> {
    let listener = Listener::on_loopback().await?;
    let address = listener.endpoint()?.parse().map_err(io::Error::other)?;
    Ok((address, start(listener, targets, names).await?))
}

async fn exchange(proxy: SocketAddr, request: &str) -> io::Result<String> {
    let mut client = TcpStream::connect(proxy).await?;
    client.write_all(request.as_bytes()).await?;
    let mut response = String::new();
    client.read_to_string(&mut response).await?;
    Ok(response)
}

async fn expect<S>(stream: &mut S, expected: impl AsRef<[u8]>) -> io::Result<()>
where
    S: AsyncReadExt + Unpin,
{
    let expected = expected.as_ref();
    let mut bytes = vec![0u8; expected.len()];
    stream.read_exact(&mut bytes).await?;
    if bytes == expected {
        Ok(())
    } else {
        Err(io::Error::other(
            String::from_utf8_lossy(&bytes).into_owned(),
        ))
    }
}

async fn finish(mut client: TcpStream) -> io::Result<String> {
    client.shutdown().await?;
    let mut rest = String::new();
    client.read_to_string(&mut rest).await?;
    Ok(rest)
}

fn within<F: Future>(body: F) -> Option<F::Output> {
    let runtime = Builder::new_current_thread().enable_all().build().ok()?;
    runtime
        .block_on(async { tokio::time::timeout(PATIENCE, body).await })
        .ok()
}

fn body(response: &str) -> &str {
    response.split_once("\r\n\r\n").map_or("", |(_, body)| body)
}

#[test]
fn a_refused_name_is_never_looked_up_and_an_admitted_name_is_looked_up_once() {
    within(async {
        let (port, fixture) = fixture(REPLY).await.unwrap();
        let names = Names::answering(SocketAddr::from((Ipv4Addr::LOCALHOST, port)));
        let (proxy, records) = proxy("http://fixture.test:*", names.clone()).await.unwrap();

        let tunnel = exchange(proxy, "CONNECT blocked.test:443 HTTP/1.1\r\n\r\n")
            .await
            .unwrap();
        assert!(tunnel.starts_with("HTTP/1.1 403 Forbidden\r\n"), "{tunnel}");
        assert_eq!(
            "betake lab proxy: blocked.test:443 is not a lab target\n",
            body(&tunnel)
        );
        let plain = exchange(proxy, "GET http://blocked.test/ HTTP/1.1\r\n\r\n")
            .await
            .unwrap();
        assert!(plain.starts_with("HTTP/1.1 403 Forbidden\r\n"), "{plain}");
        let secure_only = exchange(proxy, "GET http://localhost/ HTTP/1.1\r\n\r\n")
            .await
            .unwrap();
        assert!(secure_only.starts_with("HTTP/1.1 403 "), "{secure_only}");
        assert_eq!("", names.looked_up.text());
        assert_eq!(0, fixture.connections.load(Ordering::SeqCst));
        assert_eq!(
            "{\"host\":\"blocked.test\",\"port\":443,\"time_ms\":7}\n\
             {\"host\":\"blocked.test\",\"port\":80,\"time_ms\":7}\n\
             {\"host\":\"localhost\",\"port\":80,\"time_ms\":7}\n",
            records.lines(3).await
        );

        let mut client = TcpStream::connect(proxy).await.unwrap();
        let admitted = "CONNECT Fixture.Test:8443 HTTP/1.1\r\n\r\n\
                        GET / HTTP/1.1\r\nHost: FIXTURE.test:8443\r\n\r\n";
        client.write_all(admitted.as_bytes()).await.unwrap();
        expect(&mut client, ESTABLISHED).await.unwrap();
        expect(&mut client, RELAYED).await.unwrap();
        assert_eq!("", finish(client).await.unwrap());
        assert_eq!("fixture.test.:8443\n", names.looked_up.text());
        assert_eq!(
            "GET / HTTP/1.1\r\nHost: fixture.test:8443\r\nConnection: close\r\n\r\n",
            fixture.received.text()
        );
        assert_eq!(3, records.text().lines().count());
    })
    .unwrap();
}

fn short(value: usize) -> [u8; 2] {
    u16::try_from(value).unwrap_or(u16::MAX).to_be_bytes()
}

fn client_hello(name: Option<&str>) -> Vec<u8> {
    let mut body = vec![3, 3];
    body.extend_from_slice(&[7; 32]);
    body.extend_from_slice(&[0, 0, 2, 0x13, 0x01, 1, 0]);
    let mut extensions = vec![0, 0x2b, 0, 3, 2, 3, 4];
    if let Some(name) = name {
        let mut list = vec![0];
        list.extend_from_slice(&short(name.len()));
        list.extend_from_slice(name.as_bytes());
        extensions.extend_from_slice(&[0, 0]);
        extensions.extend_from_slice(&short(list.len() + 2));
        extensions.extend_from_slice(&short(list.len()));
        extensions.extend_from_slice(&list);
    }
    body.extend_from_slice(&short(extensions.len()));
    body.extend_from_slice(&extensions);
    let mut message = vec![1, 0];
    message.extend_from_slice(&short(body.len()));
    message.extend_from_slice(&body);
    let mut record = vec![22, 3, 1];
    record.extend_from_slice(&short(message.len()));
    record.extend_from_slice(&message);
    record
}

async fn opened(proxy: SocketAddr, authority: &str) -> io::Result<TcpStream> {
    let mut client = TcpStream::connect(proxy).await?;
    let connect = format!("CONNECT {authority} HTTP/1.1\r\n\r\n");
    client.write_all(connect.as_bytes()).await?;
    expect(&mut client, ESTABLISHED).await?;
    Ok(client)
}

#[test]
fn a_connection_reaches_only_the_virtual_host_its_first_request_named() {
    within(async {
        let (port, shared) = fixture(REPLY).await.unwrap();
        let socket = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
        let names = Names::answering(socket);
        let (proxy, records) = proxy(
            "http://alpha.test:*,https://alpha.test:*,http://beta.test:*",
            names.clone(),
        )
        .await
        .unwrap();
        let alpha = format!("alpha.test:{port}");
        let first = format!(
            "GET http://{alpha}/one?x=1 HTTP/1.1\r\n\
             Host: beta.test:{port}\r\n\
             Proxy-Authorization: Basic c2VjcmV0\r\n\
             Proxy-Connection: keep-alive\r\n\
             Connection: keep-alive\r\n\
             Accept: */*\r\n\r\n"
        );
        let forwarded = format!(
            "GET /one?x=1 HTTP/1.1\r\nHost: {alpha}\r\nAccept: */*\r\nConnection: close\r\n\r\n"
        );
        let to_beta = format!("GET /two HTTP/1.1\r\nHost: beta.test:{port}\r\n\r\n");
        let mut expected = String::new();

        let pipelined = format!(
            "{first}GET http://beta.test:{port}/two HTTP/1.1\r\nHost: beta.test:{port}\r\n\r\n"
        );
        assert_eq!(RELAYED, exchange(proxy, &pipelined).await.unwrap());
        expected.push_str(&forwarded);
        assert_eq!(expected, shared.received.text());

        let mut client = opened(proxy, &alpha).await.unwrap();
        let inside =
            format!("GET /one?x=1 HTTP/1.1\r\nHost: {alpha}\r\nAccept: */*\r\n\r\n{to_beta}");
        client.write_all(inside.as_bytes()).await.unwrap();
        expect(&mut client, RELAYED).await.unwrap();
        assert_eq!("", finish(client).await.unwrap());
        expected.push_str(&forwarded);
        assert_eq!(expected, shared.received.text());

        let mut client = opened(proxy, &alpha).await.unwrap();
        client.write_all(to_beta.as_bytes()).await.unwrap();
        let refused = finish(client).await.unwrap();
        assert!(
            refused.starts_with("HTTP/1.1 403 Forbidden\r\n"),
            "{refused}"
        );
        assert_eq!(
            format!("betake lab proxy: beta.test:{port} is not a lab target\n"),
            body(&refused)
        );

        let mut client = opened(proxy, &alpha).await.unwrap();
        client
            .write_all(&client_hello(Some("beta.test")))
            .await
            .unwrap();
        assert_eq!("", finish(client).await.unwrap());

        let mut client = opened(proxy, &format!("beta.test:{port}")).await.unwrap();
        client
            .write_all(&client_hello(Some("beta.test")))
            .await
            .unwrap();
        assert_eq!("", finish(client).await.unwrap());

        let mut client = opened(proxy, &alpha).await.unwrap();
        client.write_all(b"\x00\x01binary").await.unwrap();
        assert_eq!("", finish(client).await.unwrap_or_default());

        assert_eq!(expected, shared.received.text());
        assert_eq!(
            format!(
                "{{\"host\":\"beta.test\",\"port\":{port},\"time_ms\":7}}\n\
                 {{\"host\":\"beta.test\",\"port\":{port},\"time_ms\":7}}\n\
                 {{\"host\":\"beta.test\",\"port\":{port},\"time_ms\":7}}\n"
            ),
            records.lines(3).await
        );

        let hello = client_hello(Some("alpha.test"));
        let mut client = opened(proxy, &alpha).await.unwrap();
        client.write_all(&hello).await.unwrap();
        expect(&mut client, REPLY).await.unwrap();
        assert_eq!("", finish(client).await.unwrap());
        expected.push_str(&String::from_utf8_lossy(&hello));
        assert_eq!(expected, shared.received.text());
        assert_eq!(3, records.text().lines().count());
    })
    .unwrap();
}

#[test]
fn a_tls_tunnel_to_a_name_carries_only_a_hello_that_sends_that_name() {
    within(async {
        let (port, shared) = fixture(REPLY).await.unwrap();
        let names = Names::answering(SocketAddr::from((Ipv4Addr::LOCALHOST, port)));
        let (proxy, records) = proxy(
            "https://alpha.test:*,https://localhost:*,https://127.0.0.1:*",
            names,
        )
        .await
        .unwrap();

        for authority in [format!("alpha.test:{port}"), format!("localhost:{port}")] {
            let mut client = opened(proxy, &authority).await.unwrap();
            client.write_all(&client_hello(None)).await.unwrap();
            assert_eq!("", finish(client).await.unwrap());
        }
        assert_eq!(
            format!(
                "{{\"host\":\"alpha.test\",\"port\":{port},\"time_ms\":7}}\n\
                 {{\"host\":\"localhost\",\"port\":{port},\"time_ms\":7}}\n"
            ),
            records.lines(2).await
        );
        assert_eq!("", shared.received.text());

        let hello = client_hello(None);
        let mut client = opened(proxy, &format!("127.0.0.1:{port}")).await.unwrap();
        client.write_all(&hello).await.unwrap();
        expect(&mut client, REPLY).await.unwrap();
        assert_eq!("", finish(client).await.unwrap());
        assert_eq!(String::from_utf8_lossy(&hello), shared.received.text());
        assert_eq!(2, records.text().lines().count());
    })
    .unwrap();
}

#[test]
fn a_request_that_cannot_be_served_gets_its_status_and_only_a_refusal_is_recorded() {
    within(async {
        let vacated = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let closed = vacated.local_addr().unwrap().port();
        drop(vacated);
        let names = Names::nowhere();
        let (proxy, records) = proxy("loopback", names.clone()).await.unwrap();
        let own = proxy.port();
        let malformed = "send CONNECT host:port or a request for an http:// address";
        let cases = [
            (
                format!("CONNECT 127.0.0.1:{closed} HTTP/1.1\r\n\r\n"),
                "502 Bad Gateway",
                format!("the lab target 127.0.0.1:{closed} cannot be reached"),
                None,
            ),
            (
                format!("GET http://localhost:{closed}/ HTTP/1.1\r\n\r\n"),
                "502 Bad Gateway",
                format!("the lab target localhost:{closed} cannot be reached"),
                None,
            ),
            (
                "GET / HTTP/1.1\r\nHost: localhost\r\n\r\n".to_owned(),
                "400 Bad Request",
                malformed.to_owned(),
                None,
            ),
            (
                "GET https://localhost/ HTTP/1.1\r\n\r\n".to_owned(),
                "400 Bad Request",
                malformed.to_owned(),
                None,
            ),
            (
                format!(
                    "POST http://localhost:{closed}/ HTTP/1.1\r\nContent-Length: 1\r\n\
                     Transfer-Encoding: chunked\r\n\r\n0\r\n\r\n"
                ),
                "400 Bad Request",
                "frame the request body with one Content-Length or Transfer-Encoding: chunked"
                    .to_owned(),
                None,
            ),
            (
                "x".repeat(16 * 1024),
                "400 Bad Request",
                malformed.to_owned(),
                None,
            ),
            (
                "CONNECT under_score.test:443 HTTP/1.1\r\n\r\n".to_owned(),
                "403 Forbidden",
                "invalid:443 is not a lab target".to_owned(),
                Some(("invalid".to_owned(), 443)),
            ),
            (
                "GET http://Example.COM/ HTTP/1.1\r\n\r\n".to_owned(),
                "403 Forbidden",
                "example.com:80 is not a lab target".to_owned(),
                Some(("example.com".to_owned(), 80)),
            ),
            (
                "CONNECT 192.0.2.1:443 HTTP/1.1\r\n\r\n".to_owned(),
                "403 Forbidden",
                "192.0.2.1:443 is not a lab target".to_owned(),
                Some(("192.0.2.1".to_owned(), 443)),
            ),
            (
                format!("CONNECT 127.1:{closed} HTTP/1.1\r\n\r\n"),
                "403 Forbidden",
                format!("127.1:{closed} is not a lab target"),
                Some(("127.1".to_owned(), closed)),
            ),
            (
                format!("CONNECT [::ffff:7f00:1]:{closed} HTTP/1.1\r\n\r\n"),
                "403 Forbidden",
                format!("[::ffff:7f00:1]:{closed} is not a lab target"),
                Some(("[::ffff:7f00:1]".to_owned(), closed)),
            ),
            (
                format!("CONNECT 127.0.0.1:{own} HTTP/1.1\r\n\r\n"),
                "403 Forbidden",
                format!("127.0.0.1:{own} is not a lab target"),
                Some(("127.0.0.1".to_owned(), own)),
            ),
            (
                format!("GET http://localhost:{own}/ HTTP/1.1\r\n\r\n"),
                "403 Forbidden",
                format!("localhost:{own} is not a lab target"),
                Some(("localhost".to_owned(), own)),
            ),
        ];
        let mut recorded = String::new();
        for (request, status, line, record) in cases {
            let response = exchange(proxy, &request).await.unwrap();
            assert!(
                response.starts_with(&format!("HTTP/1.1 {status}\r\n")),
                "{request:?} {response}"
            );
            assert_eq!(format!("betake lab proxy: {line}\n"), body(&response));
            if let Some((host, port)) = record {
                recorded.push_str(&format!(
                    "{{\"host\":\"{host}\",\"port\":{port},\"time_ms\":7}}\n"
                ));
            }
            assert_eq!(
                recorded,
                records.lines(recorded.lines().count()).await,
                "{request:?}"
            );
        }
        assert_eq!("", names.looked_up.text());
    })
    .unwrap();
}

#[test]
fn a_connection_without_a_complete_head_is_answered_after_ten_seconds() {
    let runtime = Builder::new_current_thread()
        .enable_all()
        .start_paused(true)
        .build()
        .unwrap();
    runtime.block_on(async {
        let (proxy, _) = proxy("loopback", Names::nowhere()).await.unwrap();
        let started = tokio::time::Instant::now();
        let mut client = TcpStream::connect(proxy).await.unwrap();
        client
            .write_all(b"CONNECT localhost:80 HTTP/1.1\r\n")
            .await
            .unwrap();
        let mut response = String::new();
        client.read_to_string(&mut response).await.unwrap();
        assert!(response.starts_with("HTTP/1.1 400 Bad Request\r\n"));
        let waited = started.elapsed();
        assert!(
            (Duration::from_secs(10)..Duration::from_secs(13)).contains(&waited),
            "{waited:?}"
        );
    });
}

#[test]
fn the_proxy_serves_a_unix_socket_and_names_it_as_its_endpoint() {
    within(async {
        let path = std::env::temp_dir().join(format!("betake-lab-proxy-{}", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let (port, fixture) = fixture(REPLY).await.unwrap();
        let listener = Listener::on_unix_socket(&path).unwrap();
        assert_eq!(
            format!("unix:{}", path.display()),
            listener.endpoint().unwrap()
        );
        let records = start(listener, "loopback", Names::nowhere()).await.unwrap();

        let mut client = UnixStream::connect(&path).await.unwrap();
        let request = format!("GET http://localhost:{port}/ HTTP/1.1\r\n\r\n");
        client.write_all(request.as_bytes()).await.unwrap();
        expect(&mut client, RELAYED).await.unwrap();
        assert_eq!(
            format!("GET / HTTP/1.1\r\nHost: localhost:{port}\r\nConnection: close\r\n\r\n"),
            fixture.received.text()
        );
        let mut refused = UnixStream::connect(&path).await.unwrap();
        refused
            .write_all(b"CONNECT blocked.test:443 HTTP/1.1\r\n\r\n")
            .await
            .unwrap();
        let mut response = String::new();
        refused.read_to_string(&mut response).await.unwrap();
        assert!(response.starts_with("HTTP/1.1 403 Forbidden\r\n"));
        assert_eq!(
            "{\"host\":\"blocked.test\",\"port\":443,\"time_ms\":7}\n",
            records.lines(1).await
        );
        std::fs::remove_file(&path).unwrap();
    })
    .unwrap();
}

struct Stalled(std::sync::mpsc::Receiver<()>);

impl Write for Stalled {
    fn write(&mut self, _: &[u8]) -> io::Result<usize> {
        let _ = self.0.recv();
        Err(io::Error::other("stalled"))
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

struct Broken;

impl Write for Broken {
    fn write(&mut self, _: &[u8]) -> io::Result<usize> {
        Err(io::ErrorKind::BrokenPipe.into())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[test]
fn a_stalled_record_sink_never_holds_up_answers_or_tunnels() {
    let (release, stalled) = std::sync::mpsc::channel();
    within(async {
        let (port, fixture) = fixture(REPLY).await.unwrap();
        let listener = Listener::on_loopback().await.unwrap();
        let proxy: SocketAddr = listener.endpoint().unwrap().parse().unwrap();
        let targets = TargetSet::from_configuration(None).unwrap();
        let sink = Box::new(Stalled(stalled));
        tokio::spawn(Proxy::run(listener, targets, Names::nowhere(), sink, || 7));
        for _ in 0..3 {
            let refused = exchange(proxy, "CONNECT blocked.test:443 HTTP/1.1\r\n\r\n")
                .await
                .unwrap();
            assert!(
                refused.starts_with("HTTP/1.1 403 Forbidden\r\n"),
                "{refused}"
            );
        }
        let admitted = format!("GET http://localhost:{port}/ HTTP/1.1\r\n\r\n");
        assert_eq!(RELAYED, exchange(proxy, &admitted).await.unwrap());
        assert_eq!(1, fixture.connections.load(Ordering::SeqCst));
    })
    .unwrap();
    drop(release);
}

#[test]
fn a_record_sink_that_fails_stops_the_proxy_and_every_connection_it_holds() {
    within(async {
        let (port, _fixture) = fixture(REPLY).await.unwrap();
        let listener = Listener::on_loopback().await.unwrap();
        let proxy: SocketAddr = listener.endpoint().unwrap().parse().unwrap();
        let targets = TargetSet::from_configuration(None).unwrap();
        let running = tokio::spawn(Proxy::run(
            listener,
            targets,
            Names::nowhere(),
            Box::new(Broken),
            || 7,
        ));
        let open = opened(proxy, &format!("localhost:{port}")).await.unwrap();

        let _ = exchange(proxy, "CONNECT blocked.test:443 HTTP/1.1\r\n\r\n").await;
        let stopped = running.await.unwrap().map(|_| ()).unwrap_err();
        assert_eq!(
            "cannot record refusals: broken pipe",
            stopped.to_string().to_lowercase()
        );
        assert_eq!("", finish(open).await.unwrap_or_default());
        assert!(TcpStream::connect(proxy).await.is_err());
    })
    .unwrap();
}

#[derive(Clone, Default)]
struct Stuck(Arc<Notify>);

impl Resolve for Stuck {
    async fn lookup(&self, _: &str, _: u16) -> io::Result<Vec<SocketAddr>> {
        let started = Arc::clone(&self.0);
        tokio::task::spawn_blocking(move || -> Vec<SocketAddr> {
            started.notify_one();
            loop {
                std::thread::park();
            }
        })
        .await
        .map_err(io::Error::other)
    }
}

#[test]
fn a_record_failure_stops_the_proxy_while_a_name_lookup_never_returns() {
    let stuck = Stuck::default();
    let started = Arc::clone(&stuck.0);
    let (stopped, outcome) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let ran = block_on(async move {
            let listener = Listener::on_loopback().await.unwrap();
            let proxy: SocketAddr = listener.endpoint().unwrap().parse().unwrap();
            let targets = TargetSet::from_configuration(Some("http://stuck.test:*")).unwrap();
            let running = Proxy::run(listener, targets, stuck, Box::new(Broken), || 7);
            let clients = async {
                let mut waiting = TcpStream::connect(proxy).await.unwrap();
                waiting
                    .write_all(b"GET http://stuck.test/ HTTP/1.1\r\nHost: stuck.test\r\n\r\n")
                    .await
                    .unwrap();
                started.notified().await;
                let _ = exchange(proxy, "CONNECT blocked.test:443 HTTP/1.1\r\n\r\n").await;
                std::future::pending::<()>().await;
                drop(waiting);
            };
            tokio::select! {
                stopped = running => stopped.map(|_| ()),
                () = clients => Ok(()),
            }
        });
        let _ = stopped.send(ran.map(|ran| ran.map_err(|stopped| stopped.to_string())));
    });
    assert_eq!(
        "cannot record refusals: broken pipe",
        outcome
            .recv_timeout(PATIENCE)
            .unwrap()
            .unwrap()
            .unwrap_err()
            .to_lowercase()
    );
}

#[test]
fn the_proxy_never_reaches_itself_or_an_address_no_host_can_have_in_any_spelling() {
    within(async {
        let listener = Listener::on_loopback().await.unwrap();
        let address: SocketAddr = listener.endpoint().unwrap().parse().unwrap();
        let own = address.port();
        let mapped: SocketAddr = format!("[::ffff:127.0.0.1]:{own}").parse().unwrap();
        let names = Names::answering(mapped);
        let records = start(
            listener,
            "http://mapped.test:*,http://[::ffff:7f00:1]:*",
            names.clone(),
        )
        .await
        .unwrap();
        let cases = [
            format!("CONNECT mapped.test:{own} HTTP/1.1\r\n\r\n"),
            format!("GET http://mapped.test:{own}/ HTTP/1.1\r\n\r\n"),
            format!("CONNECT [::ffff:7f00:1]:{own} HTTP/1.1\r\n\r\n"),
            format!("GET http://[::ffff:7f00:1]:{own}/ HTTP/1.1\r\n\r\n"),
        ];
        for request in &cases {
            let response = exchange(address, request).await.unwrap();
            assert!(
                response.starts_with("HTTP/1.1 403 Forbidden\r\n"),
                "{request:?} {response}"
            );
        }
        assert_eq!(
            format!(
                "{{\"host\":\"mapped.test\",\"port\":{own},\"time_ms\":7}}\n\
                 {{\"host\":\"mapped.test\",\"port\":{own},\"time_ms\":7}}\n\
                 {{\"host\":\"[::ffff:7f00:1]\",\"port\":{own},\"time_ms\":7}}\n\
                 {{\"host\":\"[::ffff:7f00:1]\",\"port\":{own},\"time_ms\":7}}\n"
            ),
            records.lines(4).await
        );
        assert_eq!(
            format!("mapped.test.:{own}\nmapped.test.:{own}\n"),
            names.looked_up.text()
        );

        let (port, fixture) = fixture(REPLY).await.unwrap();
        for unusable in ["0.0.0.0", "[::]", "[::ffff:0.0.0.0]", "224.0.0.1"] {
            let answer: SocketAddr = format!("{unusable}:{port}").parse().unwrap();
            let (proxy, records) = proxy("http://nowhere.test:*", Names::answering(answer))
                .await
                .unwrap();
            let request = format!("GET http://nowhere.test:{port}/ HTTP/1.1\r\n\r\n");
            let response = exchange(proxy, &request).await.unwrap();
            assert!(
                response.starts_with("HTTP/1.1 502 Bad Gateway\r\n"),
                "{unusable} {response}"
            );
            assert_eq!("", records.text());
        }
        assert_eq!(0, fixture.connections.load(Ordering::SeqCst));
    })
    .unwrap();
}

async fn websocket(reply: &'static str) -> io::Result<(u16, Fixture)> {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
    let port = listener.local_addr()?.port();
    let fixture = Fixture::default();
    let seen = fixture.clone();
    tokio::spawn(async move {
        while let Ok((mut peer, _)) = listener.accept().await {
            seen.connections.fetch_add(1, Ordering::SeqCst);
            let mut received = seen.received.clone();
            tokio::spawn(async move {
                let mut head = Vec::new();
                let mut byte = [0u8; 1];
                while !head.ends_with(b"\r\n\r\n") {
                    match peer.read(&mut byte).await {
                        Ok(1) => head.extend_from_slice(&byte),
                        _ => return,
                    }
                }
                if received.write_all(&head).is_err()
                    || peer.write_all(reply.as_bytes()).await.is_err()
                {
                    return;
                }
                let (mut reader, mut writer) = peer.split();
                let _ = tokio::io::copy(&mut reader, &mut writer).await;
            });
        }
    });
    Ok((port, fixture))
}

fn handshake(target: &str, port: u16) -> String {
    format!(
        "GET {target} HTTP/1.1\r\nHost: localhost:{port}\r\nConnection: Upgrade\r\n\
         Upgrade: websocket\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n\
         Sec-WebSocket-Version: 13\r\n\r\n"
    )
}

#[test]
fn a_websocket_to_a_lab_target_switches_and_carries_frames_both_ways() {
    within(async {
        let (port, socket) = websocket(SWITCHED).await.unwrap();
        let (proxy, records) = proxy("loopback", Names::nowhere()).await.unwrap();
        let forwarded = format!(
            "GET /socket HTTP/1.1\r\nHost: localhost:{port}\r\n\
             Sec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\n\
             Upgrade: websocket\r\nConnection: Upgrade\r\n\r\n"
        );
        let frame = b"\x81\x05hello";

        let mut client = TcpStream::connect(proxy).await.unwrap();
        let request = handshake(&format!("http://localhost:{port}/socket"), port);
        client.write_all(request.as_bytes()).await.unwrap();
        expect(&mut client, SWITCHED).await.unwrap();
        client.write_all(frame).await.unwrap();
        expect(&mut client, frame).await.unwrap();
        assert_eq!("", finish(client).await.unwrap());

        let mut client = opened(proxy, &format!("localhost:{port}")).await.unwrap();
        let mut request = handshake("/socket", port).into_bytes();
        request.extend_from_slice(frame);
        client.write_all(&request).await.unwrap();
        expect(&mut client, SWITCHED).await.unwrap();
        expect(&mut client, frame).await.unwrap();
        assert_eq!("", finish(client).await.unwrap());
        assert_eq!(format!("{forwarded}{forwarded}"), socket.received.text());

        let unasked = format!("GET http://localhost:{port}/ HTTP/1.1\r\n\r\n");
        let response = exchange(proxy, &unasked).await.unwrap();
        assert!(
            response.starts_with("HTTP/1.1 502 Bad Gateway\r\n"),
            "{response}"
        );
        assert_eq!(
            format!(
                "betake lab proxy: the lab target localhost:{port} switched protocols without \
                 confirming the WebSocket handshake\n"
            ),
            body(&response)
        );

        let (plain_port, plain) = fixture(REPLY).await.unwrap();
        let refused_upgrade = handshake(&format!("http://localhost:{plain_port}/"), plain_port);
        assert_eq!(RELAYED, exchange(proxy, &refused_upgrade).await.unwrap());
        assert_eq!(1, plain.connections.load(Ordering::SeqCst));
        assert_eq!("", records.text());
    })
    .unwrap();
}

#[test]
fn a_websocket_switches_only_after_the_lab_target_confirms_the_asked_handshake() {
    within(async {
        let (proxy, records) = proxy("loopback", Names::nowhere()).await.unwrap();
        let frame = b"\x81\x05hello";
        for reply in [
            "HTTP/1.1 101 Switching Protocols\r\n\r\n",
            "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\n\
             Connection: Upgrade\r\n\r\n",
            "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\n\
             Connection: Upgrade\r\nSec-WebSocket-Accept: AAAAAAAAAAAAAAAAAAAAAAAAAAA=\r\n\r\n",
            "HTTP/1.1 101 Switching Protocols\r\nUpgrade: h2c\r\n\
             Connection: Upgrade\r\nSec-WebSocket-Accept: s3pPLMBiTxaQ9kYGzzhZRbK+xOo=\r\n\r\n",
            "HTTP/1.0 101 Switching Protocols\r\nUpgrade: websocket\r\n\
             Connection: Upgrade\r\nSec-WebSocket-Accept: s3pPLMBiTxaQ9kYGzzhZRbK+xOo=\r\n\r\n",
            "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\n\
             Connection: Upgrade\r\nSec-WebSocket-Accept: s3pPLMBiTxaQ9kYGzzhZRbK+xOo=\r\n\
             Sec-WebSocket-Protocol: chat\r\n\r\n",
            "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\n\
             Connection: Upgrade\r\nSec-WebSocket-Accept: s3pPLMBiTxaQ9kYGzzhZRbK+xOo=\r\n\
             Sec-WebSocket-Extensions: permessage-deflate\r\n\r\n",
        ] {
            let (port, socket) = websocket(reply).await.unwrap();
            let mut client = TcpStream::connect(proxy).await.unwrap();
            let mut request =
                handshake(&format!("http://localhost:{port}/socket"), port).into_bytes();
            request.extend_from_slice(frame);
            client.write_all(&request).await.unwrap();
            let response = finish(client).await.unwrap();
            assert!(
                response.starts_with("HTTP/1.1 502 Bad Gateway\r\n"),
                "{reply:?} {response}"
            );
            assert_eq!(
                format!(
                    "betake lab proxy: the lab target localhost:{port} switched protocols \
                     without confirming the WebSocket handshake\n"
                ),
                body(&response),
                "{reply:?}"
            );
            assert!(
                socket.received.text().ends_with("\r\n\r\n"),
                "{reply:?} {}",
                socket.received.text()
            );
        }

        let selected = "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\n\
            Connection: Upgrade\r\nSec-WebSocket-Accept: s3pPLMBiTxaQ9kYGzzhZRbK+xOo=\r\n\
            Sec-WebSocket-Protocol: chat\r\nSec-WebSocket-Extensions: permessage-deflate\r\n\r\n";
        let (port, _socket) = websocket(selected).await.unwrap();
        let mut client = TcpStream::connect(proxy).await.unwrap();
        let offered = format!(
            "GET http://localhost:{port}/socket HTTP/1.1\r\nConnection: Upgrade\r\n\
             Upgrade: websocket\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n\
             Sec-WebSocket-Version: 13\r\nSec-WebSocket-Protocol: chat, superchat\r\n\
             Sec-WebSocket-Extensions: permessage-deflate; client_max_window_bits\r\n\r\n"
        );
        client.write_all(offered.as_bytes()).await.unwrap();
        expect(&mut client, selected).await.unwrap();
        client.write_all(frame).await.unwrap();
        expect(&mut client, frame).await.unwrap();
        assert_eq!("", finish(client).await.unwrap());

        let (port, socket) = websocket(SWITCHED).await.unwrap();
        let unkeyed = format!(
            "GET http://localhost:{port}/socket HTTP/1.1\r\nConnection: Upgrade\r\n\
             Upgrade: websocket\r\nSec-WebSocket-Version: 13\r\n\r\n"
        );
        let response = exchange(proxy, &unkeyed).await.unwrap();
        assert!(
            response.starts_with("HTTP/1.1 400 Bad Request\r\n"),
            "{response}"
        );
        assert_eq!(
            "betake lab proxy: send one Sec-WebSocket-Key of 16 bytes in base64 and \
             Sec-WebSocket-Version: 13 with Upgrade: websocket\n",
            body(&response)
        );
        assert_eq!(0, socket.connections.load(Ordering::SeqCst));
        assert_eq!("", records.text());
    })
    .unwrap();
}

fn vacant_port() -> io::Result<u16> {
    let listener = std::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
    Ok(listener.local_addr()?.port())
}

struct Curl {
    code: Option<i32>,
    output: String,
    errors: String,
}

async fn curl(proxy: SocketAddr, arguments: &[&str]) -> io::Result<Curl> {
    let mut command = Command::new("curl");
    command
        .args(["-q", "-sS", "--max-time", "15", "--noproxy", ""])
        .args(["-x", &format!("http://{proxy}")])
        .args(arguments);
    let run = tokio::task::spawn_blocking(move || command.output())
        .await
        .map_err(io::Error::other)??;
    Ok(Curl {
        code: run.status.code(),
        output: String::from_utf8_lossy(&run.stdout).into_owned(),
        errors: String::from_utf8_lossy(&run.stderr).into_owned(),
    })
}

struct TlsServer {
    child: Child,
    directory: PathBuf,
    port: u16,
}

impl TlsServer {
    fn start() -> io::Result<Self> {
        let directory = std::env::temp_dir().join(format!(
            "betake-lab-proxy-tls-{}-{}",
            std::process::id(),
            vacant_port()?
        ));
        std::fs::create_dir_all(&directory)?;
        let key = directory.join("key.pem");
        let certificate = directory.join("certificate.pem");
        let made = Command::new("openssl")
            .args(["req", "-x509", "-newkey", "ec"])
            .args(["-pkeyopt", "ec_paramgen_curve:prime256v1", "-nodes"])
            .args(["-subj", "/CN=localhost", "-days", "1", "-keyout"])
            .arg(&key)
            .arg("-out")
            .arg(&certificate)
            .stderr(Stdio::null())
            .status()?;
        if !made.success() {
            return Err(io::Error::other("openssl cannot make a certificate"));
        }
        let port = vacant_port()?;
        let mut child = Command::new("openssl")
            .args(["s_server", "-www", "-accept", &format!("127.0.0.1:{port}")])
            .arg("-cert")
            .arg(&certificate)
            .arg("-key")
            .arg(&key)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()?;
        let output = child.stdout.take().ok_or(io::ErrorKind::BrokenPipe)?;
        let mut output = BufReader::new(output);
        let mut line = String::new();
        while line.trim_end() != "ACCEPT" {
            line.clear();
            if output.read_line(&mut line)? == 0 {
                return Err(io::Error::other("s_server stopped"));
            }
        }
        Ok(Self {
            child,
            directory,
            port,
        })
    }
}

impl Drop for TlsServer {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        let _ = std::fs::remove_dir_all(&self.directory);
    }
}

fn tool_available(name: &str) -> bool {
    !matches!(
        Command::new(name)
            .arg("--version")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status(),
        Err(error) if error.kind() == io::ErrorKind::NotFound
    )
}

#[test]
fn curl_reaches_a_lab_target_over_http_https_and_connect_and_reads_each_refusal() {
    if !tool_available("curl") || !tool_available("openssl") {
        return;
    }
    let server = TlsServer::start().unwrap();
    within(async {
        let (port, fixture) = fixture(REPLY).await.unwrap();
        let closed = vacant_port().unwrap();
        let (proxy, records) = proxy("loopback", Names::nowhere()).await.unwrap();
        let status = ["-w", " %{http_code}"];

        let plain = curl(
            proxy,
            &[&format!("http://localhost:{port}/"), status[0], status[1]],
        )
        .await
        .unwrap();
        assert_eq!(
            (Some(0), "first 200"),
            (plain.code, plain.output.as_str()),
            "{}",
            plain.errors
        );
        let tunnelled = curl(proxy, &["-p", &format!("http://localhost:{port}/")])
            .await
            .unwrap();
        assert_eq!(
            (Some(0), "first"),
            (tunnelled.code, tunnelled.output.as_str()),
            "{}",
            tunnelled.errors
        );
        let secure = curl(
            proxy,
            &["-k", &format!("https://localhost:{}/", server.port)],
        )
        .await
        .unwrap();
        assert_eq!(Some(0), secure.code, "{}", secure.errors);
        assert!(secure.output.contains("s_server -www"), "{}", secure.output);

        let refused = curl(proxy, &["http://blocked.test/", status[0], status[1]])
            .await
            .unwrap();
        assert_eq!(
            (
                Some(0),
                "betake lab proxy: blocked.test:80 is not a lab target\n 403"
            ),
            (refused.code, refused.output.as_str())
        );
        let refused = curl(proxy, &["https://blocked.test/"]).await.unwrap();
        assert_ne!(Some(0), refused.code);
        assert!(
            refused
                .errors
                .contains("CONNECT tunnel failed, response 403"),
            "{}",
            refused.errors
        );
        let unreachable = curl(
            proxy,
            &[&format!("http://localhost:{closed}/"), status[0], status[1]],
        )
        .await
        .unwrap();
        assert_eq!(
            format!("betake lab proxy: the lab target localhost:{closed} cannot be reached\n 502"),
            unreachable.output
        );
        let unreachable = curl(proxy, &[&format!("https://localhost:{closed}/")])
            .await
            .unwrap();
        assert_ne!(Some(0), unreachable.code);
        assert!(
            unreachable
                .errors
                .contains("CONNECT tunnel failed, response 502"),
            "{}",
            unreachable.errors
        );

        assert_eq!(2, fixture.connections.load(Ordering::SeqCst));
        assert_eq!(
            "{\"host\":\"blocked.test\",\"port\":80,\"time_ms\":7}\n\
             {\"host\":\"blocked.test\",\"port\":443,\"time_ms\":7}\n",
            records.lines(2).await
        );
    })
    .unwrap();
}

#[test]
fn curl_following_a_redirect_out_of_the_lab_gets_403_and_the_host_is_never_looked_up_or_contacted()
{
    if !tool_available("curl") {
        return;
    }
    within(async {
        let (blocked_port, blocked) = fixture(REPLY).await.unwrap();
        let mut names = Names::nowhere();
        let mut redirects = Vec::new();
        for scheme in ["http", "https"] {
            let moved = format!(
                "HTTP/1.1 302 Found\r\nLocation: {scheme}://blocked.test:{blocked_port}/\r\n\
                 Content-Length: 0\r\n\r\n"
            );
            let (port, redirecting) = fixture(&moved).await.unwrap();
            let name = if scheme == "http" {
                "plain.test"
            } else {
                "secure.test"
            };
            names = names.with(
                if scheme == "http" {
                    "plain.test."
                } else {
                    "secure.test."
                },
                SocketAddr::from((Ipv4Addr::LOCALHOST, port)),
            );
            redirects.push((format!("http://{name}:{port}/"), redirecting));
        }
        names = names.with(
            "blocked.test.",
            SocketAddr::from((Ipv4Addr::LOCALHOST, blocked_port)),
        );
        let (proxy, records) = proxy("http://plain.test:*,http://secure.test:*", names.clone())
            .await
            .unwrap();

        let followed = curl(
            proxy,
            &[
                "-L",
                "-w",
                " %{http_code} %{num_redirects}",
                &redirects[0].0,
            ],
        )
        .await
        .unwrap();
        assert_eq!(
            (
                Some(0),
                format!(
                    "betake lab proxy: blocked.test:{blocked_port} is not a lab target\n 403 1"
                )
            ),
            (followed.code, followed.output),
            "{}",
            followed.errors
        );
        let followed = curl(proxy, &["-L", &redirects[1].0]).await.unwrap();
        assert_ne!(Some(0), followed.code);
        assert!(
            followed
                .errors
                .contains("CONNECT tunnel failed, response 403"),
            "{}",
            followed.errors
        );

        for (_, redirecting) in &redirects {
            assert_eq!(1, redirecting.connections.load(Ordering::SeqCst));
        }
        assert_eq!(0, blocked.connections.load(Ordering::SeqCst));
        assert!(
            !names.looked_up.text().contains("blocked"),
            "{}",
            names.looked_up.text()
        );
        assert_eq!(
            format!(
                "{{\"host\":\"blocked.test\",\"port\":{blocked_port},\"time_ms\":7}}\n\
                 {{\"host\":\"blocked.test\",\"port\":{blocked_port},\"time_ms\":7}}\n"
            ),
            records.lines(2).await
        );
    })
    .unwrap();
}
