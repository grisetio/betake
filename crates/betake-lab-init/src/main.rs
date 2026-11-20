use std::ffi::OsString;
use std::io;
use std::net::{Shutdown, SocketAddr, TcpListener, TcpStream};
use std::os::unix::net::UnixStream;
use std::os::unix::process::ExitStatusExt;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, ExitStatus};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::thread;

const USAGE: &str = "usage: betake-lab-init --relay <loopback address>:<port> <socket> -- <program> [<argument>...]";
const INIT_FAILED: u8 = 125;
const PROGRAM_DID_NOT_RUN: u8 = 126;
const PROGRAM_MISSING: u8 = 127;
const KILLED_BY_SIGNAL: i32 = 128;
const CONNECTIONS_AT_ONCE: usize = 256;

struct Plan {
    relay: SocketAddr,
    socket: PathBuf,
    program: OsString,
    arguments: Vec<OsString>,
}

fn plan(mut arguments: impl Iterator<Item = OsString>) -> Option<Plan> {
    if arguments.next()? != "--relay" {
        return None;
    }
    let relay: SocketAddr = arguments.next()?.to_str()?.parse().ok()?;
    if !relay.ip().is_loopback() {
        return None;
    }
    let socket = PathBuf::from(arguments.next()?);
    if arguments.next()? != "--" {
        return None;
    }
    Some(Plan {
        relay,
        socket,
        program: arguments.next()?,
        arguments: arguments.collect(),
    })
}

struct Slots {
    free: Mutex<usize>,
    freed: Condvar,
}

impl Slots {
    fn free(&self) -> MutexGuard<'_, usize> {
        self.free.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn take(&self) {
        let mut free = self.free();
        while *free == 0 {
            free = self
                .freed
                .wait(free)
                .unwrap_or_else(PoisonError::into_inner);
        }
        *free -= 1;
    }

    fn give(&self) {
        *self.free() += 1;
        self.freed.notify_one();
    }
}

fn hang_up(engine: &TcpStream, proxy: &UnixStream) {
    engine.shutdown(Shutdown::Both).ok();
    proxy.shutdown(Shutdown::Both).ok();
}

fn carry(engine: &TcpStream, socket: &Path) {
    let Ok(proxy) = UnixStream::connect(socket) else {
        return;
    };
    let proxy = &proxy;
    thread::scope(|scope| {
        let outward = thread::Builder::new().spawn_scoped(scope, move || {
            match io::copy(&mut &*engine, &mut &*proxy) {
                Ok(_) => {
                    proxy.shutdown(Shutdown::Write).ok();
                }
                Err(_) => hang_up(engine, proxy),
            }
        });
        if outward.is_err() {
            return;
        }
        match io::copy(&mut &*proxy, &mut &*engine) {
            Ok(_) => {
                engine.shutdown(Shutdown::Write).ok();
            }
            Err(_) => hang_up(engine, proxy),
        }
    });
}

fn relay(listener: &TcpListener, socket: &Arc<Path>) {
    let slots = Arc::new(Slots {
        free: Mutex::new(CONNECTIONS_AT_ONCE),
        freed: Condvar::new(),
    });
    loop {
        slots.take();
        let Ok((engine, _)) = listener.accept() else {
            slots.give();
            continue;
        };
        let connection = {
            let socket = Arc::clone(socket);
            let slots = Arc::clone(&slots);
            thread::Builder::new().spawn(move || {
                carry(&engine, &socket);
                slots.give();
            })
        };
        if connection.is_err() {
            slots.give();
        }
    }
}

fn exit_code(status: ExitStatus) -> ExitCode {
    let code = status
        .code()
        .or_else(|| status.signal().map(|signal| KILLED_BY_SIGNAL + signal))
        .and_then(|code| u8::try_from(code).ok());
    ExitCode::from(code.unwrap_or(INIT_FAILED))
}

fn main() -> ExitCode {
    let Some(plan) = plan(std::env::args_os().skip(1)) else {
        eprintln!("{USAGE}");
        return ExitCode::from(INIT_FAILED);
    };
    let listener = match TcpListener::bind(plan.relay) {
        Ok(listener) => listener,
        Err(error) => {
            eprintln!("betake-lab-init: cannot listen on {}: {error}", plan.relay);
            return ExitCode::from(INIT_FAILED);
        }
    };
    let socket: Arc<Path> = Arc::from(plan.socket);
    if let Err(error) = thread::Builder::new().spawn(move || relay(&listener, &socket)) {
        eprintln!("betake-lab-init: cannot start the relay: {error}");
        return ExitCode::from(INIT_FAILED);
    }
    match Command::new(&plan.program).args(&plan.arguments).status() {
        Ok(status) => exit_code(status),
        Err(error) => {
            eprintln!(
                "betake-lab-init: cannot start {}: {error}",
                Path::new(&plan.program).display()
            );
            ExitCode::from(if error.kind() == io::ErrorKind::NotFound {
                PROGRAM_MISSING
            } else {
                PROGRAM_DID_NOT_RUN
            })
        }
    }
}
