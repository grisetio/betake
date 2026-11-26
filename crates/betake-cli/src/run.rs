use std::ffi::OsString;
use std::io::Write;

use betake_client::Usage;
use betake_protocol::SkillHash;
use betake_registry::Installed;
use betake_values::UploadError;
use sha2::{Digest, Sha256};

use crate::help::{help_topic, render_help};
use crate::parse::{ParsedCommand, UsageError, parse_command};
use crate::skill::render_skill;

pub const FAILURE_STATUS: u8 = 1;
pub const USAGE_STATUS: u8 = 2;
const SKILL_HASH_HEX: usize = 16;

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

fn usage(installed: Installed) -> Option<Usage> {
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
    if let Some(topic) = help_topic(&tokens) {
        return match render_help(&topic, installed) {
            Ok(help) => print(out, &help),
            Err(error) => refuse(err, &error),
        };
    }
    match parse_command(&tokens, installed) {
        Ok(parsed) => match usage(installed) {
            Some(usage) => betake_client::run(&client_command(parsed), &usage),
            None => FAILURE_STATUS,
        },
        Err(error) => refuse(err, &error),
    }
}
