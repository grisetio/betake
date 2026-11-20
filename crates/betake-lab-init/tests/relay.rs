use std::io::{self, BufRead, BufReader, ErrorKind, Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::os::unix::net::UnixListener;
use std::path::PathBuf;
use std::process::{Child, Command, Output, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

const INIT: &str = env!("CARGO_BIN_EXE_betake-lab-init");
const USAGE: &str = "usage: betake-lab-init --relay <loopback address>:<port> <socket> -- <program> [<argument>...]\n";
const WAIT: Duration = Duration::from_secs(20);
static DIRECTORIES: AtomicUsize = AtomicUsize::new(0);

struct Directory(PathBuf);

impl Directory {
    fn new() -> io::Result<Self> {
        let name = format!(
            "betake-lab-init-{}-{}",
            std::process::id(),
            DIRECTORIES.fetch_add(1, Ordering::Relaxed)
        );
        let path = std::env::temp_dir().canonicalize()?.join(name);
        std::fs::create_dir(&path)?;
        Ok(Self(path))
    }

    fn socket(&self) -> PathBuf {
        self.0.join("proxy.sock")
    }
}

impl Drop for Directory {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.0).ok();
    }
}

fn shouting_proxy(directory: &Directory) -> io::Result<()> {
    let listener = UnixListener::bind(directory.socket())?;
    std::thread::spawn(move || {
        for mut engine in listener.incoming().flatten() {
            let mut request = Vec::new();
            if engine.read_to_end(&mut request).is_ok() {
                engine.write_all(&request.to_ascii_uppercase()).ok();
            }
        }
    });
    Ok(())
}

fn free_port() -> io::Result<u16> {
    Ok(TcpListener::bind("127.0.0.1:0")?.local_addr()?.port())
}

fn init(port: u16, directory: &Directory, script: &str) -> io::Result<Child> {
    Command::new(INIT)
        .args(["--relay", &format!("127.0.0.1:{port}")])
        .arg(directory.socket())
        .args(["--", "/bin/sh", "-c", script])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
}

fn line(output: &mut impl BufRead) -> io::Result<String> {
    let mut line = String::new();
    output.read_line(&mut line)?;
    Ok(line)
}

fn ask(port: u16, request: &[u8]) -> io::Result<Vec<u8>> {
    let mut engine = TcpStream::connect(("127.0.0.1", port))?;
    engine.set_read_timeout(Some(WAIT))?;
    engine.write_all(request)?;
    engine.shutdown(Shutdown::Write)?;
    let mut answer = Vec::new();
    engine.read_to_end(&mut answer)?;
    Ok(answer)
}

fn run(arguments: &[&str]) -> io::Result<(Option<i32>, String)> {
    let Output { status, stderr, .. } = Command::new(INIT).args(arguments).output()?;
    Ok((status.code(), String::from_utf8_lossy(&stderr).into_owned()))
}

#[test]
fn the_relay_carries_bytes_both_ways_while_the_program_runs_and_init_exits_with_it() {
    let directory = Directory::new().unwrap();
    shouting_proxy(&directory).unwrap();
    let port = free_port().unwrap();
    let script = r#"echo ready; read line; echo "got $line"; exit 7"#;
    let mut init = init(port, &directory, script).unwrap();
    let mut output = BufReader::new(init.stdout.take().unwrap());
    assert_eq!(line(&mut output).unwrap(), "ready\n");
    assert_eq!(
        ask(port, b"connect lab.test:443").unwrap(),
        b"CONNECT LAB.TEST:443"
    );
    let megabyte = vec![b'a'; 1 << 20];
    assert_eq!(ask(port, &megabyte).unwrap(), megabyte.to_ascii_uppercase());
    init.stdin.take().unwrap().write_all(b"go\n").unwrap();
    assert_eq!(line(&mut output).unwrap(), "got go\n");
    assert_eq!(init.wait().unwrap().code(), Some(7));
    assert_eq!(
        TcpStream::connect(("127.0.0.1", port))
            .map(|_| ())
            .map_err(|error| error.kind()),
        Err(ErrorKind::ConnectionRefused)
    );
}

#[test]
fn a_socket_nobody_serves_closes_the_connection_and_a_signal_shows_in_the_exit_status() {
    let directory = Directory::new().unwrap();
    let port = free_port().unwrap();
    let mut init = init(port, &directory, "echo ready; read line; kill -TERM $$").unwrap();
    let mut output = BufReader::new(init.stdout.take().unwrap());
    assert_eq!(line(&mut output).unwrap(), "ready\n");
    assert_eq!(ask(port, b"anyone").unwrap_or_default(), b"");
    init.stdin.take().unwrap().write_all(b"go\n").unwrap();
    assert_eq!(init.wait().unwrap().code(), Some(143));
}

#[test]
fn what_cannot_start_is_one_line_and_an_exit_status() {
    let directory = Directory::new().unwrap();
    let socket = directory.socket();
    let socket = socket.to_str().unwrap();
    assert_eq!(run(&[]).unwrap(), (Some(125), USAGE.to_owned()));
    assert_eq!(
        run(&["--relay", "192.0.2.1:3128", socket, "--", "/bin/sh"]).unwrap(),
        (Some(125), USAGE.to_owned())
    );
    assert_eq!(
        run(&["--relay", "127.0.0.1:3128", socket, "/bin/sh"]).unwrap(),
        (Some(125), USAGE.to_owned())
    );
    let taken = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = taken.local_addr().unwrap().to_string();
    let (code, complaint) = run(&["--relay", &address, socket, "--", "/bin/sh"]).unwrap();
    assert_eq!(code, Some(125));
    assert!(
        complaint.starts_with(&format!("betake-lab-init: cannot listen on {address}: ")),
        "{complaint}"
    );
    let port = free_port().unwrap().to_string();
    let relay = format!("127.0.0.1:{port}");
    let (code, complaint) = run(&["--relay", &relay, socket, "--", "/no/such/program"]).unwrap();
    assert_eq!(code, Some(127));
    assert!(
        complaint.starts_with("betake-lab-init: cannot start /no/such/program: "),
        "{complaint}"
    );
}
