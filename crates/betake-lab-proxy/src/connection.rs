use std::convert::Infallible;
use std::future::{Future, poll_fn};
use std::io::{self, Write};
use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr};
use std::num::NonZeroU16;
use std::pin::{Pin, pin};
use std::sync::Arc;
use std::task::Poll;
use std::time::Duration;

use betake_lab_targets::{Host, LabOrigin, LabTunnel, Route, Scheme, TargetSet};
use tokio::io::{AsyncRead, AsyncWrite, AsyncWriteExt, copy, split};
use tokio::net::TcpStream;
use tokio::task::JoinSet;
use tokio::time::{sleep, timeout};

use crate::address::{Addresses, absolute, screen};
use crate::body::relay;
use crate::inbound::{Inbound, Short};
use crate::listener::{Client, Listener};
use crate::record::{Refusals, Unrecorded, recorded_host};
use crate::request::{
    Destination, Head, MAX_HEAD_BYTES, Message, Problem, Request, parse_direct, parse_proxied,
};
use crate::resolve::Resolve;
use crate::response::{MAX_RESPONSE_HEAD_BYTES, Reply, parse_response};
use crate::tls::{HANDSHAKE, Hello, MAX_HELLO_BYTES, client_hello};
use crate::websocket::Accept;

const HEAD_TIMEOUT: Duration = Duration::from_secs(10);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const LINGER: Duration = Duration::from_secs(2);
const ACCEPT_PAUSE: Duration = Duration::from_millis(100);
const ESTABLISHED: &[u8] = b"HTTP/1.1 200 Connection Established\r\n\r\n";
const BAD_REQUEST: &str = "400 Bad Request";
const FORBIDDEN: &str = "403 Forbidden";
const BAD_GATEWAY: &str = "502 Bad Gateway";

