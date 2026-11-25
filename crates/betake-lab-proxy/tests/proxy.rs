use std::future::Future;
use std::io::{self, Write};
use std::net::{Ipv4Addr, SocketAddr};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use betake_lab_proxy::{Listener, Proxy, Resolve};
use betake_lab_targets::TargetSet;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream, UnixStream};
use tokio::runtime::Builder;

const ESTABLISHED: &str = "HTTP/1.1 200 Connection Established\r\n\r\n";
const REPLY: &str = "HTTP/1.1 200 OK\r\nContent-Length: 5\r\n\r\nfirst";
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
    answer: SocketAddr,
}

impl Names {
    fn answering(answer: SocketAddr) -> Self {
        Self {
            looked_up: Shared::default(),
            answer,
        }
    }

    fn nowhere() -> Self {
        Self::answering(SocketAddr::from((Ipv4Addr::LOCALHOST, 1)))
    }
}

impl Resolve for Names {
    async fn lookup(&self, name: &str, port: u16) -> io::Result<Vec<SocketAddr>> {
        writeln!(self.looked_up.clone(), "{name}:{port}")?;
        Ok(vec![self.answer])
    }
}

#[derive(Clone, Default)]
struct Fixture {
    received: Shared,
    connections: Arc<AtomicUsize>,
}

async fn fixture(reply: &'static str) -> io::Result<(u16, Fixture)> {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
    let port = listener.local_addr()?.port();
    let fixture = Fixture::default();
    let seen = fixture.clone();
    tokio::spawn(async move {
        while let Ok((mut peer, _)) = listener.accept().await {
            seen.connections.fetch_add(1, Ordering::SeqCst);
            let mut received = seen.received.clone();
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

async fn expect<S>(stream: &mut S, expected: &str) -> io::Result<()>
where
    S: AsyncReadExt + Unpin,
{
    let mut bytes = vec![0u8; expected.len()];
    stream.read_exact(&mut bytes).await?;
    if bytes == expected.as_bytes() {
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
        let (port, fixture) = fixture("pong").await.unwrap();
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
        let admitted = "CONNECT Fixture.Test:8443 HTTP/1.1\r\n\r\nping";
        client.write_all(admitted.as_bytes()).await.unwrap();
        expect(&mut client, ESTABLISHED).await.unwrap();
        expect(&mut client, "pong").await.unwrap();
        assert_eq!("", finish(client).await.unwrap());
        assert_eq!("fixture.test.:8443\n", names.looked_up.text());
        assert_eq!("ping", fixture.received.text());
        assert_eq!(3, records.text().lines().count());
    })
    .unwrap();
}

#[test]
fn every_byte_on_a_connection_reaches_only_the_host_its_first_request_named() {
    within(async {
        let (first_port, first) = fixture(REPLY).await.unwrap();
        let (second_port, second) = fixture(REPLY).await.unwrap();
        let (proxy, records) = proxy("loopback", Names::nowhere()).await.unwrap();

        let mut client = TcpStream::connect(proxy).await.unwrap();
        let one = format!(
            "GET http://127.0.0.1:{first_port}/one?x=1 HTTP/1.1\r\n\
             Host: 127.0.0.1:{second_port}\r\n\
             Proxy-Authorization: Basic c2VjcmV0\r\n\
             proxy-connection: keep-alive\r\n\
             Connection: keep-alive\r\n\
             Accept: */*\r\n\r\n"
        );
        client.write_all(one.as_bytes()).await.unwrap();
        expect(&mut client, REPLY).await.unwrap();
        let two = format!(
            "GET http://127.0.0.1:{second_port}/two HTTP/1.1\r\n\
             Host: 127.0.0.1:{second_port}\r\n\r\n"
        );
        client.write_all(two.as_bytes()).await.unwrap();
        assert_eq!("", finish(client).await.unwrap());
        let forwarded = format!(
            "GET /one?x=1 HTTP/1.1\r\n\
             Host: 127.0.0.1:{first_port}\r\n\
             Accept: */*\r\n\
             Connection: close\r\n\r\n{two}"
        );
        assert_eq!(forwarded, first.received.text());

        let mut client = TcpStream::connect(proxy).await.unwrap();
        let opened = format!("CONNECT 127.0.0.1:{first_port} HTTP/1.1\r\n\r\n");
        client.write_all(opened.as_bytes()).await.unwrap();
        expect(&mut client, ESTABLISHED).await.unwrap();
        let inside = format!("CONNECT 127.0.0.1:{second_port} HTTP/1.1\r\n\r\n{two}");
        client.write_all(inside.as_bytes()).await.unwrap();
        expect(&mut client, REPLY).await.unwrap();
        assert_eq!("", finish(client).await.unwrap());
        assert_eq!(format!("{forwarded}{inside}"), first.received.text());

        assert_eq!(2, first.connections.load(Ordering::SeqCst));
        assert_eq!(0, second.connections.load(Ordering::SeqCst));
        assert_eq!("", second.received.text());
        assert_eq!("", records.text());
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
            (Duration::from_secs(10)..Duration::from_secs(11)).contains(&waited),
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
        expect(&mut client, REPLY).await.unwrap();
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
fn a_stalled_or_broken_record_sink_never_holds_up_answers_or_tunnels() {
    let (release, stalled) = std::sync::mpsc::channel();
    let sinks: [Box<dyn Write + Send>; 2] = [Box::new(Stalled(stalled)), Box::new(Broken)];
    for sink in sinks {
        within(async {
            let (port, fixture) = fixture("pong").await.unwrap();
            let listener = Listener::on_loopback().await.unwrap();
            let proxy: SocketAddr = listener.endpoint().unwrap().parse().unwrap();
            let targets = TargetSet::from_configuration(None).unwrap();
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
            let mut client = TcpStream::connect(proxy).await.unwrap();
            let admitted = format!("CONNECT localhost:{port} HTTP/1.1\r\n\r\nping");
            client.write_all(admitted.as_bytes()).await.unwrap();
            expect(&mut client, ESTABLISHED).await.unwrap();
            expect(&mut client, "pong").await.unwrap();
            assert_eq!("", finish(client).await.unwrap());
            assert_eq!("ping", fixture.received.text());
        })
        .unwrap();
    }
    drop(release);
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
