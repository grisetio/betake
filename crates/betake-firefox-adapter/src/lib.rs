#![deny(clippy::await_holding_refcell_ref)]

mod adapter;
mod channel;
mod clock;
mod config;
mod dispatch;
pub mod extension_wire;
mod failure;
mod lifecycle;
pub mod outbox;
mod pumps;
mod request;
mod tabs;

use std::ffi::OsString;
use std::fs::File;
use std::io;
use std::os::fd::AsFd;
use std::time::Duration;

use tokio::signal::unix::{SignalKind, signal};
use tokio::task::LocalSet;

use crate::adapter::{Adapter, Flow};
use crate::config::{Config, ConfigError};
use crate::outbox::Outbox;

const FLUSH_GRACE: Duration = Duration::from_secs(5);

#[derive(Debug, thiserror::Error)]
pub enum RunError {
    #[error(transparent)]
    Config(#[from] ConfigError),
    #[error(transparent)]
    Io(#[from] io::Error),
}

pub fn run(arguments: impl IntoIterator<Item = OsString>) -> Result<(), RunError> {
    let config = Config::from_arguments(arguments)?;
    let input = File::from(io::stdin().as_fd().try_clone_to_owned()?);
    let output = File::from(io::stdout().as_fd().try_clone_to_owned()?);
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    Ok(LocalSet::new().block_on(&runtime, serve(config, input, output))?)
}

async fn serve(config: Config, input: File, output: File) -> io::Result<()> {
    let mut terminated = signal(SignalKind::terminate())?;
    let mut interrupted = signal(SignalKind::interrupt())?;
    let outbox = Outbox::start(output)?;
    let mut chunks = pumps::read_input(input)?;
    let adapter = Adapter::new(config, outbox.clone());
    loop {
        tokio::select! {
            chunk = chunks.recv() => match chunk {
                Some(data) if adapter.feed(&data) == Flow::Continue => {}
                Some(_) | None => break,
            },
            () = outbox.broken() => break,
            _ = terminated.recv() => break,
            _ = interrupted.recv() => break,
        }
    }
    adapter.shut_down().await;
    outbox.close();
    let _ = tokio::time::timeout(FLUSH_GRACE, outbox.drained()).await;
    Ok(())
}
