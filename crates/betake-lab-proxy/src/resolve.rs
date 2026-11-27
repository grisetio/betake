use std::future::Future;
use std::io;
use std::net::SocketAddr;

pub trait Resolve: Send + Sync + 'static {
    fn lookup(
        &self,
        name: &str,
        port: u16,
    ) -> impl Future<Output = io::Result<Vec<SocketAddr>>> + Send;
}

pub struct SystemResolver;

impl Resolve for SystemResolver {
    async fn lookup(&self, name: &str, port: u16) -> io::Result<Vec<SocketAddr>> {
        Ok(tokio::net::lookup_host((name, port)).await?.collect())
    }
}