#[derive(Debug, thiserror::Error)]
pub enum Stopped {
    #[error("cannot serve: {0}")]
    Serve(#[from] io::Error),
    #[error("cannot record refusals: {0}")]
    Record(#[from] Unrecorded),
}

pub struct Proxy<R> {
    targets: TargetSet,
    resolver: R,
    refusals: Refusals,
    own: Option<SocketAddr>,
}

enum Unserved {
    Refused,
    Unreachable,
}

enum Exchanged {
    Done,
    Switched,
}

enum Failed {
    NothingSent,
    Unconfirmed,
    Midway,
}

enum Either<A, B> {
    Left(A),
    Right(B),
}

impl<R: Resolve> Proxy<R> {
    pub async fn run(
        listener: Listener,
        targets: TargetSet,
        resolver: R,
        records: Box<dyn Write + Send>,
        clock: fn() -> u64,
    ) -> Result<Infallible, Stopped> {
        let (refusals, mut failures) = Refusals::new(records, clock)?;
        let proxy = Arc::new(Self {
            targets,
            resolver,
            refusals,
            own: listener.address()?,
        });
        let mut connections = JoinSet::new();
        loop {
            let accepted = tokio::select! {
                biased;
                Some(failure) = failures.recv() => return Err(Stopped::Record(failure)),
                Some(_) = connections.join_next() => continue,
                accepted = listener.accept() => accepted,
            };
            match accepted {
                Ok(Client::Tcp(client)) => {
                    connections.spawn(Arc::clone(&proxy).serve(client));
                }
                Ok(Client::Unix(client)) => {
                    connections.spawn(Arc::clone(&proxy).serve(client));
                }
                Err(_) => sleep(ACCEPT_PAUSE).await,
            }
        }
    }

    async fn serve<S>(self: Arc<Self>, client: S)
    where
        S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
    {
        let (reader, to_client) = split(client);
        let mut client = Inbound::new(reader);
        let head = timeout(
            HEAD_TIMEOUT,
            client.until(MAX_HEAD_BYTES, |buffer| complete(parse_proxied(buffer))),
        )
        .await;
        let (request, length) = match head {
            Ok(Ok(Ok(parsed))) => parsed,
            Ok(Err(Short::Ended | Short::Failed)) => return,
            Ok(Ok(Err(problem))) => {
                return answer(client, to_client, BAD_REQUEST, problem.line()).await;
            }
            Ok(Err(Short::Full)) | Err(_) => {
                return answer(client, to_client, BAD_REQUEST, Problem::Form.line()).await;
            }
        };
        client.consume(length);
        match request {
            Request::Tunnel(destination) => self.tunnel(client, to_client, destination).await,
            Request::Forward(destination, message) => {
                let origin = Host::parse(&destination.host).ok().and_then(|host| {
                    self.targets
                        .admit(Scheme::Http, host, Some(destination.port))
                        .ok()
                });
                let Some(origin) = origin else {
                    return self.refuse(client, to_client, &destination).await;
                };
                match self.reach(origin.route(), origin.port()).await {
                    Ok(upstream) => exchange(client, to_client, upstream, &message, &origin).await,
                    Err(unserved) => {
                        self.unserved(client, to_client, &destination, unserved)
                            .await;
                    }
                }
            }
        }
    }

    async fn tunnel<CR, CW>(
        &self,
        mut client: Inbound<CR>,
        mut to_client: CW,
        destination: Destination,
    ) where
        CR: AsyncRead + Unpin,
        CW: AsyncWrite + Unpin,
    {
        let tunnel = Host::parse(&destination.host)
            .ok()
            .and_then(|host| self.targets.admit_tunnel(host, destination.port).ok());
        let Some(tunnel) = tunnel else {
            return self.refuse(client, to_client, &destination).await;
        };
        let upstream = match self.reach(tunnel.route(), tunnel.port()).await {
            Ok(upstream) => upstream,
            Err(unserved) => {
                return self
                    .unserved(client, to_client, &destination, unserved)
                    .await;
            }
        };
        if to_client.write_all(ESTABLISHED).await.is_err() {
            return;
        }
        let first = timeout(
            HEAD_TIMEOUT,
            client.until(1, |buffer| buffer.first().copied()),
        )
        .await;
        match first {
            Ok(Ok(HANDSHAKE)) => self.secure(client, to_client, upstream, &tunnel).await,
            Ok(Ok(byte)) if byte.is_ascii_uppercase() => {
                self.plain(client, to_client, upstream, &tunnel).await;
            }
            Ok(_) | Err(_) => {}
        }
    }

    async fn secure<CR, CW>(
        &self,
        mut client: Inbound<CR>,
        to_client: CW,
        upstream: TcpStream,
        tunnel: &LabTunnel,
    ) where
        CR: AsyncRead + Unpin,
        CW: AsyncWrite + Unpin,
    {
        let hello = timeout(
            HEAD_TIMEOUT,
            client.until(MAX_HELLO_BYTES, |buffer| match client_hello(buffer) {
                Hello::Partial => None,
                hello @ (Hello::Malformed | Hello::Named(_) | Hello::Unnamed) => Some(hello),
            }),
        )
        .await;
        let named = match hello {
            Ok(Ok(Hello::Named(name))) => Some(String::from_utf8_lossy(&name).into_owned()),
            Ok(Ok(Hello::Unnamed)) => None,
            Ok(Ok(Hello::Partial | Hello::Malformed) | Err(_)) | Err(_) => return,
        };
        match named {
            Some(name) if Host::parse(&name).ok().as_ref() != Some(tunnel.host()) => {
                return self
                    .refusals
                    .record(&name, tunnel.port().get())
                    .await
                    .unwrap_or_default();
            }
            None if !matches!(tunnel.route(), Route::Address(_)) => {
                let host = tunnel.host().to_string();
                return self
                    .refusals
                    .record(&host, tunnel.port().get())
                    .await
                    .unwrap_or_default();
            }
            Some(_) | None => {}
        }
        let admitted =
            self.targets
                .admit(Scheme::Https, tunnel.host().clone(), Some(tunnel.port()));
        if admitted.is_err() {
            let host = tunnel.host().to_string();
            return self
                .refusals
                .record(&host, tunnel.port().get())
                .await
                .unwrap_or_default();
        }
        let (from_upstream, to_upstream) = upstream.into_split();
        splice(client, to_client, Inbound::new(from_upstream), to_upstream).await;
    }

    async fn plain<CR, CW>(
        &self,
        mut client: Inbound<CR>,
        to_client: CW,
        upstream: TcpStream,
        tunnel: &LabTunnel,
    ) where
        CR: AsyncRead + Unpin,
        CW: AsyncWrite + Unpin,
    {
        let head = timeout(
            HEAD_TIMEOUT,
            client.until(MAX_HEAD_BYTES, |buffer| complete(parse_direct(buffer))),
        )
        .await;
        let ((destination, message), length) = match head {
            Ok(Ok(Ok(parsed))) => parsed,
            Ok(Err(Short::Ended | Short::Failed)) => return,
            Ok(Ok(Err(problem))) => {
                return answer(client, to_client, BAD_REQUEST, problem.line()).await;
            }
            Ok(Err(Short::Full)) | Err(_) => {
                return answer(client, to_client, BAD_REQUEST, Problem::Form.line()).await;
            }
        };
        client.consume(length);
        let same = destination.port == tunnel.port()
            && Host::parse(&destination.host).ok().as_ref() == Some(tunnel.host());
        let origin = same
            .then(|| {
                self.targets
                    .admit(Scheme::Http, tunnel.host().clone(), Some(tunnel.port()))
                    .ok()
            })
            .flatten();
        match origin {
            Some(origin) => exchange(client, to_client, upstream, &message, &origin).await,
            None => self.refuse(client, to_client, &destination).await,
        }
    }

    async fn refuse<CR, CW>(&self, client: Inbound<CR>, to_client: CW, destination: &Destination)
    where
        CR: AsyncRead + Unpin,
        CW: AsyncWrite + Unpin,
    {
        if self
            .refusals
            .record(&destination.host, destination.port.get())
            .await
            .is_err()
        {
            return;
        }
        let line = format!("{} is not a lab target", named(destination));
        answer(client, to_client, FORBIDDEN, &line).await;
    }

    async fn unserved<CR, CW>(
        &self,
        client: Inbound<CR>,
        to_client: CW,
        destination: &Destination,
        unserved: Unserved,
    ) where
        CR: AsyncRead + Unpin,
        CW: AsyncWrite + Unpin,
    {
        match unserved {
            Unserved::Refused => self.refuse(client, to_client, destination).await,
            Unserved::Unreachable => {
                let line = format!("the lab target {} cannot be reached", named(destination));
                answer(client, to_client, BAD_GATEWAY, &line).await;
            }
        }
    }

    async fn reach(&self, route: Route<'_>, port: NonZeroU16) -> Result<TcpStream, Unserved> {
        let addresses = self
            .addresses(route, port)
            .await
            .map_err(|_| Unserved::Unreachable)?;
        let addresses = match screen(addresses, self.own) {
            Addresses::Usable(addresses) => addresses,
            Addresses::OwnListener => return Err(Unserved::Refused),
            Addresses::Unusable => return Err(Unserved::Unreachable),
        };
        for address in addresses {
            if let Ok(Ok(upstream)) = timeout(CONNECT_TIMEOUT, TcpStream::connect(address)).await {
                let _ = upstream.set_nodelay(true);
                return Ok(upstream);
            }
        }
        Err(Unserved::Unreachable)
    }

    async fn addresses(&self, route: Route<'_>, port: NonZeroU16) -> io::Result<Vec<SocketAddr>> {
        let port = port.get();
        match route {
            Route::Address(address) => Ok(vec![SocketAddr::new(address, port)]),
            Route::Loopback => Ok(vec![
                SocketAddr::from((Ipv6Addr::LOCALHOST, port)),
                SocketAddr::from((Ipv4Addr::LOCALHOST, port)),
            ]),
            Route::Lookup(name) => self.resolver.lookup(&absolute(name), port).await,
        }
    }
}

fn complete<T>(head: Head<T>) -> Option<Result<(T, usize), Problem>> {
    match head {
        Head::Partial => None,
        Head::Malformed(problem) => Some(Err(problem)),
        Head::Complete { request, length } => Some(Ok((request, length))),
    }
}

fn named(destination: &Destination) -> String {
    format!("{}:{}", recorded_host(&destination.host), destination.port)
}

async fn exchange<CR, CW>(
    mut client: Inbound<CR>,
    mut to_client: CW,
    upstream: TcpStream,
    message: &Message,
    origin: &LabOrigin,
) where
    CR: AsyncRead + Unpin,
    CW: AsyncWrite + Unpin,
{
    let (from_upstream, mut to_upstream) = upstream.into_split();
    let mut upstream = Inbound::new(from_upstream);
    if to_upstream.write_all(&message.head(origin)).await.is_err() {
        return;
    }
    let outcome = {
        let mut requests = pin!(relay(&mut client, &mut to_upstream, message.framing()));
        let mut responses = pin!(responses(
            &mut upstream,
            &mut to_client,
            message.asks_for_head_only(),
            message.upgrade()
        ));
        match first(requests.as_mut(), responses.as_mut()).await {
            Either::Left(Ok(())) => responses.await,
            Either::Left(Err(_)) => Err(Failed::Midway),
            Either::Right(outcome) => outcome,
        }
    };
    match outcome {
        Ok(Exchanged::Done) => finish(client, to_client).await,
        Ok(Exchanged::Switched) => splice(client, to_client, upstream, to_upstream).await,
        Err(Failed::NothingSent) => {
            let line = format!(
                "the lab target {}:{} sent no HTTP response",
                origin.host(),
                origin.port()
            );
            answer(client, to_client, BAD_GATEWAY, &line).await;
        }
        Err(Failed::Unconfirmed) => {
            let line = format!(
                "the lab target {}:{} switched protocols without confirming the WebSocket \
                 handshake",
                origin.host(),
                origin.port()
            );
            answer(client, to_client, BAD_GATEWAY, &line).await;
        }
        Err(Failed::Midway) => {}
    }
}

async fn responses<R, W>(
    upstream: &mut Inbound<R>,
    to_client: &mut W,
    head_only: bool,
    upgrade: Option<&Accept>,
) -> Result<Exchanged, Failed>
where
    R: AsyncRead + Unpin,
    W: AsyncWrite + Unpin,
{
    let mut sent = false;
    loop {
        let reply = upstream
            .until(MAX_RESPONSE_HEAD_BYTES, |buffer| {
                match parse_response(buffer, head_only, upgrade) {
                    Reply::Partial => None,
                    reply @ (Reply::Malformed | Reply::Unconfirmed | Reply::Complete(_)) => {
                        Some(reply)
                    }
                }
            })
            .await;
        let response = match reply {
            Ok(Reply::Complete(response)) => response,
            Ok(Reply::Unconfirmed) if !sent => return Err(Failed::Unconfirmed),
            Ok(Reply::Partial | Reply::Malformed) | Err(_) if !sent => {
                return Err(Failed::NothingSent);
            }
            Ok(Reply::Partial | Reply::Malformed | Reply::Unconfirmed) | Err(_) => {
                return Err(Failed::Midway);
            }
        };
        upstream.consume(response.length);
        to_client
            .write_all(&response.head)
            .await
            .map_err(|_| Failed::Midway)?;
        sent = true;
        if response.switches() {
            return Ok(Exchanged::Switched);
        }
        if !response.interim() {
            relay(upstream, to_client, response.framing)
                .await
                .map_err(|_| Failed::Midway)?;
            return Ok(Exchanged::Done);
        }
    }
}

async fn answer<CR, CW>(client: Inbound<CR>, mut to_client: CW, status: &str, line: &str)
where
    CR: AsyncRead + Unpin,
    CW: AsyncWrite + Unpin,
{
    let body = format!("betake lab proxy: {line}\n");
    let response = format!(
        "HTTP/1.1 {status}\r\nContent-Type: text/plain\r\nContent-Length: {}\r\n\
         Connection: close\r\n\r\n{body}",
        body.len()
    );
    if to_client.write_all(response.as_bytes()).await.is_ok() {
        finish(client, to_client).await;
    }
}

async fn finish<CR, CW>(mut client: Inbound<CR>, mut to_client: CW)
where
    CR: AsyncRead + Unpin,
    CW: AsyncWrite + Unpin,
{
    if to_client.shutdown().await.is_err() {
        return;
    }
    let _ = timeout(LINGER, async {
        while matches!(client.fill().await, Ok(read) if read > 0) {
            client.consume(client.buffered().len());
        }
    })
    .await;
}

async fn splice<CR, CW, UR, UW>(
    client: Inbound<CR>,
    mut to_client: CW,
    upstream: Inbound<UR>,
    mut to_upstream: UW,
) where
    CR: AsyncRead + Unpin,
    CW: AsyncWrite + Unpin,
    UR: AsyncRead + Unpin,
    UW: AsyncWrite + Unpin,
{
    if to_client.write_all(upstream.buffered()).await.is_err()
        || to_upstream.write_all(client.buffered()).await.is_err()
    {
        return;
    }
    both(
        pipe(client.into_reader(), to_upstream),
        pipe(upstream.into_reader(), to_client),
    )
    .await;
}

async fn pipe<R, W>(mut from: R, mut to: W)
where
    R: AsyncRead + Unpin,
    W: AsyncWrite + Unpin,
{
    let _ = copy(&mut from, &mut to).await;
    let _ = to.shutdown().await;
}

async fn first<A: Future, B: Future>(
    mut left: Pin<&mut A>,
    mut right: Pin<&mut B>,
) -> Either<A::Output, B::Output> {
    poll_fn(|context| {
        if let Poll::Ready(output) = left.as_mut().poll(context) {
            return Poll::Ready(Either::Left(output));
        }
        right.as_mut().poll(context).map(Either::Right)
    })
    .await
}

async fn both(left: impl Future<Output = ()>, right: impl Future<Output = ()>) {
    let mut left = pin!(left);
    let mut right = pin!(right);
    let (mut left_done, mut right_done) = (false, false);
    poll_fn(|context| {
        if !left_done {
            left_done = left.as_mut().poll(context).is_ready();
        }
        if !right_done {
            right_done = right.as_mut().poll(context).is_ready();
        }
        if left_done && right_done {
            Poll::Ready(())
        } else {
            Poll::Pending
        }
    })
    .await;
}
