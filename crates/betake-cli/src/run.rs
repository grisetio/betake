use std::ffi::OsString;
use std::io::Write;

use betake_client::Usage;
use betake_protocol::SkillHash;
use betake_registry::Installed;
use betake_values::UploadError;
use sha2::{Digest, Sha256};

use crate::doctor::{DOCTOR_COMMAND, run_doctor};
use crate::help::{help_topic, render_help};
use crate::install::uninstall::{UNINSTALL_COMMAND, run_uninstall};
use crate::install::{INSTALL_COMMAND, run_install};
use crate::parse::{ParsedCommand, UsageError, parse_command};
use crate::skill::render_skill;
use crate::skill_cmd::{SKILL_COMMAND, run_skill};

pub const FAILURE_STATUS: u8 = 1;
pub const USAGE_STATUS: u8 = 2;
const SKILL_HASH_HEX: usize = 16;
const VERSION_FLAGS: [&str; 2] = ["--version", "-V"];

fn decoded(arguments: &[OsString]) -> Result<Vec<String>, UsageError> {
    arguments
        .iter()
        .enumerate()
        .map(|(index, argument)| {
            argument
                .to_str()
                .map(str::to_owned)
                .ok_or(UsageError::UndecodableArgument(index + 1))
        })
        .collect()
}

fn written(out: &mut dyn Write, text: &str, status: u8) -> u8 {
    match out.write_all(text.as_bytes()).and_then(|()| out.flush()) {
        Ok(()) => status,
        Err(_) => FAILURE_STATUS,
    }
}

pub fn print(out: &mut dyn Write, text: &str) -> u8 {
    written(out, text, 0)
}

fn fail(err: &mut dyn Write, line: &str, status: u8) -> u8 {
    written(err, &format!("{line}\n"), status)
}

fn refuse(err: &mut dyn Write, error: &UsageError) -> u8 {
    match error {
        UsageError::Upload(UploadError::Os(_)) => {
            fail(err, &format!("betake: {error}"), FAILURE_STATUS)
        }
        UsageError::Upload(
            UploadError::Unreadable(_)
            | UploadError::NotRegular
            | UploadError::TooLarge
            | UploadError::Unnamable,
        )
        | UsageError::UndecodableArgument(_)
        | UsageError::UnknownHelpTopic(_)
        | UsageError::NoCommand
        | UsageError::UnknownCommand(_)
        | UsageError::SeveralForms
        | UsageError::NoForm(_)
        | UsageError::UnrecognizedOption(_)
        | UsageError::RepeatedOption(_)
        | UsageError::OptionWithoutValue(_)
        | UsageError::RequiredOptionMissing(_)
        | UsageError::Positionals
        | UsageError::Value(_)
        | UsageError::UndecodableValue(_)
        | UsageError::Refused(_)
        | UsageError::NotInstalled { .. }
        | UsageError::EngineNotOffered { .. } => {
            fail(err, &format!("betake: error: {error}"), USAGE_STATUS)
        }
    }
}

pub(crate) fn skill_usage(installed: Installed) -> Option<Usage> {
    let digest = Sha256::digest(render_skill(installed).as_bytes());
    let hex: String = digest
        .iter()
        .take(SKILL_HASH_HEX / 2)
        .map(|byte| format!("{byte:02x}"))
        .collect();
    Some(Usage {
        skill_hash: SkillHash::new(&hex)?,
    })
}

fn client_command(parsed: ParsedCommand) -> betake_client::ParsedCommand {
    betake_client::ParsedCommand {
        operation: parsed.command.operation,
        arguments: parsed.arguments,
        json: parsed.json,
        debug: parsed.debug,
    }
}

pub fn run(arguments: &[OsString], out: &mut dyn Write, err: &mut dyn Write) -> u8 {
    let installed = Installed::from_environment();
    let tokens = match decoded(arguments) {
        Ok(tokens) => tokens,
        Err(error) => return refuse(err, &error),
    };
    if let [flag] = tokens.as_slice()
        && VERSION_FLAGS.contains(&flag.as_str())
    {
        return print(out, &format!("betake {}\n", env!("CARGO_PKG_VERSION")));
    }
    if let Some(topic) = help_topic(&tokens) {
        return match render_help(&topic, installed) {
            Ok(help) => print(out, &help),
            Err(error) => refuse(err, &error),
        };
    }
    if let Some((first, rest)) = tokens.split_first() {
        if first == SKILL_COMMAND {
            return run_skill(rest, installed, out, err);
        }
        if first == INSTALL_COMMAND {
            return run_install(rest, out, err);
        }
        if first == UNINSTALL_COMMAND {
            return run_uninstall(rest, out, err);
        }
        if first == DOCTOR_COMMAND {
            return run_doctor(rest, installed, out, err);
        }
    }
    match parse_command(&tokens, installed) {
        Ok(parsed) => match skill_usage(installed) {
            Some(usage) => betake_client::run(&client_command(parsed), &usage),
            None => FAILURE_STATUS,
        },
        Err(error) => refuse(err, &error),
    }
}

#[cfg(test)]
mod tests {
    use std::ffi::OsString;

    use betake_registry::Installed;

    use super::run;
    use crate::skill::render_skill;

    fn invoke(args: &[&str]) -> (u8, String, String) {
        let raw: Vec<OsString> = args.iter().map(OsString::from).collect();
        let mut out = Vec::new();
        let mut err = Vec::new();
        let status = run(&raw, &mut out, &mut err);
        (
            status,
            String::from_utf8(out).unwrap(),
            String::from_utf8(err).unwrap(),
        )
    }

    #[test]
    fn version_flags_print_package_version_and_exit_zero() {
        let expected = format!("betake {}\n", env!("CARGO_PKG_VERSION"));
        for flag in ["--version", "-V"] {
            let (status, out, err) = invoke(&[flag]);
            assert_eq!(0, status, "{flag}");
            assert_eq!(expected, out, "{flag}");
            assert_eq!("", err, "{flag}");
        }
    }

    #[test]
    fn skill_subcommand_prints_rendered_skill_and_help_works() {
        let (status, out, err) = invoke(&["skill"]);
        assert_eq!(0, status);
        assert_eq!("", err);
        assert_eq!(render_skill(Installed::from_environment()), out);

        for args in [
            vec!["help", "skill"],
            vec!["skill", "--help"],
            vec!["skill", "-h"],
        ] {
            let (status, out, err) = invoke(&args);
            assert_eq!(0, status, "{args:?}");
            assert_eq!("", err, "{args:?}");
            assert!(out.contains("betake skill [--out PATH] [--install]"));
        }

        for (topic, expected) in [
            ("install", "betake install"),
            ("uninstall", "betake uninstall [--purge]"),
            ("doctor", "betake doctor"),
        ] {
            for args in [vec!["help", topic], vec![topic, "--help"]] {
                let (status, out, err) = invoke(&args);
                assert_eq!(0, status, "{args:?}");
                assert_eq!("", err, "{args:?}");
                assert!(out.contains(expected));
            }
        }
    }
}
