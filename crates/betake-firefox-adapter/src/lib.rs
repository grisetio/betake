#![deny(clippy::await_holding_refcell_ref)]

mod adapter;
mod channel;
pub mod clock;
mod config;
mod credentials;
mod dialogs;
mod dispatch;
mod downloads;
pub mod extension_wire;
mod failure;
mod handoff;
mod input;
mod lifecycle;
mod machine;
pub mod outbox;
mod plan;
mod private;
mod private_files;
mod pumps;
mod reading;
mod request;
mod tabs;

use std::ffi::OsString;
use std::fs::File;
use std::io::{self, Write};
use std::os::fd::AsFd;
use std::time::Duration;

use tokio::signal::unix::{SignalKind, signal};
use tokio::task::LocalSet;

use crate::adapter::{Adapter, Flow};
use crate::config::{Config, ConfigError, Invocation};
use crate::outbox::Outbox;
use crate::plan::PlanError;

const FLUSH_GRACE: Duration = Duration::from_secs(5);

#[derive(Debug, thiserror::Error)]
pub enum RunError {
    #[error(transparent)]
    Config(#[from] ConfigError),
    #[error(transparent)]
    Io(#[from] io::Error),
    #[error(transparent)]
    Plan(#[from] PlanError),
}

pub fn run(arguments: impl IntoIterator<Item = OsString>) -> Result<(), RunError> {
    let config = match Invocation::from_arguments(arguments)? {
        Invocation::Serve(config) => config,
        Invocation::Plan { config, channel } => {
            let plan = plan::launch_plan(&config, &channel)?;
            let mut output = io::stdout().lock();
            writeln!(output, "{plan}")?;
            return Ok(output.flush()?);
        }
    };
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
