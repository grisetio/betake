use std::process::ExitCode;

use betake_lab_adapter::serve;
use betake_webkit_adapter::{PROXY_VARIABLE, WebKitBackend, normalize_proxy};

fn parse_arguments(args: impl IntoIterator<Item = String>) -> Result<Option<String>, String> {
    let mut proxy = None;
    let mut iter = args.into_iter();
    while let Some(arg) = iter.next() {
        if arg == "--proxy" {
            let value = iter
                .next()
                .ok_or_else(|| "missing value after --proxy".to_owned())?;
            proxy = Some(normalize_proxy(&value)?);
        } else if let Some(value) = arg.strip_prefix("--proxy=") {
            proxy = Some(normalize_proxy(value)?);
        } else {
            return Err(format!(
                "unknown argument {arg:?}; usage: betake-webkit-adapter [--proxy URL]"
            ));
        }
    }
    if proxy.is_none()
        && let Some(env_value) = std::env::var_os(PROXY_VARIABLE)
    {
        let value = env_value.to_string_lossy();
        if !value.trim().is_empty() {
            proxy = Some(normalize_proxy(&value)?);
        }
    }
    Ok(proxy)
}

fn main() -> ExitCode {
    let proxy = match parse_arguments(std::env::args().skip(1)) {
        Ok(proxy) => proxy,
        Err(error) => {
            eprintln!("betake-webkit-adapter: {error}");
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
    let backend = match proxy {
        Some(proxy) => WebKitBackend::from_environment_with_proxy(proxy),
        None => WebKitBackend::from_environment(),
    };
    let result = runtime.block_on(serve(backend, tokio::io::stdin(), tokio::io::stdout()));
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
    use super::parse_arguments;

    #[test]
    fn cli_accepts_proxy_flag_in_both_forms_and_rejects_unknown_arguments() {
        assert_eq!(
            parse_arguments(["--proxy".to_owned(), "127.0.0.1:3128".to_owned()]),
            Ok(Some("http://127.0.0.1:3128".to_owned()))
        );
        assert_eq!(
            parse_arguments(["--proxy=http://127.0.0.1:3128".to_owned()]),
            Ok(Some("http://127.0.0.1:3128".to_owned()))
        );
        assert!(parse_arguments(["--proxy".to_owned()]).is_err());
        assert!(parse_arguments(["--proxy=".to_owned()]).is_err());
        assert!(parse_arguments(["--bogus".to_owned()]).is_err());
    }
}
