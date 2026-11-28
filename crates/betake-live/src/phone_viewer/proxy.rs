use std::io::{self, Read, Write};
use std::net::{Ipv4Addr, Shutdown, SocketAddr, SocketAddrV4, TcpListener, TcpStream};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::{self, JoinHandle};

const HEAD_LIMIT: usize = 8 * 1024;
const ESTABLISHED: &[u8] = b"HTTP/1.1 200 Connection Established\r\n\r\n";
const REFUSED: &[u8] = b"HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("a host rule is MAP HOST:PORT 127.0.0.1:PORT, not {0:?}")]
pub struct HostRuleProblem(pub String);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostRule {
    host: String,
    port: u16,
    to: SocketAddrV4,
}

impl HostRule {
    pub fn parse(rule: &str) -> Result<Self, HostRuleProblem> {
        let problem = || HostRuleProblem(rule.to_owned());
        let mut words = rule.split_whitespace();
        let (Some("MAP"), Some(from), Some(to), None) =
            (words.next(), words.next(), words.next(), words.next())
        else {
            return Err(problem());
        };
        let (host, port) = from.rsplit_once(':').ok_or_else(problem)?;
        let port = port.parse().map_err(|_| problem())?;
        let to: SocketAddrV4 = to.parse().map_err(|_| problem())?;
        if host.is_empty() || *to.ip() != Ipv4Addr::LOCALHOST || to.port() == 0 {
            return Err(problem());
        }
        Ok(Self {
            host: host.to_ascii_lowercase(),
            port,
            to,
        })
    }

    pub fn host(&self) -> &str {
        &self.host
    }

    pub fn port(&self) -> u16 {
        self.port
    }

    pub fn to(&self) -> SocketAddrV4 {
        self.to
    }

    fn maps(&self, authority: &str) -> bool {
        authority.rsplit_once(':').is_some_and(|(host, port)| {
            host.eq_ignore_ascii_case(&self.host) && port.parse() == Ok(self.port)
        })
    }
}

pub fn connect_target<'a>(head: &str, rules: &'a [HostRule]) -> Option<&'a HostRule> {
    let line = head.lines().next()?;
    let mut words = line.split(' ');
    let (Some("CONNECT"), Some(authority), Some(version)) =
        (words.next(), words.next(), words.next())
    else {
        return None;
    };
    if !version.starts_with("HTTP/1.") {
        return None;
    }
    rules.iter().find(|rule| rule.maps(authority))
}

#[derive(Debug)]
pub struct HostProxy {
    address: SocketAddr,
    stop: Arc<AtomicBool>,
    accepting: Option<JoinHandle<()>>,
}

impl HostProxy {
    pub fn start(rules: Vec<HostRule>) -> io::Result<Self> {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
        let address = listener.local_addr()?;
        let stop = Arc::new(AtomicBool::new(false));
        let stopping = Arc::clone(&stop);
        let rules = Arc::new(rules);
        let accepting = thread::spawn(move || {
            for stream in listener.incoming() {
                if stopping.load(Ordering::SeqCst) {
                    return;
                }
                if let Ok(stream) = stream {
                    let rules = Arc::clone(&rules);
                    thread::spawn(move || drop(tunnel(stream, &rules)));
                }
            }
        });
        Ok(Self {
            address,
            stop,
            accepting: Some(accepting),
        })
    }

    pub fn address(&self) -> SocketAddr {
        self.address
    }

    pub fn server(&self) -> String {
        format!("http://{}", self.address)
    }
}

impl Drop for HostProxy {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        drop(TcpStream::connect(self.address));
        if let Some(accepting) = self.accepting.take() {
            drop(accepting.join());
        }
    }
}

fn read_head(stream: &mut TcpStream) -> io::Result<String> {
    let mut head = Vec::new();
    let mut byte = [0; 1];
    while !head.ends_with(b"\r\n\r\n") {
        if head.len() >= HEAD_LIMIT || stream.read(&mut byte)? == 0 {
            return Err(io::ErrorKind::InvalidData.into());
        }
        head.extend_from_slice(&byte);
    }
    String::from_utf8(head).map_err(|_| io::ErrorKind::InvalidData.into())
}

