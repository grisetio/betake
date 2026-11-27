use std::io;
use std::net::{Ipv4Addr, SocketAddr};
use std::path::{Path, PathBuf};

use tokio::net::{TcpListener, TcpStream, UnixListener, UnixStream};

pub enum Listener {
    Tcp(TcpListener),
    Unix(UnixListener, PathBuf),
}

pub(crate) enum Client {
    Tcp(TcpStream),
    Unix(UnixStream),
}

impl Listener {
    pub async fn on_loopback() -> io::Result<Self> {
        Ok(Self::Tcp(
            TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?,
        ))
    }

    pub fn on_unix_socket(path: &Path) -> io::Result<Self> {
        Ok(Self::Unix(UnixListener::bind(path)?, path.to_owned()))
    }

    pub fn endpoint(&self) -> io::Result<String> {
        Ok(match self {
            Self::Tcp(listener) => listener.local_addr()?.to_string(),
            Self::Unix(_, path) => format!("unix:{}", path.display()),
        })
    }

    pub(crate) async fn accept(&self) -> io::Result<Client> {
        Ok(match self {
            Self::Tcp(listener) => {
                let (client, _) = listener.accept().await?;
                let _ = client.set_nodelay(true);
                Client::Tcp(client)
            }
            Self::Unix(listener, _) => Client::Unix(listener.accept().await?.0),
        })
    }

    pub(crate) fn address(&self) -> io::Result<Option<SocketAddr>> {
        Ok(match self {
            Self::Tcp(listener) => Some(listener.local_addr()?),
            Self::Unix(..) => None,
        })
    }
}
