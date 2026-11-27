mod gate;
mod place;
mod proxy;
mod requests;
mod sandbox;

use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use betake_adapter_protocol::types::EngineInfo;
use betake_adapter_protocol::{Event, StreamId, ops};
use betake_core::{Deadline, ErrorCode, Monotonic, SessionId, Span, TabLimit, TabSpace};
use betake_lab_targets::{MalformedEntry, TargetSet};
use betake_registry::{Component, Engine, Installed, Operation, TabKind};
use thiserror::Error;
use tokio::sync::{Notify, OwnedSemaphorePermit, Semaphore, oneshot, watch};

use crate::adapter_client::{EngineEvents, EngineLink, Waits, connect_process};
use crate::clock::Clock;
use crate::engine::EngineFailure;
use crate::race::{First, first};
use crate::tabs::{Adapter, Lab as LabKind, OnEngine, TabTable};
use crate::tasks::Tasks;

use self::place::Place;
use self::proxy::{LabProxy, ProxyFailure};
use self::sandbox::{Plan, SandboxFailure, adapter_command};

pub const TARGETS_VARIABLE: &str = "BETAKE_LAB_TARGETS";
pub const BUBBLEWRAP_VARIABLE: &str = "BETAKE_BUBBLEWRAP";
pub const QUIET: Span = Span::from_secs(15 * 60);
const PROXY_PROGRAM: &str = "betake-lab-proxy";
#[cfg(target_os = "linux")]
const INIT_PROGRAM: &str = "betake-lab-init";
const STOP_WAIT: Duration = Duration::from_secs(10);

const fn adapter_program(engine: Engine) -> Option<&'static str> {
    match engine {
        Engine::ChromeForTesting => Some("betake-chrome-adapter"),
        Engine::FirefoxPatched | Engine::WebKit => None,
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LabSettings {
    pub installed: Installed,
    pub targets: Result<TargetSet, MalformedEntry>,
    pub programs: PathBuf,
    pub engines: Vec<(Engine, PathBuf)>,
    pub bubblewrap: Option<PathBuf>,
}

impl LabSettings {
    pub fn read(variable: impl Fn(&str) -> Option<OsString>, programs: PathBuf) -> Self {
        let filled = |name: &str| variable(name).filter(|value| !value.is_empty());
        let installed = Installed::from_variables(filled);
        let engines = installed
            .engines()
            .filter(|engine| engine.kind() == TabKind::Lab)
            .filter_map(|engine| {
                let directory = filled(Component::Engine(engine).variable()?)?;
                Some((engine, Path::new(&directory).components().collect()))
            })
            .collect();
        let targets = filled(TARGETS_VARIABLE);
        Self {
            installed,
            targets: TargetSet::from_configuration(
                targets
                    .as_ref()
                    .map(|value| value.to_string_lossy())
                    .as_deref(),
            ),
            programs,
            engines,
            bubblewrap: filled(BUBBLEWRAP_VARIABLE).map(PathBuf::from),
        }
    }

    pub fn signed_in_only() -> Self {
        Self {
            installed: Installed::SIGNED_IN,
            targets: TargetSet::from_configuration(None),
            programs: PathBuf::new(),
            engines: Vec::new(),
            bubblewrap: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum LabFailure {
    #[error(
        "{url} is not a lab target; lab tabs reach only {targets}, and only the user can add a target, in {TARGETS_VARIABLE}"
    )]
    NotATarget { url: String, targets: String },
    #[error("{TARGETS_VARIABLE} is malformed: {0}; the user must fix it and restart the broker")]
    Targets(String),
    #[error("no installed lab engine is {0}; run betake lab open without --engine")]
    NotInstalled(&'static str),
    #[error("{0}")]
    Unavailable(String),
    #[error("the lab engine could not start: {0}")]
    Start(String),
    #[error("{} does not run on lab tabs yet; on a lab tab run {}", command_words(*.0), lab_commands())]
    NotBuilt(Operation),
    #[error(
        "the lab engine has stopped, which closed its tabs; run betake lab open URL for a new lab tab"
    )]
    Stopped,
}

fn command_words(operation: Operation) -> String {
    format!("betake {}", operation.command().path.join(" "))
}

pub const LAB_TAB_OPERATIONS: [Operation; 8] = [
    Operation::PageOpen,
    Operation::PageReload,
    Operation::PageBack,
    Operation::PageForward,
    Operation::PageGetUrl,
    Operation::PageGetTitle,
    Operation::TabSelect,
    Operation::TabClose,
];

fn lab_commands() -> String {
    LAB_TAB_OPERATIONS
        .iter()
        .map(|operation| command_words(*operation))
        .collect::<Vec<_>>()
        .join(", ")
}

impl LabFailure {
    pub const fn code(&self) -> ErrorCode {
        match self {
            Self::NotATarget { .. } => ErrorCode::SiteBlocked,
            Self::Targets(_) | Self::Unavailable(_) | Self::Start(_) => {
                ErrorCode::BrowserCannotStart
            }
            Self::NotInstalled(_) | Self::NotBuilt(_) => ErrorCode::UnsupportedOperation,
            Self::Stopped => ErrorCode::NotFound,
        }
    }
}

impl From<ProxyFailure> for LabFailure {
    fn from(failure: ProxyFailure) -> Self {
        Self::Start(failure.to_string())
    }
}

impl From<SandboxFailure> for LabFailure {
    fn from(failure: SandboxFailure) -> Self {
        match failure {
            SandboxFailure::Unavailable(line) => Self::Unavailable(line),
            SandboxFailure::Refused(_) => Self::Unavailable(failure.to_string()),
        }
    }
}

struct Unheard;

impl EngineEvents for Unheard {
    fn event(&mut self, _: Event) {}

    fn stream_lost(&mut self, _: StreamId) {}
}

struct Processes {
    link: EngineLink,
    proxy: LabProxy,
    drivers: Tasks,
    place: RefCell<Option<Place>>,
}

impl Processes {
    #[expect(
        clippy::disallowed_methods,
        reason = "the lab engine is a process tree that runs on real time, so a stop that hangs is given up whatever the broker clock says"
    )]
    async fn stop(&self) {
        if let Ok(stopping) = self.link.request(ops::Stop {}, None) {
            drop(tokio::time::timeout(STOP_WAIT, stopping).await);
        }
        self.link.close();
        self.drivers.drain().await;
        self.proxy.stop().await;
        drop(self.place.borrow_mut().take());
    }
}