fn tunnel(mut client: TcpStream, rules: &[HostRule]) -> io::Result<()> {
    let head = read_head(&mut client)?;
    let Some(rule) = connect_target(&head, rules) else {
        return client.write_all(REFUSED);
    };
    let server = match TcpStream::connect(rule.to) {
        Ok(server) => server,
        Err(error) => {
            client.write_all(REFUSED)?;
            return Err(error);
        }
    };
    client.write_all(ESTABLISHED)?;
    let upstream = (client.try_clone()?, server.try_clone()?);
    let up = thread::spawn(move || pipe(upstream.0, upstream.1));
    pipe(server, client);
    drop(up.join());
    Ok(())
}

fn pipe(mut from: TcpStream, mut to: TcpStream) {
    drop(io::copy(&mut from, &mut to));
    drop(to.shutdown(Shutdown::Write));
    drop(from.shutdown(Shutdown::Read));
}

#[cfg(test)]
mod tests {
    use std::io::{Read, Write};
    use std::net::{Ipv4Addr, SocketAddrV4, TcpListener, TcpStream};
    use std::thread;

    use super::{HostProxy, HostRule, HostRuleProblem, connect_target};

    #[test]
    fn a_host_rule_maps_one_host_and_port_to_a_loopback_port() {
        let rule = HostRule::parse("MAP View.Example.ts.net:443 127.0.0.1:8443").unwrap();
        assert_eq!(
            (
                "view.example.ts.net",
                443,
                SocketAddrV4::new(Ipv4Addr::LOCALHOST, 8443)
            ),
            (rule.host(), rule.port(), rule.to())
        );
        for refused in [
            "MAP view.example.ts.net 127.0.0.1:8443",
            "MAP view.example.ts.net:443 192.0.2.1:8443",
            "MAP view.example.ts.net:443 127.0.0.1:0",
            "MAP * ~NOTFOUND",
            "EXCLUDE localhost",
            "MAP a:1 127.0.0.1:2 extra",
        ] {
            assert_eq!(
                Err(HostRuleProblem(refused.to_owned())),
                HostRule::parse(refused)
            );
        }
    }

    #[test]
    fn only_a_connect_to_a_mapped_host_and_port_finds_its_rule() {
        let rules = [HostRule::parse("MAP view.example.ts.net:443 127.0.0.1:9").unwrap()];
        let found = |head: &str| connect_target(head, &rules).map(HostRule::host);
        assert_eq!(
            Some("view.example.ts.net"),
            found("CONNECT VIEW.example.ts.net:443 HTTP/1.1\r\nHost: x\r\n\r\n")
        );
        assert_eq!(
            None,
            found("CONNECT view.example.ts.net:80 HTTP/1.1\r\n\r\n")
        );
        assert_eq!(None, found("CONNECT example.com:443 HTTP/1.1\r\n\r\n"));
        assert_eq!(
            None,
            found("GET http://view.example.ts.net/ HTTP/1.1\r\n\r\n")
        );
    }

    fn connect(proxy: &HostProxy, authority: &str) -> (TcpStream, String) {
        let mut stream = TcpStream::connect(proxy.address()).unwrap();
        write!(
            stream,
            "CONNECT {authority} HTTP/1.1\r\nHost: {authority}\r\n\r\n"
        )
        .unwrap();
        let mut head = Vec::new();
        let mut byte = [0; 1];
        while !head.ends_with(b"\r\n\r\n") && stream.read(&mut byte).unwrap() == 1 {
            head.push(byte[0]);
        }
        (stream, String::from_utf8(head).unwrap())
    }

    #[test]
    fn the_proxy_tunnels_a_mapped_host_and_refuses_every_other() {
        let echo = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let port = echo.local_addr().unwrap().port();
        thread::spawn(move || {
            let (mut stream, _) = echo.accept().unwrap();
            let mut buffer = [0; 5];
            stream.read_exact(&mut buffer).unwrap();
            stream.write_all(&buffer).unwrap();
        });
        let proxy = HostProxy::start(vec![
            HostRule::parse(&format!("MAP view.example.ts.net:443 127.0.0.1:{port}")).unwrap(),
        ])
        .unwrap();
        assert_eq!(format!("http://{}", proxy.address()), proxy.server());
        let (mut tunnel, head) = connect(&proxy, "view.example.ts.net:443");
        assert!(head.starts_with("HTTP/1.1 200 "), "{head}");
        tunnel.write_all(b"hello").unwrap();
        let mut echoed = [0; 5];
        tunnel.read_exact(&mut echoed).unwrap();
        assert_eq!(b"hello", &echoed);
        let (_, refused) = connect(&proxy, "example.com:443");
        assert!(refused.starts_with("HTTP/1.1 403 "), "{refused}");
    }
}
