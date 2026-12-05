use std::ffi::{OsStr, OsString};
use std::io::{self, IsTerminal};
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::os::unix::process::ExitStatusExt;
use std::process::Command;

use crate::client::strerror;
use crate::install_config;
use crate::streams::Streams;
use crate::text::{Text, text};

const SESSION_VARIABLE: &str = "BETAKE_SESSION";
const HELPER_VARIABLE: &str = "BETAKE_TAILNET_HELPER";
const STATE_NAME: &str = "tailnet";
const SIGNAL_STATUS_BASE: i32 = 256;

pub const REFUSED: u8 = 2;
const FAILED: u8 = 1;

fn set(variable: &str) -> Option<OsString> {
    std::env::var_os(variable).filter(|value| !value.is_empty())
}

fn normalised(path: &[u8]) -> Vec<u8> {
    let leading = path.iter().take_while(|byte| **byte == b'/').count();
    let root: &[u8] = match leading {
        0 => b"",
        2 => b"//",
        _ => b"/",
    };
    let parts: Vec<&[u8]> = path
        .split(|byte| *byte == b'/')
        .filter(|part| !part.is_empty() && *part != b".")
        .collect();
    let joined = [root, parts.join(&b'/').as_slice()].concat();
    if joined.is_empty() {
        b".".to_vec()
    } else {
        joined
    }
}

fn refusal(streams: &mut Streams, reason: &Text, status: u8) -> u8 {
    streams.err(&text!("betake: error: ", reason, "\n"));
    status
}

pub fn view_setup(streams: &mut Streams) -> u8 {
    if set(SESSION_VARIABLE).is_some() {
        let reason = text!(
            "setup refuses to run inside an agent session: ",
            SESSION_VARIABLE,
            " is set"
        );
        return refusal(streams, &reason, REFUSED);
    }
    if !(io::stdin().is_terminal() && io::stdout().is_terminal()) {
        let reason = Text::from(
            "setup runs only when a person types at a terminal: stdin and stdout must both be terminals",
        );
        return refusal(streams, &reason, REFUSED);
    }
    let (Some(helper), Some(data_dir)) = (
        install_config::resolve_tailnet_helper(),
        install_config::resolve_data_dir(),
    ) else {
        let reason = text!(
            "No tailnet helper is configured, so the live view cannot open and handoff gives no link. Set ",
            HELPER_VARIABLE,
            " to betake's tailnet helper in this installation, then run betake setup again."
        );
        return refusal(streams, &reason, FAILED);
    };
    let helper = normalised(helper.as_bytes());
    let state_dir = normalised(&[data_dir.as_bytes(), b"/", STATE_NAME.as_bytes()].concat());
    let ran = Command::new(OsStr::from_bytes(&helper))
        .arg("setup")
        .arg("-state")
        .arg(OsString::from_vec(state_dir))
        .status();
    match ran {
        Ok(status) => {
            let code = status
                .code()
                .or_else(|| status.signal().map(|signal| SIGNAL_STATUS_BASE - signal))
                .unwrap_or(i32::from(FAILED));
            u8::try_from(code.rem_euclid(SIGNAL_STATUS_BASE)).unwrap_or(FAILED)
        }
        Err(error) => {
            let reason = text!(
                "The tailnet helper ",
                Text::from_os_bytes(&helper),
                " cannot run: ",
                strerror(&error),
                ". Set ",
                HELPER_VARIABLE,
                " to betake's tailnet helper in this installation, then run betake setup again."
            );
            refusal(streams, &reason, FAILED)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::normalised;

    #[test]
    fn paths_are_spelled_as_pathlib_spells_them() {
        for (given, spelled) in [
            ("/opt//helper/", "/opt/helper"),
            ("./bin/./helper", "bin/helper"),
            ("//share/helper", "//share/helper"),
            ("///share", "/share"),
            ("./", "."),
            ("helper", "helper"),
        ] {
            assert_eq!(spelled.as_bytes(), normalised(given.as_bytes()), "{given}");
        }
    }
}
