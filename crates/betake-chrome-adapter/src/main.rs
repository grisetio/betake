use std::net::SocketAddrV4;
use std::process::ExitCode;

use betake_cdp::LaunchConfig;
use betake_chrome_adapter::ChromeBackend;
use betake_lab_adapter::serve;
use betake_sandbox::chrome::EngineSandbox;
use betake_sandbox::macos::LoopbackProxy;

fn parse_arguments(arguments: impl IntoIterator<Item = String>) -> Result<LaunchConfig, String> {
    let mut config = LaunchConfig::default();
    let mut iter = arguments.into_iter();
    while let Some(argument) = iter.next() {
        match argument.as_str() {
            "--proxy" => {
                let raw = iter
                    .next()
                    .ok_or_else(|| "missing value after --proxy".to_owned())?;
                let address: SocketAddrV4 = raw
                    .parse()
                    .map_err(|error| format!("invalid --proxy address {raw:?}: {error}"))?;
                let proxy = LoopbackProxy::at(address).map_err(|error| error.to_string())?;
                config.proxy = Some(proxy);
            }
            "--no-sandbox" => {
                config.engine_sandbox = EngineSandbox::Disabled;
            }
            other => {
                return Err(format!("unknown argument {other:?}"));
            }
        }
    }
    if config.engine_sandbox == EngineSandbox::Disabled && config.proxy.is_none() {
        return Err("--no-sandbox requires --proxy".to_owned());
    }
    Ok(config)
}

fn main() -> ExitCode {
    let launch = match parse_arguments(std::env::args().skip(1)) {
        Ok(launch) => launch,
        Err(error) => {
            eprintln!("betake-chrome-adapter: {error}");
            return ExitCode::from(2);
        }
    };
    let runtime = match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        Ok(runtime) => runtime,
        Err(error) => {
            eprintln!("could not start runtime: {error}");
            return ExitCode::FAILURE;
        }
    };
    let result = runtime.block_on(serve(
        ChromeBackend::from_environment().with_launch(launch),
        tokio::io::stdin(),
        tokio::io::stdout(),
    ));
    runtime.shutdown_background();
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{error}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use std::net::{Ipv4Addr, SocketAddrV4};

    use betake_cdp::LaunchConfig;
    use betake_sandbox::chrome::EngineSandbox;
    use betake_sandbox::macos::LoopbackProxy;

    use super::parse_arguments;

    #[test]
    fn empty_arguments_keep_the_default_launch() {
        assert_eq!(parse_arguments(Vec::new()), Ok(LaunchConfig::default()));
    }

    #[test]
    fn proxy_and_no_sandbox_arguments_configure_the_lab_launch() {
        let parsed = parse_arguments(
            ["--proxy", "127.0.0.1:49152", "--no-sandbox"]
                .into_iter()
                .map(str::to_owned),
        );
        assert_eq!(
            parsed,
            Ok(LaunchConfig {
                proxy: Some(
                    LoopbackProxy::at(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 49152)).unwrap()
                ),
                engine_sandbox: EngineSandbox::Disabled,
            })
        );
    }

    #[test]
    fn no_sandbox_without_proxy_is_refused() {
        assert!(parse_arguments(["--no-sandbox".to_owned()]).is_err());
    }

    #[test]
    fn invalid_proxy_or_unknown_arguments_are_refused() {
        assert!(parse_arguments(["--proxy".to_owned()]).is_err());
        assert!(parse_arguments(["--proxy".to_owned(), "192.0.2.1:8080".to_owned()]).is_err());
        assert!(parse_arguments(["--unknown".to_owned()]).is_err());
    }
}
