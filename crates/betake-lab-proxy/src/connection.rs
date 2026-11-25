use std::convert::Infallible;
use std::io::{self, Write};
use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr};
use std::num::NonZeroU16;
use std::sync::Arc;
use std::time::Duration;

use betake_lab_targets::{Host, LabOrigin, LabTunnel, Route, Scheme, TargetSet};
use tokio::io::{
    AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, copy, copy_bidirectional, split,
};
use tokio::net::TcpStream;
use tokio::time::{sleep, timeout};

use crate::address::{Addresses, absolute, screen};
use crate::listener::Listener;
use crate::record::{Refusals, recorded_host};
use crate::request::{Forwarded, Head, MAX_HEAD_BYTES, Request, parse};
use crate::resolve::Resolve;

const HEAD_TIMEOUT: Duration = Duration::from_secs(10);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const ACCEPT_PAUSE: Duration = Duration::from_millis(100);
const ESTABLISHED: &[u8] = b"HTTP/1.1 200 Connection Established\r\n\r\n";

pub struct Proxy<R> {
    targets: TargetSet,
    resolver: R,
    refusals: Refusals,
    own: Option<SocketAddr>,
}

enum Admitted {
    Tunnel(LabTunnel),
    Origin(LabOrigin, Forwarded),
}

enum Unserved {
    Refused,
    Unreachable,
}

impl<R: Resolve> Proxy<R> {
    pub async fn run(
        listener: Listener,
        targets: TargetSet,
        resolver: R,
        records: Box<dyn Write + Send>,
        clock: fn() -> u64,
    ) -> io::Result<Infallible> {
        let proxy = Arc::new(Self {
            targets,
            resolver,
            refusals: Refusals::new(records, clock)?,
            own: listener.address()?,
        });
        loop {
            match &listener {
                Listener::Tcp(listener) => match listener.accept().await {
                    Ok((client, _)) => {
                        let _ = client.set_nodelay(true);
                        tokio::spawn(Arc::clone(&proxy).serve(client));
                    }
                    Err(_) => sleep(ACCEPT_PAUSE).await,
                },
                Listener::Unix(listener, _) => match listener.accept().await {
                    Ok((client, _)) => {
                        tokio::spawn(Arc::clone(&proxy).serve(client));
                    }
                    Err(_) => sleep(ACCEPT_PAUSE).await,
                },
            }
        }
    }

    async fn serve<S>(self: Arc<Self>, mut client: S)
    where
        S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
    {
        let mut buffer = Vec::new();
        let (request, length) =
            match timeout(HEAD_TIMEOUT, read_head(&mut client, &mut buffer)).await {
                Ok(Some(Head::Complete { request, length })) => (request, length),
                Ok(None) => return,
                Ok(Some(Head::Partial | Head::Malformed)) | Err(_) => {
                    return answer(
                        client,
                        "400 Bad Request",
                        "send CONNECT host:port or a request for an http:// address",
                    )
                    .await;
                }
            };
        let pending = buffer.split_off(length);
        let (host, port) = match &request {
            Request::Tunnel(destination) | Request::Forward(destination, _) => {
                (destination.host.clone(), destination.port)
            }
        };
        let named = format!("{}:{port}", recorded_host(&host));
        let reached = match self.admit(request) {
            Some(admitted) => self
                .reach(&admitted)
                .await
                .map(|upstream| (admitted, upstream)),
            None => Err(Unserved::Refused),
        };
        match reached {
            Ok((Admitted::Tunnel(_), upstream)) => tunnel(client, upstream, &pending).await,
            Ok((Admitted::Origin(origin, forwarded), upstream)) => {
                forward(client, upstream, &forwarded, &origin, &pending).await;
            }
            Err(Unserved::Refused) => {
                self.refusals.record(&host, port.get()).await;
                answer(
                    client,
                    "403 Forbidden",
                    &format!("{named} is not a lab target"),
                )
                .await;
            }
            Err(Unserved::Unreachable) => {
                answer(
                    client,
                    "502 Bad Gateway",
                    &format!("the lab target {named} cannot be reached"),
                )
                .await;
            }
        }
    }

    fn admit(&self, request: Request) -> Option<Admitted> {
        match request {
            Request::Tunnel(destination) => {
                let host = Host::parse(&destination.host).ok()?;
                let tunnel = self.targets.admit_tunnel(host, destination.port).ok()?;
                Some(Admitted::Tunnel(tunnel))
            }
            Request::Forward(destination, forwarded) => {
                let host = Host::parse(&destination.host).ok()?;
                let origin = self
                    .targets
                    .admit(Scheme::Http, host, Some(destination.port))
                    .ok()?;
                Some(Admitted::Origin(origin, forwarded))
            }
        }
    }

    async fn reach(&self, admitted: &Admitted) -> Result<TcpStream, Unserved> {
        let (route, port) = match admitted {
            Admitted::Tunnel(tunnel) => (tunnel.route(), tunnel.port()),
            Admitted::Origin(origin, _) => (origin.route(), origin.port()),
        };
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

async fn read_head<S>(client: &mut S, buffer: &mut Vec<u8>) -> Option<Head>
where
    S: AsyncRead + Unpin,
{
    loop {
        let room = u64::try_from(MAX_HEAD_BYTES.saturating_sub(buffer.len())).ok()?;
        if room == 0 {
            return Some(Head::Malformed);
        }
        if (&mut *client).take(room).read_buf(buffer).await.ok()? == 0 {
            return None;
        }
        let head = parse(buffer);
        if head != Head::Partial {
            return Some(head);
        }
    }
}

async fn answer<S>(mut client: S, status: &str, line: &str)
where
    S: AsyncWrite + Unpin,
{
    let body = format!("betake lab proxy: {line}\n");
    let response = format!(
        "HTTP/1.1 {status}\r\nContent-Type: text/plain\r\nContent-Length: {}\r\n\
         Connection: close\r\n\r\n{body}",
        body.len()
    );
    if client.write_all(response.as_bytes()).await.is_ok() {
        let _ = client.shutdown().await;
    }
}

async fn tunnel<S>(mut client: S, mut upstream: TcpStream, pending: &[u8])
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    if client.write_all(ESTABLISHED).await.is_ok() && upstream.write_all(pending).await.is_ok() {
        let _ = copy_bidirectional(&mut client, &mut upstream).await;
    }
}

async fn forward<S>(
    client: S,
    upstream: TcpStream,
    forwarded: &Forwarded,
    target: &LabOrigin,
    pending: &[u8],
) where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let (mut from_client, mut to_client) = split(client);
    let (mut from_upstream, mut to_upstream) = upstream.into_split();
    if to_upstream
        .write_all(&forwarded.head(target))
        .await
        .is_err()
        || to_upstream.write_all(pending).await.is_err()
    {
        return;
    }
    let requests = tokio::spawn(async move {
        let _ = copy(&mut from_client, &mut to_upstream).await;
        let _ = to_upstream.shutdown().await;
    });
    let _ = copy(&mut from_upstream, &mut to_client).await;
    requests.abort();
    let _ = to_client.shutdown().await;
}
