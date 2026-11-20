use std::io::{BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::process::{Command, Stdio};

const PROXY: &str = env!("CARGO_BIN_EXE_betake-lab-proxy");

#[test]
fn it_prints_its_endpoint_then_each_refusal_and_exits_when_its_input_closes() {
    let mut proxy = Command::new(PROXY)
        .arg("loopback")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut output = BufReader::new(proxy.stdout.take().unwrap());
    let mut endpoint = String::new();
    output.read_line(&mut endpoint).unwrap();
    let endpoint: SocketAddr = endpoint.trim_end().parse().unwrap();
    assert!(endpoint.ip().is_loopback());

    let mut client = TcpStream::connect(endpoint).unwrap();
    client
        .write_all(b"CONNECT blocked.test:443 HTTP/1.1\r\n\r\n")
        .unwrap();
    let mut response = String::new();
    client.read_to_string(&mut response).unwrap();
    assert!(
        response.starts_with("HTTP/1.1 403 Forbidden\r\n"),
        "{response}"
    );
    let mut record = String::new();
    output.read_line(&mut record).unwrap();
    let time = record
        .strip_prefix("{\"host\":\"blocked.test\",\"port\":443,\"time_ms\":")
        .and_then(|rest| rest.strip_suffix("}\n"))
        .unwrap();
    assert!(time.parse::<u64>().unwrap() > 1_700_000_000_000, "{record}");

    drop(proxy.stdin.take());
    assert!(proxy.wait().unwrap().success());
    let mut rest = String::new();
    output.read_to_string(&mut rest).unwrap();
    assert_eq!("", rest);
}

#[test]
fn it_starts_only_with_targets_it_can_parse() {
    let cases: [(&[&str], &str); 3] = [
        (
            &[],
            "betake-lab-proxy: name where to listen and the lab targets: \
             betake-lab-proxy [--unix PATH] TARGET...\n",
        ),
        (
            &["--unix", "/nonexistent/socket"],
            "betake-lab-proxy: name where to listen and the lab targets: \
             betake-lab-proxy [--unix PATH] TARGET...\n",
        ),
        (
            &["loopback", "https://example.com/path"],
            "betake-lab-proxy: lab target \"https://example.com/path\": write only the \
             scheme, host and port, without a path, query, fragment or user name\n",
        ),
    ];
    for (arguments, line) in cases {
        let run = Command::new(PROXY)
            .args(arguments)
            .stdin(Stdio::null())
            .output()
            .unwrap();
        assert_eq!(Some(2), run.status.code(), "{arguments:?}");
        assert_eq!(line, String::from_utf8_lossy(&run.stderr), "{arguments:?}");
        assert_eq!("", String::from_utf8_lossy(&run.stdout), "{arguments:?}");
    }
}
