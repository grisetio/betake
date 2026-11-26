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

use std::io;
use std::path::PathBuf;
use std::rc::Rc;

use betake_artifacts::{ArtifactStore, Captures, Downloads, Looks, Wall as StoreWall};
use betake_installation::DataDir;
use betake_journal::JournalError;
use betake_private_fs::{PrivateDir, PrivateFsError};
use thiserror::Error;
use tokio::runtime::Builder;
use tokio::signal::unix::{SignalKind, signal};
use tokio::task::LocalSet;

use crate::broker::Broker;
use crate::clock::Clock;
use crate::race::first;
use crate::recorder::Recorder;
pub use crate::settings::{Settings, SettingsError};
use crate::socket::{Listening, SocketError};

#[derive(Debug, Error)]
pub enum ServeError {
    #[error(transparent)]
    Socket(#[from] SocketError),
    #[error("BETAKE_DATA_DIR must hold a directory the broker can write: {}", .path.display())]
    LeftoverCredentials {
        path: PathBuf,
        #[source]
        source: io::Error,
    },
    #[error("BETAKE_DATA_DIR must hold a directory the broker can write: {}", .path.display())]
    DataDirectory {
        path: PathBuf,
        #[source]
        source: PrivateFsError,
    },
    #[error(transparent)]
    Journal(#[from] JournalError),
    #[error("the broker could not start: {0}")]
    Runtime(#[from] io::Error),
    #[error("the broker could not draw its instance id: {0}")]
    Random(getrandom::Error),
}

fn open_artifact_stores(data_dir: &DataDir, clock: &Clock) {
    let now = StoreWall::from_micros(clock.wall().as_micros());
    let _ = ArtifactStore::<Captures>::open(data_dir.capture_dir(), now);
    let _ = ArtifactStore::<Looks>::open(data_dir.look_dir(), now);
    let _ = ArtifactStore::<Downloads>::open(data_dir.download_dir(), now);
}

async fn serve(settings: &Settings) -> Result<(), ServeError> {
    let clock = Clock::system();
    let data_dir = settings.data_dir.path();
    settings
        .data_dir
        .remove_leftover_credentials()
        .map_err(|source| ServeError::LeftoverCredentials {
            path: data_dir.to_owned(),
            source,
        })?;
    socket::claim(&settings.socket_path)?;
    PrivateDir::ensure(data_dir).map_err(|source| ServeError::DataDirectory {
        path: data_dir.to_owned(),
        source,
    })?;
    let mut recorder = Recorder::open(
        &settings.data_dir.journal_dir(),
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
    broker.start_housekeeping();
    connection::accept(
        &broker,
        &listener,
        first(interrupted.recv(), terminated.recv()),
    )
    .await;
    drop(listener);
    broker.stop().await;
    drop(socket_file);
    Ok(())
}

pub fn run(settings: &Settings) -> Result<(), ServeError> {
    let runtime = Builder::new_current_thread()
        .enable_io()
        .enable_time()
        .build()?;
    LocalSet::new().block_on(&runtime, serve(settings))
}
