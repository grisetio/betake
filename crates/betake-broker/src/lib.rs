mod action_changes;
pub mod adapter_client;
mod broker;
mod browser;
mod capture;
mod clock;
mod connection;
mod convert;
mod dialogs;
mod downloads;
mod engine;
mod failure;
mod handoff;
mod identity;
mod input;
mod json;
mod launch_config;
mod logs;
mod look;
mod machine_setup;
mod modals;
mod navigation;
mod observation;
mod race;
mod recorder;
mod refs;
mod reports;
mod requests;
mod retention;
mod security;
mod settings;
mod socket;
pub mod tabs;
mod tailnet_view;
mod tasks;
mod trace;
mod turns;
mod usage;
mod workspace;

use std::io;
use std::path::PathBuf;
use std::rc::Rc;

use betake_artifacts::{ArtifactStore, Captures, Downloads, Looks, Wall as StoreWall};
use betake_installation::{IdentitySource, LeftoverError, remove_leftover_credentials};
use betake_journal::JournalError;
use betake_machine::{MachineSetup, Platform, SystemHost, measure_machine};
use betake_private_fs::{PrivateDir, PrivateFsError};
use thiserror::Error;
use tokio::runtime::Builder;
use tokio::signal::unix::{SignalKind, signal};
use tokio::task::LocalSet;

use betake_core::SupervisionPolicy;

use crate::broker::{ArtifactStores, Broker, BrowserSetup, HandoffViewSetup};
use crate::clock::Clock;
use crate::race::first;
use crate::recorder::Recorder;
use crate::security::Security;
pub use crate::settings::{Settings, SettingsError};
use crate::socket::{Listening, SocketError};
use crate::tailnet_view::{BitrateCaps, is_tailnet_configured, tailnet_spawner};

#[derive(Debug, Error)]
pub enum ServeError {
    #[error(transparent)]
    Socket(#[from] SocketError),
    #[error(transparent)]
    LeftoverCredentials(#[from] LeftoverError),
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
    #[error("the broker could not load its page classifier: {0}")]
    Classifier(#[from] betake_classifier::LoadError),
}

fn open_artifact_stores(settings: &Settings, clock: &Clock) -> (bool, ArtifactStores) {
    let data_dir = &settings.data_dir;
    let now = StoreWall::from_micros(clock.wall().as_micros());
    let captures = ArtifactStore::<Captures>::open(data_dir.capture_dir(), now).is_ok();
    let stores = ArtifactStores {
        looks: ArtifactStore::<Looks>::open(data_dir.look_dir(), now).ok(),
        downloads: ArtifactStore::<Downloads>::open(data_dir.download_dir(), now).ok(),
        protected: vec![
            data_dir.capture_dir(),
            data_dir.look_dir(),
            data_dir.download_dir(),
            data_dir.path().to_owned(),
            settings.runtime_dir.clone(),
        ],
    };
    (captures, stores)
}

async fn serve(settings: &Settings) -> Result<(), ServeError> {
    let clock = if settings.controllable_clock {
        Clock::controllable()
    } else {
        Clock::system()
    };
    let data_dir = settings.data_dir.path();
    remove_leftover_credentials(&settings.data_dir)?;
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
    let classifier = match betake_classifier::PageClassifier::load() {
        Ok(classifier) => classifier,
        Err(error) => {
            recorder.close();
            return Err(error.into());
        }
    };
    let (capture_storage, stores) = open_artifact_stores(settings, &clock);
    let mut interrupted = signal(SignalKind::interrupt())?;
    let mut terminated = signal(SignalKind::terminate())?;
    let (listener, socket_file) = match Listening::bind(&settings.socket_path) {
        Ok(listening) => listening.split(),
        Err(error) => {
            recorder.close();
            return Err(error.into());
        }
    };
    let handoff_view = match &settings.tailnet {
        Some(tailnet) if is_tailnet_configured(tailnet) => HandoffViewSetup::Tailnet {
            spawner: tailnet_spawner(tailnet),
            caps: BitrateCaps::PRODUCTION,
        },
        _ if settings.serve_view_on_loopback => HandoffViewSetup::Loopback,
        _ => HandoffViewSetup::NotSetUp,
    };
    let machine_setup = match settings.identity {
        IdentitySource::Measured => Some(MachineSetup::new(data_dir, None, || {
            measure_machine(Platform::current(), &SystemHost)
        })),
        IdentitySource::Pinned => None,
    };
    let setup = BrowserSetup {
        launcher: Some(settings.launcher.clone()),
        stores,
        security: Security::new(
            data_dir,
            settings
                .running
                .as_ref()
                .map(|running| (running.version.as_str(), running.line)),
        ),
        capture_storage,
        policy: SupervisionPolicy::default(),
        start_browser: settings.start_browser,
        classifier,
        account_sites: settings.account_sites.clone(),
        handoff_view,
        machine_setup,
    };
    let broker = Rc::new(Broker::new(clock, recorder, breakers, setup));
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
