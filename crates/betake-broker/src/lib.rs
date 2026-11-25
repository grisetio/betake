mod broker;
mod clock;
mod connection;
mod failure;
mod identity;
mod json;
mod logs;
mod race;
mod recorder;
mod reports;
mod requests;
mod settings;
mod socket;
mod tasks;
mod trace;
mod turns;
mod usage;

use std::fs::{self, DirBuilder, Permissions};
use std::io;
use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::pin::pin;
use std::rc::Rc;

use betake_artifacts::{ArtifactStore, Captures, Downloads, Looks, Wall as StoreWall};
use betake_journal::JournalError;
use thiserror::Error;
use tokio::runtime::Builder;
use tokio::signal::unix::{SignalKind, signal};
use tokio::task::LocalSet;

use crate::broker::Broker;
use crate::clock::Clock;
use crate::race::{First, first};
use crate::recorder::Recorder;
pub use crate::settings::{Settings, SettingsError};
use crate::socket::{Listening, SocketError};

const DIRECTORY_MODE: u32 = 0o700;

#[derive(Debug, Error)]
pub enum ServeError {
    #[error(transparent)]
    Socket(#[from] SocketError),
    #[error("BETAKE_DATA_DIR must hold a directory the broker can write: {}", .path.display())]
    DataDirectory {
        path: PathBuf,
        #[source]
        source: io::Error,
    },
    #[error(transparent)]
    Journal(#[from] JournalError),
    #[error("the broker could not start: {0}")]
    Runtime(#[from] io::Error),
    #[error("the broker could not draw its instance id: {0}")]
    Random(getrandom::Error),
}

fn private_directory(directory: &Path) -> io::Result<()> {
    if let Some(parent) = directory.parent() {
        fs::create_dir_all(parent)?;
    }
    match DirBuilder::new().mode(DIRECTORY_MODE).create(directory) {
        Err(error) if error.kind() != io::ErrorKind::AlreadyExists => return Err(error),
        Ok(()) | Err(_) => {}
    }
    if !fs::symlink_metadata(directory)?.is_dir() {
        return Err(io::Error::from(io::ErrorKind::NotADirectory));
    }
    fs::set_permissions(directory, Permissions::from_mode(DIRECTORY_MODE))
}

fn open_artifact_stores(data_dir: &Path, clock: &Clock) {
    let now = StoreWall::from_micros(clock.wall().as_micros());
    let _ = ArtifactStore::<Captures>::open(data_dir.join("capture"), now);
    let _ = ArtifactStore::<Looks>::open(data_dir.join("looks"), now);
    let _ = ArtifactStore::<Downloads>::open(data_dir.join("downloads"), now);
}

async fn serve(settings: &Settings) -> Result<(), ServeError> {
    let clock = Clock::system();
    socket::claim(&settings.socket_path)?;
    private_directory(&settings.data_dir).map_err(|source| ServeError::DataDirectory {
        path: settings.data_dir.clone(),
        source,
    })?;
    let mut recorder = Recorder::open(
        &settings.data_dir.join("journal"),
        identity::random_uuid().map_err(ServeError::Random)?,
        clock.wall(),
    )?;
    let breakers = match recorder.breakers() {
        Ok(breakers) => breakers,
        Err(error) => {
            recorder.close();
            return Err(error.into());
        }
    };
    open_artifact_stores(&settings.data_dir, &clock);
    let mut interrupted = signal(SignalKind::interrupt())?;
    let mut terminated = signal(SignalKind::terminate())?;
    let (listener, socket_file) = match Listening::bind(&settings.socket_path) {
        Ok(listening) => listening.split(),
        Err(error) => {
            recorder.close();
            return Err(error.into());
        }
    };
    let broker = Rc::new(Broker::new(clock, recorder, breakers));
    let mut stopped = pin!(first(interrupted.recv(), terminated.recv()));
    loop {
        match first(listener.accept(), stopped.as_mut()).await {
            First::Left(Ok((stream, _))) => {
                broker
                    .connections
                    .spawn(connection::serve(Rc::clone(&broker), stream));
            }
            First::Left(Err(_)) => {}
            First::Right(_) => break,
        }
    }
    drop(listener);
    broker.stop().await;
    socket_file.remove();
    Ok(())
}

pub fn run(settings: &Settings) -> Result<(), ServeError> {
    let runtime = Builder::new_current_thread()
        .enable_io()
        .enable_time()
        .build()?;
    LocalSet::new().block_on(&runtime, serve(settings))
}