pub struct Running {
    engine: Engine,
    info: EngineInfo,
    adapter: Rc<Adapter<LabKind>>,
    processes: Processes,
}

impl Running {
    pub const fn info(&self) -> &EngineInfo {
        &self.info
    }

    pub const fn proxy(&self) -> &LabProxy {
        &self.processes.proxy
    }

    pub const fn adapter(&self) -> &Rc<Adapter<LabKind>> {
        &self.adapter
    }

    fn ended(&self) -> bool {
        self.processes.link.ended().is_some()
    }
}

struct Starting {
    settings: Rc<LabSettings>,
    clock: Clock,
    engine: Engine,
    directory: PathBuf,
    deadline: Deadline,
}

impl Starting {
    async fn start(self) -> Result<Running, LabFailure> {
        let targets = self
            .settings
            .targets
            .as_ref()
            .map_err(|malformed| LabFailure::Targets(malformed.to_string()))?
            .clone();
        let ready = sandbox::ready(self.settings.bubblewrap.as_deref()).await?;
        let place = Place::create(&std::env::temp_dir())
            .map_err(|error| LabFailure::Start(format!("its scratch directory: {error}")))?;
        let socket = cfg!(target_os = "linux").then(|| place.proxy_socket());
        let proxy = LabProxy::start(
            &self.settings.programs.join(PROXY_PROGRAM),
            &targets,
            socket.as_deref(),
        )
        .await?;
        let adapter = self
            .settings
            .programs
            .join(adapter_program(self.engine).unwrap_or_default());
        #[cfg(target_os = "linux")]
        let init = self.settings.programs.join(INIT_PROGRAM);
        let plan = Plan {
            adapter: &adapter,
            engine: &self.directory,
            place: &place,
            endpoint: proxy.endpoint(),
            #[cfg(target_os = "linux")]
            init: &init,
        };
        let command = match adapter_command(ready, &plan).await {
            Ok(command) => command,
            Err(failure) => {
                proxy.stop().await;
                return Err(failure.into());
            }
        };
        let connected = connect_process(
            command,
            Waits::default(),
            Rc::new(self.clock.clone()),
            Box::new(Unheard),
        )
        .await;
        let (link, driver) = match connected {
            Ok(connected) => connected,
            Err(error) => {
                proxy.stop().await;
                return Err(LabFailure::Start(error.to_string()));
            }
        };
        self.clock.watch(&link);
        let drivers = Tasks::default();
        drivers.spawn(async move { drop(driver.run().await) });
        let processes = Processes {
            link: link.clone(),
            proxy,
            drivers,
            place: RefCell::new(Some(place)),
        };
        let started = match link.send(ops::Start {}, &self.deadline) {
            Ok(starting) => starting.await.map_err(EngineFailure::from),
            Err(error) => Err(EngineFailure::from(error)),
        };
        let attached = started
            .map_err(|failure| LabFailure::Start(failure.to_string()))
            .and_then(|()| {
                Adapter::<LabKind>::attach(self.engine, link.clone())
                    .map_err(|refused| LabFailure::Start(refused.to_string()))
            });
        match attached {
            Ok(adapter) => Ok(Running {
                engine: self.engine,
                info: link.engine().clone(),
                adapter,
                processes,
            }),
            Err(failure) => {
                processes.stop().await;
                Err(failure)
            }
        }
    }
}

