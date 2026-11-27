use std::process::{Command, Stdio};

use super::{Outcome, Step, Usage, printable};

const OPEN_TOOL: &str = "/usr/bin/open";

fn open_url(url: &str) -> Outcome {
    let output = Command::new(OPEN_TOOL)
        .args(["-g", url])
        .stdin(Stdio::null())
        .output();
    match output {
        Ok(output) if output.status.success() => {
            Outcome::Reached(format!("opened, {}", output.status))
        }
        Ok(output) => {
            let detail = printable(&output.stderr);
            Outcome::Failed(format!("{}, {}", output.status, detail.trim()))
        }
        Err(error) => Step("exec").stopped(&error),
    }
}

pub(super) fn attempt(kind: &str, target: &str) -> Result<Option<Outcome>, Usage> {
    match kind {
        "open-url" => Ok(Some(open_url(target))),
        _ => Ok(None),
    }
}
