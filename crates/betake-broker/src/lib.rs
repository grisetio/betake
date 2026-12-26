mod action_changes;
pub mod adapter_client;
mod broker;
mod browser;
mod capture;
mod clock;
mod connection;
mod convert;
mod credentials;
mod dialogs;
mod downloads;
mod engine;
mod failure;
#[cfg(test)]
mod fake_adapter;
mod handoff;
mod harness;
mod identity;
mod idle;
mod input;
mod json;
mod lab;
mod launch_config;
mod logs;
mod look;
mod machine_setup;
mod modals;
mod navigation;
mod observation;
mod page_data;
mod page_read;
mod race;
mod recorder;
mod refs;
mod reports;
mod requests;
mod retention;
mod save;
mod security;
mod settings;
mod socket;
pub mod tabs;
mod tailnet_view;
mod tasks;
mod trace;
mod turns;
mod usage;
mod web_reader;
mod workspace;

use std::io;
use std::path::PathBuf;
use std::rc::Rc;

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
use crate::credentials::accept_cookies;
use crate::race::first;
use crate::recorder::Recorder;
use crate::security::Security;
pub use crate::settings::{Settings, SettingsError};
use crate::socket::{Listening, SocketError};
use crate::tailnet_view::{BitrateCaps, is_setup_finished, tailnet_spawner};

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
    #[error(
        "BETAKE_COOKIE_SOCKET must hold a path where the broker can create its socket: {}",
        .0.display()
    )]
    CookieSocket(PathBuf),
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
        Ok(classifier) => Rc::new(classifier),
        Err(error) => {
            recorder.close();
            return Err(error.into());
        }
    };
    let stores = ArtifactStores::open(&settings.data_dir, &settings.runtime_dir, clock.wall());
    let mut interrupted = signal(SignalKind::interrupt())?;
    let mut terminated = signal(SignalKind::terminate())?;
    let (listener, socket_file) = match Listening::bind(&settings.socket_path) {
        Ok(listening) => listening.split(),
        Err(error) => {
            recorder.close();
            return Err(error.into());
        }
    };
    let cookie_listening = match settings.vault.cookie_listener() {
        Some(path) => match socket::claim(path).and_then(|()| Listening::bind(path)) {
            Ok(listening) => Some(listening.split()),
            Err(_) => {
                recorder.close();
                return Err(ServeError::CookieSocket(path.to_owned()));
            }
        },
        None => None,
    };
    let handoff_view = match &settings.tailnet {
        Some(tailnet) if is_setup_finished(&tailnet.state_dir) => HandoffViewSetup::Tailnet {
            spawner: tailnet_spawner(tailnet),
            caps: BitrateCaps::PRODUCTION,
        },
        _ if settings.serve_view_on_loopback => HandoffViewSetup::Loopback,
        Some(tailnet) => HandoffViewSetup::TailnetAwaitingSetup {
            spawner: tailnet_spawner(tailnet),
            caps: BitrateCaps::PRODUCTION,
            state_dir: tailnet.state_dir.clone(),
        },
        None => HandoffViewSetup::NotSetUp,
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
        policy: SupervisionPolicy::default(),
        start_browser: settings.start_browser,
        classifier,
        account_sites: settings.account_sites.clone(),
        handoff_view,
        machine_setup,
        search_engines: settings.search_engines.clone(),
        harness_control: settings.isolated_test_root.is_some(),
        lab: settings.lab.clone(),
        vault: settings.vault.clone(),
    };
    let broker = Rc::new(Broker::new(clock, recorder, breakers, setup));
    broker.start_housekeeping();
    let cookies = async {
        match &cookie_listening {
            Some((cookie_listener, _)) => accept_cookies(&broker, cookie_listener).await,
            None => std::future::pending().await,
        }
    };
    first(
        connection::accept(
            &broker,
            &listener,
            first(interrupted.recv(), terminated.recv()),
        ),
        cookies,
    )
    .await;
    drop(listener);
    drop(cookie_listening);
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