struct InUse<'lab>(&'lab Lab);

impl Drop for InUse<'_> {
    fn drop(&mut self) {
        let lab = self.0;
        lab.in_use.set(lab.in_use.get().saturating_sub(1));
        lab.last_used.set(lab.clock.monotonic());
        lab.used.notify_one();
    }
}

pub struct Lab {
    settings: Rc<LabSettings>,
    clock: Clock,
    running: Rc<RefCell<Option<Rc<Running>>>>,
    lifecycle: Arc<Semaphore>,
    commands: Semaphore,
    tasks: Tasks,
    tabs: RefCell<TabTable>,
    current: RefCell<HashSet<SessionId>>,
    last_used: Cell<Monotonic>,
    in_use: Cell<usize>,
    used: Rc<Notify>,
}

impl Lab {
    pub fn new(settings: LabSettings, clock: Clock) -> Self {
        let tabs = TabTable::issuing(settings.installed, TabSpace::Lab, TabLimit::WORKSPACE);
        Self {
            last_used: Cell::new(clock.monotonic()),
            settings: Rc::new(settings),
            clock,
            running: Rc::new(RefCell::new(None)),
            lifecycle: Arc::new(Semaphore::new(1)),
            commands: Semaphore::new(1),
            tasks: Tasks::default(),
            tabs: RefCell::new(tabs),
            current: RefCell::new(HashSet::new()),
            in_use: Cell::new(0),
            used: Rc::new(Notify::new()),
        }
    }

    pub fn installed(&self) -> Installed {
        self.settings.installed
    }

