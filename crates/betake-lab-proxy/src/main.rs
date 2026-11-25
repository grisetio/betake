use std::io::{self, Read, Write};
use std::path::PathBuf;
use std::process::ExitCode;

use betake_lab_proxy::{Listener, Proxy, Stopped, SystemResolver, unix_milliseconds};
use betake_lab_targets::{MalformedEntry, TargetSet};

const UNIX_SOCKET: &str = "--unix";

#[derive(Debug, thiserror::Error)]
enum Failure {
    #[error("name where to listen and the lab targets: betake-lab-proxy [--unix PATH] TARGET...")]
    Usage,
    #[error(transparent)]
    Target(#[from] MalformedEntry),
    #[error("cannot listen: {0}")]
    Listen(io::Error),
    #[error("cannot print the endpoint: {0}")]
    Announce(io::Error),
    #[error("cannot serve: {0}")]
    Serve(io::Error),
    #[error(transparent)]
    Stopped(#[from] Stopped),
}

struct Arguments {
    socket: Option<PathBuf>,
    targets: TargetSet,
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(failure) => {
            eprintln!("betake-lab-proxy: {failure}");
            ExitCode::from(2)
        }
    }
}

fn run() -> Result<(), Failure> {
    let arguments = arguments(std::env::args().skip(1).collect())?;
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(Failure::Serve)?;
    runtime.block_on(async {
        let listener = match &arguments.socket {
            Some(path) => Listener::on_unix_socket(path),
            None => Listener::on_loopback().await,
        }
        .map_err(Failure::Listen)?;
        announce(&listener).map_err(Failure::Announce)?;
        let socket = arguments.socket.clone();
        std::thread::spawn(move || exit_when_input_closes(socket));
        let stopped = Proxy::run(
            listener,
            arguments.targets,
            SystemResolver,
            Box::new(io::stdout()),
            unix_milliseconds,
        )
        .await;
        if let Some(path) = &arguments.socket {
            let _ = std::fs::remove_file(path);
        }
        stopped.map(|_| ()).map_err(Failure::Stopped)
    })
}

fn arguments(mut words: Vec<String>) -> Result<Arguments, Failure> {
    let socket = if words.first().is_some_and(|word| word == UNIX_SOCKET) {
        if words.len() < 2 {
            return Err(Failure::Usage);
        }
        words.drain(..2).nth(1).map(PathBuf::from)
    } else {
        None
    };
    if words.is_empty() {
        return Err(Failure::Usage);
    }
    let targets = TargetSet::from_entries(words.iter().map(String::as_str))?;
    Ok(Arguments { socket, targets })
}

fn announce(listener: &Listener) -> io::Result<()> {
    let mut output = io::stdout().lock();
    writeln!(output, "{}", listener.endpoint()?)?;
    output.flush()
}

fn exit_when_input_closes(socket: Option<PathBuf>) {
    let mut input = io::stdin().lock();
    let mut ignored = [0u8; 256];
    loop {
        match input.read(&mut ignored) {
            Ok(0) => break,
            Ok(_) => {}
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(_) => break,
        }
    }
    if let Some(path) = socket {
        let _ = std::fs::remove_file(path);
    }
    std::process::exit(0);
}
