use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Duration;

use betake_machine::{
    Connector, Host, LinkFailure, MeasuredMachine, Platform, RunFailure, SystemHost, TextEncoding,
    measure_machine,
};
use serde_json::{Value, json};

const SHOW_FLAG: &str = "--show";

struct Reported(SystemHost);

impl Host for Reported {
    fn find(&self, program: &str) -> Option<PathBuf> {
        self.0.find(program)
    }

    fn run(
        &self,
        executable: &Path,
        arguments: &[&str],
        limit: Duration,
    ) -> Result<Vec<u8>, RunFailure> {
        let printed = self.0.run(executable, arguments, limit);
        let answer = match &printed {
            Ok(_) => "answered",
            Err(RunFailure::Unstartable) => "could not start",
            Err(RunFailure::TimedOut) => "passed the limit",
        };
        eprintln!("{} {answer}", executable.display());
        printed
    }

    fn text_encoding(&self) -> TextEncoding {
        self.0.text_encoding()
    }

    fn variable(&self, name: &str) -> Option<String> {
        self.0.variable(name)
    }

    fn local_time_link(&self, local_time: &Path) -> Result<String, LinkFailure> {
        self.0.local_time_link(local_time)
    }

    fn connectors(&self, directory: &Path) -> Vec<Connector> {
        self.0.connectors(directory)
    }

    fn logical_cores(&self) -> u32 {
        self.0.logical_cores()
    }
}

fn shown(machine: &MeasuredMachine) -> Value {
    json!({
        "display": machine.display.map(|display| json!({
            "screen": {"width": display.screen.width(), "height": display.screen.height()},
            "available": {
                "left": display.available.left(),
                "top": display.available.top(),
                "width": display.available.width(),
                "height": display.available.height(),
            },
            "pixel_ratio": display.pixel_ratio,
            "colour_depth": display.colour_depth.number(),
            "hdr": display.hdr,
            "refresh_rate": display.refresh_rate,
        })),
        "fonts": machine.fonts,
        "logical_cores": machine.logical_cores,
        "time_zone": machine.time_zone,
        "languages": machine.languages,
    })
}

fn main() -> ExitCode {
    let show = std::env::args().nth(1).as_deref() == Some(SHOW_FLAG);
    match measure_machine(Platform::current(), &Reported(SystemHost)) {
        Ok(machine) => {
            if show {
                println!("{}", shown(&machine));
            } else {
                println!("measured");
            }
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("{error}");
            ExitCode::FAILURE
        }
    }
}
