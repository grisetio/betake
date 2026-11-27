use std::ffi::OsString;
use std::path::Path;
use std::process::Command;

use betake_cdp::{DIRECTORY_VARIABLE, LAB_PROXY_VARIABLE};

use super::place::Place;
use super::proxy::Endpoint;

#[cfg(target_os = "linux")]
const READABLE: [&str; 5] = ["/nix/store", "/usr", "/lib", "/lib64", "/bin"];
#[cfg(not(target_os = "linux"))]
const READABLE: [&str; 1] = ["/nix/store"];

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum SandboxFailure {
    #[error("{0}")]
    Unavailable(String),
    #[error("the lab sandbox cannot start: {0}")]
    Refused(String),
}

pub struct Plan<'a> {
    pub adapter: &'a Path,
    pub engine: &'a Path,
    pub place: &'a Place,
    pub endpoint: &'a Endpoint,
    #[cfg(target_os = "linux")]
    pub init: &'a Path,
}

#[cfg(target_os = "macos")]
pub struct Ready;

#[cfg(target_os = "linux")]
pub struct Ready {
    launcher: betake_sandbox::linux::SandboxPath,
    architecture: betake_sandbox::linux::Architecture,
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
pub struct Ready;

async fn checked(check: Command) -> std::io::Result<std::process::Output> {
    tokio::process::Command::from(check)
        .kill_on_drop(true)
        .output()
        .await
}

fn refused(error: impl std::fmt::Display) -> SandboxFailure {
    SandboxFailure::Refused(error.to_string())
}

fn readable(adapter: &Path) -> Vec<&Path> {
    READABLE
        .iter()
        .map(Path::new)
        .chain(adapter.parent())
        .filter(|directory| directory.is_dir())
        .collect()
}

fn variables(home: OsString, engine: OsString, proxy: String) -> Vec<(OsString, OsString)> {
    vec![
        ("HOME".into(), home.clone()),
        ("TMPDIR".into(), home),
        (DIRECTORY_VARIABLE.into(), engine),
        (LAB_PROXY_VARIABLE.into(), proxy.into()),
    ]
}

#[cfg(target_os = "macos")]
pub async fn ready(_: Option<&Path>) -> Result<Ready, SandboxFailure> {
    use betake_sandbox::macos::{read_start_check, start_check};

    let check = start_check().process().map_err(refused)?;
    read_start_check(checked(check).await)
        .map_err(|unavailable| SandboxFailure::Unavailable(unavailable.to_string()))?;
    Ok(Ready)
}

#[cfg(target_os = "macos")]
pub async fn adapter_command(_: Ready, plan: &Plan<'_>) -> Result<Command, SandboxFailure> {
    use betake_sandbox::macos::{LabSandbox, LoopbackProxy, SandboxPath};

    let Endpoint::Loopback(address) = plan.endpoint else {
        return Err(refused(
            "the lab proxy listens on a Unix socket, which the macOS sandbox cannot name",
        ));
    };
    let path = |path: &Path| SandboxPath::resolve(path).map_err(refused);
    let engine = path(plan.engine)?;
    let scratch = path(&plan.place.scratch())?;
    let sandbox = LabSandbox {
        adapter: path(plan.adapter)?,
        adapter_arguments: Vec::new(),
        engine_directory: engine.clone(),
        readable: readable(plan.adapter)
            .into_iter()
            .map(path)
            .collect::<Result<_, _>>()?,
        scratch: scratch.clone(),
        proxy: LoopbackProxy::at(*address).map_err(refused)?,
        services: Vec::new(),
        rendezvous: Vec::new(),
    }
    .with_chrome_services();
    let mut command = sandbox.command().process().map_err(refused)?;
    command.env_clear().envs(variables(
        scratch.as_str().into(),
        engine.as_str().into(),
        address.to_string(),
    ));
    Ok(command)
}

#[cfg(target_os = "linux")]
pub async fn ready(bubblewrap: Option<&Path>) -> Result<Ready, SandboxFailure> {
    use betake_sandbox::linux::{Architecture, SandboxPath};

    let Some(bubblewrap) = bubblewrap else {
        return Err(SandboxFailure::Unavailable(format!(
            "the lab sandbox cannot start: bubblewrap is missing: {} is not set",
            super::BUBBLEWRAP_VARIABLE
        )));
    };
    Ok(Ready {
        launcher: SandboxPath::new(bubblewrap).map_err(refused)?,
        architecture: Architecture::of_this_build()
            .ok_or_else(|| refused("no seccomp filter is built for this architecture"))?,
    })
}

#[cfg(target_os = "linux")]
pub async fn adapter_command(ready: Ready, plan: &Plan<'_>) -> Result<Command, SandboxFailure> {
    use betake_sandbox::linux::{
        HostRoots, LabSandbox, PROXY, ProxySocket, ReadOnlySource, SCRATCH, SandboxPath,
        ScratchDirectory, SeccompFilter, filter, read_start_check, start_check,
    };

    let Ready {
        launcher,
        architecture,
    } = ready;
    std::fs::write(plan.place.filter(), filter(architecture)).map_err(refused)?;
    let seccomp = SeccompFilter::open(plan.place.filter()).map_err(refused)?;
    let check = start_check(&launcher, &seccomp)
        .process()
        .map_err(refused)?;
    read_start_check(&launcher, checked(check).await)
        .map_err(|unavailable| SandboxFailure::Unavailable(unavailable.to_string()))?;
    let Endpoint::Unix(socket) = plan.endpoint else {
        return Err(refused(
            "the lab proxy listens on a port, but the Linux sandbox binds only its socket",
        ));
    };
    let roots = HostRoots::of_this_host();
    let source = |path: &Path| ReadOnlySource::resolve(path, &roots).map_err(refused);
    let sandbox = LabSandbox {
        launcher,
        filter: seccomp,
        init: SandboxPath::new(plan.init).map_err(refused)?,
        adapter: SandboxPath::new(plan.adapter).map_err(refused)?,
        adapter_arguments: Vec::new(),
        environment: variables(
            SCRATCH.into(),
            plan.engine.as_os_str().to_owned(),
            PROXY.to_string(),
        ),
        engine_directory: source(plan.engine)?,
        readable: readable(plan.adapter)
            .into_iter()
            .map(source)
            .collect::<Result<_, _>>()?,
        fonts: None,
        scratch: ScratchDirectory::resolve(plan.place.scratch(), &roots).map_err(refused)?,
        proxy_socket: ProxySocket::resolve(socket, &roots).map_err(refused)?,
    };
    sandbox.command().process().map_err(refused)
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
pub async fn ready(_: Option<&Path>) -> Result<Ready, SandboxFailure> {
    Err(SandboxFailure::Unavailable(
        "the lab sandbox cannot start: this system has no lab sandbox".to_owned(),
    ))
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
pub async fn adapter_command(_: Ready, _: &Plan<'_>) -> Result<Command, SandboxFailure> {
    Err(SandboxFailure::Unavailable(
        "the lab sandbox cannot start: this system has no lab sandbox".to_owned(),
    ))
}
