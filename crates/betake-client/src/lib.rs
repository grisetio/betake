mod client;
mod command;
pub mod install_config;
mod json;
mod number;
mod python;
mod recovery;
mod render;
mod setup;
mod streams;
mod text;
mod violation;

use betake_registry::Operation;

pub use crate::client::{
    DispatchError, OperationFailure, Succeeded, Unreachable, dispatch, dispatch_to,
};
pub use crate::command::{ParsedCommand, Usage};
use crate::streams::Streams;
use crate::text::{Text, text};

pub const SUCCEEDED: u8 = 0;
pub const FAILED: u8 = 1;
pub const REFUSED: u8 = setup::REFUSED;

const FORMER_NAME_NOTICE: &str = "live-web is now betake and this name stopped working on 2026-11-25; run the same command with betake\n";

fn completed(command: &ParsedCommand, usage: &Usage, streams: &mut Streams) -> u8 {
    if command.operation == Operation::ViewSetup {
        return setup::view_setup(streams);
    }
    let (rendered, status) = match client::dispatch(command, usage) {
        Ok(response) => (render::success(command, &response, streams), SUCCEEDED),
        Err(DispatchError::Operation(failure)) => {
            (render::failure(command, &failure, streams), FAILED)
        }
        Err(DispatchError::Local(line)) => {
            streams.err(&text!("betake: ", line, "\n"));
            return FAILED;
        }
    };
    match rendered {
        Ok(()) => status,
        Err(invalid) => {
            streams.err(&text!("betake: ", invalid.to_string(), "\n"));
            FAILED
        }
    }
}

fn with_standard_streams(act: impl FnOnce(&mut Streams) -> u8) -> u8 {
    let Ok(mut streams) = Streams::standard() else {
        return FAILED;
    };
    let status = act(&mut streams);
    if streams.finish() { status } else { FAILED }
}

pub fn run(command: &ParsedCommand, usage: &Usage) -> u8 {
    with_standard_streams(|streams| completed(command, usage, streams))
}

pub fn refuse_former_name() -> u8 {
    with_standard_streams(|streams| {
        streams.err(&Text::from(FORMER_NAME_NOTICE));
        REFUSED
    })
}
