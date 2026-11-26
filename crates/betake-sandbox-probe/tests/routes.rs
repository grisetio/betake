use std::io;
use std::process::Command;

const PROBE: &str = env!("CARGO_BIN_EXE_betake-sandbox-probe");
const PUBLIC_VARIABLE: &str = "BETAKE_PUBLIC_SANDBOX_PROBE";

fn lines(command: &mut Command) -> io::Result<Vec<String>> {
    let output = command.output()?;
    assert!(output.status.success(), "{output:?}");
    Ok(String::from_utf8_lossy(&output.stdout)
        .lines()
        .map(str::to_owned)
        .collect())
}

#[test]
fn a_public_target_is_not_tried_without_the_opt_in() {
    let routes = [
        "tcp=public-tcp:1.1.1.1:443",
        "udp=public-udp:1.1.1.1:53",
        "resolve=public-resolve:example.com",
        "lookup=public-lookup:example.com@dscacheutil",
    ];
    for opt_in in [None, Some("0"), Some("")] {
        let mut probe = Command::new(PROBE);
        probe.args(routes).env_clear();
        if let Some(value) = opt_in {
            probe.env(PUBLIC_VARIABLE, value);
        }
        assert_eq!(
            lines(&mut probe).unwrap(),
            ["tcp", "udp", "resolve", "lookup"].map(|label| format!(
                "{label}\tskipped\tnot tried, public targets need BETAKE_PUBLIC_SANDBOX_PROBE=1"
            ))
        );
    }
}

#[test]
fn a_route_is_reached_when_the_host_picks_a_source_address() {
    assert_eq!(
        lines(
            Command::new(PROBE)
                .arg("route=route:127.0.0.1:9")
                .env_clear()
        )
        .unwrap(),
        ["route\treached\trouted from 127.0.0.1"]
    );
}