    fn begin(&self) -> InUse<'_> {
        self.in_use.set(self.in_use.get().saturating_add(1));
        InUse(self)
    }

    fn targets(&self) -> Result<&TargetSet, LabFailure> {
        self.settings
            .targets
            .as_ref()
            .map_err(|malformed| LabFailure::Targets(malformed.to_string()))
    }

    fn engine_directory(&self, wanted: Option<Engine>) -> Result<(Engine, PathBuf), LabFailure> {
        let mut built = self
            .settings
            .engines
            .iter()
            .filter(|(engine, _)| adapter_program(*engine).is_some());
        let found = match wanted {
            Some(wanted) => built.find(|(engine, _)| *engine == wanted),
            None => built.next(),
        };
        found
            .map(|(engine, directory)| (*engine, directory.clone()))
            .ok_or_else(|| LabFailure::NotInstalled(wanted.map_or("installed", Engine::name)))
    }

    fn alive(&self, engine: Engine) -> Option<Rc<Running>> {
        self.running
            .borrow()
            .as_ref()
            .filter(|running| running.engine == engine && !running.ended())
            .cloned()
    }

    fn take_running(&self) -> Option<Rc<Running>> {
        let running = self.running.borrow_mut().take()?;
        self.tabs.borrow_mut().drop_adapter(&running.adapter);
        Some(running)
    }

    async fn engine(
        &self,
        wanted: Option<Engine>,
        deadline: &Deadline,
    ) -> Result<Rc<Running>, LabFailure> {
        let (engine, directory) = self.engine_directory(wanted)?;
        if let Some(running) = self.alive(engine) {
            return Ok(running);
        }
        let turn = Arc::clone(&self.lifecycle)
            .acquire_owned()
            .await
            .map_err(|_| LabFailure::Stopped)?;
        if let Some(running) = self.alive(engine) {
            return Ok(running);
        }
        let retired = self.take_running();
        let starting = Starting {
            settings: Rc::clone(&self.settings),
            clock: self.clock.clone(),
            engine,
            directory,
            deadline: *deadline,
        };
        let (sender, receiver) = oneshot::channel::<Result<Rc<Running>, LabFailure>>();
        let slot = Rc::clone(&self.running);
        let used = Rc::clone(&self.used);
        self.tasks.spawn(async move {
            let _turn: OwnedSemaphorePermit = turn;
            if let Some(retired) = retired {
                retired.processes.stop().await;
            }
            let reply = match starting.start().await {
                Ok(abandoned) if sender.is_closed() => {
                    abandoned.processes.stop().await;
                    return;
                }
                Ok(running) => {
                    let running = Rc::new(running);
                    *slot.borrow_mut() = Some(Rc::clone(&running));
                    used.notify_one();
                    Ok(running)
                }
                Err(failure) => Err(failure),
            };
            drop(sender.send(reply));
        });
        receiver
            .await
            .map_err(|_| LabFailure::Start("the broker is stopping".to_owned()))?
    }

    fn retire(&self, ended: &Rc<Running>) {
        let current = self
            .running
            .borrow()
            .as_ref()
            .is_some_and(|running| Rc::ptr_eq(running, ended));
        if !current {
            return;
        }
        if let Some(crashed) = self.take_running() {
            let lifecycle = Arc::clone(&self.lifecycle);
            self.tasks.spawn(async move {
                let _turn = lifecycle.acquire_owned().await;
                crashed.processes.stop().await;
            });
        }
    }

    fn running_tab_engine(&self) -> Result<Rc<Running>, LabFailure> {
        let running = self.running.borrow().clone().ok_or(LabFailure::Stopped)?;
        if running.ended() {
            self.retire(&running);
            return Err(LabFailure::Stopped);
        }
        Ok(running)
    }

    pub fn forget_session(&self, session: SessionId) {
        self.current.borrow_mut().remove(&session);
        let forgotten = self.tabs.borrow_mut().forget(session);
        let running = self.running.borrow().clone();
        let Some(running) = running.filter(|running| !running.ended()) else {
            return;
        };
        if forgotten.is_empty() {
            return;
        }
        self.tasks.spawn(async move {
            for tab in forgotten {
                let call = ops::CloseTab {
                    tab_id: tab.in_adapter().clone(),
                };
                if let Ok(closing) = running.processes.link.request(call, None) {
                    drop(closing.await);
                }
            }
        });
    }

    pub async fn stop(&self) {
        let Ok(_turn) = self.lifecycle.acquire().await else {
            return;
        };
        if let Some(running) = self.take_running() {
            running.processes.stop().await;
        }
    }

    pub async fn shutdown(&self) {
        self.stop().await;
        self.tasks.drain().await;
    }

    pub async fn watch_quiet(&self, mut closing: watch::Receiver<bool>) {
        loop {
            if *closing.borrow_and_update() {
                return;
            }
            let quiet = self.running.borrow().is_some() && self.in_use.get() == 0;
            let woken = async {
                if quiet {
                    let at = self.last_used.get().saturating_add(QUIET);
                    matches!(
                        first(self.clock.sleep_until(at), self.used.notified()).await,
                        First::Left(())
                    )
                } else {
                    self.used.notified().await;
                    false
                }
            };
            match first(woken, closing.wait_for(|closing| *closing)).await {
                First::Left(true) => {
                    let since = self
                        .clock
                        .monotonic()
                        .saturating_since(self.last_used.get());
                    if self.in_use.get() == 0 && since >= QUIET {
                        self.stop().await;
                    }
                }
                First::Left(false) => {}
                First::Right(_) => return,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::ffi::OsString;
    use std::path::PathBuf;

    use betake_core::{Command, ErrorCode, SessionId, SessionValue};
    use betake_registry::{Engine, Installed, Operation};
    use betake_values::CanonicalUrl;

    use super::{Lab, LabFailure, LabSettings};
    use crate::clock::Clock;
    use crate::failure::RequestFailure;

    fn settings(variables: &[(&str, &str)]) -> LabSettings {
        LabSettings::read(
            |name| {
                variables
                    .iter()
                    .find(|(variable, _)| *variable == name)
                    .map(|(_, value)| OsString::from(value))
            },
            PathBuf::from("/nonexistent/programs"),
        )
    }

    fn session(name: &str) -> SessionId {
        SessionId::for_session(Some(&SessionValue::new(name).unwrap()))
    }

    #[test]
    fn the_targets_are_loopback_unless_the_user_names_others_which_replace_it() {
        let shown = |variables: &[(&str, &str)]| {
            settings(variables)
                .targets
                .map(|targets| targets.to_string())
                .map_err(|_| ())
        };
        assert_eq!(Ok("loopback".to_owned()), shown(&[]));
        assert_eq!(
            Ok("loopback".to_owned()),
            shown(&[("BETAKE_LAB_TARGETS", "")])
        );
        assert_eq!(
            Ok("https://example.test".to_owned()),
            shown(&[("BETAKE_LAB_TARGETS", "https://example.test")])
        );
        assert_eq!(Err(()), shown(&[("BETAKE_LAB_TARGETS", "ftp://x")]));
    }

    #[test]
    fn the_lab_engines_are_those_the_installation_names() {
        let read = settings(&[]);
        assert_eq!(Installed::SIGNED_IN, read.installed);
        assert!(read.engines.is_empty());
        let read = settings(&[
            ("BETAKE_CHROME_FOR_TESTING_DIR", "/opt/chrome"),
            ("BETAKE_BUBBLEWRAP", "/run/bwrap"),
        ]);
        assert_ne!(Installed::SIGNED_IN, read.installed);
        assert_eq!(
            vec![(Engine::ChromeForTesting, PathBuf::from("/opt/chrome"))],
            read.engines
        );
        assert_eq!(Some(PathBuf::from("/run/bwrap")), read.bubblewrap);
    }

    #[test]
    fn each_lab_failure_is_one_line_with_its_code() {
        let cases = [
            (
                LabFailure::NotATarget {
                    url: "http://example.com/".to_owned(),
                    targets: "loopback".to_owned(),
                },
                ErrorCode::SiteBlocked,
            ),
            (
                LabFailure::Targets("x".to_owned()),
                ErrorCode::BrowserCannotStart,
            ),
            (
                LabFailure::NotInstalled("chrome"),
                ErrorCode::UnsupportedOperation,
            ),
            (
                LabFailure::Unavailable("x".to_owned()),
                ErrorCode::BrowserCannotStart,
            ),
            (
                LabFailure::Start("x".to_owned()),
                ErrorCode::BrowserCannotStart,
            ),
            (
                LabFailure::NotBuilt(Operation::PageSnapshot),
                ErrorCode::UnsupportedOperation,
            ),
            (LabFailure::Stopped, ErrorCode::NotFound),
        ];
        for (failure, code) in cases {
            assert_eq!(code, failure.code(), "{failure}");
            assert_eq!(1, failure.to_string().lines().count(), "{failure}");
        }
        assert_eq!(
            "betake snapshot does not run on lab tabs yet; on a lab tab run betake open, \
             betake reload, betake back, betake forward, betake get url, betake get title, \
             betake tab select, betake tab close",
            LabFailure::NotBuilt(Operation::PageSnapshot).to_string()
        );
    }

    #[test]
    fn a_command_goes_to_the_lab_when_it_names_a_lab_tab_or_the_lab_tab_is_current() {
        let lab = Lab::new(settings(&[]), Clock::controllable());
        let agent = session("agent");
        assert!(lab.aims_at(agent, Operation::PageGetUrl, Some("lab-1")));
        assert!(!lab.aims_at(agent, Operation::PageGetUrl, Some("tab-1")));
        assert!(!lab.aims_at(agent, Operation::PageGetUrl, None));
        assert!(!lab.aims_at(agent, Operation::LabOpen, Some("lab-1")));
        lab.current.borrow_mut().insert(agent);
        assert!(lab.aims_at(agent, Operation::PageGetUrl, None));
        assert!(!lab.aims_at(agent, Operation::PageGetUrl, Some("tab-2")));
        assert!(!lab.aims_at(session("other"), Operation::PageGetUrl, None));
        assert!(!lab.aims_at(agent, Operation::TabNew, None));
        lab.left_for_a_signed_in_tab(agent);
        assert!(!lab.aims_at(agent, Operation::PageGetUrl, None));
    }

    #[test]
    fn a_tab_list_without_lab_tabs_is_the_signed_in_list_unchanged() {
        let lab = Lab::new(settings(&[]), Clock::controllable());
        let mut listed = betake_protocol::Object::new();
        listed.insert("count", crate::json::integer(0));
        assert_eq!(listed.clone(), lab.listed(session("agent"), listed));
    }

    fn served<T>(work: impl Future<Output = T>) -> T {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        tokio::task::LocalSet::new().block_on(&runtime, work)
    }

    fn opened(lab: &Lab, url: &str) -> Result<betake_protocol::Object, RequestFailure> {
        let url = CanonicalUrl::parse(url).unwrap();
        served(lab.open(session("agent"), &url, None, None))
    }

    #[test]
    fn open_on_a_lab_tab_refuses_a_non_target_before_it_asks_for_the_engine() {
        let lab = Lab::new(
            settings(&[("BETAKE_CHROME_FOR_TESTING_DIR", "/nonexistent/chrome")]),
            Clock::controllable(),
        );
        let agent = session("agent");
        lab.current.borrow_mut().insert(agent);
        let open = |url: &str| {
            let command = Command::PageOpen {
                tab: None,
                url: CanonicalUrl::parse(url).unwrap(),
            };
            served(lab.on_tab(agent, Operation::PageOpen, &command, None, None))
                .unwrap_err()
                .code()
        };
        assert_eq!(ErrorCode::SiteBlocked, open("http://example.com/"));
        assert_eq!(ErrorCode::NotFound, open("http://127.0.0.1/"));
    }

    #[test]
    fn an_address_outside_the_targets_is_refused_before_any_engine_starts() {
        let lab = Lab::new(
            settings(&[("BETAKE_CHROME_FOR_TESTING_DIR", "/nonexistent/chrome")]),
            Clock::controllable(),
        );
        let refused = opened(&lab, "http://example.com/").unwrap_err();
        assert_eq!(ErrorCode::SiteBlocked, refused.code());
        assert!(lab.running.borrow().is_none());
        let missing = opened(&lab, "http://127.0.0.1:9/").unwrap_err();
        assert_eq!(ErrorCode::BrowserCannotStart, missing.code());
        assert!(lab.running.borrow().is_none());
    }

    #[test]
    fn a_malformed_target_list_refuses_every_lab_open_and_names_the_variable() {
        let lab = Lab::new(
            settings(&[
                ("BETAKE_CHROME_FOR_TESTING_DIR", "/nonexistent/chrome"),
                ("BETAKE_LAB_TARGETS", "ftp://x"),
            ]),
            Clock::controllable(),
        );
        let refused = opened(&lab, "http://127.0.0.1/").unwrap_err();
        assert_eq!(ErrorCode::BrowserCannotStart, refused.code());
        assert!(
            refused.to_string().contains("BETAKE_LAB_TARGETS"),
            "{refused}"
        );
    }
}
